# textual-nvgui

Textual uygulamalarında Neovim `:terminal` üzerinden nvgui ile resim ve video göstermek için bileşenler.
Yalnız `textual>=1.0` bağımlılığı vardır; `msgpack` gerekmez (Python 3.10+).

## Kurulum

```sh
pip install "git+https://github.com/efex50/nvgui.git#subdirectory=bindings/textual-nvgui"
```

## Kullanım

```python
from textual.app import App, ComposeResult
from textual_nvgui import NvguiImage, NvguiVideo

class Uygulama(App):
    CSS = """
    NvguiImage { width: 40; height: 20; }
    NvguiVideo { width: 40; height: 20; }
    """

    def compose(self) -> ComposeResult:
        yield NvguiImage("kapak.jpg", alt="kapak", id="kapak")
        yield NvguiVideo("film.mkv", alt="film", paused=False, volume=100, id="video")

    def on_nvgui_video_status(self, event: NvguiVideo.Status) -> None:
        self.sub_title = f"{event.time:.1f} / {event.duration:.1f} sn"

    def on_nvgui_video_ended(self) -> None:
        self.sub_title = "bitti"

    def on_nvgui_image_failed(self, event: NvguiImage.Failed) -> None:
        self.sub_title = event.message
```

Neovim içinde çalıştırma:

```lua
require("nvgui.app").run({ "python3", "app.py" })
```

Örnek galeri: `bindings/textual-nvgui/examples/galeri.py` (`?` yardım, `Space` oynat/duraklat, `q` çıkış).

## Sınırlar

- Uygulama başına en çok 111 eşzamanlı yüzey (`id` 1..111); dolduğunda sonraki bileşenler `alt` metnini gösterir.
- Yüzey boyutu en çok 112 satır × 2000 sütundur; fazlası boş bırakılır.
- `$NVIM` yoksa, sokete bağlanılamıyorsa, sunucu koparsa veya `attached=false` ise hata vermeden ortalı `alt` metni çizilir.
- `ModalScreen`'in varsayılan yarı saydam zemini (`background: $background 60%`) yer tutucu hücreleri silmez, yalnız zemin rengini koyulaştırır; kutunun opak içi işaretleri örter.
- Çizim sırasında soket beklenmez; `set`/`video`/`remove`/`bye` bildirimleri Textual'ın asyncio döngüsünde gönderilir.
- Yüzey üstünden kopyalanan metne yer tutucu karakterler (`U+10EEEE` ve birleşik işaretler) karışabilir.

## Lisans

[MIT](LICENSE). nvgui'nin kendisi GPL-3.0-or-later lisanslıdır; bu kütüphane onunla yalnız soket üzerinden konuşur.
