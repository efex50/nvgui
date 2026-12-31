"""Örnek galeri: solda dosya listesi, sağda önizleme, `?` yardım, Space oynat/duraklat, q çıkış."""

from __future__ import annotations

import sys
from pathlib import Path

from textual.app import App, ComposeResult
from textual.containers import Horizontal, Vertical
from textual.screen import ModalScreen
from textual.widgets import Footer, Label, ListItem, ListView, Static

from textual_nvgui import NvguiImage, NvguiVideo

IMAGE_EXTS = {".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"}
VIDEO_EXTS = {".mkv", ".mp4", ".webm", ".mov", ".avi"}


class YardimEkrani(ModalScreen[None]):
    """Önizlemenin üstünde açılan yardım penceresi."""

    # Not: Textual'da ModalScreen'in varsayılan `background: $background 60%` stili
    # alttaki yer tutucu hücreleri silmez, yalnız zemin rengini koyulaştırır.
    # nvgui pencereyi opak çiziyorsa dış alan da boyanabilir; tam örtmek için opak zemin ver.
    DEFAULT_CSS = """
    YardimEkrani {
        align: center middle;
        background: $background 60%;
    }
    #yardim-kutu {
        width: 40;
        height: auto;
        padding: 1 2;
        border: round $primary;
        background: $surface;
    }
    """

    BINDINGS = [
        ("escape", "dismiss", "Kapat"),
        ("question_mark", "dismiss", "Kapat"),
        ("q", "dismiss", "Kapat"),
    ]

    def compose(self) -> ComposeResult:
        yield Static(
            "Kısayollar\n\n"
            "  Yukarı/Aşağı  dosya seç\n"
            "  Space         oynat / duraklat\n"
            "  ?             bu yardım\n"
            "  q             çıkış",
            id="yardim-kutu",
        )


class GaleriApp(App[None]):
    CSS = """
    #liste {
        width: 28;
        border-right: solid $primary;
    }
    #onizleme-alani {
        width: 1fr;
        height: 1fr;
    }
    #durum {
        height: 1;
        padding: 0 1;
        background: $panel;
    }
    NvguiImage, NvguiVideo {
        width: 1fr;
        height: 1fr;
    }
    """

    BINDINGS = [
        ("q", "quit", "Çıkış"),
        ("space", "toggle_video", "Oynat/Duraklat"),
        ("question_mark", "yardim", "Yardım"),
    ]

    def __init__(self, dizin: Path) -> None:
        super().__init__()
        self._dosyalar = sorted(
            p
            for p in dizin.iterdir()
            if p.is_file() and p.suffix.lower() in (IMAGE_EXTS | VIDEO_EXTS)
        ) if dizin.is_dir() else []

    def compose(self) -> ComposeResult:
        with Horizontal():
            items = [ListItem(Label(p.name)) for p in self._dosyalar]
            yield ListView(*items, id="liste")
            with Vertical(id="onizleme-alani"):
                yield NvguiImage("", alt="Dosya seçin", id="resim")
                yield Static("Hazır", id="durum")
        yield Footer()

    async def on_list_view_highlighted(self, event: ListView.Highlighted) -> None:
        index = event.list_view.index
        if index is None or index >= len(self._dosyalar):
            return
        yol = self._dosyalar[index]
        durum = self.query_one("#durum", Static)
        alan = self.query_one("#onizleme-alani", Vertical)
        if yol.suffix.lower() in VIDEO_EXTS:
            mevcut = alan.query("NvguiVideo")
            if mevcut:
                mevcut.first(NvguiVideo).path = yol
            else:
                for w in list(alan.query("NvguiImage")):
                    await w.remove()
                await alan.mount(NvguiVideo(yol, alt=yol.name), before=durum)
        else:
            mevcut = alan.query("NvguiImage")
            if mevcut:
                mevcut.first(NvguiImage).path = yol
            else:
                for w in list(alan.query("NvguiVideo")):
                    await w.remove()
                await alan.mount(NvguiImage(yol, alt=yol.name), before=durum)
        durum.update(yol.name)

    def action_toggle_video(self) -> None:
        videolar = self.query(NvguiVideo)
        if videolar:
            videolar.first().toggle()

    def action_yardim(self) -> None:
        self.push_screen(YardimEkrani())

    def on_nvgui_video_status(self, event: NvguiVideo.Status) -> None:
        durum = "duraklatıldı" if event.paused else "oynatılıyor"
        self.query_one("#durum", Static).update(
            f"{event.time:.1f} / {event.duration:.1f} sn ({durum})"
        )

    def on_nvgui_video_ended(self) -> None:
        self.query_one("#durum", Static).update("Video bitti")

    def on_nvgui_image_failed(self, event: NvguiImage.Failed) -> None:
        self.query_one("#durum", Static).update(f"Hata: {event.message}")

    def on_nvgui_video_failed(self, event: NvguiVideo.Failed) -> None:
        self.query_one("#durum", Static).update(f"Hata: {event.message}")


if __name__ == "__main__":
    hedef = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(".")
    GaleriApp(hedef).run()
