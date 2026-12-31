"""textual-nvgui testleri: sözleşme, yer tutucu kodlama, kırpma, yaşam döngüsü ve hata hâlleri."""

from __future__ import annotations

import asyncio
import os
from typing import Any

from fake_nvim import FakeNvimServer, expected_cell, render_screen_strips
from textual.app import App, ComposeResult
from textual.containers import Container
from textual.screen import ModalScreen
from textual.widgets import Static

from textual_nvgui import NvguiImage, NvguiVideo
from textual_nvgui._msgpack import Ext, pack, unpack, unpack_one


def _run(coro: Any, timeout: float = 10.0) -> Any:
    return asyncio.run(asyncio.wait_for(coro, timeout=timeout))


def test_msgpack_roundtrip_ve_ext() -> None:
    obj = {"a": 1, "b": -30, "c": True, "d": False, "e": None, "f": [1.5, b"xy", "türkçe"]}
    assert unpack(pack(obj)) == obj
    ext_bytes = bytes([0xD4, 0, 42])  # fixext1 (Neovim Buffer)
    val, pos = unpack_one(ext_bytes)
    assert val == Ext(0, b"*")
    assert pos == 3


def test_yer_tutucu_tam_kod_noktalari(monkeypatch: Any) -> None:
    async def body() -> None:
        server = FakeNvimServer(chan=9, attached=True)
        await server.start()
        monkeypatch.setenv("NVIM", server.sock_path)
        try:
            class A(App[None]):
                CSS = """
                #img { width: 120; height: 3; }
                """

                def compose(self) -> ComposeResult:
                    yield NvguiImage("kapak.jpg", alt="kapak", id="img")

            app = A()
            async with app.run_test(size=(120, 4)) as pilot:
                sets = await server.wait_for("set", 1)
                await pilot.pause()
                img = app.query_one("#img", NvguiImage)
                assert img.attached is True
                surf_id = sets[0]["id"]
                assert sets[0]["chan"] == 9
                assert sets[0]["kind"] == "image"
                assert sets[0]["path"] == os.path.abspath("kapak.jpg")
                assert sets[0]["rows"] == 3
                assert sets[0]["cols"] == 120
                assert sets[0]["background"].startswith("#") and len(sets[0]["background"]) == 7

                for row in range(3):
                    line = img.render_line(row)
                    assert line.cell_length == 120
                    expected = "".join(expected_cell(surf_id, row, col) for col in range(120))
                    assert line.text == expected
                    # col=112 sınırını ayrıca doğrula
                    assert [ord(ch) for ch in expected[112 * 5 : 113 * 5]] == [
                        0x10EEEE,
                        0x0300 + surf_id,
                        0x0300 + row,
                        0x0300 + 1,
                        0x0300 + 0,
                    ]
            await server.wait_for("bye", 1)
            assert server.by_name("bye")[0] == {"chan": 9}
        finally:
            await server.stop()

    _run(body())


