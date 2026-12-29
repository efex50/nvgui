# Canvas SDK: kendi çizen eklenti

Grafik çizen eklenti iki parçadır: Neovim tarafında küçük bir Lua eklentisi ve ayrı bir **üretici** süreç. nvgui üreticiye paylaşılan bellek tamponları verir, girdiyi iletir; aradaki iletileri yorumlamaz.

SDK `python/nvgui_canvas/` altındadır: Python 3.10+, yalnız standart kitaplık. Kurulu pakette `…/share/nvgui/python`. Pillow varsa metin TrueType ile, yoksa gömülü bitmap yazı tipiyle (ASCII ve Türkçe harfler) çizilir.

## En küçük örnek

```python
from nvgui_canvas import Canvas, Painter

with Canvas() as canvas:
    for ev in canvas.events():
        if ev.type in ("configure", "visible"):
            buf = canvas.acquire()          # görünmüyorsa None
            if buf is not None:
                paint = Painter.for_canvas(canvas, buf)
                paint.clear((20, 20, 30))
                paint.text(20, 20, "Merhaba", (240, 240, 240), size=22)
                canvas.commit()
```

```lua
require("nvgui").canvas({ script = "/yol/betik.py" })
```

`script=` betiği `python3` ile (ya da `python = "..."`) başlatır ve SDK'yı `PYTHONPATH`'e ekler; kabuk kullanılmaz. `args`, `name`, `cwd`, `placement` ayrıca verilebilir. SDK'yı Lua olmadan kullanmak için `PYTHONPATH`'i kendiniz ayarlayın.

Tam örnekler: [`examples/python-canvas/main.py`](../examples/python-canvas/main.py) (çizim, fare, klavye, boyutlanma) ve [`examples/lua-plugin/`](../examples/lua-plugin/) (eklenti, iletiler, istek/yanıt).

## `Canvas`

| Üye | Anlamı |
|---|---|
| `size`, `scale` | Pencerenin fiziksel pikseli ve ölçek; kurucudan sonra geçerli |
| `visible`, `focused` | Görünürlük ve klavye odağı |
| `acquire(timeout=None)` | Yazılabilir `memoryview` (`stride × yükseklik`). Görünmüyorsa hemen `None`; boş tampon yoksa bekler, süre dolarsa `None` |
| `buffer_size`, `stride` | Son tamponun boyutu ve satır baytı |
| `commit(damage=None)` | Kareyi gösterir; `damage`: `(x, y, gen, yük)` listesi, `None` tüm kare |
| `events()`, `poll(timeout)` | Engelleyen döngü ve tek olay |
| `aevents()`, `fileno()` | asyncio; `fileno()` bekleyen olay varken okunabilir |
| `send_message(data)`, `reply(ev, data)` | Lua'ya ileti ve istek yanıtı |
| `close()` | Eşlemeleri ve FD'leri bırakır (`with` bunu yapar) |

Tampon piksel başına 4 bayttır (`format="rgba8"` varsayılan, `"bgra8"` de olur). İçerik önceki karelerden kalmış olabilir; her karede gereken alanı yeniden çizin. numpy ve Pillow ile ek kopya gerekmez:

```python
pixels = np.frombuffer(buf, np.uint8).reshape(h, w, 4)
image = Image.frombuffer("RGBA", (w, h), buf, "raw", "RGBA", canvas.stride, 1)  # salt okuma
```

cairo ile `format="bgra8", alpha="premultiplied"` seçip `cairo.ImageSurface.create_for_data(buf, cairo.FORMAT_ARGB32, w, h, canvas.stride)` kullanılır. Bu görünümleri `commit`'ten sonra kullanmayın: tampon artık nvgui'nindir.

## Olaylar

| `ev.type` | Alanlar |
|---|---|
| `configure` | `width`, `height`, `scale` |
| `visible` | `visible` |
| `pointer` | `kind` (`motion`/`press`/`release`/`leave`), `x`, `y`, `button`, `shift` `ctrl` `alt` `logo` |
| `scroll` | `x`, `y`, `dx`, `dy` (piksel, artı aşağı), değiştiriciler |
| `key` | `key` (xkb adı), `text`, `pressed`, `repeat`, `code`, değiştiriciler |
| `focus` | `focused` |
| `message` | `data` (bytes), `text`, `request` |
| `viewport` | `scroll_x`, `scroll_y`, `zoom`, `width`, `height` |
| `close` | döngü biter |

Tuşlar yalnızca canvas'ın **içindeyken** (`i` ya da `<CR>`) gelir; `Esc Esc` ile çıkılır. İşaretçi ve tekerlek her zaman gelir; sürükleme görünümü kaydırmaz.

## Lua tarafı

```lua
local canvas = require("nvgui").canvas({
  script = "producer.py",
  on_error = function(state, info) vim.notify(state .. " " .. tostring(info.error or info.code)) end,
})
canvas:send("merhaba")
canvas:on("message", function(data) end)
canvas:request("soru", function(err, data) end, { timeout = 5000 })
```

`request` geri çağrısı tam bir kez çalışır: yanıt, `zaman aşımı`, ya da üretici sonlandığında hata. `on_error` (veya `canvas:on("error", fn)`) üretici başlayamazsa, protokol hatasında ve sıfırdan farklı çıkış kodunda çağrılır. Üreticinin stderr çıktısı (Python izleri dahil) nvgui günlüğüne yazılır.

## Protokol sürümü

SDK sürüm 2 konuşur (işaretçi, tekerlek, odak). Sürüm 1 üreticileri (`nvgui-ipc` Rust istemcisi) aynen çalışır. Uyuşmazlıkta `ProtocolVersionError` iki sürümü (`sdk_version`, `server_version`) ve çözümü söyler. Sürüm 2'den önceki bir nvgui sürümünü bildirmeden bağlantıyı kapatır; bu durumda `server_version` `None` olur.

Kablo biçimi: `u32 LE uzunluk + msgpack dizisi`, tamponlar `SCM_RIGHTS` ile gelen mühürlü `memfd`'lerdir; ayrıntı `crates/ipc/src/wire.rs`.

## Sınama

```sh
cd python && python3 -m unittest                  # sahte sunucu
scripts/host cargo test -p nvgui-ipc              # gerçek CanvasServer
scripts/dev tests/e2e/all.sh pycanvas             # pencerede
```
