# nvgui mimarisi

`../docs/` altındaki beş planın tek ve çelişkisiz hali. İlk sürüm 2026-12-26, son gözden geçirme 2026-12-29. Tasarım Claude ve Astra (gpt-6.3-astra) tarafından yapıldı, kritik varsayımlar bu makinede ölçüldü.

## 1. Tek cümlelik model

Neovim çalışma alanının, `Session` grafik kaynaklarının, renderer yalnızca görüntünün sahibidir. Yerel pencere ve kalıcı sunucu aynı `Session` motorunu çalıştırır.

```text
YEREL       nvgui ─ winit penceresi ─ Session ─┬─ nvim (RPC)
                                               ├─ Smithay ── mpv, zathura, foot
                                               └─ canvas ─── typst vb. üreticiler

KALICI      nvgui --headless ─ Session ─ offscreen kare ─ Unix soket
                                                              │
            nvgui-present ─ Wayland penceresi ────────────────┘
            (aynı makinede doğrudan, uzakta ssh içindeki kare akışıyla)
```

`nvgui --connect` pencereyi yerelde açar ve oturumla SSH içinden konuşur. Kalıcı oturumda uygulamalar sunucudaki Smithay'e bağlı olduğu için pencere veya SSH kapanınca ölmez.

## 2. Ölçümler

| Soru | Sonuç |
|---|---|
| TTY ve GUI aynı nvim'e birlikte bağlanabilir mi? | Kısıtlı. Multigrid istemeyen UI bağlanınca GUI 80x24'e iner, metin grid 1'e düzleşir, `win_float_pos` kesilir ve bunu bildiren bir olay gelmez. |
| GUI ayrılıp sonra geri dönebilir mi? | Evet. Gerçek `nvim --remote-ui` ile 12/12 devirde grafik UI float dahil tüm pencereleriyle döndü. TTY genişliğine ilk devirde bakıldı, tam boyuttu. |
| Lua bildirimi ile redraw sırası | Denenen iki durumda (`:new`, `nvim_win_set_buf`) `rpcnotify`, ilgili `flush`'tan önce aynı kanaldan geldi. |
| GPU'dan CPU'ya kare kopyası (Radeon 660M/680M iGPU, medyan) | 1080p 0,41 + 0,90 ms, 1440p 0,74 + 2,72 ms, 4K 1,59 + 5,96 ms (readback + memcpy) |
| glyphon + wgpu 31 | Uyuşmuyor; glyphon 0.12, wgpu 30'a bağlı. |

İlk tasarım ölçümleridir (Nvim 0.13.0, 2026-12-26). Güncel açılış, kaydırma, video ve uzak yol sayıları [PERFORMANCE.md](PERFORMANCE.md) içindedir.

## 3. Kararlar

1. **Ayrı "surface daemon" yok.** Ek A §8'deki nvim + daemon + GUI üçlüsü yerine oturumun tamamı tek süreçte durur, istemciye bitmiş kare gider. Süreçler arası GPU tamponu paylaşımı gerekmez.
2. **Metin için kendi atlas'ımız.** cosmic-text şekillendirir, hücreleri instancing ile çizeriz. Hücre genişliğini Neovim belirler. İlk sürümde ligature kapalı.
3. **Tek sıralı sahne.** Grid, surface ve overlay aynı `(z, order)` listesindedir. Fare hedefi aynı listeden bulunur.
4. **SurfaceId başına ayrı Wayland soketi.** PID eşleştirmesi yok. Alt süreçten `WAYLAND_SOCKET` temizlenir.
5. **Canvas memfd ile.** Sunucu oluşturur ve `F_SEAL_SHRINK | F_SEAL_GROW` ile mühürler, üretici soketten FD alır. `/dev/shm` yolu ve RPC üzerinden dosya adı yok.
6. **Tokio yok.** RPC için bir okuyucu, bir yazıcı thread yeterli.
7. **winit 0.30**, ana thread'de. SDL3/SCTK backend'leri ve genel pencere trait'leri yazılmaz; girdi `PlatformEvent`'e normalize edilir. İhtiyaç doğarsa sınır oradadır.
8. **Uzak pencere yerelde açılır, kareler kayıpsız fark olarak akar.** Ses ayrı ve isteğe bağlıdır (`--audio`). Ek 3'ün kayıplı video akışı, hareketli içerik için planlanıyor.
9. **TTY takeover** (§6).
10. **podman referans ortamdır.** Gerçek GPU ve kare zamanlaması testleri host'ta da koşar.

