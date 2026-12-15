# Nexdesk teknik analiz

**[English](ARCHITECTURE.md) · Türkçe**

Paylaşan bilgisayarın ekranı saniyede yaklaşık 15 JPEG kare olarak, uçtan uca şifreli bir tünelle diğer bilgisayara akar. Fare ve klavye olayları ters yönde gider. Bilgisayarlar aynı ağdaysa doğrudan, farklı ağlardaysa relay sunucusu üzerinden bağlanır.

| Kod | Kare başına CPU | Kare hızı | Ağa giden parola |
|---|---|---|---|
| 2.281 satır (Rust + TS, testler dahil) | ≈58 ms (yakalama + sıkıştırma) | ~15 fps (gerçek test) | 0 bayt |

## İçindekiler

1. [Mimari](#1-mimari)
2. [Uygulama katmanları](#2-uygulama-katmanları)
3. [Bir karenin yolculuğu](#3-bir-karenin-yolculuğu)
4. [Fare ve klavye](#4-fare-ve-klavye)
5. [Güvenlik: TLS + SPAKE2 + kanal bağlama](#5-güvenlik-tls--spake2--kanal-bağlama)
6. [Relay sunucusu](#6-relay-sunucusu)
7. [Mesaj biçimleri](#7-mesaj-biçimleri)
8. [Eşzamanlılık](#8-eşzamanlılık)
9. [Modül haritası](#9-modül-haritası)
10. [Zaman aşımları ve sınırlar](#10-zaman-aşımları-ve-sınırlar)
11. [Testler](#11-testler)
12. [Bilinen sınırlar ve sıradaki adımlar](#12-bilinen-sınırlar-ve-sıradaki-adımlar)

---

## 1. Mimari

```mermaid
flowchart LR
    subgraph H["Ev PC · Host"]
        H1["xcap · ekran yakalama"]
        H2["jpeg-encoder · SIMD"]
        H3["enigo · fare/klavye"]
        H4["rustls + spake2"]
    end
    subgraph V["Diğer PC · Viewer"]
        V1["canvas · kare çizimi"]
        V2["imleci kendisi çizer"]
        V3["olayları yakalar"]
        V4["rustls + spake2"]
    end
    R(["Relay sunucusu<br/>TCP :7071<br/>yalnızca bayt taşır"])

    H -- "dışarı giden bağlantı" --> R
    V -- "dışarı giden bağlantı" --> R
    H == "Frame: [imleç x,y][JPEG] ~15 fps<br/>(TLS ile şifreli)" ==> V
    V == "Input: JSON fare/klavye<br/>(TLS ile şifreli)" ==> H
    H -. "aynı ağdaysa: doğrudan TCP :7070" .- V
```

- **Host** ekranı paylaşır. Her oturumda yeni 6 haneli bir parola üretir. Kalıcı 9 haneli bir cihaz kimliği vardır.
- **Viewer** kimlik ya da IP ile ve parolayla bağlanır.
- **Relay** iki tarafı buluşturur ve aradaki baytları taşır. Trafik uçtan uca şifreli olduğu için içeriği göremez.

## 2. Uygulama katmanları

Tauri 2, işletim sisteminin kendi web görünümünü (Windows'ta WebView2, macOS'ta WKWebView) pencere olarak kullanır. Arayüz TypeScript ile, asıl işi yapan çekirdek Rust ile yazılmıştır. İkisi arasındaki tek yol Tauri'nin IPC köprüsüdür.

```mermaid
flowchart TB
    UI["<b>Arayüz</b><br/>index.html · main.ts · styles.css<br/>paylaş/bağlan kartları, canvas, fps, olay yakalama"]
    IPC["<b>Tauri köprüsü</b><br/>komutlar: start_host · stop_host · connect · disconnect · send_input<br/>Channel: ham kare baytları<br/>olaylar: host-status · relay-status · viewer-closed"]
    CORE["<b>Rust çekirdeği</b> (src-tauri/src)<br/>lib · host · viewer · capture · input · protocol · secure · relay · identity"]
    UI <--> IPC <--> CORE
```

Kareler arayüze JSON olarak değil, `InvokeResponseBody::Raw` ile ham bayt olarak gider. Böylece her karede base64 dönüşümü ve kopyası yapılmaz.

## 3. Bir karenin yolculuğu

```mermaid
flowchart LR
    A["Yakalama<br/>xcap, GDI<br/><b>~35 ms</b>"] --> B["Sıkıştırma<br/>jpeg-encoder q60<br/><b>~23 ms</b>"]
    B --> C["Çerçeveleme<br/>8 B imleç + 5 B başlık"]
    C --> D["TLS şifreleme<br/>rustls"]
    D --> E["Ağ<br/>LAN veya relay"]
    E --> F["Channel<br/>ham bayt"]
    F --> G["createImageBitmap<br/>+ canvas + imleç"]
```

| Adım | Ne yapar | Süre |
|---|---|---|
| Yakalama | `capture_jpeg`: `xcap` birincil monitörü RGBA olarak alır (Windows'ta GDI) | ~35 ms (ölçüldü) |
| Sıkıştırma | `jpeg-encoder` SIMD ile, kalite 60. RGBA'yı doğrudan alır, ayrı RGB dönüşümü yapılmaz | ~23 ms (ölçüldü) |
| Çerçeveleme | `encode_frame` imleç başlığını ekler, `write_message` uzunluk ve etiketi ekler | ihmal edilir |
| Şifreleme | rustls (ring) | ölçülmedi |
| Ağ | LAN'da doğrudan, relay'de iki TCP bağlantısı arasında kopyalanır | bağlantıya bağlı |
| Çizim | UI `createImageBitmap` ile çözer, canvas'a çizer, üstüne imleci çizer | ölçülmedi |

> **Neden 15 fps?** Yazma döngüsü 30 fps'e ayarlıdır: 33 ms'lik tik, kaçırılan tikler atlanır. Ama yakalama ve sıkıştırma aynı `spawn_blocking` içinde art arda çalışır ve birlikte yaklaşık 58 ms sürer. Bu da üst sınırı yaklaşık 17 fps yapar. Testte görülen 15 fps bununla tutarlı. Darboğaz ağ değil; GDI yakalama ve JPEG sıkıştırma.

- **Gecikme birikmez:** UI çizim yaparken yeni kareler gelirse yalnızca en sonuncusu saklanır (`pending`), eskiler atılır.
- **İmleç ayrı taşınır:** Ekran görüntüsünde imleç yoktur. Host imlecin yerini 0–1 aralığında iki `f32` olarak karenin başına koyar; imleç ekran dışındaysa −1 yazar. UI imleci kendisi çizer ve yerel imleci `cursor: none` ile gizler.

## 4. Fare ve klavye

Koordinatlar piksel olarak değil, 0–1 arası oran olarak gider. Böylece iki ekranın çözünürlüğü farklı olsa da tıklama doğru yere düşer.

```mermaid
sequenceDiagram
    participant UI as Canvas (main.ts)
    participant VR as Viewer (Rust)
    participant HR as Host okuyucusu
    participant IT as Girdi iş parçacığı (enigo)
    UI->>UI: requestAnimationFrame ile kısma, 0–1 oranına çevirme
    UI->>VR: invoke("send_input", olay)
    VR->>VR: input_tx (tokio, sınırsız kanal)
    VR->>HR: Input mesajı (etiket 5, JSON), şifreli
    HR->>IT: std mpsc
    IT->>IT: 0–1 → monitör pikseli, olayı uygula
```

```json
{"type":"mouse_move","x":0.412,"y":0.733}
{"type":"mouse_button","button":"left","down":true}
{"type":"scroll","dx":0,"dy":2}
{"type":"key","key":"Enter","down":true}
```

- Klavye olayları yalnızca canvas odaktayken gönderilir. Tarayıcının `KeyboardEvent.key` değeri gider ve `map_key` bunu enigo tuşuna çevirir. Tek karakterler `Key::Unicode` olur, tanınmayan tuşlar atlanır.
- enigo tek ve ayrı bir iş parçacığında çalışır, çünkü macOS'ta iş parçacıkları arasında taşınamaz.

## 5. Güvenlik: TLS + SPAKE2 + kanal bağlama

Her paylaşımda Host kendine özel, kendinden imzalı yeni bir TLS sertifikası üretir. Sertifikayı bir otorite doğrulamaz; bunun yerine parola ile sertifika birbirine bağlanır. Bu mantığın tamamı `secure.rs` içindedir.

```mermaid
sequenceDiagram
    participant V as Viewer
    participant H as Host
    V->>H: TCP bağlantısı (doğrudan veya relay)
    Note over V,H: TLS el sıkışması · Host oturuma özel sertifika üretir
    V->>H: Pake(viewer mesajı)
    H->>V: Pake(host mesajı)
    Note over V,H: İki taraf da oturum anahtarını hesaplar (parolalar eşitse anahtar aynı olur)
    V->>H: Confirm = HMAC(anahtar, "viewer" ‖ sertifika parmak izi)
    alt parola doğru
        H->>V: Confirm = HMAC(anahtar, "host" ‖ parmak izi)
        loop oturum
            H->>V: Frame
            V->>H: Input
        end
    else parola yanlış
        H->>V: AuthResult(false), ardından 2 sn bekleme
    end
```

| Saldırı | Ne olur |
|---|---|
| Ağı dinlemek | Sadece TLS ile şifrelenmiş veri görülür. SPAKE2 mesajları parolayı içermez; kaydedilmiş bir oturumdan parola çevrimdışı denenerek bulunamaz. |
| Araya girmek (relay dahil) | Saldırgan kendi sertifikasını gösterirse Viewer'ın gördüğü parmak izi Host'unkinden farklı olur. Onay HMAC'leri tutmaz ve Viewer "Host kimliği doğrulanamadı" der. |
| Parola tahmini | Her yanlış denemede 2 sn beklenir ve Host aynı anda tek bağlantıya bakar. Bir milyon olasılığın hepsini denemek yaklaşık 23 gün sürer. Parola da her oturumda değişir. |
| Tekrar oynatma | Viewer ve Host onayları farklı etiketlerle hesaplanır (`"nexdesk v1 confirm viewer"` / `"nexdesk v1 confirm host"`). Viewer'ın onayı Host onayı yerine kullanılamaz. |

## 6. Relay sunucusu

Modemler dışarıdan gelen bağlantıyı içerideki bilgisayara iletmez, ama içeriden dışarıya açılan bağlantılara izin verir. Bu yüzden iki taraf da relay'e kendisi bağlanır. Host iki tür bağlantı açar: sürekli açık duran bir **kontrol** bağlantısı ve her izleyici için yeni bir **veri** bağlantısı.

```mermaid
sequenceDiagram
    participant HC as Host kontrol
    participant HD as Host veri
    participant R as Relay :7071
    participant V as Viewer
    HC->>R: Register{id, gizli anahtar}
    R->>HC: Registered
    loop her 20 sn
        HC->>R: Ping
        R->>HC: Pong
    end
    V->>R: Connect{id}
    R->>HC: Incoming(jeton)
    HD->>R: Accept{jeton}
    R->>V: Paired
    Note over HD,V: copy_bidirectional · bundan sonra TLS + SPAKE2 uçtan uca
```

- **Kalıcı kimlik:** `identity.rs` ilk açılışta 9 haneli bir kimlik ve 16 baytlık bir gizli anahtar üretir. İkisini uygulama veri klasöründe `device.json` dosyasına yazar.
- **Kimlik çalınamaz:** Relay bir kimliği, o kimlikle ilk kaydolan cihazın gizli anahtarına bağlar. Başka bir anahtarla gelen `IdTaken` hatası alır. Aynı cihaz ağ değiştirdiğinde kimliğini geri alabilir.
- **Kötüye kullanım sınırları:** IP başına dakikada en çok 60 bağlantı, toplamda en çok 4096 eşzamanlı bağlantı. Eşleştirme jetonu rastgele 64 bittir; bilinmeyen bir jeton gelirse bağlantı hemen kapatılır.
- **Kopma ve yeniden bağlanma:** Host 20 saniyede bir Ping atar; bu, modemin NAT kaydını da açık tutar. 60 saniye yanıt gelmezse bağlantı ölü sayılır ve 10 saniye sonra yeniden denenir.

## 7. Mesaj biçimleri

Hepsi big-endian. Relay mesajları sabit boyutludur ve tam boyutunda okunur. Bu sayede `Paired`'dan sonra relay fazladan tek bir bayt bile tüketmez.

**Uygulama mesajı** (`protocol.rs`)

```
┌──────────────┬───────────┬──────────────────┐
│ uzunluk u32  │ etiket u8 │ yük (değişken)   │
│ 4 B          │ 1 B       │                  │
└──────────────┴───────────┴──────────────────┘
```

Etiketler: `1` Pake · `2` Confirm (32 B) · `3` AuthResult (1 B) · `4` Frame · `5` Input (JSON).
Bir mesaj doğrulama sırasında en çok 1024 B, sonrasında en çok 32 MB olabilir.

**Frame yükü** (`encode_frame`)

```
┌──────────────┬──────────────┬──────────────────┐
│ imleç x f32  │ imleç y f32  │ JPEG             │
│ 4 B          │ 4 B          │                  │
└──────────────┴──────────────┴──────────────────┘
```

**Relay Hello** (29 B, `relay/src/proto.rs`)

```
┌────────┬────────┬──────────────────┬──────────────────┐
│ "NXR1" │ tür    │ id / jeton u64   │ gizli anahtar    │
│ 4 B    │ 1 B    │ 8 B              │ 16 B             │
└────────┴────────┴──────────────────┴──────────────────┘
```

Tür: `1` Register · `2` Connect · `3` Accept. Gizli anahtar yalnızca Register'da doludur.

**Relay paketi** (9 B)

```
┌────────┬──────────────────┐
│ kod    │ değer u64        │
│ 1 B    │ 8 B              │
└────────┴──────────────────┘
```

Kodlar: `1` Ping · `2` Pong · `3` Registered · `4` Incoming(jeton) · `5` Paired · `6` Error (IdTaken, NotFound, Timeout, RateLimited, BadRequest).

`relay/src/proto.rs` tek bir dosyadır. Relay onu normal bir modül olarak derler, uygulama ise `#[path]` ile dahil eder. Böylece iki taraf her zaman aynı protokolü kullanır.

## 8. Eşzamanlılık

Ağ işleri tokio görevlerinde, işlemciyi yoran yakalama işi `spawn_blocking` havuzunda, girdi ise kendi iş parçacığında çalışır. Bir oturumda okuyucu ya da yazıcıdan biri hata verirse `tokio::select!` ikisini birden durdurur.

```mermaid
flowchart TB
    subgraph Host["Host · start_host"]
        L["accept_lan<br/>TCP :7070"] --> Q[["kuyruk · mpsc(4)<br/>aynı anda tek izleyici"]]
        RL["relay::host_link<br/>kontrol + Ping, Incoming → veri bağlantısı"] --> Q
        Q --> S["serve → handle_client<br/>TLS, SPAKE2, oturum"]
        S --> RD["reader: Input → std mpsc → girdi iş parçacığı (enigo)"]
        S --> WR["writer: 33 ms tik → spawn_blocking(yakala + JPEG) → Frame"]
    end
    subgraph Viewer["Viewer · connect"]
        C["connect_direct / relay::viewer_connect"] --> HS["handshake (10 sn sınırı)"]
        HS --> T["oturum görevi (ViewerConn)"]
        T --> VR["reader: Frame → Channel → UI"]
        T --> VW["writer: input_rx ← send_input → Input"]
        T -.-> VC(["viewer-closed olayı"])
    end
```

## 9. Modül haritası

Satır sayılarına testler dahildir.

| Dosya | Satır | Görev |
|---|---:|---|
| **Arayüz** | | |
| `src/main.ts` | 271 | Paylaş/bağlan akışı, kare çizim döngüsü, imleç çizimi, fare/klavye yakalama, relay ayarı |
| `src/styles.css` | 115 | Koyu tema, kartlar, uzak ekran düzeni |
| `index.html` | 84 | Ana ekran ve uzak ekran iskeleti |
| **Rust çekirdeği** (`src-tauri/src`) | | |
| `secure.rs` | 233 | TLS yapılandırması, oturum sertifikası, SPAKE2, kanal bağlama onayları |
| `relay.rs` | 173 | Host: relay kaydı, ping, yeniden bağlanma · Viewer: kimlikle bağlanma |
| `host.rs` | 162 | LAN dinleyicisi, bağlantı kuyruğu, doğrulama, kare ve girdi döngüleri |
| `lib.rs` | 128 | Tauri komutları, uygulama durumu, yerel IP listesi |
| `protocol.rs` | 121 | Mesaj biçimi, `InputEvent`, okuma/yazma, boyut sınırları |
| `viewer.rs` | 118 | Doğrudan veya relay üzerinden bağlanma, el sıkışma, kare iletimi |
| `input.rs` | 112 | Girdi iş parçacığı, koordinat dönüşümü, tuş eşleme |
| `identity.rs` | 102 | Kalıcı 9 haneli kimlik ve gizli anahtar |
| `capture.rs` | 67 | Monitör bulma, ekran yakalama, JPEG, imleç konumu |
| `main.rs` | 6 | Giriş noktası |
| **Relay sunucusu** (`relay/src`) | | |
| `main.rs` | 357 | Kayıt, eşleştirme, bayt kopyalama, hız sınırı |
| `proto.rs` | 232 | Ortak relay protokolü (uygulama da kullanır) |

## 10. Zaman aşımları ve sınırlar

| Nerede | Ne | Değer |
|---|---|---:|
| Viewer | Doğrudan TCP bağlantısı | 5 sn |
| Viewer | TLS + SPAKE2, toplam | 10 sn |
| Host | Her doğrulama aşaması | 10 sn |
| Host | Yanlış parola cezası | 2 sn |
| Protokol | Doğrulama mesajı, en çok | 1024 B |
| Protokol | Mesaj, en çok | 32 MB |
| Host | Kare hızı tavanı / JPEG kalitesi | 30 fps / 60 |
| Relay | İlk mesajı (Hello) bekleme | 10 sn |
| Relay | Sessiz kalan host'u düşürme | 60 sn |
| Relay | Eşleştirme bekleme (Viewer tarafında 20 sn) | 15 sn |
| Host | Ping aralığı / yeniden deneme | 20 sn / 10 sn |
| Relay | IP başına bağlantı | 60 / dk |
| Relay | Eşzamanlı bağlantı | 4096 |

## 11. Testler

14 ayrı test var. Protokol testleri hem uygulamada hem relay'de çalıştığı için toplamda 17 test çalıştırılıyor (uygulamada 9, relay'de 8).

| Modül | Neyi doğrular |
|---|---|
| `secure` | Aynı parola ve sertifikayla onaylar tutar |
| `secure` | Yanlış parola reddedilir |
| `secure` | Farklı sertifika (araya giren biri) reddedilir |
| `secure` | Viewer onayı, Host onayı yerine kullanılamaz |
| `identity` | Kimlik biçimlendirme ve ayrıştırma |
| `identity` | Kimlik, uygulama yeniden başlatılınca aynı kalır |
| `proto` | Hello ve paketler kodlanıp çözülünce aynı kalır, yanlış başlık (magic) reddedilir (3 test) |
| `relay` | Eşleştirme ve iki yönlü bayt kopyalama |
| `relay` | Bilinmeyen kimlik → `NotFound` |
| `relay` | Kimlik gizli anahtarla korunur |
| `relay` | Bilinmeyen jeton → bağlantı kapatılır |
| `relay` | Geçersiz kimlik → `BadRequest` |

```sh
cd src-tauri && cargo test --lib   # uygulama
cd relay && cargo test             # relay
```

## 12. Bilinen sınırlar ve sıradaki adımlar

**Sınırlar**

- Yalnızca birincil monitör paylaşılıyor.
- Her kare tam ekran bir JPEG; değişmeyen bölgeler de tekrar gönderiliyor. Trafik tahminen oturum başına 1–3 MB/s.
- Aynı anda yalnızca bir izleyici bağlanabiliyor. İkinci izleyici kuyrukta bekliyor ve doğrulama süresi dolunca hata alıyor.
- Relay üzerinden bağlanan izleyicinin IP adresi host'a ulaşmıyor.
- Relay henüz bir sunucuda çalışmıyor; adresi elle girmek gerekiyor.
- macOS sürümü henüz derlenip denenmedi. macOS'ta ekran kaydı ve erişilebilirlik izinleri gerekecek.
- Kurulum dosyaları kod imzalı değil, bu yüzden Windows SmartScreen uyarı verebilir.

**Sıradaki adımlar**

1. Relay'i bir VPS'e kurmak, varsayılan relay adresini ayarlamak ve iki farklı ağdan gerçek test yapmak.
2. DXGI / ScreenCaptureKit ile yakalama ve H.264 video. Kare hızını işlemci darboğazından kurtarır, trafiği tahminen 5–10 kat azaltır.
3. Hole punching: mümkünse iki bilgisayar relay olmadan doğrudan bağlanır, olmazsa relay kullanılır.
4. `ring` yerine `aws-lc-rs`: kuantum sonrası TLS anahtar değişimi için.
5. Çoklu monitör, pano paylaşımı ve dosya transferi.
