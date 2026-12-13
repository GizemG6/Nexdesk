import { invoke } from "@tauri-apps/api/core";

const img = document.querySelector<HTMLImageElement>("#screen")!;
const toggleBtn = document.querySelector<HTMLButtonElement>("#toggle")!;
const fpsEl = document.querySelector<HTMLSpanElement>("#fps")!;
const errorEl = document.querySelector<HTMLParagraphElement>("#error")!;

let running = false;
let frames = 0;

// Bir kare bitmeden diğerini istemeyen basit döngü.
async function loop() {
  while (running) {
    try {
      img.src = await invoke<string>("capture_screen", { quality: 60 });
      errorEl.textContent = "";
      frames++;
    } catch (e) {
      errorEl.textContent = String(e);
      running = false;
      toggleBtn.textContent = "Başlat";
    }
  }
}

toggleBtn.addEventListener("click", () => {
  running = !running;
  toggleBtn.textContent = running ? "Durdur" : "Başlat";
  if (running) loop();
});

setInterval(() => {
  fpsEl.textContent = running ? `${frames} fps` : "– fps";
  frames = 0;
}, 1000);
