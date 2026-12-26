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

Resimler: `:Nvgui image [dosya]` ya da resim dosyasını açmak yeterli (PNG, JPEG, WebP, GIF, BMP; SVG metin olarak açılır, komutla görüntülenir). `0` sığdırır, `1` %100, `+`/`-` ve `hjkl`/oklar gezdirir. Telescope önizlemesi: `require('telescope').load_extension('nvgui')`. Ayar: `image = { auto_open = true, telescope = true }`. Başka eklentiler `require('nvgui.image').attach(win, yol)` kullanır.

Uzak oturum: `nvgui --connect ssh://sunucu/is`. İki tarafta `waypipe`, sunucuda ayrıca nvgui (`~/opt/nvgui`, `PATH` ya da `--remote-nvgui <yol>`) gerekir. Uygulamalar sunucuda çalışır; bağlantı koparsa kendiliğinden yeniden bağlanır, pencereyi kapatmak oturumu bitirmez. Ses taşınmaz.

Ayarlar (`init.lua`):

```lua
pcall(function()
  require("nvgui").setup({ escape = { "<Esc><Esc>" }, escape_timeout = 300 })
end)
```

## Derleme

```sh
scripts/dev cargo test --workspace   # podman, ek kurulum gerekmez
```

Host'ta `scripts/host cargo ...` kullanın; `libxkbcommon-devel` kurulu değilse link için geçici bir bağ üretir.

Gerçek pencere kabul testleri (ekransız Sway, podman içinde):

```sh
scripts/dev cargo build --workspace && scripts/dev tests/e2e/all.sh
```