def test_kirpma_ve_ustte_widget(monkeypatch: Any) -> None:
    async def body() -> None:
        server = FakeNvimServer(attached=True)
        await server.start()
        monkeypatch.setenv("NVIM", server.sock_path)
        try:
            class HelpModal(ModalScreen[None]):
                DEFAULT_CSS = """
                HelpModal { align: left top; background: $background 60%; }
                #box { width: 4; height: 2; background: red; }
                """

                def compose(self) -> ComposeResult:
                    yield Static("Yard", id="box")

            class A(App[None]):
                CSS = """
                Screen { layers: base top; }
                #sol { dock: left; width: 4; height: 100%; background: blue; }
                #kaydir { width: 10; height: 5; overflow: auto auto; layer: base; }
                #img { width: 12; height: 8; border: solid green; padding: 1; background: #203040; }
                #ust { layer: top; width: 4; height: 2; offset: 6 1; background: yellow; }
                """

                def compose(self) -> ComposeResult:
                    yield Static("SOL", id="sol")
                    with Container(id="kaydir"):
                        yield NvguiImage("a.png", alt="a", id="img")
                    yield Static("UST!", id="ust")

            app = A()
            async with app.run_test(size=(30, 10)) as pilot:
                sets = await server.wait_for("set", 1)
                surf_id = sets[0]["id"]
                await pilot.pause()

                # border(1)+padding(1) sonrası content_size = 12-4=8, 8-4=4
                assert sets[0]["cols"] == 8
                assert sets[0]["rows"] == 4
                assert sets[0]["background"] == "#203040"

                # Kaydır: border+padding+1 satır ve +1 sütun içeri
                app.query_one("#kaydir", Container).scroll_to(3, 3, animate=False)
                await pilot.pause()
                strips = render_screen_strips(app)
                # dock: left genişliği 4 olduğu için x=0..3 kırpılır (col=1..4 gizlenir), x=4'te row=1, col=5..7 görünür
                assert strips[0].text.startswith("SOL ")
                pos = strips[0].text.index("\U0010eeee")
                assert strips[0].text[pos : pos + 15] == (
                    expected_cell(surf_id, 1, 5)
                    + expected_cell(surf_id, 1, 6)
                    + expected_cell(surf_id, 1, 7)
                )
                # Üstteki opak #ust katmanı o hücrelerde işaretleri örtmeli
                assert "UST!" in strips[1].text

                # ModalScreen yarı saydam arka plan işareti koruyup zemin rengini koyulaştırır
                app.push_screen(HelpModal())
                await pilot.pause()
                mstrips = render_screen_strips(app)
                assert "Yard" in mstrips[0].text
                assert "\U0010eeee" in mstrips[0].text
                bg_set = {
                    seg.style.bgcolor.name
                    for seg in mstrips[0]
                    if "\U0010eeee" in seg.text and seg.style and seg.style.bgcolor
                }
                assert bg_set and "#203040" not in bg_set
        finally:
            await server.stop()

    _run(body())


def test_boyut_degisince_tek_set_ve_tema_zemini(monkeypatch: Any) -> None:
    async def body() -> None:
        server = FakeNvimServer(attached=True)
        await server.start()
        monkeypatch.setenv("NVIM", server.sock_path)
        try:
            class A(App[None]):
                CSS = """
                #img { width: 1fr; height: 1fr; border: solid white; padding: 1; background: $surface; }
                """

                def compose(self) -> ComposeResult:
                    yield NvguiImage("r.png", alt="r", id="img")

            app = A()
            async with app.run_test(size=(24, 12)) as pilot:
                sets = await server.wait_for("set", 1)
                await pilot.pause()
                assert len(server.by_name("set")) == 1
                assert sets[0]["cols"] == 20
                assert sets[0]["rows"] == 8
                eski_bg = sets[0]["background"]

                await pilot.resize_terminal(30, 14)
                await pilot.pause()
                sets = await server.wait_for("set", 2)
                await pilot.pause()
                assert len(server.by_name("set")) == 2
                assert sets[1]["cols"] == 26
                assert sets[1]["rows"] == 10

                # Tema değişince yeni zemin rengi gönderilmeli
                app.theme = "textual-light"
                await pilot.pause()
                sets = await server.wait_for("set", 3)
                assert sets[2]["background"] != eski_bg
        finally:
            await server.stop()

    _run(body())


def test_remove_ve_id_yeniden_kullanimi_ve_havuz_siniri(monkeypatch: Any) -> None:
    async def body() -> None:
        server = FakeNvimServer(attached=True)
        await server.start()
        monkeypatch.setenv("NVIM", server.sock_path)
        try:
            class A(App[None]):
                CSS = """
                NvguiImage { width: 6; height: 1; }
                """

                def compose(self) -> ComposeResult:
                    for i in range(112):
                        yield NvguiImage(f"f{i}.png", alt="dolu", id=f"i{i}")

            app = A()
            async with app.run_test(size=(10, 120)) as pilot:
                sets = await server.wait_for("set", 111)
                await pilot.pause()
                assert len(sets) == 111
                assert {s["id"] for s in sets} == set(range(1, 112))

                overflow = app.query_one("#i111", NvguiImage)
                assert "\U0010eeee" not in overflow.render_line(0).text
                assert "dolu" in overflow.render_line(0).text

                # id=1'i kaldır, yeni widget aynı id'yi almalı
                first = app.query_one("#i0", NvguiImage)
                await first.remove()
                removes = await server.wait_for("remove", 1)
                assert removes[0]["id"] == 1

                yeni = NvguiImage("yeni.png", alt="yeni", id="yeni")
                await app.mount(yeni)
                sets = await server.wait_for("set", 112)
                assert sets[111]["id"] == 1
        finally:
            await server.stop()

    _run(body())


