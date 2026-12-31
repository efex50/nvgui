# nvgui

Neovim'i çalışma alanı yöneticisi olarak kullanan GUI. Wayland uygulamaları (PDF, video, tarayıcı) ve piksel canvas'ları Neovim split'lerinin içinde, buffer olarak yaşar. Rust, wgpu ve Smithay ile yazılır.

**Durum:** günlük kullanıma hazır; yerel pencere, kalıcı oturum ve uzak oturum çalışır. Ayrıntı ve kalan işler [yol haritasında](docs/ROADMAP.md).

| | Yerelde | Uzak oturumda (`--connect`) |
|---|---|---|
| Müzik ve video | `mpv` bu makinede çalar, ses doğrudan çıkar | `mpv` sunucuda çalışır; görüntü pencereyle birlikte kayıpsız akar, hareketli video bu yüzden çok bant ister |
| Ses | Ayar gerekmez | Yalnız `--audio` ile bu bilgisayara gelir; mikrofon taşınmaz |
| `:Nvgui remote` (tek uygulama) | — | Görüntü gelir, ses gelmez |

## Gerekenler

| Program | Ne için |
|---|---|
| Neovim ≥ 0.13, Vulkan sürücüsü (yazılımsal da olur) | zorunlu |
| `mpv` | müzik ve video oynatma |
| `ffmpeg`, `ffprobe` | seçicilerde video karesi, müzik kapağı ve bilgileri |
| PDFium | PDF (pakette gelir; kaynaktan `scripts/fetch-pdfium`) |
| `python3` + `jupyter_client`, `ipykernel` | Jupyter |
| `git` | görsel karşılaştırma |
| `ssh` | uzak oturum; tek uzak uygulama için iki uçta `waypipe` |
| `pulseaudio-utils` | uzak ses (iki uçta) |

RPM ilk satırı zorunlu tutar; mpv ve ffmpeg'i varsayılan olarak kurar ama kaldırılabilirler. Python, WebKitGTK, waypipe ve pulseaudio-utils kendiliğinden kurulmaz: eksikse o özellik, kurulacak paketi söyleyen bir hata verir. Eksikleri ve etkilenen özelliği `:checkhealth nvgui` yazar. Typst önizlemesi ek program istemez.

## Deneme

```sh
scripts/host cargo build --release --workspace
target/release/nvgui --clean belge.typ
```

| Komut | İş |
|---|---|
| `:Nvgui html [dosya]` | HTML önizlemesi (deneysel, `blood-browser` gerekir) |
| `:Nvgui html --live [dosya]` | Etkileşimli HTML önizlemesi (deneysel, WebKitGTK gerekir) |
| `:Nvgui typst` | Canlı typst önizlemesi (kaydetmeden güncellenir) |
| `:Nvgui markdown` | Markdown'da önizleme ile düz metin arasında geçiş |
| `:Nvgui jupyter run` | `# %%` hücresini Jupyter çekirdeğinde çalıştırır |
| `:Show <dosya>` | Dosyayı türüne göre açar (resim, PDF, video, müzik, Typst…) |
| `:Nvgui manager` | Açık uygulamaları yönetir |
| `:Nvgui run <program>` | Wayland uygulamasını split'te açar; `i` ile içine gir, `Esc Esc` ya da `Ctrl+\` ile çık |
| `:Nvgui remote <hedef> <komut...>` | Yalnız o uygulamayı sunucuda çalıştırıp yerel split'te gösterir |

- [Uygulama kiti](docs/APP_KIT.md) — tek buffer’da kendi pencerelerini, tuşlarını, resim ve videosunu yöneten Lua uygulaması
- [ratatui-nvgui](bindings/ratatui-nvgui/README.md) (Rust) ve [textual-nvgui](bindings/textual-nvgui/README.md) (Python) — terminal uygulamanıza resim ve video widget’ı
- [Lua eklenti API’si](docs/LUA_API.md) — Wayland, Canvas, seçici önizlemeleri ve örnekler
- [nvgui-lua agent skill](.agents/skills/nvgui-lua/SKILL.md) — `$nvgui-lua ile dosya seçicime PDF önizlemesi ekle.`
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — kararlar, sahiplik, protokoller
- [docs/ROADMAP.md](docs/ROADMAP.md) — kilometre taşları ve iş paketleri
- [AGENTS.md](AGENTS.md) — kod yazan ajanlar için kurallar
- `../docs/` — bu tasarımın dayandığı beş özgün plan. Çelişkide `ARCHITECTURE.md` geçerlidir.

