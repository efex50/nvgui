# Yol haritası

Her kilometre taşı kabul ölçütü geçmeden sonraki başlamaz. Tablo satırları ayrı ajanlara verilebilir; dosyalar çakışmaz. `Cargo.toml`, `Cargo.lock`, `lib.rs` ve `crates/core` tipleri yalnızca entegratörde değişir.

**Durum (2026-12-29):** M0–M5 ve E1–E3 tamam; kabul maddeleri `tests/e2e/all.sh` ile sınanır. Aşağıdaki kilometre taşları yapıldıkları hâliyle, kayıt olarak durur.

## Tamamlananlar (kilometre taşlarından sonra)

| Alan | Özellikler |
|---|---|
| Görüntü | Tek düzlemli RGB DMA-BUF (`NVGUI_NO_DMABUF=1` kapatır), tam ekran, bölme büyütme, canlı yazı boyutu |
| Belgeler | Markdown önizlemesi (LaTeX, Mermaid), Jupyter hücreleri ve `.ipynb`, PDF notları, alıntı, SyncTeX, canlı SVG, resim galerisi |
| Medya | MPRIS, snacks/fzf-lua/oil önizlemeleri, renk seçici, görsel git karşılaştırması |
| Uygulamalar | Yönetici, yeniden başlatma, başlatma profilleri, çalışma alanları, istatistik paneli, `:checkhealth` |
| Uzak | Yerelde açılan pencere ve kayıpsız kare akışı, `--audio` ile sunucudan istemciye ses, tek uzak uygulama (`:Nvgui remote`) |
| Bakım | Çökme raporu, performans ölçümleri ([PERFORMANCE.md](PERFORMANCE.md)), CI |

## Planlananlar

| İş | Not |
|---|---|
| Uzak video için kayıplı codec (H.264 ya da AV1) | Bugünkü akış kayıpsızdır; metinde iyi, tam ekran videoda pahalı |
| Çok düzlemli DMA-BUF (NV12), açık eşzamanlama | Donanım çözmede kopyayı azaltır |
| VFS (SFTP/HTTP) | |
| `ext_tabline`, `ext_cmdline`, `ext_messages` | |
| DRM/KMS üzerinde masaüstüsüz çalışma | |