11. **Pluginler Lua'da kalır.** Grafik çizen plugin = Lua eklentisi + harici üretici süreç. İkisi arasında nvgui'nin yorumlamadığı iki yönlü `Message` vardır. Üreticiye `Viewport` gider; uzun belgede yalnızca görünen bölge çizilir. Typst önizlemesi bunun ilk gerçek kullanıcısıdır.

Bilerek ertelenenler: çok düzlemli DMA-BUF (NV12) ve açık eşzamanlama, uzakta kayıplı video akışı, VFS (SFTP/HTTP), `ext_tabline/cmdline/messages`, tiled canvas, C ABI, DRM/KMS.

## 4. Crate'ler

| Crate | Sorumluluk | İç bağımlılık |
|---|---|---|
| `nvgui-core` | Kimlik, geometri, sahne, girdi, kare tipleri | yok |
| `nvgui-ipc` | Canvas ve presenter protokolü, memfd/FD taşıma | core |
| `nvgui-nvim` | RPC, redraw ayrıştırma | core |
| `nvgui-gpu` | wgpu, atlas, texture, readback | core |
| `nvgui-wayland` | Smithay, seat, istemci süreçleri | core |
| `nvgui-session` | Hepsini birleştiren motor | yukarıdakilerin tümü |
| `nvgui-host` | winit girdisi, masaüstü keymap'i, günlük | core |
| `apps/nvgui` | Yerel pencere, `--session`, `--headless`, `--connect` | core, host, ipc, session |
| `apps/nvgui-present` | Kareyi pencerede gösteren ince istemci (winit + softbuffer) | core, host, ipc |

`nvgui-present` GPU ve Smithay çekmez. Alt sistem crate'leri birbirini görmez.

## 5. Sahiplik ve akış

| Thread | Sahibi olduğu durum |
|---|---|
| Ana | Session, grid'ler, surface tablosu, sahne, girdi yönlendirici, tüm wgpu kaynakları |
| Compositor (calloop) | Tüm Wayland nesneleri, seat, istemci süreçleri |
| RPC okuyucu / yazıcı | Soketin bir ucu |
| IPC | Canvas ve presenter bağlantıları, memfd havuzları |

- **RPC → Session:** 128 paketlik sınırlı FIFO. Doluysa okuyucu bekler. Grid olayı asla düşürülmez.
- **Kontrol ve girdi:** yön başına 256 olaylık FIFO. Hareket ve resize birleştirilir; tuş, düğme ve odak düşürülmez.
- **Pikseller:** görüntü başına tek bekleyen kare. Yenisi eskisini değiştirir, damage birleştirilir.
- Ana thread hiçbir RPC cevabını beklemez. `EventLoopProxy` yalnızca uyandırır.

**Tampon iadesi ile kare ritmi ayrı şeylerdir.**

- `wl_buffer.release`: içerik sahipli belleğe kopyalanır kopyalanmaz.
- Canvas `Release`: `write_texture` kopyaladıktan ya da kare atlandıktan sonra.
- Presenter slotu: presenter kareyi kendi belleğine kopyaladıktan sonra.
- Frame callback: yerelde present'e, uzakta presenter'ın `FrameDone`'ına bağlı. Görünmeyen surface'e gönderilmez. Yeni piksel getirmeyen commit'in callback'i de yanıtlanır.

**Eşleme** `GridId → WinId → BufId → SurfaceRef`. İlk adım `win_pos`/`win_float_pos`'tan, ikincisi Lua'dan gelir ve ikisi birlikte `flush`'ta yayımlanır. Bağlanırken tam snapshot alınır. Win→buf bilinmiyorsa eski surface çizilmez.

