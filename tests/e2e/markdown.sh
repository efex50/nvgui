# Markdown: açılışta aynı pencerede önizleme; i/yaz/Esc/dd/Esc; çift tık; PDF.
SOCK="$XDG_RUNTIME_DIR/nvim-md.sock"
MD="$OUT/belge.md"
python3 - "$OUT/kirmizi.png" <<'PY'
import struct, sys, zlib
w, h = 200, 60
rows = b"".join(b"\0" + bytes((230, 20, 20)) * w for _ in range(h))
def chunk(t, d):
    return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
head = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)
PY
cat > "$MD" <<'DOC'
# Baslik Bir

![kutu](kirmizi.png)

Birinci paragraf metni burada yer alir.

$$E = mc^2$$

```mermaid
graph LR
  a[Bir] --> b[Iki]
```
DOC
cp "$MD" "$OUT/asil.txt"

nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" "$MD" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"

NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win

red() {
  python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/$1.ppm" red 0 0 1280 760 | cut -d, -f1
}
# Ekrandaki kırmızı piksel koşulu sağlayana kadar bekler: md_red <ad> <-gt|-lt> <sınır>
md_red() {
  i=0
  while :; do
    shot "$1"
    n="$(red "$1")"
    [ "$n" "$2" "$3" ] && { echo "$1: kırmızı=$n"; return 0; }
    i=$((i + 1))
    [ "$i" -lt 40 ] || { echo "BAŞARISIZ: $1 kırmızı=$n (beklenen $2 $3)" >&2; return 1; }
    sleep 0.2
  done
}
md_wait() {
  wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1"
}
PREVIEW="return require('nvgui.markdown').mode() == 'preview'"
TEXT="return require('nvgui.markdown').mode() == 'text'"

# 1) Açılınca önizleme; pencerede ve listede dosyanın kendisi.
md_wait "$PREVIEW"
md_red md_preview -gt 3000
md_wait "return vim.api.nvim_buf_get_name(0):match('belge%.md') ~= nil and #vim.fn.getbufinfo({buflisted = 1}) == 1"

# 2) i -> metin ve insert; yazılanlar buffer'a girer.
vkbd type i
md_wait "$TEXT"
md_red md_text -lt 100
vkbd type XYZ
vkbd key Escape
md_wait "return vim.api.nvim_get_mode().mode == 'n' and vim.fn.getline(1):match('^XYZ') ~= nil and require('nvgui.markdown').mode() == 'text'"

# 3) Metinde dd çalışır; ikinci Esc önizlemeye döner ve kaydedilmemiş değişiklik görünür.
vkbd type 3Gdd
md_wait "return vim.fn.search('kirmizi', 'nw') == 0"
vkbd key Escape
md_wait "$PREVIEW"
md_red md_removed -lt 100
[ "$(cat "$MD")" = "$(cat "$OUT/asil.txt")" ] || { echo "BAŞARISIZ: kaydedilmeden diske yazıldı" >&2; exit 1; }

# Metinden önizlemeye dönüş süresi: görsel silindiği için (300,200) beyaz olana kadar.
vkbd key Return
md_wait "$TEXT"
sleep 0.3
python3 - "$E2E_DIR/nvim_rpc.py" "$SOCK" <<'PY'
import subprocess, sys, time
def pixel():
    return subprocess.run(["grim", "-t", "ppm", "-g", "300,200 1x1", "-"], capture_output=True, check=True).stdout[-3]
assert pixel() < 100, "metin görünmüyor"
start = time.monotonic()
subprocess.run([sys.executable, sys.argv[1], sys.argv[2], "cmd", "Nvgui markdown"], check=True, stdout=subprocess.DEVNULL)
while pixel() < 200:
    assert time.monotonic() - start < 3, "önizleme gelmedi"
ms = (time.monotonic() - start) * 1000
print(f"önizlemeye dönüş (RPC + ekran görüntüsü dahil): {ms:.0f} ms")
assert ms < 250, "dönüş yavaş"
PY
md_wait "$PREVIEW"

# 4) Geri al ve dön.
vkbd key Return
md_wait "$TEXT"
vkbd type u
md_wait "return vim.fn.search('kirmizi', 'nw') > 0"
vkbd key Escape
md_wait "$PREVIEW"
md_red md_undo -gt 3000

# 5) Başlığa çift tık kaynak satırını metin olarak açar (en üstteki koyu metin).
CLICK="$(python3 - "$E2E_DIR" "$OUT/md_undo.ppm" <<'PY'
import sys
sys.path.insert(0, sys.argv[1])
from ppm_check import load_ppm
w, h, px = load_ppm(sys.argv[2])
def dark(x, y):
    o = (y * w + x) * 3
    return px[o] < 80 and px[o + 1] < 80 and px[o + 2] < 80
def white(x, y):
    o = (y * w + x) * 3
    return px[o] > 240 and px[o + 1] > 240 and px[o + 2] > 240
for y in range(20, h):
    xs = [x for x in range(40, 700) if dark(x, y) and white(x, y - 12)]
    if xs:
        print(xs[0] + 1, y + 6)
        sys.exit(0)
sys.exit("metin pikseli bulunamadı")
PY
)"
echo "tıklama noktası: $CLICK"
vkbd "click $CLICK left"
sleep 0.1
vkbd "click $CLICK left"
md_wait "return require('nvgui.markdown').mode() == 'text' and vim.api.nvim_win_get_cursor(0)[1] == 1"
md_red md_double -lt 100

