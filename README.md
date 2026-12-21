<p align="center">
  <img src="src-tauri/icons/128x128.png" width="96" alt="Nexdesk logo" />
</p>

<h1 align="center">Nexdesk</h1>

<p align="center">
  A lightweight, end-to-end encrypted remote desktop app written in Rust + Tauri 2.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-stable-orange?logo=rust" alt="Rust" />
  <img src="https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white" alt="Tauri 2" />
  <img src="https://img.shields.io/badge/TypeScript-Vite-3178C6?logo=typescript&logoColor=white" alt="TypeScript" />
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS-lightgrey" alt="Windows | macOS" />
  <img src="https://img.shields.io/badge/crypto-TLS%20%2B%20SPAKE2-success" alt="TLS + SPAKE2" />
  <img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT License" />
</p>

<p align="center">
  <b><a href="#english">English</a> · <a href="#türkçe">Türkçe</a></b>
</p>

---

## English

A lightweight, open remote desktop app for Windows and macOS, written in Rust + [Tauri 2](https://tauri.app). No accounts, no cloud service in the middle: you run the relay yourself, and it never sees your screen.

> ⚠️ Early development. Works on the local network and, through a self-hosted relay server, across the internet.

### Features

- **Share (Host):** Shares this computer's screen. Each session gets a new 6-digit password.
- **Connect (Viewer):** Connect to another Nexdesk with its device ID (or LAN address) and password, see its screen and control it with mouse and keyboard.
- **Works across networks:** Computers behind routers/NAT connect through a relay server using a permanent 9-digit device ID. On the same network they can also connect directly by IP.
- **End-to-end encrypted:** All traffic is encrypted with TLS. The password never travels over the network; it is verified with SPAKE2, so someone listening cannot guess it. The TLS certificate is bound to the password (channel binding), which blocks man-in-the-middle attacks — including from the relay, which only ever sees ciphertext.

### How it works

```
  Host  ──(outgoing connection)──►  Relay  ◄──(outgoing connection)──  Viewer
        ◄═════════ TLS + SPAKE2, end to end — the relay only copies bytes ═════════►
```

1. While sharing, the host keeps a connection open to the relay under its device ID.
2. The viewer asks the relay for that ID; the relay joins the two connections.
3. Both apps run the TLS + SPAKE2 handshake over the joined stream, exactly as on the LAN.

A detailed technical analysis with diagrams is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

### Tech stack

| Layer | Technology |
|---|---|
| Desktop shell | Tauri 2, TypeScript, Vite |
| Screen capture | `xcap` + SIMD JPEG encoding (`jpeg-encoder`) |
| Remote input | `enigo` (mouse and keyboard) |
| Networking | `tokio` async TCP, custom binary protocol |
| Security | `rustls` + `tokio-rustls`, `rcgen` self-signed certs, `spake2` PAKE, HMAC-SHA256 channel binding |
| Relay server | Standalone Rust binary (`tokio`), no Tauri dependency |

### Project structure

```
src/                 Frontend (TypeScript UI)
src-tauri/src/
  capture.rs         Screen capture and JPEG encoding
  host.rs            Sharing side: streams frames, applies remote input
  viewer.rs          Connecting side: receives frames, sends input
  input.rs           Mouse/keyboard injection
  secure.rs          TLS + SPAKE2 handshake and channel binding
  protocol.rs        Wire format for frames and input events
  identity.rs        Permanent 9-digit device ID and secret
  relay.rs           Client side of the relay connection
relay/               Standalone relay server
docs/                Technical analysis (EN / TR)
```

### Development

Requirements: [Rust](https://rustup.rs) (stable), Node.js 20+ and the
[Tauri prerequisites](https://tauri.app/start/prerequisites/).

```sh
npm install
npm run tauri dev     # run in development mode
npm run tauri build   # build installers (.msi / .exe / .dmg)
```

For direct LAN connections the host's firewall must allow **7070/TCP**.

### Relay server

The relay is a small standalone program in [`relay/`](relay/) with no Tauri dependency, so it builds anywhere Rust does (e.g. a Linux VPS).

```sh
cd relay
cargo run --release                    # listens on 0.0.0.0:7071
cargo run --release -- 127.0.0.1:7071  # custom listen address
```

The server's firewall must allow **7071/TCP**. In the app, enter the relay's address under **Gelişmiş** (Advanced) on both computers, e.g. `relay.example.com` or `203.0.113.10` (the port defaults to 7071).

The relay limits connections per IP and protects each device ID with a per-device secret, so another device cannot take over an ID.

### Roadmap

- [x] End-to-end encryption with TLS + SPAKE2
- [x] Connections across the internet (relay server)
- [ ] Hosted public relay and default relay address
- [ ] `aws-lc-rs` instead of `ring` for post-quantum TLS
- [ ] Native capture APIs (DXGI / ScreenCaptureKit) and H.264 video
- [ ] Direct peer-to-peer connections (hole punching) with relay fallback
- [ ] Multiple monitors, clipboard sharing, file transfer

---

## Türkçe

Windows ve macOS için açık, hafif bir uzak masaüstü uygulaması. Rust + [Tauri 2](https://tauri.app) ile yazılmıştır. Hesap yok, arada bir bulut servisi yok: relay sunucusunu kendiniz çalıştırırsınız ve relay ekranınızı hiçbir zaman göremez.

> ⚠️ Erken geliştirme aşamasında. Yerel ağda ve kendi kurduğunuz bir relay sunucusu üzerinden internette çalışır.

### Özellikler

- **Paylaş (Host):** Bu bilgisayarın ekranını paylaşır. Her oturumda yeni 6 haneli bir parola üretir.
- **Bağlan (Viewer):** Başka bir Nexdesk'e cihaz kimliği (veya yerel ağ adresi) ve parolayla bağlanır, ekranı görür, fare ve klavyeyle kontrol eder.
- **Farklı ağlar arasında çalışır:** Modem/NAT arkasındaki bilgisayarlar, kalıcı 9 haneli cihaz kimliğiyle bir relay sunucusu üzerinden bağlanır. Aynı ağdaysalar IP ile doğrudan da bağlanabilirler.
- **Uçtan uca şifreli:** Tüm trafik TLS ile şifrelenir. Parola ağa gönderilmez; SPAKE2 ile doğrulanır, bu yüzden trafiği dinleyen biri parolayı tahmin edemez. TLS sertifikası parolaya bağlanarak (kanal bağlama) araya girme saldırıları engellenir — buna relay de dahildir, relay yalnızca şifreli veri görür.

### Nasıl çalışır

```
  Host  ──(dışarı giden bağlantı)──►  Relay  ◄──(dışarı giden bağlantı)──  Viewer
        ◄═════ TLS + SPAKE2, uçtan uca — relay yalnızca baytları aktarır ═════►
```

1. Paylaşım açıkken host, cihaz kimliğiyle relay'e açık bir bağlantı tutar.
2. Viewer relay'den bu kimliği ister; relay iki bağlantıyı birleştirir.
3. İki uygulama, birleşen bağlantı üzerinden TLS + SPAKE2 el sıkışmasını yerel ağdakiyle aynı şekilde yapar.

Diyagramlarla ayrıntılı teknik analiz: [docs/ARCHITECTURE.tr.md](docs/ARCHITECTURE.tr.md).

### Teknolojiler

| Katman | Teknoloji |
|---|---|
| Masaüstü kabuğu | Tauri 2, TypeScript, Vite |
| Ekran yakalama | `xcap` + SIMD JPEG kodlama (`jpeg-encoder`) |
| Uzaktan kontrol | `enigo` (fare ve klavye) |
| Ağ | `tokio` ile asenkron TCP, özel ikili protokol |
| Güvenlik | `rustls` + `tokio-rustls`, `rcgen` ile kendinden imzalı sertifika, `spake2` PAKE, HMAC-SHA256 kanal bağlama |
| Relay sunucusu | Tauri'ye bağımlı olmayan bağımsız Rust programı (`tokio`) |

### Proje yapısı

```
src/                 Arayüz (TypeScript)
src-tauri/src/
  capture.rs         Ekran yakalama ve JPEG kodlama
  host.rs            Paylaşan taraf: kareleri gönderir, uzaktan girdiyi uygular
  viewer.rs          Bağlanan taraf: kareleri alır, girdiyi gönderir
  input.rs           Fare/klavye girdisi
  secure.rs          TLS + SPAKE2 el sıkışması ve kanal bağlama
  protocol.rs        Kare ve girdi olaylarının veri formatı
  identity.rs        Kalıcı 9 haneli cihaz kimliği ve gizli anahtar
  relay.rs           Relay bağlantısının istemci tarafı
relay/               Bağımsız relay sunucusu
docs/                Teknik analiz (EN / TR)
```

### Geliştirme

Gereksinimler: [Rust](https://rustup.rs) (stable), Node.js 20+ ve
[Tauri ön koşulları](https://tauri.app/start/prerequisites/).

```sh
npm install
npm run tauri dev     # geliştirme modunda çalıştır
npm run tauri build   # kurulum paketi üret (.msi / .exe / .dmg)
```

Yerel ağda doğrudan bağlantı için host bilgisayarın güvenlik duvarı **7070/TCP** portuna izin vermelidir.

### Relay sunucusu

Relay, [`relay/`](relay/) klasöründe Tauri'ye bağımlı olmayan küçük, bağımsız bir programdır; Rust'ın derlendiği her yerde (ör. bir Linux VPS) çalışır.

```sh
cd relay
cargo run --release                    # 0.0.0.0:7071 adresini dinler
cargo run --release -- 127.0.0.1:7071  # farklı bir dinleme adresi
```

Sunucunun güvenlik duvarı **7071/TCP** portuna izin vermelidir. Uygulamada, iki bilgisayarda da **Gelişmiş** bölümüne relay adresini girin, ör. `relay.ornek.com` veya `203.0.113.10` (port varsayılan olarak 7071).

Relay, IP başına bağlantı sayısını sınırlar ve her cihaz kimliğini cihaza özel bir gizli anahtarla korur; başka bir cihaz o kimliği ele geçiremez.

### Yol haritası

- [x] TLS + SPAKE2 ile uçtan uca şifreleme
- [x] İnternet üzerinden bağlantı (relay sunucusu)
- [ ] Barındırılan genel relay ve varsayılan relay adresi
- [ ] Kuantum sonrası TLS için `ring` yerine `aws-lc-rs`
- [ ] Yerel yakalama API'leri (DXGI / ScreenCaptureKit) ve H.264 video
- [ ] Relay yedekli doğrudan eşler arası bağlantı (hole punching)
- [ ] Çoklu monitör, pano paylaşımı, dosya transferi

---

## License / Lisans

[MIT](LICENSE)
