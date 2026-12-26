# Kabul M3: sekmede süreç yaşar, Telescope uygulamanın üstünde, hızlı mod geçişinde takılı tuş yok
SOCK="$XDG_RUNTIME_DIR/nvim-ws.sock"
export GDK_BACKEND=wayland NO_AT_BRIDGE=1
nvim --clean --headless --listen "$SOCK" -u NONE \
  --cmd "set rtp+=$NVGUI_LUA_DIR,/opt/nvim-plugins/plenary.nvim,/opt/nvim-plugins/telescope.nvim" \
  >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"

NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "set splitright"
ready() {
  wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == $1 and l[#l].state == 'Ready'"
}

LOG="$OUT/gtk.txt"
: > "$LOG"
has() { grep -qx "$1" "$LOG"; }
nvim_cmd "$SOCK" "Nvgui run python3 $E2E_DIR/gtk_app.py $LOG"
ready 1
sleep 0.5
PID="$(pgrep -f [g]tk_app.py | head -1)"
blue() { python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/$1.ppm" blue 640 0 1280 768 | cut -d, -f1; }
shot ws_app
B0="$(blue ws_app)"
[ "$B0" -gt 300000 ] || { echo "BAŞARISIZ: uygulama split'i doldurmuyor ($B0)" >&2; exit 1; }

# 1) Sekme değişince görünmez, süreç yaşar; dönünce geri gelir.
nvim_cmd "$SOCK" "tabnew"
sleep 0.4
shot ws_tab
[ "$(blue ws_tab)" -lt 100 ] || { echo "BAŞARISIZ: başka sekmede uygulama görünüyor" >&2; exit 1; }
kill -0 "$PID"
nvim_cmd "$SOCK" "tabclose"
sleep 0.4
shot ws_back
[ "$(blue ws_back)" -gt 300000 ] || { echo "BAŞARISIZ: sekmeye dönünce uygulama gelmedi" >&2; exit 1; }
kill -0 "$PID"

# 2) Telescope uygulamanın üstünde kalır ve klavyeyi alır.
nvim_cmd "$SOCK" "cd $E2E_DIR"
nvim_cmd "$SOCK" "Telescope find_files"
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return vim.bo.filetype == 'TelescopePrompt'"
sleep 0.4
shot ws_telescope
BT="$(blue ws_telescope)"
echo "mavi: uygulama=$B0, Telescope açıkken=$BT"
[ "$BT" -lt $((B0 * 3 / 4)) ] || { echo "BAŞARISIZ: Telescope uygulamanın altında kaldı" >&2; exit 1; }
vkbd type vkbdq
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return vim.api.nvim_get_current_line():find('vkbdq') ~= nil"
if grep -q '^key' "$LOG"; then echo "BAŞARISIZ: Telescope yazısı uygulamaya gitti" >&2; exit 1; fi
vkbd key Escape
vkbd key Escape
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return vim.bo.filetype ~= 'TelescopePrompt'"

# 3) Hızlı mod geçişi: her basılan tuş için bir bırakma, en sonda takılı tuş yok.
vkbd click 900 300 left
sleep 0.2
n=0
while [ "$n" -lt 25 ]; do
  vkbd type jk
  vkbd key ctrl+backslash
  vkbd type i
  n=$((n + 1))
done
vkbd type z
wait_for 10 has "release main z"
python3 - "$LOG" <<'PY'
import sys
from collections import Counter
down, bad, last = set(), 0, None
c = Counter()
for line in open(sys.argv[1]):
    p = line.split()
    if p[:2] == ["key", "main"]:
        c["key"] += 1
        bad += p[2] in down
        down.add(p[2])
    elif p[:2] == ["release", "main"]:
        c["release"] += 1
        down.discard(p[2])
print("basma/bırakma:", dict(c), "takılı:", down, "tekrar:", bad)
sys.exit(1 if down or bad or c["key"] < 40 else 0)
PY
