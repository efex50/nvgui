# Tam ekran, bölme büyütme ve çalışırken font değiştirme
SOCK="$XDG_RUNTIME_DIR/nvim-window.sock"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
# Sway tek pencereyi zaten yayar; tam ekranın farkı görünsün diye kenarlık bırak.
swaymsg gaps outer all set 40 >/dev/null; swaymsg "workspace 2; gaps outer current set 40" >/dev/null
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
until_lua() { wait_for "$1" python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$2"; }
fs() { swaymsg -t get_tree | python3 -c "
import json,sys
def walk(n):
    if n.get('app_id') == 'nvgui': print(n['fullscreen_mode'])
    for c in n.get('nodes', []) + n.get('floating_nodes', []): walk(c)
walk(json.load(sys.stdin))"; }
is_fs() { [ "$(fs)" = "$1" ]; }
cols() { nvim_lua "$SOCK" "return vim.o.columns"; }
sleep 0.5
C0="$(cols)"

# 1) Tuşla ve komutla tam ekran; grid yeni boyuta uyar.
vkbd key F11
wait_for 3 is_fs 1
until_lua 3 "return vim.o.columns > $C0"
nvim_cmd "$SOCK" "Nvgui fullscreen off"
wait_for 3 is_fs 0
until_lua 3 "return vim.o.columns == $C0"

# 2) Font: büyüt, sıfırla, guifont, geçersiz font geri alınır.
nvim_lua "$SOCK" "for _ = 1, 4 do require('nvgui.gui').font_zoom(1) end"
until_lua 3 "return vim.o.columns < $C0"
nvim_lua "$SOCK" "require('nvgui.gui').font_zoom(0)"
until_lua 3 "return vim.o.columns == $C0"
nvim_cmd "$SOCK" "set guifont=monospace:h28"
until_lua 3 "return vim.o.columns < $C0 * 0.7"
nvim_cmd "$SOCK" "set guifont=YokBoyleBirFont:h9"
until_lua 3 "return vim.o.guifont == 'monospace:h28' and vim.fn.execute('messages'):find('font bulunamadı', 1, true) ~= nil"
nvim_cmd "$SOCK" "set guifont=monospace:h14"
until_lua 3 "return vim.o.columns == $C0"

# 3) Gömülü yüzey büyütülünce tüm pencereyi kaplar, sonra yerleşim aynen döner.
nvim_cmd "$SOCK" "Nvgui triangle"
sleep 0.8; shot once
B="$(nvim_lua "$SOCK" "return vim.json.encode(vim.tbl_map(function(w) return { w, vim.api.nvim_win_get_height(w) } end, vim.api.nvim_list_wins()))")"
nvim_cmd "$SOCK" "Nvgui zoom"
until_lua 3 "return vim.api.nvim_win_get_height(0) == vim.o.lines"
sleep 0.5; shot zoom
nvim_cmd "$SOCK" "Nvgui zoom"
A="$(nvim_lua "$SOCK" "return vim.json.encode(vim.tbl_map(function(w) return { w, vim.api.nvim_win_get_height(w) } end, vim.api.nvim_list_wins()))")"
assert_eq "$A" "$B" "yerleşim"
sleep 0.5; shot sonra
D="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/once.ppm" "$OUT/sonra.ppm" 0 0 1280 700 12)"
python3 -c "import sys; sys.exit(float('$D') > 0.01)" || { echo "BAŞARISIZ: görüntü geri gelmedi ($D)" >&2; exit 1; }
