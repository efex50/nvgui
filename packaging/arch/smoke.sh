# Kurulu paketin açılış sınaması (tests/e2e/run.sh ile koşar).
SOCK="$XDG_RUNTIME_DIR/nvim-pkg.sock"
python3 - "$OUT/deneme.pdf" <<'PY'
import sys

stream = b"1 0 0 rg 20 20 260 160 re f"
objs = [
    b"<< /Type /Catalog /Pages 2 0 R >>",
    b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R >>",
    b"<< /Length %d >>\nstream\n%s\nendstream" % (len(stream), stream),
]
out, offsets = bytearray(b"%PDF-1.4\n"), []
for i, obj in enumerate(objs, 1):
    offsets.append(len(out))
    out += b"%d 0 obj\n%s\nendobj\n" % (i, obj)
xref = len(out)
out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objs) + 1)
out += b"".join(b"%010d 00000 n \n" % o for o in offsets)
out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, xref)
open(sys.argv[1], "wb").write(out)
PY
ready() { # <kaçıncı surface sayısı>
  wait_for 15 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == $1 and l[#l].state == 'Ready'"
}
red_pixels() {
  python3 - "$E2E_DIR" "$OUT/$1.ppm" <<'PY'
import sys

sys.path.insert(0, sys.argv[1])
from ppm_check import load_ppm

w, h, px = load_ppm(sys.argv[2])
print(sum(1 for o in range(0, w * h * 3, 3) if px[o] > 200 and px[o + 1] < 40 and px[o + 2] < 40))
PY
}

# Kurulu `nvgui` kendi Lua dizinini kendisi bulmalı.
unset NVGUI_LUA_DIR
export PATH="/usr/bin:$B:$PATH"
nvim --clean --headless --listen "$SOCK" -u NONE >/dev/null 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
NVGUI_LOG=info /usr/bin/nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "set splitright"

nvim_cmd "$SOCK" "Nvgui pdf $OUT/deneme.pdf"
ready 1
sleep 0.5
shot pkg_pdf
n="$(red_pixels pkg_pdf)"
[ "$n" -gt 5000 ] || { echo "BAŞARISIZ: PDF sayfası çizilmedi ($n kırmızı piksel)" >&2; exit 1; }
echo "PDFium: sayfa çizildi ($n kırmızı piksel)"

share="$B/../share/nvgui"
if [ -d "$share/python" ]; then
  nvim_lua "$SOCK" "_G.notes = {}
vim.notify = function(m) table.insert(_G.notes, m) end
vim.cmd.source('$share/python/lua-plugin/plugin/canvas_demo.lua')
vim.cmd('CanvasDemo')"
  ready 2
  nvim_cmd "$SOCK" "CanvasDemoSay paket"
  wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua \
    "return vim.tbl_contains(_G.notes, 'alındı: paket')"
  shot pkg_lua
  echo "Lua eklentisi + Python üreticisi: ileti gidip geldi"
else
  nvim_cmd "$SOCK" "Nvgui triangle"
  ready 2
  echo "bu commit'te Python SDK yok; canvas üçgeni açıldı"
fi
! grep -q "Traceback" "$OUT/nvgui.log"
nvim_cmd "$SOCK" "qa!"
