# Yol haritası

Her kilometre taşı kabul ölçütü geçmeden sonraki başlamaz. Tablo satırları ayrı ajanlara verilebilir; dosyalar çakışmaz. `Cargo.toml`, `Cargo.lock`, `lib.rs` ve `crates/core` tipleri yalnızca entegratörde değişir.

**Durum (2026-12-26):** M0, M1, M2 tamam; kabul maddeleri `tests/e2e/all.sh` ile sınanır. Sıradaki M3.

## M0 — Wayland fizibilitesi (geçiş kapısı)

En riskli parça önce, Neovim olmadan.

| Paket | Dosyalar |
|---|---|
| Compositor: soket, xdg-shell, shm, seat | `crates/wayland/src/` |
| wgpu: aygıt, BGRA yükleme, kırpılmış dörtgen | `crates/gpu/src/{device,upload,quad}.rs` |
| winit penceresi, tuş çevirisi, köprü | `apps/nvgui/src/{host,probe}.rs` |

**Kabul:** `foot` pencerenin bir dikdörtgeninde etkileşimli çalışır. Resize, gizle/göster, Türkçe klavye ve AltGr doğru. İstemci çökünce pencere yaşar. Ardından zathura ve mpv (`--vo=wlshm`) açılır. Boştayken CPU bir çekirdeğin %1'inin altında.

## M1 — Neovim istemcisi

| Paket | Dosyalar |
|---|---|
| RPC taşıma ve istek/yanıt | `crates/nvim/src/{transport,rpc}.rs` |
| Redraw ayrıştırma, kayıtlı akış testleri | `crates/nvim/src/redraw.rs` |
| Grid modeli, sahne kurma, hit test | `crates/core/src/{grid,build,hit}.rs` |
| Metin: atlas, hücreler, imleç | `crates/gpu/src/{text,atlas,cells}.rs` |
| Snapshot ve win/buf eşlemesi | `crates/session/src/`, `lua/nvgui/sync.lua` |

**Kabul:** `--embed` ve `--server` çalışır. Split, sekme, float, Telescope, Türkçe, CJK, emoji ve birleşik karakterler doğru.

## M2 — Canvas

| Paket | Dosyalar |
|---|---|
| Soket, FD aktarımı, mühür, lease | `crates/ipc/src/` |
| Surface tablosu, viewport | `crates/core/src/{table,viewport}.rs` |
| Lua API ve proxy buffer | `lua/nvgui/{canvas,lifecycle}.lua` |
| RGBA üçgen üreticisi (canvas testi) | `examples/canvas-triangle/` |
| Typst önizleme: üretici ve Lua eklentisi | `apps/nvgui-typst/`, `lua/nvgui/typst.lua` |

**Kabul:** RGBA üçgen split'te doğru renk ve köşe konumlarıyla görünür (piksel testi). Typst önizlemesi kaydedilmemiş değişikliği gösterir, uzun belgede yalnızca görünen sayfaları çizer, yakınlaşınca netleşir, tıklayınca kaynak satıra gider. Aynı canvas iki split'te bağımsız pan/zoom yapar. Hatalı stride, mühürsüz FD, eski generation ve çöken üretici oturumu düşürmez. Hızlı üretici belleği büyütmez.

## M3 — Uygulamalar split içinde

| Paket | Dosyalar |
|---|---|
| Popup, alt yüzey, çoklu toplevel | `crates/wayland/src/{popup,clients}.rs` |
| Odak, mod, fare kilidi | `crates/core/src/{focus,router}.rs` |
| Bağlama ve Lua API | `crates/session/src/wayland.rs`, `lua/nvgui/wayland.lua` |

**Kabul:** `:Nvgui open dosya.pdf` split'te açılır. Sekme değişince süreç yaşar. Telescope uygulamanın üstünde kalır. Hızlı mod geçişinde takılı tuş olmaz.

## M4 — Kalıcı oturum ve TTY

| Paket | Dosyalar |
|---|---|
| Offscreen ve readback | `crates/gpu/src/offscreen.rs` |
| Headless döngü, presenter soketi | `apps/nvgui/src/headless.rs`, `crates/session/src/present.rs` |
| Presenter | `apps/nvgui-present/src/` |
| Takeover | `crates/session/src/tty.rs`, `lua/nvgui/ui.lua` |

**Kabul:** Pencere kapanıp açılınca aynı PDF sayfası durur. TTY bağlanıp ayrılınca 100 döngüde grafik görünüm eksiksiz döner.

## M5 — Uzak erişim

| Paket | Dosyalar |
|---|---|
| SSH, waypipe başlatma, hata bildirimi | `apps/nvgui/src/{ssh,connect}.rs` |
| Kopma ve ölçek testleri | `tests/remote/` |

**Kabul:** `nvgui --connect ssh://efeserver/dev` çalışır. SSH tuş basılıyken kesilip bağlanınca tuş takılı kalmaz, süreçler değişmez, ilk kare tamdır.

## Sonrası

DMA-BUF → video ve ses akışı → VFS → `ext_*` arayüz → SDK → DRM/KMS. Sıra M5 ölçümlerine göre değişebilir.

## Riskler

| Risk | En ucuz deney |
|---|---|
| Smithay'de eksik protokol | M0'da foot, zathura, mpv sırayla |
| winit'in XKB keymap vermemesi | M0'da AltGr ve ölü tuş; olmazsa keymap'i ayrı Wayland bağlantısından al |
| Tampon yarışları | M2'de kasıtlı bozuk üretici |
| Metin doğruluğu | M1'de kayıtlı redraw akışı ve görüntü karşılaştırma |
| Waypipe'ın hareketli içerikte yavaş kalması | M0'dan hemen sonra sentetik 1080p kare; yavaşsa M5'ten önce codec yoluna dön |
