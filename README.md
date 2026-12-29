# nvgui

Neovim'i çalışma alanı yöneticisi olarak kullanan GUI. Wayland uygulamaları (PDF, video, tarayıcı) ve piksel canvas'ları Neovim split'lerinin içinde, buffer olarak yaşar. Rust, wgpu ve Smithay ile yazılır.

**Durum:** M0–M5 kabul testlerini geçti. Ses ve video akışı henüz yok.

## Deneme

```sh
scripts/host cargo build --release -p nvgui -p nvgui-typst -p nvgui-canvas-triangle
target/release/nvgui --clean belge.typ
```

| Komut | İş |
|---|---|
| `:Nvgui typst` | Canlı typst önizlemesi (kaydetmeden güncellenir) |
| `:Nvgui triangle` | RGBA üçgen, canvas testi |
| `:Nvgui run <program>` | Wayland uygulamasını split'te açar; `i` ile içine gir, `Esc Esc` ya da `Ctrl+\` ile çık |

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — kararlar, sahiplik, protokoller
- [docs/ROADMAP.md](docs/ROADMAP.md) — kilometre taşları ve iş paketleri
- [AGENTS.md](AGENTS.md) — kod yazan ajanlar için kurallar
- `../docs/` — bu tasarımın dayandığı beş özgün plan. Çelişkide `ARCHITECTURE.md` geçerlidir.

Önizleme ve canvas'larda gezinme (pencere odaktayken): yön tuşları veya `h j k l`, `PageUp/PageDown`, `gg`/`G`, `+`/`-`/`0`. Fareyle sürükleme ve tekerlek de kaydırır. `i` ile tuşlar doğrudan üreticiye gider, `Esc Esc` ile çıkılır. Typst sayfasına tıklamak kaynak satıra götürür.

Kalıcı oturum: `nvgui --session is` pencereyi kapatsan da yaşar, aynı komut geri döner. `--tty` aynı oturumu terminalde açar, `:detach` grafik görünümü geri getirir. `--list-sessions` listeler, `:qa` bitirir. Dosyaları `~/.local/state/nvgui/sessions/` altındadır.

`:Show <dosya>` (uzun adı `:Nvgui open`) dosyayı türüne göre açar: resim, PDF, video ve müzik kendi görüntüleyicisinde, `.typ` önizlemesiyle, metin normal düzenleyicide, diğer ikili dosyalar ve web adresleri sistem uygulamasıyla. Tür uzantıdan, uzantı yoksa içerikten anlaşılır. `:edit` ve yerleşik `:Open` (sistem uygulaması) değişmez. Bir uzantıyı harici uygulamaya bağlamak için: `handlers = { pdf = { "zathura" }, svg = false }` (`false`: metin olarak aç).

Resimler: `:Nvgui image [dosya]` ya da resim dosyasını açmak yeterli (PNG, JPEG, WebP, GIF, BMP; SVG metin olarak açılır, komutla görüntülenir). `0` sığdırır, `1` %100, `+`/`-` ve `hjkl`/oklar gezdirir. Ayar: `image = { auto_open = true, telescope = true }`. Başka eklentiler `require('nvgui.image').attach(win, yol)` kullanır.

PDF: `:Nvgui pdf [dosya]` ya da PDF dosyasını açmak yeterli (PDFium pakette gelir). `[sayı]G`/`gg` sayfaya git, `J`/`K` sayfa, `+`/`-`/`0` yakınlık, `/` `n` `N` arama, `o` içindekiler, `f` bağlantılar, `t` sayfa metni, `yy` metni kopyala, `r` yeniden yükle, `g?` yardım. Dosya değişince kendiliğinden yenilenir, kalınan sayfa hatırlanır; Telescope önizlemesi de çalışır. Ayar: `pdf = { auto_open = true, telescope = true, remember = true, reload = true }`. Kaynaktan derlerken `scripts/fetch-pdfium` gerekir.

Müzik ve video (`mpv` gerekir): `:Nvgui music <dosya|dizin|m3u>` düzenlenebilir bir çalma listesi açar; `dd`/`p` listeyi değiştirir, `:w liste.m3u` kaydeder, `q` ile pencere kapanınca müzik sürer. `:Nvgui music pause|next|prev|stop|volume N|seek N` her yerden çalışır; statusline için `require('nvgui.music').status()`. `:Nvgui video <dosya|url>`: `<Space>` duraklat, `h`/`l` 5 sn, `H`/`L` 60 sn, `j`/`k` ses, `[`/`]` hız, `a` ses izi, `v`/`J` altyazı, `c` bölüm, `f` tam ekran, `q` kapat. Ayar: `mpv = { cmd = "mpv", args = {}, pause_hidden = true, autoplay_next = false }`. Video bitince son kare kalır, `<Space>` baştan oynatır; `autoplay_next = true` klasördeki sonraki videoya geçer.

