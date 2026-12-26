# Kabul 4b: zathura (basit PDF) ve mpv (--vo=wlshm, lavfi testsrc)
SOCK="$XDG_RUNTIME_DIR/nvim-apps.sock"
PDF="$OUT/test.pdf"

# Standart kütüphaneyle kırmızı dikdörtgen içeren tek sayfalık geçerli PDF üret.
python3 - "$PDF" <<'PY'
import sys
content = b"1 0 0 rg 40 40 532 712 re f\n"
objs = [
    b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
    b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
    b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>\nendobj\n",
    b"4 0 obj\n<< /Length %d >>\nstream\n%sendstream\nendobj\n" % (len(content), content),
]
out = bytearray(b"%PDF-1.4\n")
offsets = [0]
for obj in objs:
    offsets.append(len(out))
    out.extend(obj)
xref_pos = len(out)
out.extend(f"xref\n0 {len(offsets)}\n0000000000 65535 f \n".encode())
for off in offsets[1:]:
    out.extend(f"{off:010d} 00000 n \n".encode())
out.extend(
    f"trailer\n<< /Size {len(offsets)} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n".encode()
)
with open(sys.argv[1], "wb") as f:
    f.write(out)
PY

nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"

NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "set splitright"

# 1) zathura ile PDF aç.
nvim_lua "$SOCK" "require('nvgui').setup({ handlers = { pdf = { 'zathura' } } })"
nvim_cmd "$SOCK" "Nvgui open $PDF"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and l[1].state == 'Ready'
"
sleep 0.6
shot zathura
Z_RED="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/zathura.ppm" red 660 40 1260 760 | cut -d, -f1)"
echo "zathura kırmızı piksel sayısı: $Z_RED"
[ "$Z_RED" -gt 10000 ] || { echo "BAŞARISIZ: zathura PDF kırmızı alanı görünmüyor ($Z_RED)" >&2; exit 1; }

Z_BUF="$(nvim_lua "$SOCK" "return require('nvgui').list()[1].buf")"
nvim_cmd "$SOCK" "Nvgui close $Z_BUF"
wait_for 5 sh -c "! pgrep -x zathura >/dev/null"

# 2) mpv --vo=wlshm lavfi testsrc aç ve görüntünün zamanla değiştiğini doğrula.
nvim_cmd "$SOCK" "Nvgui run mpv --no-config --vo=wlshm --loop=inf av://lavfi:testsrc=size=320x240:rate=15"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l >= 1 and l[#l].state == 'Ready'
"
sleep 0.6
shot mpv_1
MPV_COL="$(python3 "$E2E_DIR/ppm_check.py" colorful_pixels "$OUT/mpv_1.ppm" 660 40 1260 760 80 | cut -d, -f1)"
echo "mpv renkli piksel sayısı: $MPV_COL"
[ "$MPV_COL" -gt 5000 ] || { echo "BAŞARISIZ: mpv testsrc split içinde görünmüyor ($MPV_COL)" >&2; exit 1; }

CHANGED=0
i=0
while [ "$i" -lt 15 ]; do
  sleep 0.2
  shot mpv_2
  DIFF="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/mpv_1.ppm" "$OUT/mpv_2.ppm" 660 40 1260 760 10)"
  if python3 -c "import sys; sys.exit(0 if float('$DIFF') > 0.01 else 1)"; then
    echo "mpv görüntü değişimi: $DIFF"
    CHANGED=1
    break
  fi
  i=$((i + 1))
done
[ "$CHANGED" -eq 1 ] || { echo "BAŞARISIZ: mpv görüntüsü zamanla değişmedi" >&2; exit 1; }

nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