**Durumlar:** `Initializing → Ready ⇄ Suspended`. Her canlı durumdan `Failed`, `Disconnected` veya `Closing`'e geçilir. `Failed` ve `Disconnected`'tan yeniden başlatma `generation`'ı artırır ve `Initializing`'e döner. Aynı buffer iki split'teyse biri görünür olduğu sürece `Ready` kalır; boyutu son odaklanan pencere belirler.

**xdg sırası:** tamponsuz ilk commit → configure → ack → tamponlu commit. Çizimde istenen boyut değil, commit edilen boyut kullanılır.

## 6. TTY ile paylaşım: takeover

1. Lua `UIEnter`'ı bildirir. Kanal bizim değilse grafik UI `nvim_ui_detach` çağırır; RPC bağlantısı ve uygulamalar yaşar.
2. TTY proxy buffer'da uygulamanın adını ve durumunu metin olarak görür.
3. Son yabancı UI ayrılınca grafik UI yeniden attach olur, snapshot alır ve tam kare çizer.

Terminal bağlıyken grafik pencere bunu yazıyla söyler ve girdi almaz. Kalıcı oturumun nvim'ine ikinci bir `nvgui --server` bağlanamaz; `--session` kullanılır.

**Kalıcı oturum:** `~/.local/state/nvgui/sessions/<ad>/` (0700; `$XDG_RUNTIME_DIR` çıkışta silindiği için kullanılmaz) içinde `lock`, `present.sock`, `nvim.sock`, `log`. Son bağlanan pencere kazanır, eskisi `Refused` alır; böylece donmuş bir bağlantı oturumu kilitlemez. Presenter kareyi kopyalar kopyalamaz slotu, gösterince `FrameDone` yollar; aynı anda tek kare yoldadır. Hasar, önceki kareyle satır karşılaştırmasından çıkar. Pencere yokken çizim ve frame callback yoktur.

**Uzak oturum:** `nvgui-present` kullanıcının bilgisayarında çalışır ve `bridge.rs`'in yerel soketine bağlanır; bu sunucuda daha önce tam oturum açıldıysa ssh beklenmeden açılır. Köprü tek ssh komutuyla betiği çalıştırır, betik sunucuda `nvgui --session … --relay <sürüm>` başlatır. `relay.rs` oturuma sıradan bir pencere gibi bağlanır, karenin değişen dikdörtgenlerini bağlantı boyunca süren tek zstd akışıyla (`crates/ipc/src/stream.rs`, 16 MiB pencere) yollar; kaydırılan metin önceki karelerden kopyalanır. `FrameDone` istemciyi beklemeden, en sık 16 ms'de bir ve yoldaki bayt ölçülen hıza sığdıkça verilir; yavaş hatta ara kareler hiç çizilmez.

**Pano ve bırakma:** `nvgui-host/data_device.rs` winit'in `wl_display`i üstünde ayrı bir kuyrukla masaüstünün `wl_data_device`ına bağlanır; oturum, masaüstü, compositor ve Neovim arasında aracıdır. İçerik istenene kadar okunmaz. Present protokolünde FD değil bayt taşınır (`crates/ipc/src/transfer.rs`: 32 KiB parçalar, onaylı pencere), böylece ssh üstünden de gider ve tuşların önünü tıkamaz. Uzakta izin denetimi istemcideki `bridge.rs`tedir: izin yoksa pano iletileri iki yönde düşer, bırakılan dosya yolu sunucuya gitmez.

**Uzak ses** (`--audio`, `audio.rs`): sunucuda oturuma özel boş bir çıkış kurulur (`nvgui-<ad>`; oturum süreçleri `PULSE_SINK`/`PIPEWIRE_NODE` ile ona yönlenir), `parec` kaydı aynı akışta ham PCM olarak gelir, istemcide `pacat` çalar. Sessizlik taşınmaz; tıkanınca eski ses atılır. Yerel ses soketi uzağa açılmaz, çünkü o mikrofonu da verirdi. 40 ms gidiş dönüşte ses görüntüden ortanca 19 ms sonra gelir (`tests/e2e/audio.sh`).