Açık işler ve hatalar [GitHub issue'larında](https://github.com/efex50/nvgui/issues) izlenir.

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
| Headless döngü, presenter soketi, oturum dizini | `apps/nvgui/src/{headless,launch}.rs`, `crates/ipc/src/present.rs` |
| Presenter | `apps/nvgui-present/src/` |
| Takeover | `crates/session/src/session.rs`, `lua/nvgui/sync.lua` |

**Kabul:** Pencere kapanıp açılınca aynı PDF sayfası durur. TTY bağlanıp ayrılınca 100 döngüde grafik görünüm eksiksiz döner.

## M5 — Uzak erişim

| Paket | Dosyalar |
|---|---|
| SSH, waypipe başlatma, hata bildirimi | `apps/nvgui/src/connect.rs` |
| Yalnızca nvim olan sunucu (düz yol), `--install` | `apps/nvgui/src/connect.rs`, `tests/e2e/connect.sh` |
| Kopma, donma ve gecikme testleri | `tests/e2e/{remote.sh,sshd.sh,cut_proxy.py,latency.py}` |

**Kabul:** `nvgui --connect efeserver dev` çalışır. SSH tuş basılıyken kesilip bağlanınca tuş takılı kalmaz, süreçler değişmez, ilk kare tamdır.

## E1 — Resim görüntüleyici

M2'nin canvas'ını kullanır, M3'e bağlı değildir. Typst önizlemesiyle aynı biçimde kurulur: Lua eklentisi ve ayrı üretici süreç.

| Paket | Dosyalar |
|---|---|
| Üretici: çözme, EXIF yönü, saydamlık, ölçekleme, GIF/WebP canlandırma | `apps/nvgui-image/` |
| Lua API, `:Nvgui image`, resim dosyasını açınca görüntüleme (ayarla) | `lua/nvgui/image.lua` |
| Telescope önizleyicisi | `lua/telescope/_extensions/nvgui.lua` |

- Lua API pencereyi dışarıdan alır (`image.attach(win, path)`); Telescope, oil.nvim ve benzerleri aynı işlevi kullanır. Telescope zorunlu bağımlılık olmaz.
- Önizleyici seçim başına süreç açmaz: tek üretici ve tek surface kalır, yalnızca dosya yolu değişir. Geciken eski sonuç yenisinin üstüne yazılmaz.
- Çözme sınırlıdır: çok büyük veya bozuk dosya hata metni gösterir, oturumu düşürmez.

**Kabul:** PNG, JPEG, WebP, GIF ve SVG split'te doğru renk ve yönle görünür. Pan, zoom ve sığdırma çalışır; yakınlaşınca piksel ayrıntısı gelir. Telescope listesinde hızla gezerken önizleme son seçilen dosyayı gösterir, süreç ve bellek artmaz, Telescope kapanınca surface kalmaz. nvgui dışındaki Neovim'de Telescope'un kendi önizlemesi çalışmaya devam eder.

## E2 — Müzik çalar ve video oynatıcı

E1'den sonra gelir. Haruna gibi mpv üzerine kurulu bir arayüzdür, ama nvgui içinde: oynatma mpv'de, kitaplık, liste ve tuşlar Neovim'de. M3'e ve akıcı video için DMA-BUF'a bağlıdır.

| Paket | Dosyalar |
|---|---|
| mpv süreci ve JSON IPC (`--input-ipc-server`) | `lua/nvgui/mpv.lua` |
| Müzik: liste, kapak resmi (E1), ilerleme çubuğu | `lua/nvgui/music.lua` |
| Video: mpv Wayland surface'i, denetim çubuğu, altyazı/ses/bölüm seçimi | `lua/nvgui/video.lua` |
| Seçicilerde video karesi, müzik kapağı ve parça bilgileri | `lua/nvgui/{preview,media,deps}.lua`, `lua/telescope/_extensions/nvgui.lua` |

- Çalma listesi sıradan bir buffer'dır; satır silmek ve taşımak listeyi değiştirir.
- Buffer gizlenince video duraklar (ayarla), müzik sürer.
- `require('nvgui.preview').attach(win, yol)` yerel dosyaları önizler. Video ve müzik için `ffmpeg` ile `ffprobe` gerekir. Yalnızca oynatma `mpv` ister.
- `tests/lua/test_media.lua` hızlı seçim, önbellek ve iptali sınar. `tests/e2e/preview.sh` gerçek Telescope ile renkleri, kapaksız ses bilgisini, eksik program iletilerini ve kapanışta süreçlerin temizlenmesini denetler.

**Kabul:** Müzik, penceresi kapalıyken çalmayı sürdürür ve komutla denetlenir. Video split'te oynar; duraklatma, sarma, ses, altyazı ve tam ekran Neovim tuşlarıyla çalışır. 1080p60 videoda kare atlaması ölçülür ve mpv'nin tek başına çalışmasıyla karşılaştırılır. mpv çökünce Neovim oturumu yaşar.

## E3 — PDF görüntüleyici

En sona kalır. Typst önizlemesi ve E1 ile aynı kalıp: Lua eklentisi ve ayrı üretici süreç. Motor PDFium'dur (metin, arama, bağlantı ve şifre desteği hazır, bozuk dosyalarda sağlam); `.so` pakete eklenir ve küçük bir arayüzün arkasında durur, ileride hayro ile değiştirilebilir.

| Paket | Dosyalar |
|---|---|
| Üretici: sayfa çizimi, metin, arama, bağlantı, içindekiler | `apps/nvgui-pdf/` |
| Lua API, `:Nvgui pdf`, arama ve içindekiler tuşları | `lua/nvgui/pdf.lua` |
| Telescope önizlemesi | `lua/telescope/_extensions/nvgui.lua` |

**Kabul:** Yüzlerce sayfalık PDF'te yalnızca görünen sayfalar çizilir, yakınlaşınca metin nettir. Arama, içindekilerden atlama, bağlantı ve metin kopyalama çalışır; kalınan sayfa hatırlanır. Şifreli dosya parola sorar. Bozuk dosya yalnızca hata metni gösterir. SyncTeX sonradan eklendi.

## Riskler

| Risk | En ucuz deney |
|---|---|
| Smithay'de eksik protokol | M0'da foot, zathura, mpv sırayla |
| winit'in XKB keymap vermemesi | M0'da AltGr ve ölü tuş; olmazsa keymap'i ayrı Wayland bağlantısından al |
| Tampon yarışları | M2'de kasıtlı bozuk üretici |
| Metin doğruluğu | M1'de kayıtlı redraw akışı ve görüntü karşılaştırma |
| Waypipe'ın hareketli içerikte yavaş kalması | M0'dan hemen sonra sentetik 1080p kare; yavaşsa M5'ten önce codec yoluna dön |
