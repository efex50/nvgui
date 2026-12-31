# ratatui-nvgui

Neovim `:terminal` içinde çalışan ratatui programlarında nvgui resim ve video
yüzeyleri göstermek için kütüphane. nvgui bağlı değilse hücrelere ortalanmış ve
kırpılmış `alt` metni çizilir.

## Kurulum

`Cargo.toml` dosyanıza git bağımlılığı olarak ekleyin:

```toml
[dependencies]
ratatui = "0.30"
ratatui-nvgui = { git = "https://github.com/efex50/nvgui" }
```

## Örnek

```rust
use ratatui::crossterm::event::{self, Event, KeyCode};
use ratatui::style::Color;
use ratatui_nvgui::Nvgui;
use std::time::Duration;

fn main() -> std::io::Result<()> {
    let gui = Nvgui::connect();
    let kapak = gui.image("kapak.jpg");
    let mut dirty = true;
    ratatui::run(|terminal| loop {
        if dirty || gui.changed() {
            dirty = false;
            terminal.draw(|f| {
                let widget = kapak.widget().alt("kapak").background(Color::Rgb(20, 20, 24));
                f.render_widget(widget, f.area());
            })?;
        }
        if event::poll(Duration::from_millis(50))?
            && matches!(event::read()?, Event::Key(k) if k.code == KeyCode::Char('q'))
        {
            break Ok(());
        }
    })
}
```

## Başlatma

Neovim içinde programı başlatmak için:

```lua
require("nvgui.app").run({ "program" })
```

Örnek galeriyi çalıştırmak için:

```sh
cargo run -p ratatui-nvgui --example galeri -- /resimler/dizini
```

## Sınırlar

- İstemci başına en çok 111 canlı yüzey (`id` `1..=111`); sonrası `alt` çizer.
- Yüzey alanı en çok 112 satır ve 2000 sütundur; aşan kısım kesilir.
- Yüzeylerin üstüne çizilen widget'lar (ör. `Clear` + `Paragraph`) opak olarak
  resmi örter; yarı saydamlık yoktur.
- `$NVIM` yoksa, modül yüklü değilse veya bağlantı koparsa hata dönmez; `alt`
  metni gösterilir.
- Göreli yollar `current_dir` üzerinden mutlak yola çevrilir.

## Lisans

[MIT](LICENSE). nvgui'nin kendisi GPL-3.0-or-later lisanslıdır; bu kütüphane onunla yalnız soket üzerinden konuşur.
