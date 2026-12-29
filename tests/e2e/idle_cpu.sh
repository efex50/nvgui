# Kabul 4c: Boşta CPU (foot + üçgen açık ve hareketsiz, 10 sn'de nvgui + nvim toplamı < %1)
SOCK="$XDG_RUNTIME_DIR/nvim-idle.sock"

nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"

NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win

nvim_cmd "$SOCK" "Nvgui triangle"
nvim_cmd "$SOCK" "Nvgui run foot"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 2 and l[1].state == 'Ready' and l[2].state == 'Ready'
"
# Bekleyen mpv 1,5 sn sonra bir kez açılır; ölçülen, ondan sonraki boşluk.
sleep 5
shot idle

stat_ticks() {
  python3 -c "
s = open('/proc/$1/stat').read().rsplit(')', 1)[1].split()
print(int(s[11]) + int(s[12]))
"
}

CLK_TCK="$(getconf CLK_TCK)"
G0="$(stat_ticks "$gui_pid")"
N0="$(stat_ticks "$nvim_pid")"
T0="$(date +%s%3N)"
sleep 10
G1="$(stat_ticks "$gui_pid")"
N1="$(stat_ticks "$nvim_pid")"
T1="$(date +%s%3N)"

python3 - "$G0" "$G1" "$N0" "$N1" "$T0" "$T1" "$CLK_TCK" <<'PY'
import sys
g0, g1, n0, n1, t0, t1, clk = map(int, sys.argv[1:])
elapsed = max((t1 - t0) / 1000.0, 0.001)
g_pct = ((g1 - g0) / clk) / elapsed * 100.0
n_pct = ((n1 - n0) / clk) / elapsed * 100.0
total = g_pct + n_pct
print(f"idle CPU ({elapsed:.2f}s): nvgui={g_pct:.3f}% nvim={n_pct:.3f}% toplam={total:.3f}%")
if total >= 1.0:
    print(f"BAŞARISIZ: boşta CPU %{total:.3f} >= %1.0", file=sys.stderr)
    sys.exit(1)
PY

nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