Önizleme ve canvas'larda gezinme (pencere odaktayken): yön tuşları veya `h j k l`, `PageUp/PageDown`, `gg`/`G`, `+`/`-`/`0`. Fareyle sürükleme ve tekerlek de kaydırır. `i` ile tuşlar doğrudan üreticiye gider, `Esc Esc` ile çıkılır. Typst sayfasına tıklamak kaynak satıra götürür.

Kalıcı oturum: `nvgui --session is` pencereyi kapatsan da yaşar, aynı komut geri döner. `--tty` aynı oturumu terminalde açar, `:detach` grafik görünümü geri getirir. `--list-sessions` listeler, `:qa` bitirir. Dosyaları `~/.local/state/nvgui/sessions/` altındadır.

`:Show <dosya>` (uzun adı `:Nvgui open`) dosyayı türüne göre açar: resim, PDF, video ve müzik kendi görüntüleyicisinde, `.typ` önizlemesiyle, metin normal düzenleyicide, diğer ikili dosyalar ve web adresleri sistem uygulamasıyla. Tür uzantıdan, uzantı yoksa içerikten anlaşılır. `:edit` ve yerleşik `:Open` (sistem uygulaması) değişmez. Bir uzantıyı harici uygulamaya bağlamak için: `handlers = { pdf = { "zathura" }, svg = false }` (`false`: metin olarak aç).

