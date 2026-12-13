# Nexdesk

Windows ve macOS için açık, hafif bir uzak masaüstü uygulaması.
Rust + [Tauri 2](https://tauri.app) ile yazılmıştır.

> ⚠️ Erken geliştirme aşamasında. Şu an yalnızca yerel ağda (LAN) çalışır ve
> bağlantı henüz şifrelenmez (parola korumalıdır ama görüntü/tuşlar şifresiz gider).

## Özellikler

- **Paylaş (Host):** Bu bilgisayarın ekranını paylaşır; her oturumda yeni 6 haneli parola üretir.
- **Bağlan (Viewer):** Adres + parola ile başka bir Nexdesk'e bağlanır, ekranı görür,
  fare ve klavyeyle kontrol eder.
- Parola ağa gönderilmez; HMAC-SHA256 challenge-response ile doğrulanır.

## Geliştirme

Gereksinimler: [Rust](https://rustup.rs) (stable), Node.js 20+ ve
[Tauri ön koşulları](https://tauri.app/start/prerequisites/).

```sh
npm install
npm run tauri dev     # geliştirme modunda çalıştır
npm run tauri build   # kurulum paketi üret (.msi / .exe / .dmg)
```

Host bilgisayarda güvenlik duvarının **7070/TCP** portuna izin vermesi gerekir.

## Yol haritası

- [ ] TLS ile uçtan uca şifreleme
- [ ] Yerel yakalama API'leri (DXGI / ScreenCaptureKit) ve H.264 video
- [ ] İnternet üzerinden bağlantı (relay sunucusu)
- [ ] Çoklu monitör, pano paylaşımı, dosya transferi
