# Python Canvas SDK: piksel, fare ve klavye girdisi, boyutlanma, Lua yardımcıları, kapanış
SOCK="$XDG_RUNTIME_DIR/nvim-py.sock"
DEMO="$NVGUI_LUA_DIR/examples/python-canvas/main.py"
export PYTHONDONTWRITEBYTECODE=1

cat > "$OUT/find.py" <<'PY'
# find.py <ppm> <r,g,b> : "adet x0 y0 x1 y1" (renk ±12)
import sys

sys.path.insert(0, sys.argv[1])
from ppm_check import load_ppm

w, h, px = load_ppm(sys.argv[2])
want = tuple(int(v) for v in sys.argv[3].split(","))
xs, ys = [], []
for y in range(h):
    for x in range(w):
        o = (y * w + x) * 3
        if all(abs(px[o + i] - want[i]) <= 12 for i in range(3)):
            xs.append(x)
            ys.append(y)
print(len(xs), min(xs, default=0), min(ys, default=0), max(xs, default=0), max(ys, default=0))
PY
find_color() { python3 "$OUT/find.py" "$E2E_DIR" "$OUT/$1.ppm" "$2"; }
RED=220,40,40
CYAN=0,230,230
BLUE=90,170,255
YELLOW=255,210,60
count() { find_color "$1" "$2" | cut -d' ' -f1; }
see() { # <ad> <renk> <en az>
  _i=0
  while [ "$_i" -lt 40 ]; do
    shot "$1"
    _n="$(count "$1" "$2")"
    [ "$_n" -ge "$3" ] && return 0
    sleep 0.1; _i=$((_i + 1))
  done
  echo "BAŞARISIZ: $1 içinde $2 görünmedi ($_n)" >&2; exit 1
}
gone() { # <ad> <renk>
  _i=0
  while [ "$_i" -lt 40 ]; do
    shot "$1"
    [ "$(count "$1" "$2")" -eq 0 ] && return 0
    sleep 0.1; _i=$((_i + 1))
  done
  echo "BAŞARISIZ: $1 içinde $2 silinmedi" >&2; exit 1
}
wait_lua() { wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1"; }

nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "set splitright"

# 1) Metin ve şekiller doğru yerde.
nvim_lua "$SOCK" "_G.py = require('nvgui').canvas({ script = '$DEMO' })
_G.msgs = {}
_G.py:on('message', function(d) table.insert(_G.msgs, d) end)"
wait_lua "return require('nvgui').list()[1].state == 'Ready'"
see py_ilk "$RED" 8000
see py_ilk "$CYAN" 700
set -- $(find_color py_ilk "$RED"); OX=$(($2 - 20)); OY=$(($3 - 60))
echo "canvas kökeni: $OX,$OY"
[ "$OX" -gt 500 ] || { echo "BAŞARISIZ: canvas sağ bölmede değil" >&2; exit 1; }

# 2) Fare ile çizim; sürükleme görünümü kaydırmaz.
vkbd drag $((OX + 40)) $((OY + 260)) $((OX + 260)) $((OY + 320))
see py_cizim "$BLUE" 600
set -- $(find_color py_cizim "$RED")
assert_eq "$2,$3" "$((OX + 20)),$((OY + 60))" "sürükleme sonrası kırmızı kare"
wait_lua "return #_G.msgs >= 1 and _G.msgs[1]:find('tıklama', 1, true) == 1"

# 3) Klavye: canvas'a gir, renk değiştir, yaz, temizle.
vkbd type "i"
sleep 0.3
vkbd type "2"
vkbd drag $((OX + 40)) $((OY + 340)) $((OX + 260)) $((OY + 360))
see py_sari "$YELLOW" 600
shot py_once_yazi
vkbd type "abd"
sleep 0.4
shot py_yazi
# Yazılan metin satırı değişmeli, çizim durmalı ("c" temizleme tuşudur).
[ "$(count py_yazi "$YELLOW")" -ge 600 ] || { echo "BAŞARISIZ: yazarken çizim kayboldu" >&2; exit 1; }
python3 - "$E2E_DIR" "$OUT" "$OX" "$OY" <<'PY'
import sys

sys.path.insert(0, sys.argv[1])
from ppm_check import load_ppm

ox, oy = int(sys.argv[3]), int(sys.argv[4])
rows = []
for name in ("py_once_yazi", "py_yazi"):
    w, _, px = load_ppm(f"{sys.argv[2]}/{name}.ppm")
    rows.append(b"".join(bytes(px[(y * w + ox + 20) * 3 : (y * w + ox + 300) * 3]) for y in range(oy + 155, oy + 182)))
assert rows[0] != rows[1], "yazılan metin ekrana gelmedi"
PY
vkbd type "c"
gone py_temiz "$YELLOW"
gone py_temiz "$BLUE"
vkbd key esc; vkbd key esc
sleep 0.3
wait_lua "return vim.api.nvim_get_mode().mode == 'n'"

# 4) Lua isteği yanıtlanır.
nvim_lua "$SOCK" "_G.py:request('stats', function(err, data) _G.reply = err or data end)"
wait_lua "return _G.reply ~= nil and _G.reply:find('çizgi', 1, true) ~= nil"

# 5) Yeniden boyutlanma: bölme daralınca sol kenar kayar; köşedeki kare ancak tampon
# yeni boyutta çizilirse sağ kenarda görünür kalır.
shot py_once
set -- $(find_color py_once "$CYAN"); BEFORE_X=$2
nvim_cmd "$SOCK" "vertical resize 60"
moved() {
  shot py_boyut
  set -- $(find_color py_boyut "$RED")
  [ "$1" -ge 8000 ] && [ "$2" -gt "$((OX + 40))" ] || return 1
  set -- $(find_color py_boyut "$CYAN")
  [ "$1" -ge 700 ] && [ "$2" = "$BEFORE_X" ]
}
wait_for 5 moved

# 6) Gizlenince çizim istenmez, geri gelince yeniden çizilir.
nvim_cmd "$SOCK" "tabnew"
gone py_gizli "$RED"
nvim_cmd "$SOCK" "tabclose"
see py_donus "$RED" 8000

# 7) Kapanış: buffer silinince üretici çıkar.
nvim_lua "$SOCK" "_G.py:close()"
wait_for 5 sh -c "! pgrep -f 'python-canvas/main[.]py' >/dev/null"
kill -0 "$gui_pid" || { echo "BAŞARISIZ: nvgui çöktü" >&2; exit 1; }
! grep -q "Traceback" "$OUT/nvgui.log" || { echo "BAŞARISIZ: üreticide Traceback" >&2; grep -A10 Traceback "$OUT/nvgui.log"; exit 1; }

# 8) Lua eklentisi örneği: üreticiyi başlatır ve iletişir.
nvim_lua "$SOCK" "_G.notes = {}
vim.notify = function(m) table.insert(_G.notes, m) end
vim.cmd.source('$NVGUI_LUA_DIR/examples/lua-plugin/plugin/canvas_demo.lua')
vim.cmd('CanvasDemo')"
wait_lua "local l = require('nvgui').list(); return #l == 1 and l[1].state == 'Ready'"
nvim_cmd "$SOCK" "CanvasDemoSay merhaba"
wait_lua "return vim.tbl_contains(_G.notes, 'alındı: merhaba')"
nvim_cmd "$SOCK" "CanvasDemoStats"
wait_lua "return vim.tbl_contains(_G.notes, 'sayaç=1')"
shot py_lua
nvim_lua "$SOCK" "vim.api.nvim_buf_delete(require('nvgui').list()[1].buf, { force = true })"
wait_for 5 sh -c "! pgrep -f 'lua-plugin/producer[.]py' >/dev/null"

# 9) Hatalı betik: hata kancası ve açıklayan durum.
printf 'raise SystemExit(3)\n' > "$OUT/bozuk betik.py"
nvim_lua "$SOCK" "_G.failed = nil
require('nvgui').canvas({ script = '$OUT/bozuk betik.py', on_error = function(state, info) _G.failed = state .. ' ' .. tostring(info.error or info.code) end })"
wait_lua "return _G.failed ~= nil and _G.failed:find('3', 1, true) ~= nil"

# 10) Uyumsuz sürüm iki sürümü ve çözümü söyler.
cat > "$OUT/eski.py" <<'PY'
import nvgui_canvas.canvas as c

c.PROTOCOL_VERSION = 99
try:
    c.Canvas()
except c.ProtocolVersionError as err:
    open(__file__ + ".out", "w").write(str(err))
PY
nvim_lua "$SOCK" "require('nvgui').canvas({ script = '$OUT/eski.py' })"
wait_for 5 test -s "$OUT/eski.py.out"
grep -q "99" "$OUT/eski.py.out" && grep -q "nvgui 2" "$OUT/eski.py.out" && grep -q "Çözüm" "$OUT/eski.py.out" || {
  echo "BAŞARISIZ: sürüm iletisi: $(cat "$OUT/eski.py.out")" >&2; exit 1;
}

nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