# 6) PDF dışa aktarımı.
nvim_cmd "$SOCK" "Nvgui markdown export $OUT/cikti.pdf"
wait_for 30 test -s "$OUT/cikti.pdf"
head -c 4 "$OUT/cikti.pdf" | grep -q '%PDF' || { echo "BAŞARISIZ: PDF değil" >&2; exit 1; }
python3 - "$OUT/cikti.pdf" <<'PY'
import re, sys, zlib
data = open(sys.argv[1], "rb").read()
parts = [data]
for m in re.finditer(rb"stream\r?\n", data):
    try:
        parts.append(zlib.decompressobj().decompress(data[m.end():]))
    except zlib.error:
        pass
boxes = [m.split() for p in parts for m in re.findall(rb"/MediaBox\s*\[([^\]]*)\]", p)]
assert boxes, "MediaBox bulunamadı"
assert all(abs(float(b[3]) - 841.89) < 1 for b in boxes), f"PDF A4 değil: {boxes}"
PY

# 7) Önizlemede düzenleme tuşları gizli metni değiştirmez (gerçek tuşlar).
vkbd key Escape
md_wait "$PREVIEW"
md_wait "_G.tick = vim.b.changedtick return true"
for seq in dd ciw vip x p u dw; do
  vkbd type "$seq"
done
sleep 0.5
md_wait "return vim.b.changedtick == _G.tick and vim.api.nvim_get_mode().mode == 'n' and require('nvgui.markdown').mode() == 'preview' and vim.bo.modifiable"

# 8) İlk açılışta boş ekran yok: derlemesi uzun belge açılırken ekran art arda örneklenir.
BIG="$OUT/buyuk.md"
{
  printf '# Buyuk\n\n![kutu](kirmizi.png)\n\n'
  i=0
  while [ "$i" -lt 300 ]; do
    printf 'Paragraf %s **kalin** ve $x_%s^2$ formulu.\n\n' "$i" "$i"
    i=$((i + 1))
  done
} > "$BIG"
python3 - "$E2E_DIR" "$SOCK" "$BIG" <<'PY'
import subprocess, sys, time
sys.path.insert(0, sys.argv[1])
def classify():
    data = subprocess.run(["grim", "-t", "ppm", "-g", "0,0 640x400", "-"], capture_output=True, check=True).stdout
    px = data[data.index(b"255\n") + 4:]
    lum = px[1::3]
    white = sum(1 for v in lum if v > 240) / len(lum)
    if white > 0.5:
        return "onizleme" if sum(1 for v in lum if v < 80) > 200 else "bos"
    return "metin" if sum(1 for v in lum if v > 150) > 200 else "bos"
rpc = [sys.executable, sys.argv[1] + "/nvim_rpc.py", sys.argv[2], "cmd", "edit " + sys.argv[3]]
opener = subprocess.Popen(rpc, stdout=subprocess.DEVNULL)
start, frames, first = time.monotonic(), [], None
while time.monotonic() - start < 20:
    kind = classify()
    frames.append(kind)
    elapsed = time.monotonic() - start
    # Eski belgenin önizlemesi de "onizleme" görünür; önce metin beklenir.
    if first is None and "metin" in frames and kind == "onizleme":
        first = elapsed
    if first is not None and elapsed > first + 0.3:
        break
opener.wait()
summary = [k for i, k in enumerate(frames) if i == 0 or k != frames[i - 1]]
print(f"ilk açılış: {len(frames)} kare, sıra={summary}, önizleme {first and round(first * 1000)} ms")
assert "bos" not in frames, "boş kare görüldü"
assert first is not None, "önizleme gelmedi"
PY

# 9) Kullanıcının küresel tekerlek eşlemesi varken de tekerlek önizlemeyi kaydırır.
md_wait "vim.keymap.set('n', '<ScrollWheelDown>', function() _G.user = true end) return true"
md_wait "return require('nvgui.markdown').mode() == 'preview'"
shot md_wheel_once
for _ in 1 2 3 4 5; do
  vkbd "scroll 300 200 15"
done
i=0
while :; do
  shot md_wheel
  d="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/md_wheel_once.ppm" "$OUT/md_wheel.ppm" 0 0 1280 760 12)"
  python3 -c "import sys; sys.exit(0 if float('$d') > 0.01 else 1)" && break
  i=$((i + 1))
  [ "$i" -lt 30 ] || { echo "BAŞARISIZ: tekerlek kaydırmadı (fark=$d)" >&2; exit 1; }
  sleep 0.2
done
echo "tekerlek: fark=$d"
md_wait "return _G.user == nil"

# 10) Belge kesintisiz: sol kenar boşluğu hiçbir yerde sayfa arasıyla (koyu gri) bölünmez.
for step in 1 2 3 4 5 6 7 8; do
  shot "md_kesintisiz_$step"
  vkbd key ctrl+d
  sleep 0.2
done
vkbd type G
sleep 0.4
shot md_kesintisiz_son
python3 - "$E2E_DIR" "$OUT" <<'PY'
import sys
sys.path.insert(0, sys.argv[1])
from ppm_check import load_ppm
shots = [load_ppm(f"{sys.argv[2]}/md_kesintisiz_{n}.ppm") for n in [*range(1, 9), "son"]]
for i, (w, h, px) in enumerate(shots):
    rows = [y for y in range(0, 640) if px[(y * w + 12) * 3] < 240]
    assert not rows, f"kare {i}: sayfa arası görünüyor, satır {rows[:3]}"
assert all(a[2] != b[2] for a, b in zip(shots, shots[1:])), "önizleme kaymadı"
print("kesintisiz: 9 karede sayfa arası yok")
PY

nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
