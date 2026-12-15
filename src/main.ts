import { invoke, Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

const $ = <T extends HTMLElement>(sel: string) => document.querySelector<T>(sel)!;

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

// Relay server address, remembered between launches.
const relayInput = $<HTMLInputElement>("#relay");
const RELAY_KEY = "nexdesk.relay";
try {
  relayInput.value = localStorage.getItem(RELAY_KEY) ?? "";
} catch {}
relayInput.addEventListener("change", () => {
  try {
    localStorage.setItem(RELAY_KEY, relayInput.value.trim());
  } catch {}
});
const relayAddress = () => relayInput.value.trim();

// ---------------------------------------------------------------------------
// Host (share this computer)
// ---------------------------------------------------------------------------

type HostInfo = { addresses: string[]; port: number; password: string; id: string | null };
type RelayStatus = { state: "connecting" } | { state: "online" } | { state: "offline"; error: string };
type HostStatus =
  | { state: "waiting" }
  | { state: "connected"; peer: string }
  | { state: "auth_failed"; peer: string }
  | { state: "disconnected"; peer: string; reason: string };

const hostStatusEl = $("#host-status");
const relayStatusEl = $("#relay-status");

$("#host-start").addEventListener("click", async () => {
  try {
    const info = await invoke<HostInfo>("start_host", { relay: relayAddress() });
    // The ID row only exists when a relay is configured.
    $("#host-id").textContent = info.id ?? "";
    $("#host-id").hidden = $("#host-id-label").hidden = info.id === null;
    relayStatusEl.hidden = info.id === null;
    relayStatusEl.textContent = "";
    $("#host-addr").textContent =
      info.addresses.length > 0 ? info.addresses.join("  /  ") : "(ağ adresi bulunamadı)";
    $("#host-pass").textContent = info.password;
    $("#host-off").hidden = true;
    $("#host-on").hidden = false;
  } catch (e) {
    hostStatusEl.textContent = String(e);
  }
});

$("#host-stop").addEventListener("click", async () => {
  await invoke("stop_host");
  $("#host-on").hidden = true;
  $("#host-off").hidden = false;
});

listen<RelayStatus>("relay-status", ({ payload: s }) => {
  relayStatusEl.className = "status";
  switch (s.state) {
    case "connecting":
      relayStatusEl.textContent = "İnternet: relay sunucusuna bağlanılıyor…";
      break;
    case "online":
      relayStatusEl.textContent = "🌐 İnternet: kimlikle bağlanılabilir";
      relayStatusEl.classList.add("ok");
      break;
    case "offline":
      relayStatusEl.textContent = `⚠️ İnternet: ${s.error} (yeniden deneniyor)`;
      relayStatusEl.classList.add("warn");
      break;
  }
});

listen<HostStatus>("host-status", ({ payload: s }) => {
  hostStatusEl.className = "status";
  switch (s.state) {
    case "waiting":
      hostStatusEl.textContent = "Bağlantı bekleniyor…";
      break;
    case "connected":
      hostStatusEl.textContent = `🟢 ${s.peer} bağlandı ve ekranı kontrol ediyor`;
      hostStatusEl.classList.add("ok");
      break;
    case "auth_failed":
      hostStatusEl.textContent = `⚠️ ${s.peer} yanlış parolayla bağlanmayı denedi`;
      hostStatusEl.classList.add("warn");
      break;
    case "disconnected":
      console.log(`[host] ${s.peer} disconnected: ${s.reason}`);
      break;
  }
});

// ---------------------------------------------------------------------------
// Viewer (connect to another computer)
// ---------------------------------------------------------------------------

const canvas = $<HTMLCanvasElement>("#screen");
const ctx = canvas.getContext("2d")!;
const connectError = $("#connect-error");
let connected = false;
let frames = 0;

function showRemote(addr: string) {
  $("#home").hidden = true;
  $("#remote").hidden = false;
  $("#remote-addr").textContent = addr;
  connected = true;
  canvas.focus();
}

function showHome(error = "") {
  connected = false;
  $("#remote").hidden = true;
  $("#home").hidden = false;
  connectError.textContent = error;
}

// Frame drawing: if new frames arrive while drawing, keep only the latest one
// (queuing old frames would only add latency).
let pending: ArrayBuffer | null = null;
let drawing = false;

// Frame payload: [f32 cursor x][f32 cursor y][jpeg] (big-endian, x/y in 0–1, -1 when off screen)
const FRAME_HEADER_LEN = 8;

// Standard arrow cursor (tip at 0,0), in pixels at 1x scale.
const CURSOR_PATH = new Path2D("M0 0 L0 17 L4.5 13 L7.5 20 L10.5 18.7 L7.5 11.8 L13 11.8 Z");

function drawCursor(nx: number, ny: number) {
  if (nx < 0 || ny < 0) return;
  // Keep the cursor the same on-screen size even when the image is scaled down.
  const scale = canvas.width / canvas.getBoundingClientRect().width;
  ctx.save();
  ctx.translate(nx * canvas.width, ny * canvas.height);
  ctx.scale(scale, scale);
  ctx.fillStyle = "white";
  ctx.strokeStyle = "black";
  ctx.lineWidth = 1.2;
  ctx.lineJoin = "round";
  ctx.fill(CURSOR_PATH);
  ctx.stroke(CURSOR_PATH);
  ctx.restore();
}

async function drawLoop() {
  drawing = true;
  while (pending) {
    const buf = pending;
    pending = null;
    try {
      const view = new DataView(buf);
      const cx = view.getFloat32(0);
      const cy = view.getFloat32(4);
      const jpeg = new Blob([buf.slice(FRAME_HEADER_LEN)], { type: "image/jpeg" });
      const bmp = await createImageBitmap(jpeg);
      if (canvas.width !== bmp.width || canvas.height !== bmp.height) {
        canvas.width = bmp.width;
        canvas.height = bmp.height;
      }
      ctx.drawImage(bmp, 0, 0);
      bmp.close();
      drawCursor(cx, cy);
      frames++;
    } catch (e) {
      console.warn("failed to decode frame", e);
    }
  }
  drawing = false;
}

$<HTMLFormElement>("#connect-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const address = $<HTMLInputElement>("#addr").value.trim();
  const password = $<HTMLInputElement>("#pass").value.trim();
  const btn = $<HTMLButtonElement>("#connect-btn");

  const onFrame = new Channel<ArrayBuffer | number[]>();
  onFrame.onmessage = (data) => {
    pending = data instanceof ArrayBuffer ? data : new Uint8Array(data).buffer;
    if (!drawing) drawLoop();
  };

  btn.disabled = true;
  btn.textContent = "Bağlanıyor…";
  connectError.textContent = "";
  try {
    await invoke("connect", { address, password, relay: relayAddress(), onFrame });
    showRemote(address);
  } catch (e) {
    connectError.textContent = String(e);
  } finally {
    btn.disabled = false;
    btn.textContent = "Bağlan";
  }
});