**Seçici önizlemesi** · `require('telescope').load_extension('nvgui')` ile resim, PDF, videodan bir kare ve müzik kapağı görünür. Kapak yoksa parça bilgileri gösterilir. Diğer seçiciler `require('nvgui.preview').attach(win, yol)` çağırabilir. Video ve müzik önizlemesi için `ffmpeg` ve `ffprobe`, oynatma için `mpv` ayrıca kurulur. Fedora'da `sudo dnf install ffmpeg-free mpv` yeterlidir. `preview = { telescope = false }` yalnızca video ve müzik önizlemesini kapatır.

snacks.nvim, fzf-lua ve oil.nvim'de aynı önizleme için `require('nvgui').setup({ preview = { snacks = true, fzf_lua = true, oil = true } })` (ya da `require('nvgui.integrations.snacks').setup()`; `fzf_lua`, `oil` aynı biçimde). Eklenti yoksa ya da GUI bağlı değilse hiçbir şey değişmez.

Medya tuşları (MPRIS): `setup({ music = { mpris = true } })` ile müzik `org.mpris.MediaPlayer2.nvgui.*` adıyla veri yolunda görünür; masaüstünün medya tuşları ve `playerctl` çalışır. Bu kipte müzik mpv'si `--input-media-keys=no --load-scripts=no` ile açılır (çift komut olmasın diye): kendi mpv betikleriniz müzikte çalışmaz. D-Bus yoksa sessizce devre dışı kalır.

Renk seçici: imleç bir rengin üstündeyken `:Nvgui color` (`#rgb[a]`, `#rrggbb[aa]`, `rgb()`, `hsl()`, `0x…`, Typst `rgb("#…")`). Fareyle sürükleyin ya da `h`/`l` doygunluk, `j`/`k` parlaklık (`HJKL` kaba), `t`/`T` ton, `a`/`A` alfa; `<CR>` özgün biçimde yazar, `q`/`<Esc>` vazgeçer.

Görsel git karşılaştırması: `:Nvgui diff [rev1] [rev2] [dosya]` (varsayılan HEAD ↔ çalışma ağacı, geçerli dosya; PNG, JPEG, WebP, GIF ilk kare, SVG, PDF). `1` yan yana, `2` kaydırıcı (fareyle sürükle, `h`/`l`), `3` fark (`+`/`-` eşik), `<Tab>` döner; `hjkl`/oklar gezdirir, `z`/`Z` (yan yana ve kaydırıcıda `+`/`-`) yakınlaştırır, `0` sığdırır, PDF sayfaları `J`/`K`, `q` kapatır. Takip edilmeyen dosyaya `mv` ile taşıma yeniden adlandırma sayılmaz; `git mv` sayılır.

Pencere: `<F11>` ya da `:Nvgui fullscreen [on|off]` tam ekran, `<S-F11>` ya da `:Nvgui zoom` bölmeyi tüm pencereye yayar ve geri alır (uygulama odaktayken de çalışır). `<C-+>`/`<C-->`/`<C-0>` yazı boyutu; kalıcı font için `vim.o.guifont = "Fira Code:h14"`. Tuşlar: `keys = { fullscreen = "<F11>", zoom = "<S-F11>", font_larger = { "<C-+>", "<C-=>" }, font_smaller = "<C-->", font_reset = "<C-0>" }`, `false` kapatır. Komut satırında `--fullscreen`.

Uzak oturum: `nvgui --connect efeserver` (ssh takma adı ya da `[kullanıcı@]sunucu[:port]`). İkinci sözcük oturum adıdır, verilmezse `0`: `nvgui --connect efeserver api --dir projeler/api`. Oturum varsa ona bağlanır, yoksa açar. Bağlantı koparsa kendiliğinden yeniden bağlanır; pencereyi kapatmak oturumu bitirmez, `:qa` bitirir. `--list-sessions` sunucudakileri listeler.

- **Tam:** iki tarafta `waypipe`, sunucuda nvgui ve bir Vulkan sürücüsü (yazılımsal da olur) gerekir. Uygulamalar, resim ve PDF sunucuda çalışır. Zip paketinden `nvgui --connect efeserver --install` bu sürümü sunucuda `~/opt/nvgui` altına kurar ya da günceller. Ses taşınmaz.
- **Düz:** bunlardan biri eksikse nedenini yazar ve [nvssh](https://github.com/efex50/nvssh) gibi çalışır: sunucuda `nvim` yeter, pencereyi yerel nvgui çizer, gömülü uygulama yoktur. Aynı adlı canlı bir nvssh oturumu varsa ona bağlanır. `--ui-only` bu yolu zorlar.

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

## Fedora paketi

`scripts/rpm` Fedora 44 ve 45 için `target/rpm` altında RPM üretir: `sudo dnf install ./target/rpm/nvgui-*.fc44.x86_64.rpm`. Neovim, mpv, ffmpeg ve waypipe Fedora'nın depolarından gelir.

## Lisans

[GPL-3.0-or-later](LICENSE). Pakette gelen PDFium kendi lisansıyla dağıtılır (`share/licenses/pdfium`).