def test_path_degisimi_ve_hata_ve_ready(monkeypatch: Any) -> None:
    async def body() -> None:
        server = FakeNvimServer(attached=True)
        await server.start()
        monkeypatch.setenv("NVIM", server.sock_path)
        try:
            errors: list[str] = []

            class A(App[None]):
                CSS = "#img { width: 12; height: 3; }"

                def compose(self) -> ComposeResult:
                    yield NvguiImage("a.jpg", alt="yedek", id="img")

                def on_nvgui_image_failed(self, event: NvguiImage.Failed) -> None:
                    errors.append(event.message)

            app = A()
            async with app.run_test(size=(20, 6)) as pilot:
                sets = await server.wait_for("set", 1)
                surf_id = sets[0]["id"]
                await server.send_event({"event": "error", "id": surf_id, "message": "dosya yok"})
                await pilot.pause()
                assert errors == ["dosya yok"]
                img = app.query_one("#img", NvguiImage)
                assert img.render_line(1).text.strip() == "yedek"

                # ready hatayı temizler
                await server.send_event({"event": "ready", "id": surf_id})
                await pilot.pause()
                assert "\U0010eeee" in img.render_line(1).text

                # path değişimi aynı id ile yeni set gönderir ve hatayı temizler
                await server.send_event({"event": "error", "id": surf_id, "message": "yine"})
                await pilot.pause()
                assert img.render_line(1).text.strip() == "yedek"
                img.path = "b.jpg"
                sets = await server.wait_for("set", 2)
                await pilot.pause()
                assert sets[1]["id"] == surf_id
                assert sets[1]["path"] == os.path.abspath("b.jpg")
                assert "\U0010eeee" in img.render_line(1).text
        finally:
            await server.stop()

    _run(body())


def test_attached_false_alt_ve_gecis(monkeypatch: Any) -> None:
    async def body() -> None:
        server = FakeNvimServer(attached=False)
        await server.start()
        monkeypatch.setenv("NVIM", server.sock_path)
        try:
            class A(App[None]):
                CSS = "#img { width: 11; height: 3; }"

                def compose(self) -> ComposeResult:
                    yield NvguiImage("a.png", alt="kapak", id="img")

            app = A()
            async with app.run_test(size=(20, 6)) as pilot:
                await server.wait_for("hello", 1)
                await pilot.pause()
                img = app.query_one("#img", NvguiImage)
                assert img.attached is False
                assert img.render_line(1).text == "   kapak   "
                assert "\U0010eeee" not in img.render_line(0).text

                await server.send_event({"event": "attached", "attached": True})
                await pilot.pause()
                assert img.attached is True
                assert "\U0010eeee" in img.render_line(1).text

                await server.send_event({"event": "attached", "attached": False})
                await pilot.pause()
                assert img.attached is False
                assert img.render_line(1).text == "   kapak   "
        finally:
            await server.stop()

    _run(body())


def test_video_denetimleri_ve_olaylar(monkeypatch: Any) -> None:
    async def body() -> None:
        server = FakeNvimServer(attached=True)
        await server.start()
        monkeypatch.setenv("NVIM", server.sock_path)
        try:
            statuses: list[tuple[float, float, bool]] = []
            ended: list[bool] = []

            class A(App[None]):
                CSS = "#v { width: 16; height: 4; }"

                def compose(self) -> ComposeResult:
                    yield NvguiVideo("film.mkv", alt="film", paused=True, volume=80, id="v")

                def on_nvgui_video_status(self, event: NvguiVideo.Status) -> None:
                    statuses.append((event.time, event.duration, event.paused))

                def on_nvgui_video_ended(self) -> None:
                    ended.append(True)

            app = A()
            async with app.run_test(size=(20, 6)) as pilot:
                sets = await server.wait_for("set", 1)
                assert sets[0]["kind"] == "video"
                assert sets[0]["paused"] is True
                assert sets[0]["volume"] == 80
                surf_id = sets[0]["id"]

                vid = app.query_one("#v", NvguiVideo)
                vid.play()
                vid.toggle()
                vid.seek(12.5)
                vid.seek_by(-3)
                vid.volume = 150
                vids = await server.wait_for("video", 5)
                assert vids[0] == {"chan": 7, "id": surf_id, "pause": False}
                assert vids[1] == {"chan": 7, "id": surf_id, "pause": True}
                assert vids[2] == {"chan": 7, "id": surf_id, "seek": 12.5, "relative": False}
                assert vids[3] == {"chan": 7, "id": surf_id, "seek": -3.0, "relative": True}
                assert vids[4] == {"chan": 7, "id": surf_id, "volume": 100}

                await server.send_event({
                    "event": "video",
                    "id": surf_id,
                    "time": 4.2,
                    "duration": 60.0,
                    "paused": False,
                    "ended": True,
                })
                await pilot.pause()
                assert statuses == [(4.2, 60.0, False)]
                assert ended == [True]
                assert vid.paused is False
        finally:
            await server.stop()

    _run(body())


