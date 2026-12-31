# MYL AI DESK

**MYL AI DESK**, Rust ve Tauri 2 ile geliştirilen, AnyDesk tarzı, modern, sade ve tamamen **ücretsiz / sunucu kurulumsuz / kredi kartı gerektirmeyen** bir uzaktan masaüstü kontrol uygulamasıdır.

Arayüz tasarım dili, [ahmtozdmr/rustremote](https://github.com/ahmtozdmr/rustremote) projesinden (MIT OR Apache-2.0) ilham almıştır: koyu lacivert/slate tema, klasörlü cihaz ağacı, renkli sekmeler (`Classic`, `Neon`, `Cabin`), `Ctrl+K` hızlı bağlantı çubuğu, şifreli yerel kasa (`Argon2id + AES-256-GCM`) ve canlı durum çubuğu.

## Öne Çıkan Özellikler (Faz 1 — Windows)

- **16 Haneli Benzersiz Kimlik:** Her cihaz ilk açılışta rastgele 16 haneli bir bağlantı numarası üretir (`4829 1037 5920 8412`).
- **Kolay Takma Ad (`kullanici@myldesk`):** İster `murat@myldesk` (ya da sadece `murat`), ister 16 haneli numara ile bağlanabilirsiniz.
- **Sıfır Maliyetli Küresel P2P + DHT Ağı:**
  - **Taşıma:** `iroh` (QUIC, otomatik NAT delik açma, ücretsiz global relay yedeği, zorunlu TLS 1.3 / Ed25519 uçtan uca şifreleme).
  - **Küresel İsim Rehberi:** `pkarr` (Mainline DHT BEP 44 + herkese açık Pkarr relay ağı) — tüm kayıtlar cihazın `Ed25519` özel anahtarıyla imzalanır.
  - **Anında Yerel Ağ (LAN) Keşfi:** Aynı ağdaki cihazları milisaniyeler içinde otomatik bulur (`UDP 47821`).
- **Sıfır-Güven (Zero-Trust) Güvenlik:**
  - Gelen bağlantıda **İnteraktif Onay Penceresi** (çağıranın kimliği, 6 haneli güvenlik parmak izi, fare/klavye ve pano izinleri).
  - İsteğe bağlı **Gözetimsiz Erişim Şifresi** (yerel `Argon2id` doğrulama + deneme sınırı).
  - **TOFU Kimlik Sabitleme:** Karşı cihazın anahtarı ilk bağlantıda kasaya kaydedilir; anahtar değişirse bağlantı durdurulur ve uyarı gösterilir.
  - **Şifreli Yerel Kasa:** Cihaz listesi, klasörler ve güvenilen anahtarlar `Argon2id + AES-256-GCM` ile korunur.
- **Çoklu Platform Mimarisi:** Ekran yakalama (`ScreenCapturer`) ve girdi enjeksiyonu (`InputInjector`) trait'ler arkasındadır. Windows (`BitBlt` + `SendInput` scancode) tamamlanmıştır; macOS ve Linux modülleri Faz 2 için hazırdır.

## Geliştirme ve Derleme

```powershell
# Arayüzü derle
cd ui
npm install
npm run build
cd ..

# Tüm Rust testlerini çalıştır (QUIC loopback dahil)
cargo test --workspace --exclude myl-ai-desk

# Bağımsız release Windows uygulamasını derle (ui/dist içine gömülür)
cargo build --release --manifest-path src-tauri/Cargo.toml
```

> **Not (Windows Türkçe yol uyumu):** GNU `ld.exe` bağlayıcısının Türkçe karakterli klasör yollarında (`Yapımı`) hata vermemesi için `.cargo/config.toml` derleme çıktısını ASCII bir dizine (`C:/Users/<kullanıcı>/AppData/Local/myl-ai-desk-target`) yönlendirir. `src-tauri/build.rs` de uygulama ikonunu otomatik olarak `OUT_DIR` altına kopyalar.

## Çalıştırma ve Tek Bilgisayarda İki Örnek ile Test

```powershell
# Normal başlatma (release exe yoksa otomatik derler)
.\scripts\run.ps1

# Tek bilgisayarda yan yana iki farklı cihaz testi (--data-dir)
.\scripts\run.ps1 -Profile peer-a
.\scripts\run.ps1 -Profile peer-b
```

Doğrudan `.exe` dosyasını çalıştırmak isterseniz:

```powershell
& "$env:LOCALAPPDATA\myl-ai-desk-target\release\myl-ai-desk.exe"
```

İki pencere de açıldığında birbirlerini LAN keşif listesinde otomatik görür; `murat@myldesk` veya 16 haneli ID ile anında bağlantı testi yapabilirsiniz.

## Takma Ad Sunucusu, 64 Haneli Kurtarma ve Geliştirici Admin Paneli

- **Yerel Veritabanı (SQLite):** `myl-desk-server.exe` yerel testte sıfır kurulumla `data/mylaidesk.db` kullanır.
- **Canlı Ortam (Supabase + `mylaidesk.muratyalcin.com.tr`):** `supabase/migrations/001_init.sql` şemasını ücretsiz Supabase projenizde çalıştırıp `SUPABASE_URL` ve `SUPABASE_SERVICE_ROLE_KEY` ortam değişkenlerini verdiğinizde sunucu otomatik olarak Supabase PostgreSQL'e geçer.
- **Admin Paneli:** `http://127.0.0.1:8787` (varsayılan yerel şifre: `myladmin2026`, canlıda `ADMIN_PASSWORD` ile değiştirin).

```powershell
# Sunucu + Admin Paneli + Masaüstü Uygulamasını birlikte başlat
.\scripts\run.ps1 -WithServer
```
