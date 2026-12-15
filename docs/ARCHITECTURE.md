# Nexdesk technical analysis

**English · [Türkçe](ARCHITECTURE.tr.md)**

The sharing computer's screen streams to the other computer at about 15 JPEG frames per second through an end-to-end encrypted tunnel. Mouse and keyboard events travel the other way. Computers on the same network connect directly; computers on different networks connect through the relay server.

| Code | CPU per frame | Frame rate | Password bytes sent over the network |
|---|---|---|---|
| 2,281 lines (Rust + TS, including tests) | ≈58 ms (capture + compression) | ~15 fps (real-world test) | 0 |

## Contents

1. [Architecture](#1-architecture)
2. [Application layers](#2-application-layers)
3. [The journey of a frame](#3-the-journey-of-a-frame)
4. [Mouse and keyboard](#4-mouse-and-keyboard)
5. [Security: TLS + SPAKE2 + channel binding](#5-security-tls--spake2--channel-binding)
6. [Relay server](#6-relay-server)
7. [Wire formats](#7-wire-formats)
8. [Concurrency](#8-concurrency)
9. [Module map](#9-module-map)
10. [Timeouts and limits](#10-timeouts-and-limits)
11. [Tests](#11-tests)
12. [Known limitations and next steps](#12-known-limitations-and-next-steps)

---

## 1. Architecture

```mermaid
flowchart LR
    subgraph H["Home PC · Host"]
        H1["xcap · screen capture"]
        H2["jpeg-encoder · SIMD"]
        H3["enigo · mouse/keyboard"]
        H4["rustls + spake2"]
    end
    subgraph V["Other PC · Viewer"]
        V1["canvas · frame drawing"]
        V2["draws the cursor itself"]
        V3["captures input events"]
        V4["rustls + spake2"]
    end
    R(["Relay server<br/>TCP :7071<br/>only copies bytes"])

    H -- "outgoing connection" --> R
    V -- "outgoing connection" --> R
    H == "Frame: [cursor x,y][JPEG] ~15 fps<br/>(TLS encrypted)" ==> V
    V == "Input: JSON mouse/keyboard<br/>(TLS encrypted)" ==> H
    H -. "same network: direct TCP :7070" .- V
```

- **Host** shares its screen. It generates a new 6-digit password for every session and has a permanent 9-digit device ID.
- **Viewer** connects with an ID or IP address plus the password.
- **Relay** brings the two sides together and copies the bytes between them. The traffic is end-to-end encrypted, so the relay cannot see its content.

## 2. Application layers

Tauri 2 uses the operating system's own web view (WebView2 on Windows, WKWebView on macOS) as the window. The UI is written in TypeScript; the core that does the real work is written in Rust. The only path between them is Tauri's IPC bridge.

```mermaid
flowchart TB
    UI["<b>UI</b><br/>index.html · main.ts · styles.css<br/>share/connect cards, canvas, fps, input capture"]
    IPC["<b>Tauri bridge</b><br/>commands: start_host · stop_host · connect · disconnect · send_input<br/>Channel: raw frame bytes<br/>events: host-status · relay-status · viewer-closed"]
    CORE["<b>Rust core</b> (src-tauri/src)<br/>lib · host · viewer · capture · input · protocol · secure · relay · identity"]
    UI <--> IPC <--> CORE
```

Frames reach the UI as raw bytes via `InvokeResponseBody::Raw`, not as JSON. This avoids a base64 conversion and an extra copy for every frame.

## 3. The journey of a frame

```mermaid
flowchart LR
    A["Capture<br/>xcap, GDI<br/><b>~35 ms</b>"] --> B["Compression<br/>jpeg-encoder q60<br/><b>~23 ms</b>"]
    B --> C["Framing<br/>8 B cursor + 5 B header"]
    C --> D["TLS encryption<br/>rustls"]
    D --> E["Network<br/>LAN or relay"]
    E --> F["Channel<br/>raw bytes"]
    F --> G["createImageBitmap<br/>+ canvas + cursor"]
```

| Step | What it does | Time |
|---|---|---|
| Capture | `capture_jpeg`: `xcap` grabs the primary monitor as RGBA (GDI on Windows) | ~35 ms (measured) |
| Compression | `jpeg-encoder` with SIMD, quality 60. It takes RGBA directly, so no separate RGB conversion | ~23 ms (measured) |
| Framing | `encode_frame` adds the cursor header; `write_message` adds the length and tag | negligible |
| Encryption | rustls (ring) | not measured |
| Network | Direct on the LAN; through the relay it is copied between two TCP connections | depends on the path |
| Drawing | The UI decodes with `createImageBitmap`, draws onto the canvas, then draws the cursor on top | not measured |

> **Why 15 fps?** The write loop targets 30 fps: a 33 ms tick, with missed ticks skipped. But capture and compression run back to back in the same `spawn_blocking` call and together take about 58 ms. That caps the rate at about 17 fps, which matches the 15 fps seen in testing. The bottleneck is not the network but GDI capture and JPEG compression.

- **Latency does not build up:** If new frames arrive while the UI is drawing, only the latest one is kept (`pending`) and older ones are dropped.
- **The cursor travels separately:** The captured image contains no cursor. The host puts the cursor position at the start of each frame as two `f32` values in the 0–1 range, or −1 when the cursor is off screen. The UI draws the cursor itself and hides the local one with `cursor: none`.

## 4. Mouse and keyboard

Coordinates are sent as 0–1 ratios, not pixels. That way a click lands in the right place even when the two screens have different resolutions.

```mermaid
sequenceDiagram
    participant UI as Canvas (main.ts)
    participant VR as Viewer (Rust)
    participant HR as Host reader
    participant IT as Input thread (enigo)
    UI->>UI: throttle with requestAnimationFrame, convert to 0–1
    UI->>VR: invoke("send_input", event)
    VR->>VR: input_tx (tokio, unbounded channel)
    VR->>HR: Input message (tag 5, JSON), encrypted
    HR->>IT: std mpsc
    IT->>IT: 0–1 → monitor pixels, apply event
```

```json
{"type":"mouse_move","x":0.412,"y":0.733}
{"type":"mouse_button","button":"left","down":true}
{"type":"scroll","dx":0,"dy":2}
{"type":"key","key":"Enter","down":true}
```

- Keyboard events are sent only while the canvas has focus. The browser's `KeyboardEvent.key` value is sent, and `map_key` turns it into an enigo key. Single characters become `Key::Unicode`; unrecognized keys are skipped.
- enigo runs on a single dedicated thread because on macOS it cannot be moved between threads.

## 5. Security: TLS + SPAKE2 + channel binding

For every sharing session the host generates a new self-signed TLS certificate. No certificate authority verifies it. Instead, the password and the certificate are bound together. All of this logic lives in `secure.rs`.

```mermaid
sequenceDiagram
    participant V as Viewer
    participant H as Host
    V->>H: TCP connection (direct or through the relay)
    Note over V,H: TLS handshake · host uses a per-session certificate
    V->>H: Pake(viewer message)
    H->>V: Pake(host message)
    Note over V,H: Both sides derive the session key (same key only if the passwords match)
    V->>H: Confirm = HMAC(key, "viewer" ‖ certificate fingerprint)
    alt correct password
        H->>V: Confirm = HMAC(key, "host" ‖ fingerprint)
        loop session
            H->>V: Frame
            V->>H: Input
        end
    else wrong password
        H->>V: AuthResult(false), then a 2 s delay
    end
```

| Attack | What happens |
|---|---|
| Eavesdropping | Only TLS-encrypted data is visible. The SPAKE2 messages do not contain the password, and the password cannot be brute-forced offline from a recorded session. |
| Man in the middle (including the relay) | If an attacker presents their own certificate, the fingerprint the viewer sees differs from the host's. The confirmation HMACs do not match and the viewer reports that the host's identity could not be verified. |
| Password guessing | Each wrong attempt costs a 2 s delay, and the host handles one connection at a time. Trying all one million combinations would take about 23 days, and the password changes every session. |
| Replay | Viewer and host confirmations use different labels (`"nexdesk v1 confirm viewer"` / `"nexdesk v1 confirm host"`). The viewer's confirmation cannot be passed off as the host's. |

## 6. Relay server

Routers do not forward incoming connections to computers inside the network, but they do allow connections opened from inside. So both sides connect to the relay themselves. The host opens two kinds of connections: one long-lived **control** connection, and a new **data** connection for each viewer.

```mermaid
sequenceDiagram
    participant HC as Host control
    participant HD as Host data
    participant R as Relay :7071
    participant V as Viewer
    HC->>R: Register{id, secret}
    R->>HC: Registered
    loop every 20 s
        HC->>R: Ping
        R->>HC: Pong
    end
    V->>R: Connect{id}
    R->>HC: Incoming(token)
    HD->>R: Accept{token}
    R->>V: Paired
    Note over HD,V: copy_bidirectional · from here on TLS + SPAKE2 run end to end
```

- **Permanent ID:** On first launch `identity.rs` generates a 9-digit ID and a 16-byte secret, and saves both to `device.json` in the app data folder.
- **IDs cannot be hijacked:** The relay binds an ID to the secret of the first device that registered it. A device with a different secret gets `IdTaken`. The same device can take its ID back after a network change.
- **Abuse limits:** At most 60 connections per minute per IP, and at most 4096 concurrent connections in total. Pairing tokens are random 64-bit values; an unknown token closes the connection immediately.
- **Dropouts and reconnecting:** The host pings every 20 s, which also keeps the router's NAT mapping open. If no answer arrives for 60 s the connection is considered dead and is retried after 10 s.

## 7. Wire formats

All values are big-endian. Relay messages have a fixed size and are read at exactly that size, so after `Paired` the relay does not consume a single extra byte.

**App message** (`protocol.rs`)

```
┌──────────────┬───────────┬──────────────────┐
│ length u32   │ tag u8    │ payload (varies) │
│ 4 B          │ 1 B       │                  │
└──────────────┴───────────┴──────────────────┘
```

Tags: `1` Pake · `2` Confirm (32 B) · `3` AuthResult (1 B) · `4` Frame · `5` Input (JSON).
A message can be at most 1024 B during authentication and at most 32 MB afterwards.

**Frame payload** (`encode_frame`)

```
┌──────────────┬──────────────┬──────────────────┐
│ cursor x f32 │ cursor y f32 │ JPEG             │
│ 4 B          │ 4 B          │                  │
└──────────────┴──────────────┴──────────────────┘
```

**Relay Hello** (29 B, `relay/src/proto.rs`)

```
┌────────┬────────┬──────────────────┬──────────────────┐
│ "NXR1" │ kind   │ id / token u64   │ secret           │
│ 4 B    │ 1 B    │ 8 B              │ 16 B             │
└────────┴────────┴──────────────────┴──────────────────┘
```

Kind: `1` Register · `2` Connect · `3` Accept. The secret is only filled in for Register.

**Relay packet** (9 B)

```
┌────────┬──────────────────┐
│ code   │ value u64        │
│ 1 B    │ 8 B              │
└────────┴──────────────────┘
```

Codes: `1` Ping · `2` Pong · `3` Registered · `4` Incoming(token) · `5` Paired · `6` Error (IdTaken, NotFound, Timeout, RateLimited, BadRequest).

`relay/src/proto.rs` is a single file. The relay compiles it as a normal module and the app includes it with `#[path]`, so both sides always speak the same protocol.

## 8. Concurrency

Network work runs in tokio tasks, CPU-heavy capture runs in the `spawn_blocking` pool, and input has its own thread. If either the reader or the writer of a session fails, `tokio::select!` stops both.

```mermaid
flowchart TB
    subgraph Host["Host · start_host"]
        L["accept_lan<br/>TCP :7070"] --> Q[["queue · mpsc(4)<br/>one viewer at a time"]]
        RL["relay::host_link<br/>control + Ping, Incoming → data connection"] --> Q
        Q --> S["serve → handle_client<br/>TLS, SPAKE2, session"]
        S --> RD["reader: Input → std mpsc → input thread (enigo)"]
        S --> WR["writer: 33 ms tick → spawn_blocking(capture + JPEG) → Frame"]
    end
    subgraph Viewer["Viewer · connect"]
        C["connect_direct / relay::viewer_connect"] --> HS["handshake (10 s limit)"]
        HS --> T["session task (ViewerConn)"]
        T --> VR["reader: Frame → Channel → UI"]
        T --> VW["writer: input_rx ← send_input → Input"]
        T -.-> VC(["viewer-closed event"])
    end
```

## 9. Module map

Line counts include tests.

| File | Lines | Responsibility |
|---|---:|---|
| **UI** | | |
| `src/main.ts` | 271 | Share/connect flow, frame drawing loop, cursor drawing, mouse/keyboard capture, relay setting |
| `src/styles.css` | 115 | Dark theme, cards, remote screen layout |
| `index.html` | 84 | Home screen and remote screen markup |
| **Rust core** (`src-tauri/src`) | | |
| `secure.rs` | 233 | TLS configuration, per-session certificate, SPAKE2, channel-binding confirmations |
| `relay.rs` | 173 | Host: relay registration, pings, reconnecting · Viewer: connecting by ID |
| `host.rs` | 162 | LAN listener, connection queue, authentication, frame and input loops |
| `lib.rs` | 128 | Tauri commands, app state, local IP list |
| `protocol.rs` | 121 | Message format, `InputEvent`, reading/writing, size limits |
| `viewer.rs` | 118 | Connecting directly or through the relay, handshake, frame forwarding |
| `input.rs` | 112 | Input thread, coordinate mapping, key mapping |
| `identity.rs` | 102 | Permanent 9-digit ID and secret |
| `capture.rs` | 67 | Finding the monitor, screen capture, JPEG, cursor position |
| `main.rs` | 6 | Entry point |
| **Relay server** (`relay/src`) | | |
| `main.rs` | 357 | Registration, pairing, byte copying, rate limiting |
| `proto.rs` | 232 | Shared relay protocol (also used by the app) |

## 10. Timeouts and limits

| Where | What | Value |
|---|---|---:|
| Viewer | Direct TCP connection | 5 s |
| Viewer | TLS + SPAKE2, total | 10 s |
| Host | Each authentication stage | 10 s |
| Host | Wrong password penalty | 2 s |
| Protocol | Authentication message, max | 1024 B |
| Protocol | Message, max | 32 MB |
| Host | Frame rate cap / JPEG quality | 30 fps / 60 |
| Relay | Wait for the first message (Hello) | 10 s |
| Relay | Drop a silent host | 60 s |
| Relay | Pairing wait (20 s on the viewer side) | 15 s |
| Host | Ping interval / retry delay | 20 s / 10 s |
| Relay | Connections per IP | 60 / min |
| Relay | Concurrent connections | 4096 |

## 11. Tests

There are 14 distinct tests. The protocol tests run in both the app and the relay, so 17 tests run in total (9 in the app, 8 in the relay).

| Module | What it checks |
|---|---|
| `secure` | Confirmations match with the same password and certificate |
| `secure` | A wrong password is rejected |
| `secure` | A different certificate (man in the middle) is rejected |
| `secure` | The viewer's confirmation cannot be used as the host's |
| `identity` | ID formatting and parsing |
| `identity` | The ID stays the same after the app restarts |
| `proto` | Hello and packets survive encoding and decoding; a wrong magic header is rejected (3 tests) |
| `relay` | Pairing and copying bytes in both directions |
| `relay` | Unknown ID → `NotFound` |
| `relay` | IDs are protected by the secret |
| `relay` | Unknown token → connection closed |
| `relay` | Invalid ID → `BadRequest` |

```sh
cd src-tauri && cargo test --lib   # app
cd relay && cargo test             # relay
```

## 12. Known limitations and next steps

**Limitations**

- Only the primary monitor is shared.
- Every frame is a full-screen JPEG, so unchanged regions are sent again. Traffic is roughly 1–3 MB/s per session (estimate).
- Only one viewer can be connected at a time. A second viewer waits in the queue and gets an error when the authentication timeout expires.
- The host does not see the IP address of a viewer connecting through the relay.
- The relay is not running on a server yet; its address has to be entered by hand.
- The macOS build has not been compiled or tested yet. It will need screen recording and accessibility permissions.
- The installers are not code-signed, so Windows SmartScreen may show a warning.

**Next steps**

1. Deploy the relay to a VPS, set it as the default relay address, and test from two different networks.
2. DXGI / ScreenCaptureKit capture and H.264 video. This removes the CPU bottleneck on frame rate and should cut traffic by roughly 5–10×.
3. Hole punching: connect the two computers directly when possible, and fall back to the relay otherwise.
4. `aws-lc-rs` instead of `ring`, for post-quantum TLS key exchange.
5. Multiple monitors, clipboard sharing and file transfer.