def test_sunucu_olunce_ve_nvim_yokken_ve_hello_hata(monkeypatch: Any) -> None:
    async def no_env() -> None:
        monkeypatch.delenv("NVIM", raising=False)

        class A(App[None]):
            CSS = "#img { width: 9; height: 3; }"

            def compose(self) -> ComposeResult:
                yield NvguiImage("a.jpg", alt="yok", id="img")

        app = A()
        async with app.run_test(size=(12, 4)) as pilot:
            await pilot.pause()
            img = app.query_one("#img", NvguiImage)
            assert img.attached is False
            assert img.render_line(1).text == "   yok   "

    async def hello_rpc_err() -> None:
        server = FakeNvimServer(hello_error="modül yok")
        await server.start()
        monkeypatch.setenv("NVIM", server.sock_path)
        try:
            class A(App[None]):
                CSS = "#img { width: 9; height: 3; }"

                def compose(self) -> ComposeResult:
                    yield NvguiImage("a.jpg", alt="kapali", id="img")

            app = A()
            async with app.run_test(size=(12, 4)) as pilot:
                await server.wait_for("hello", 1)
                await pilot.pause()
                img = app.query_one("#img", NvguiImage)
                assert img.attached is False
                assert img.render_line(1).text.strip() == "kapali"
        finally:
            await server.stop()

    async def server_dies() -> None:
        server = FakeNvimServer(attached=True)
        await server.start()
        monkeypatch.setenv("NVIM", server.sock_path)
        try:
            class A(App[None]):
                CSS = "#img { width: 9; height: 3; }"

                def compose(self) -> ComposeResult:
                    yield NvguiImage("a.jpg", alt="koptu", id="img")

            app = A()
            async with app.run_test(size=(12, 4)) as pilot:
                await server.wait_for("set", 1)
                await pilot.pause()
                img = app.query_one("#img", NvguiImage)
                assert img.attached is True
                await server.kill_clients()
                await pilot.pause()
                await asyncio.sleep(0.05)
                await pilot.pause()
                assert img.attached is False
                assert img.render_line(1).text.strip() == "koptu"
        finally:
            await server.stop()

    _run(no_env())
    _run(hello_rpc_err())
    _run(server_dies())


def test_parcali_okuma_ve_sunucu_istegi(monkeypatch: Any) -> None:
    async def body() -> None:
        server = FakeNvimServer(attached=True, fragment_size=1)
        await server.start()
        monkeypatch.setenv("NVIM", server.sock_path)
        try:
            class A(App[None]):
                CSS = "#img { width: 10; height: 2; }"

                def compose(self) -> ComposeResult:
                    yield NvguiImage("p.png", alt="parca", id="img")

            app = A()
            async with app.run_test(size=(12, 4)) as pilot:
                sets = await server.wait_for("set", 1)
                surf_id = sets[0]["id"]
                await pilot.pause()
                img = app.query_one("#img", NvguiImage)
                assert img.attached is True
                assert img.render_line(0).text == "".join(expected_cell(surf_id, 0, c) for c in range(10))

                # Sunucudan gelen istek hata yanıtıyla dönmeli
                await server.send_request(42, "bilinmeyen", [])
                await asyncio.wait_for(server.response_event.wait(), timeout=5.0)
                assert len(server.responses) == 1
                msgid, err, res = server.responses[0]
                assert msgid == 42
                assert err is not None
                assert res is None
        finally:
            await server.stop()

    _run(body())
