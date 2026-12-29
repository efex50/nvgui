# Renk seçici: panel metnin yanında açılır, fareyle sürükleme ve tuşlar değeri değiştirir, metin onaya dek aynı kalır.
SOCK="$XDG_RUNTIME_DIR/nvim-color.sock"
printf 'başlık\nçığ renk = "#ff0000" son\n' >"$OUT/renk.txt"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" "$OUT/renk.txt" \
  >/dev/null 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
wait_lua() { wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1"; }
LINE='çığ renk = "#ff0000" son'

# Panelin ekrandaki yeri ton şeridinin doygun piksellerinden bulunur: sol üst x, y, genişlik, yükseklik.
panel_box() {
  python3 - "$OUT/$1.ppm" <<'PY'
import sys
data = open(sys.argv[1], 'rb').read()
px = data[-1280 * 800 * 3:]
def pure(x, y):
    p = px[(y * 1280 + x) * 3:(y * 1280 + x) * 3 + 3]
    return max(p) == 255 and min(p) == 0
pts = [(x, y) for y in range(800) for x in range(1280) if pure(x, y)]
right = max(x for x, _ in pts)
column = [y for x, y in pts if x == right - 4]
top, bottom = min(column), max(column)
mid = top + (bottom - top) // 2
left = right
while pure(left - 1, mid):
    left -= 1
width = round((right - left + 1) / 0.2)
# Sütun ton şeridinden eski-renk örneğine sürer: alt uç panelin altıdır.
print(right + 1 - width, top, width, bottom - top + 1)
PY
}
value() { nvim_lua "$SOCK" "return (vim.wo.winbar:gsub('^%s+', ''))"; }
open_picker() {
  nvim_cmd "$SOCK" "call cursor(2, stridx(getline(2), '#') + 2)"
  nvim_cmd "$SOCK" "Nvgui color"
  wait_lua "return vim.b.nvgui ~= nil and vim.b.nvgui.state == 'Ready'"
  sleep 0.5
}

open_picker
shot ac
set -- $(panel_box ac)
X=$1 Y=$2 W=$3 H=$4
echo "panel: x=$X y=$Y ${W}x${H}"
assert_eq "$(value)" "#ff0000" "açılış değeri"
# Ton şeridinde üçte bire sürükle: yeşil.
vkbd drag $((X + W * 9 / 10)) $((Y + H / 20)) $((X + W * 9 / 10)) $((Y + H * 4 / 15))
wait_lua "return vim.wo.winbar:find('#0', 1, true) ~= nil and vim.wo.winbar:find('ff', 1, true) ~= nil"
sleep 0.3
shot ton
echo "ton sürükleme: $(value)"
# Karede sürükle, şeridin dışına taşsa da kareye kilitli kalır: sağ üst = tam doygun, tam parlak.
vkbd drag $((X + W / 5)) $((Y + H / 2)) $((X + W * 95 / 100)) $((Y - 30))
sleep 0.5
shot kare
case "$(value)" in "#00ff"[0-9a-f][0-9a-f]) ;; *) echo "BAŞARISIZ: sürükleme $(value)" >&2; exit 1 ;; esac
# Alfa şeridi: yarı saydam, biçime alfa eklenir.
vkbd drag $((X + W / 10)) $((Y + H * 9 / 10)) $((X + W * 2 / 5)) $((Y + H * 9 / 10))
sleep 0.5
shot alfa
case "$(value)" in "#00ff"????) ;; *) echo "BAŞARISIZ: alfa $(value)" >&2; exit 1 ;; esac
before="$(value)"
vkbd type "HHJJa"
sleep 0.5
[ "$(value)" != "$before" ] || { echo "BAŞARISIZ: tuşlar değeri değiştirmedi" >&2; exit 1; }
chosen="$(value)"
assert_eq "$(nvim_lua "$SOCK" "return vim.fn.getbufline(vim.fn.bufnr('renk.txt'), 2)[1]")" "$LINE" "önizlemede metin değişti"
vkbd key enter
wait_lua "return vim.fn.bufname():find('renk.txt', 1, true) ~= nil and #require('nvgui').list() == 0"
assert_eq "$(nvim_lua "$SOCK" "return vim.fn.getline(2)")" "çığ renk = \"$chosen\" son" "onay"
nvim_cmd "$SOCK" "silent undo"
assert_eq "$(nvim_lua "$SOCK" "return vim.fn.getline(2)")" "$LINE" "tek geri alma"
wait_for 5 sh -c "! pgrep -x nvgui-color >/dev/null"

tick="$(nvim_lua "$SOCK" "return vim.b.changedtick")"
open_picker
vkbd type "t"
vkbd key esc
wait_lua "return vim.fn.bufname():find('renk.txt', 1, true) ~= nil and #require('nvgui').list() == 0"
assert_eq "$(nvim_lua "$SOCK" "return vim.b.changedtick")" "$tick" "iptal changedtick"
assert_eq "$(nvim_lua "$SOCK" "return #vim.api.nvim_list_wins()")" "1" "panel penceresi kaldı"
wait_for 5 sh -c "! pgrep -x nvgui-color >/dev/null"