Akış ya da pencere protokolünün sürümü farklıysa eski yola düşülür: `waypipe --no-gpu ssh … nvgui --session`. ControlMaster aynı sunucuya açılan pencerelerce paylaşılır ve 10 dakika yaşar; 3 sn içinde ses vermeyen paylaşılan bağlantı ölü sayılıp yenilenir. Canlılık denetimi 5 sn × 2; kopunca pencere açık kalır ve 1–15 sn aralıkla yeniden denenir.

40 ms gidiş dönüşte (yayın derlemesi, 1280x800, `tests/e2e/connect_time.sh`): pencere 978 → 25 ms, ilk içerik 1158 → 258 ms; tuş→ekran ortancası 97 → 65 ms, tuş başına ~0,35 KiB.

Aynı anda iki görünüm sunulmaz: ölçümde float konumları kaybolduğu için güvenilir yapılamıyor.

**Tek uzak uygulama** (`:Nvgui remote`, Ek 4 §49): `waypipe` istemcisi, yerel surface'in soketine bağlanır ve uygulamayı ssh ile başlatır; Neovim ve dosyalar yerelde kalır, sunucuda nvgui gerekmez.

## 7. Girdi

- Passthrough modunda tuşlar Wayland uygulamasına compositor'dan, canvas üreticisine `ToProducer::Key` ile gider. Canvas'ta sol tuş bırakılınca tıklama, sürüklenince kaydırmadır.
- Sürüm 2 canvas üreticileri (`python/nvgui_canvas`) `Pointer`, `Scroll` ve `Focus` de alır; bunlarda sürükleme kaydırmaz, tekerlek üreticiye gider. Sürüm 1 üreticileri yukarıdaki gibi kalır.
- Kaçış varsayılan `Esc Esc` ve `Ctrl+\`; `setup({ escape = {...}, escape_timeout = 300 })` ile değişir. Uygulamaya iletilmez, bırakma olayı da süzülür. Dizinin ilk tuşu en fazla `escape_timeout` ms tutulur; dizi tamamlanmazsa sırası bozulmadan uygulamaya gider.
- Mod veya odak değişince ve bağlantı kopunca eski hedefin basılı tuşları bırakılır.
- Düğme basılıyken fare, basıldığı hedefe kilitlidir.
- Tuş olayı fiziksel kod, keysym ve metni ayrı taşır. Wayland seat'i host'un XKB keymap'ini kullanır; Türkçe düzen, AltGr ve ölü tuşlar buna bağlıdır. Keymap winit'ten değil, ayrı bir Wayland bağlantısından okunur (`crates/host/src/keymap.rs`).
- Host'un tekrar olayları Neovim'e gider. Wayland istemcisi kendisi tekrarlar; hız ve gecikme yerel pencerede host'tan alınır, kalıcı ve uzak oturumda 400 ms / 25 Hz'dir.

## 8. Planlardan düzeltilenler

| Plan | Sorun | Düzeltme |
|---|---|---|
| plan-core §1, §5.2 | TTY ve GUI'nin "%100" birlikteliği | Takeover |
| plan-core §5.1, Ek 3 §44 | Frame callback'i durdurmak videoyu duraklatmaz, ses sürer | mpv için ayrı IPC pause/resume |
| plan-core §5.3, Ek A §11.5 | `/dev/shm` dosyası mmap'liyken kısalırsa SIGBUS | Mühürlü memfd |
| plan-core §5.6 | `WinEnter`'da geçerli pencere olay hedefi olmayabilir, `rpcnotify(0)` herkese yayar | Doğrulanmış win→buf, tek kanala bildirim |
| Ek A §13.4, Ek B §33.3 | Kapanış ve hata olayları generation taşımıyor | Hepsi `SurfaceRef` taşır |
| Ek 4 §48 | Sunum tamponunun sahibi belirsiz | `OutputLease` ve bağlantı nesli |

## 9. nvssh'ten alınacaklar

`../../sshnvim/src` içinden oturum adı doğrulama, `sh_quote`, betiğin `sh -s` ile stdin'den gönderilmesi ve ControlMaster yaşam döngüsü. Kontrol soketi `/tmp` yerine `$XDG_RUNTIME_DIR/nvgui/` altına alınır.