HTML (deneysel): `:Nvgui html` geçerli sayfayı yanda gösterir; sayfanın dizinindeki bir dosya (HTML, CSS, JS) kaydedilince yenilenir ve kaydırma yeri korunur. Sayfayı [blood-browser](https://github.com/anomalyco/blood) çizer, PDF görüntüleyicisi gösterir; arama, metin seçme ve yakınlaştırma bu yüzden aynıdır. Etkileşimli değildir ve `<canvas>` öğeleri görünmez. Sayfanın betikleri çalışır, yalnız güvendiğiniz dosyaları açın. Ayar: `html = { cmd = "blood-browser", width = 1000 }`. `:Nvgui html --live` sayfayı gömülü bir WebKitGTK penceresinde açar: tıklama, form, `<canvas>` ve animasyon çalışır, dosya değişince yenilenir; açık kaldıkça ~200 MB bellek kullanır. Kendiliğinden kurulmaz: `sudo dnf install webkitgtk6.0 python3-gobject`.

Markdown: `.md` açılınca pencerede doğrudan önizleme görünür (GUI yoksa sıradan metin). Önizleme sayfalara bölünmez, tek parça akar; PDF'e aktarınca A4 sayfalara bölünür. `i` `a` `I` `A` `o` `<CR>` ya da çift tık aynı pencerede metne geçer; `<Esc>` önce normal moda, bir kez daha basılınca önizlemeye döner. Pencerede hep dosyanın kendisi durur: `:w`, `:q`, `:bd`, `gf` her zamanki gibi çalışır. Belirli satıra atlayan açılışlar (`+120`, quickfix, arama), diff, kayan pencere, git iletisi ve 1 MB üstü dosyalar metin açılır. Önizlemede metni değiştiren tuşlar (`d` `c` `x` `p` `u`, görsel mod, `@`…) gizli metne dokunmaz, yalnız bir ileti verir; `:` komutları, `/`, `y` ve kendi eşlemeleriniz çalışır. Önizlemede `hjkl`, `gg`/`G`, `+`/`-`/`0` ve tekerlek gezdirir; tek tık imleci taşır; `:vs` ile yan yana metin ve önizleme olur. Kod renklendirme, tablo, görev listesi, dipnot, belge dizinindeki yerel resimler, LaTeX formülleri (`$…$`, `$$…$$`) ve Mermaid desteklenir: `mmdc` varsa onunla, yoksa yerleşik basit akış/sıra diyagramı çizicisiyle. `:Nvgui markdown export [dosya.pdf]` PDF yazar (ayrıca `nvgui-typst belge.md --pdf çıktı.pdf`). Ayar: `markdown = { auto = true }`; örnek: `examples/markdown/ornek.md`.

Jupyter: `# %%` hücreli `.py` dosyaları ve `.ipynb` (hücreli metin olarak açılır, nbformat 4 olarak kaydedilir; üst veri ve çıktılar korunur, bozuk defterin üstüne yazılmaz). `:Nvgui jupyter run|run_all|run_above|interrupt|restart|stop|output`. Çıktı hücrenin altında görünür; matplotlib grafikleri yan bölmede açılır ve orada `hjkl` veriyi kaydırır, `+`/`-`/tekerlek yakınlaştırır, `0` sıfırlar (her seferinde yeniden çizilir). Seçilen Python'da `jupyter_client` ve `ipykernel` gerekir: `python3 -m venv .venv && .venv/bin/pip install jupyter_client ipykernel matplotlib`. Ayar: `jupyter = { python = "/yol/.venv/bin/python", max_lines = 12, keys = { run = "<leader>jr" } }` (tuşlar yalnız ayarlanırsa). `python` verilmezse `$VIRTUAL_ENV`, sonra `python3`. `.ipynb` içinde `:w`, bu oturumda çalıştırılan hücrelerin çıktılarını nbformat 4 olarak yazar; diğer hücrelerin eski çıktıları korunur ve açılışta hücre altında görünür (resimler `:Nvgui jupyter output` ile açılır).

Resimler: `:Nvgui image [dosya]` ya da resim dosyasını açmak yeterli (PNG, JPEG, WebP, GIF, BMP; SVG metin olarak açılır, komutla görüntülenir). `0` sığdırır, `1` %100, `+`/`-` ve `hjkl`/oklar gezdirir. Ayar: `image = { auto_open = true, telescope = true }`. Başka eklentiler `require('nvgui.image').attach(win, yol)` kullanır.

Resim görüntüleyicisinde `]`/`[` ya da `n`/`p` dizindeki sonraki/önceki resme geçer (`5]` sayı öneki; `1` ile başlayan önek `1` = %100 tuşu yüzünden kullanılamaz), `:Nvgui image next|prev` aynısını yapar. Sıra doğaldır (`a2` < `a10`), uçta başa döner (`image = { wrap = false }` kapatır), winbar `3/17 ad` gösterir.

SVG canlı önizleme: `.svg` buffer'ında `:Nvgui svg` (ya da `:Nvgui image %`) kaydedilmemiş metni yan pencerede gösterir. Geçersiz XML'de son geçerli görüntü kalır, winbar satır numaralı hatayı yazar. Göreli `<image href>` yalnız buffer'ın dizini altından yüklenir.

Görüntüleyicide `y` resmi panoya PNG olarak kopyalar.

PDF: `:Nvgui pdf [dosya]` ya da PDF dosyasını açmak yeterli (PDFium pakette gelir). `[sayı]G`/`gg` sayfaya git, `J`/`K` sayfa, `+`/`-`/`0` yakınlık, `/` `n` `N` arama, `o` içindekiler, `f` bağlantılar, `t` sayfa metni, `yy` metni kopyala, `r` yeniden yükle, `g?` yardım. Dosya değişince kendiliğinden yenilenir, kalınan sayfa hatırlanır; Telescope önizlemesi de çalışır. Ayar: `pdf = { auto_open = true, telescope = true, remember = true, reload = true }`. Kaynaktan derlerken `scripts/fetch-pdfium` gerekir.

PDF notları: `v` seçim kipi (sürükleyip metin seç; `H` vurgula, `y` kopyala, `1`–`4` renk), `D` çizim kipi (`<`/`>` kalınlık), `<Esc>` çıkar. `m{harf}` ve `` `{harf} `` yer imi, `M` notlar listesi (`<CR>` gider, `dd` siler), `X` fare altındaki notu siler, `u` geri alır. Notlar PDF'e yazılmaz; `stdpath("state")/nvgui/pdf-notes/` altında tutulur, taşınan dosyada da bulunur.

Alıntı: seçim varken `c` açık Markdown, Typst ya da LaTeX dosyasının imleç konumuna sayfalı alıntı ekler. Yakındaki `.bib` (ve `bibliography` bildirimi) içinde dosya yolu, DOI ya da tam başlık eşleşirse alıntı anahtarı, eşleşmezse yalnız dosya bağlantısı yazılır; `gc` anahtarı elle seçtirir. LaTeX bağlantısı `hyperref` ister.

SyncTeX (`pdflatex -synctex=1`; ayrı `synctex` aracı gerekmez): PDF'te `Ctrl+tık` ya da `gs` kaynağa gider; `.tex` dosyasında `:Nvgui synctex` (`require('nvgui.pdf').forward()`) PDF'te o yeri gösterir. Ana dosya `% !TEX root`, aynı adlı PDF ya da dizindeki tek `.synctex.gz` ile bulunur.

Müzik ve video (varsayılan oynatıcı `mpv`): `:Nvgui music <dosya|dizin|m3u>` düzenlenebilir bir çalma listesi açar; `dd`/`p` listeyi değiştirir, `:w liste.m3u` kaydeder, `q` ile pencere kapanınca müzik sürer. `:Nvgui music pause|next|prev|stop|volume N|seek N` her yerden çalışır; statusline için `require('nvgui.music').status()`. `:Nvgui video <dosya|url>`: `<Space>` duraklat, `h`/`l` 5 sn, `H`/`L` 60 sn, `j`/`k` ses, `[`/`]` hız, `a` ses izi, `v`/`J` altyazı, `c` bölüm, `f` tam ekran, `q` kapat. Ayar: `mpv = { cmd = "mpv", args = {}, pause_hidden = true, autoplay_next = false, prewarm = true }`. Video bitince son kare kalır, `<Space>` baştan oynatır; `autoplay_next = true` klasördeki sonraki videoya geçer.

Her video kendi buffer'ında yaşar, ama arkada çoğunlukla tek `mpv` çalışır. Arayüz açılınca bir `mpv` hazır bekler ve ilk video ona yüklenir. İkinci video açılınca duraklatılmış olanın `mpv`'si ona geçer; eski video son karesiyle donuk kalır, `<Space>` ile (ya da herhangi bir oynatıcı tuşuyla) kaldığı yerden, aynı ses ve hız ayarıyla sürer. Dönüş kısa sürer, seyrek anahtar kareli 4K dosyada bir saniyeyi geçebilir. İki video aynı anda oynarsa ikinci `mpv` açılır, boşta kalan fazlası 30 saniye sonra kapanır. Web adresleri konumunu yitirmesin diye kendi sürecini tutar. Bekleyen `mpv` yaklaşık 25 MB bellek kullanır, video gösterdikten sonra daha çok; istemiyorsanız `prewarm = false`.

Deneysel FFmpeg oynatıcısını bir kez denemek için `:Nvgui video --backend=ffmpeg film.mkv ikinci.mp4`, kalıcı seçim için `require("nvgui").setup({ video = { backend = "ffmpeg", hwaccel = "none" } })` kullanın. `--backend=mpv` tek açılışta mpv'ye döner. `nvgui-video`, `ffmpeg` ve `ffprobe` gerekir. `hwaccel = "auto"` donanım çözmeyi dener. Ses için sırayla `pw-cat`, `aplay`, `paplay` denenir. Çıkış yoksa video sessiz oynar.

Yerel dosyalar ve HTTP(S) adresleri aynı tuşları kullanır. `.` ve `,` bir kare ileri ve geri gider, `m` sesi keser, `n` ve `p` listede gezinir, `r` dosya tekrarı, liste tekrarı ve kapalı arasında geçer, `s` karıştırır. `J` gömülü altyazı izini seçer, `v` gizler. FFmpeg son 500 konumu `stdpath("state")/nvgui/video-pos.json` içinde saklar. İlk kare ve ham çözme hızı için `nvgui-video --bench film.mkv --size 1920x1080` çalıştırın. Ölçüm ses ve pencere açmadan yapılır, varsayılan çıkış 1280×720 pikseldir.

**Uygulama yönetimi** · `:Nvgui manager` açık uygulamaları listeler: `<CR>` odaklan, `d` kapat, `r` yeniden başlat, `l` hata günlüğü (son 64 KiB; kapanan son 20 uygulama için de durur), `R` yenile, `q` çık, `g?` yardım. Çöken uygulamanın buffer'ında `r` aynı bölmede yeniden başlatır; `:Nvgui restart [buf]` çalışanı da yeniden başlatır. Video oynatıcıyı kendi modülü yönetir.

**Başlatma profilleri** · `setup({ profiles = { sunum = { argv = { "foot" }, cwd = "~/iş", env = { LANG = "C", SIR = false }, placement = "vsplit" } } })` tanımlar, `:Nvgui run @sunum [ek argümanlar]` çalıştırır. `env` değerleri hiçbir listede ve günlükte gösterilmez, `false` değişkeni kaldırır. Tırnaklı argüman tek argümandır: `:Nvgui run prog "a b"`.

**Ölçüm ve tanı** · `:Nvgui stats` FPS, kare süreleri, bellek ve gizli/etkin uygulama sayısını gösteren küçük paneli açıp kapatır. `:checkhealth nvgui` eksik yardımcı programları ve etkilenen özellikleri yazar.

**Çalışma alanları** · `:Nvgui workspace save|load|list|delete <ad>` sekmeleri, bölmeleri, dosyaları ve uygulamaları saklar ve geri açar. Başka yerden gelen ya da elle değiştirilen profil, onay vermeden program çalıştırmaz.

Kendi grafik eklentiniz: `require('nvgui').canvas({ script = 'betik.py' })` Python üreticisini bölmede başlatır; fare, klavye, boyut ve ileti olayları `nvgui_canvas` SDK'sıyla gelir. Örnekler `examples/`, kılavuz [docs/CANVAS_SDK.md](docs/CANVAS_SDK.md).

**Seçici önizlemesi** · `require('telescope').load_extension('nvgui')` ile resim, PDF, videodan bir kare ve müzik kapağı görünür. Kapak yoksa parça bilgileri gösterilir. Diğer seçiciler `require('nvgui.preview').attach(win, yol)` çağırabilir. Video ve müzik önizlemesi için `ffmpeg` ve `ffprobe`, müzik ve varsayılan video oynatıcısı için `mpv` ayrıca kurulur. Fedora'da `sudo dnf install ffmpeg-free mpv` yeterlidir. `preview = { telescope = false }` yalnızca video ve müzik önizlemesini kapatır.

snacks.nvim, fzf-lua ve oil.nvim'de aynı önizleme için `require('nvgui').setup({ preview = { snacks = true, fzf_lua = true, oil = true } })` (ya da `require('nvgui.integrations.snacks').setup()`; `fzf_lua`, `oil` aynı biçimde). Eklenti yoksa ya da GUI bağlı değilse hiçbir şey değişmez.

Medya tuşları (MPRIS): `setup({ music = { mpris = true } })` ile müzik `org.mpris.MediaPlayer2.nvgui.*` adıyla veri yolunda görünür; masaüstünün medya tuşları ve `playerctl` çalışır. Bu kipte müzik mpv'si `--input-media-keys=no --load-scripts=no` ile açılır (çift komut olmasın diye): kendi mpv betikleriniz müzikte çalışmaz. D-Bus yoksa sessizce devre dışı kalır.

Renk seçici: imleç bir rengin üstündeyken `:Nvgui color` (`#rgb[a]`, `#rrggbb[aa]`, `rgb()`, `hsl()`, `0x…`, Typst `rgb("#…")`). Fareyle sürükleyin ya da `h`/`l` doygunluk, `j`/`k` parlaklık (`HJKL` kaba), `t`/`T` ton, `a`/`A` alfa; `<CR>` özgün biçimde yazar, `q`/`<Esc>` vazgeçer.

Görsel git karşılaştırması: `:Nvgui diff [rev1] [rev2] [dosya]` (varsayılan HEAD ↔ çalışma ağacı, geçerli dosya; PNG, JPEG, WebP, GIF ilk kare, SVG, PDF). `1` yan yana, `2` kaydırıcı (fareyle sürükle, `h`/`l`), `3` fark (`+`/`-` eşik), `<Tab>` döner; `hjkl`/oklar gezdirir, `z`/`Z` (yan yana ve kaydırıcıda `+`/`-`) yakınlaştırır, `0` sığdırır, PDF sayfaları `J`/`K`, `q` kapatır. Takip edilmeyen dosyaya `mv` ile taşıma yeniden adlandırma sayılmaz; `git mv` sayılır.

Pencere: `<F11>` ya da `:Nvgui fullscreen [on|off]` tam ekran, `<S-F11>` ya da `:Nvgui zoom` bölmeyi tüm pencereye yayar ve geri alır (uygulama odaktayken de çalışır). `<C-+>`/`<C-->`/`<C-0>` yazı boyutu; kalıcı font için `vim.o.guifont = "Fira Code:h14"`. Tuşlar: `keys = { fullscreen = "<F11>", zoom = "<S-F11>", font_larger = { "<C-+>", "<C-=>" }, font_smaller = "<C-->", font_reset = "<C-0>" }`, `false` kapatır. Komut satırında `--fullscreen`.

Uygulamanın kendi tam ekran isteği (tarayıcıda video, foot'un `fullscreen` tuş ataması) de bölmeyi aynı yolla büyütür; çıkınca düzen ve uygulama odağı geri gelir.

Yüzen pencere: `:Nvgui float [buf]` uygulamayı (ya da herhangi bir buffer'ı) köşede yüzen pencereye alır, yinelemek eski yerine döndürür. Kenarlıktan fareyle taşınır, sağ alt köşeden boyutlanır (`mouse` açıkken); klavyede `<C-w><C-oklar>` taşır, `<C-w><S-oklar>` boyutlandırır. `:q`/`:bd` uygulamayı kapatır; `<C-w>o` (`:only`) da yüzen pencereyi kapattığı için aynı sonucu verir. Ayar: `float = { width = 0.35, height = 0.35, corner = "bottom_right" }`.

Pano: gömülü uygulamalar, Neovim (`"+y`/`"+p`) ve masaüstü aynı panoyu kullanır (düz metin, dosya listesi, PNG; en çok 64 MiB). `vim.g.clipboard` tanımlamışsan ona dokunulmaz. Uygulama buffer'ında normal kipte `p`, `P` ya da `<C-v>` yazmacın metnini uygulamaya yapıştırır (`"ap` de olur); terminallere `Ctrl+Shift+V` gider, ayar: `wayland = { paste_keys = { ["app_id"] = "<C-S-v>" } }`. Masaüstünün X11 olduğu yerde pano paylaşımı yoktur.

Sürükle-bırak: dosya yöneticisinden Neovim penceresine bırakılan dosya o pencerede açılır (birden çoksa bölünerek, 10'dan fazlası sorulur); hedef pencere sürüklerken vurgulanır ve kaydedilmemiş buffer kaybolmaz. Dosya kabul eden gömülü uygulamanın üstüne bırakılan ona gider.

Uzak oturum: `nvgui --connect efeserver` (ssh takma adı ya da `[kullanıcı@]sunucu[:port]`). İkinci sözcük oturum adıdır, verilmezse `0`: `nvgui --connect efeserver api --dir projeler/api`. Oturum varsa ona bağlanır, yoksa açar. Bağlantı koparsa kendiliğinden yeniden bağlanır; pencereyi kapatmak oturumu bitirmez, `:qa` bitirir. `--list-sessions` sunucudakileri listeler.

Uzak pencerede masaüstü panosu varsayılan olarak **kapalıdır**: `--clipboard` ya da bu bilgisayardaki `init.lua`da `setup({ clipboard = { remote = true } })` açar; izin yokken masaüstü panosunun ne içeriği ne türleri sunucuya gider. Sunucudaki Neovim ve uygulamalar kendi aralarında her zaman paylaşır. Uzak pencereye bırakılan dosya sunucuya kopyalanmaz, ileti çıkar. `:Nvgui remote` uygulaması panoyu ne alır ne verir.

- **Tam:** sunucuda nvgui ve bir Vulkan sürücüsü (yazılımsal da olur) gerekir. İki uçtaki nvgui sürümü farklıysa ayrıca iki tarafta `waypipe` gerekir ve açılış yavaşlar. ssh bağlantısı pencere kapandıktan sonra 10 dakika açık tutulur, böylece sonraki açılış hızlıdır. Uygulamalar, resim ve PDF sunucuda çalışır. Zip paketinden `nvgui --connect efeserver --install` bu sürümü sunucuda `~/opt/nvgui` altına kurar ya da günceller. `--audio` sunucudaki uygulamaların sesini bu bilgisayarda çalar (iki uçta `pulseaudio-utils`; var olan oturum bu sürümle başlatılmış olmalı).
- **Düz:** bunlardan biri eksikse nedenini yazar ve [nvssh](https://github.com/efex50/nvssh) gibi çalışır: sunucuda `nvim` yeter, pencereyi yerel nvgui çizer, gömülü uygulama yoktur. Aynı adlı canlı bir nvssh oturumu varsa ona bağlanır. `--ui-only` bu yolu zorlar.

Tek uzak uygulama: `:Nvgui remote efeserver foot -T "iki sözcük"` ya da `require('nvgui').remote({ host = 'ssh://efe@sunucu:2222', argv = { 'foot' }, cwd = '~/proje', placement = 'split' })`. Neovim ve dosyalar yerelde kalır. Hedef `kullanıcı@sunucu`, `~/.ssh/config` takma adı (sekmeyle tamamlanır) ya da `ssh://` adresidir. İki tarafta `waypipe` gerekir, sunucuda nvgui gerekmez. Parola, anahtar parolası ya da bilinmeyen host anahtarı altta açılan terminalde sorulur. Aynı hedefteki uygulamalar tek SSH bağlantısını paylaşır; son uygulama kapandıktan 60 sn sonra bağlantı da kapanır. Buffer'ı silmek uzaktaki uygulamayı sonlandırır. Bağlantı koparsa yalnız o yüzey düşer ve nedeni yazar; uzaktaki süreç en geç yaklaşık 20 sn içinde temizlenir. Sunucudaki giriş kabuğu POSIX uyumlu olmalıdır. Ses taşınmaz.

Ayarlar (`init.lua`):

```lua
pcall(function()
  require("nvgui").setup({
    escape = { "<Esc><Esc>" },
    escape_timeout = 300,
    ime = false,
  })
end)
```

KDE Plasma’da tuş tekrarını korumak için varsayılan olarak kapalı olan giriş yöntemini (IME) `ime = true` ile açabilirsiniz.

## Derleme

```sh
scripts/dev cargo test --workspace   # podman, ek kurulum gerekmez
```

Host'ta `scripts/host cargo ...` kullanın; `libxkbcommon-devel` kurulu değilse link için geçici bir bağ üretir.

Gerçek pencere kabul testleri (ekransız Sway, podman içinde):

```sh
scripts/dev cargo build --workspace && scripts/dev tests/e2e/all.sh
```

Başarım ölçümleri: `tests/perf/run.sh` (yöntem ve sonuçlar [docs/PERFORMANCE.md](docs/PERFORMANCE.md)).

nvgui beklenmedik biçimde kapanırsa kısa bir tanı raporu `stdpath("state")/nvgui/crash/` altına yazılır (en çok 10 dosya, buffer metni içermez) ve yolu stderr'e basılır.

## Fedora paketi

`scripts/rpm` Fedora 44 ve 45 için `target/rpm` altında RPM üretir: `sudo dnf install ./target/rpm/nvgui-*.fc44.x86_64.rpm`. Bağımlılıklar Fedora'nın depolarından gelir.

## Lisans

[GPL-3.0-or-later](LICENSE); `bindings/` altındaki ratatui ve Textual kütüphaneleri MIT. Pakette gelen PDFium kendi lisansıyla dağıtılır (`share/licenses/pdfium`).