$("#disconnect").addEventListener("click", async () => {
  await invoke("disconnect");
  showHome();
});

listen<string>("viewer-closed", ({ payload }) => {
  if (connected) showHome(payload);
});

setInterval(() => {
  $("#fps").textContent = connected ? `${frames} fps` : "– fps";
  frames = 0;
}, 1000);

// ---------------------------------------------------------------------------
// Mouse and keyboard → Host
// ---------------------------------------------------------------------------

function send(event: object) {
  if (!connected) return;
  invoke("send_input", { event }).catch(() => {});
}

// Send mouse movement once per animation frame (not for every pixel).
let lastMove: { x: number; y: number } | null = null;
canvas.addEventListener("mousemove", (e) => {
  const r = canvas.getBoundingClientRect();
  const first = lastMove === null;
  lastMove = { x: (e.clientX - r.left) / r.width, y: (e.clientY - r.top) / r.height };
  if (first) {
    requestAnimationFrame(() => {
      if (lastMove) send({ type: "mouse_move", ...lastMove });
      lastMove = null;
    });
  }
});

const BUTTONS = ["left", "middle", "right"] as const;
canvas.addEventListener("mousedown", (e) => {
  canvas.focus();
  const button = BUTTONS[e.button];
  if (button) send({ type: "mouse_button", button, down: true });
  e.preventDefault();
});
canvas.addEventListener("mouseup", (e) => {
  const button = BUTTONS[e.button];
  if (button) send({ type: "mouse_button", button, down: false });
  e.preventDefault();
});
canvas.addEventListener("contextmenu", (e) => e.preventDefault());

canvas.addEventListener(
  "wheel",
  (e) => {
    e.preventDefault();
    const notches = (d: number) => (d === 0 ? 0 : Math.sign(d) * Math.max(1, Math.round(Math.abs(d) / 100)));
    send({ type: "scroll", dx: notches(e.deltaX), dy: notches(e.deltaY) });
  },
  { passive: false },
);

// Keyboard: keys are sent only while the remote screen has focus.
for (const type of ["keydown", "keyup"] as const) {
  canvas.addEventListener(type, (e) => {
    e.preventDefault();
    if (e.isComposing) return;
    send({ type: "key", key: e.key, down: type === "keydown" });
  });
}
