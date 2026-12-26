# Kabul 4f: Üçgen (3 köşe renk/konum + zemin), bağımsız 2-split pan/zoom, hatalı üreticiler, hızlı üretici RSS
SOCK="$XDG_RUNTIME_DIR/nvim-tri.sock"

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

# 1) Üçgen: üst orta kırmızı, sol alt yeşil, sağ alt mavi, zemin siyah.
nvim_cmd "$SOCK" "Nvgui triangle"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and l[1].state == 'Ready'
"
sleep 0.4
shot tri_1

# Sağ yarıda üçgen çizili (splitright açık).
python3 - "$E2E_DIR" "$OUT/tri_1.ppm" <<'PY'
import sys
sys.path.insert(0, sys.argv[1])
from ppm_check import load_ppm, avg_rgb

w, h, px = load_ppm(sys.argv[2])
# Sağ split içinde her bir rengin en baskın piksel konumunu bul.
def best_pos(fn):
    best = (-1, 0, 0, (0, 0, 0))
    for y in range(0, h - 40):
        for x in range(w // 2 + 10, w):
            o = (y * w + x) * 3
            r, g, b = px[o], px[o + 1], px[o + 2]
            sc = fn(r, g, b)
            if sc > best[0]:
                best = (sc, x, y, (r, g, b))
    return best

red = best_pos(lambda r, g, b: r - max(g, b))
green = best_pos(lambda r, g, b: g - max(r, b))
blue = best_pos(lambda r, g, b: b - max(r, g))
print(f"red={red} green={green} blue={blue}")
assert red[0] > 180, f"kırmızı köşe zayıf: {red}"
assert green[0] > 180, f"yeşil köşe zayıf: {green}"
assert blue[0] > 180, f"mavi köşe zayıf: {blue}"
# Konum kontrolü: kırmızı üstte, yeşil sol altta, mavi sağ altta.
assert red[2] < green[2] and red[2] < blue[2], "kırmızı üstte olmalı"
assert green[1] < red[1] < blue[1], f"yatay sıra yeşil < kırmızı < mavi olmalı: g={green[1]} r={red[1]} b={blue[1]}"
# Üçgen dışındaki zemin (sağ split'in üst sağ köşesi) siyah olmalı.
bg = avg_rgb(px, w, w - 30, 10, w - 10, 30)
print(f"bg={bg}")
assert max(bg) < 5, f"zemin siyah olmalı, gelen={bg}"
PY

# 2) İki split'te bağımsız zoom ve pan.
nvim_cmd "$SOCK" "vsplit"
sleep 0.3
nvim_lua "$SOCK" "
local wins = {}
for _, win in ipairs(vim.api.nvim_list_wins()) do
  if vim.api.nvim_win_get_buf(win) == vim.api.nvim_get_current_buf() then
    wins[#wins+1] = win
  end
end
assert(#wins == 2, 'iki split bekleniyor')
vim.api.nvim_set_current_win(wins[2])
"
vkbd type +++lljj
sleep 0.4
shot tri_splits
SPLIT_DIFF="$(python3 "$E2E_DIR/ppm_check.py" split_diff "$OUT/tri_splits.ppm" 20 60)"
echo "iki split farkı: $SPLIT_DIFF"
python3 -c "import sys; sys.exit(0 if float('$SPLIT_DIFF') > 0.05 else 1)" || {
  echo "BAŞARISIZ: iki split'te bağımsız pan/zoom çalışmadı ($SPLIT_DIFF)" >&2; exit 1;
}

# 3) Hatalı üreticiler oturumu düşürmemeli.
TRI_BUF="$(nvim_lua "$SOCK" "return require('nvgui').list()[1].buf")"
nvim_cmd "$SOCK" "Nvgui close $TRI_BUF"
for mode in bad_stride unsealed_fd stale_gen sigkill; do
  echo "bad_canvas testi: $mode"
  nvim_cmd "$SOCK" "Nvgui canvas python3 $E2E_DIR/bad_canvas.py $mode"
  wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
if #l == 0 then return false end
local st = l[#l].state
return st == 'Failed' or st == 'Disconnected'
"
  kill -0 "$gui_pid" || { echo "BAŞARISIZ: $mode sonrası nvgui çöktü" >&2; exit 1; }
  BAD_BUF="$(nvim_lua "$SOCK" "local l = require('nvgui').list(); return l[#l].buf")"
  nvim_cmd "$SOCK" "Nvgui close $BAD_BUF"
done

# 4) Hızlı üretici 10 sn'de RSS sınırlı kalmalı.
nvim_cmd "$SOCK" "Nvgui canvas python3 $E2E_DIR/bad_canvas.py fast 10"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l >= 1 and l[#l].state == 'Ready'
"
rss_kb() {
  awk '/^VmRSS:/ { print $2 }' "/proc/$1/status"
}
sleep 1.0
RSS0="$(rss_kb "$gui_pid")"
MAX_RSS="$RSS0"
i=0
while [ "$i" -lt 9 ]; do
  sleep 1.0
  kill -0 "$gui_pid" || { echo "BAŞARISIZ: hızlı üretici sırasında nvgui çöktü" >&2; exit 1; }
  CUR="$(rss_kb "$gui_pid")"
  [ "$CUR" -gt "$MAX_RSS" ] && MAX_RSS="$CUR"
  i=$((i + 1))
done
DELTA_KB=$((MAX_RSS - RSS0))
echo "RSS (KiB): baş=$RSS0 maks=$MAX_RSS artış=$DELTA_KB"
[ "$DELTA_KB" -lt 65536 ] || { echo "BAŞARISIZ: RSS çok arttı (${DELTA_KB} KiB)" >&2; exit 1; }

nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
