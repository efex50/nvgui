# Kabul M3: menü (popup grab), diyalog odağı, açılış ekranından sonraki pencere
SOCK="$XDG_RUNTIME_DIR/nvim-popup.sock"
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

# 1) Sağ alt köşede sağ tık: menü split'in içinde kalmalı.
vkbd click 1200 720 left
sleep 0.2
vkbd click 1200 720 right
wait_for 5 has menu-open
sleep 0.4
shot popup_menu
RED="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/popup_menu.ppm" red 640 0 1280 768 | cut -d, -f1)"
echo "menü kırmızı piksel: $RED"
[ "$RED" -gt 12000 ] || { echo "BAŞARISIZ: menü split dışına taştı ($RED)" >&2; exit 1; }

# 2) Klavye menüye gider: aşağı + Enter ilk öğeyi seçer.
vkbd key Down
vkbd key Return
wait_for 5 has "menu bir"
wait_for 5 has menu-closed
vkbd type a
wait_for 5 has "key main a"

# 3) Split dışına tıklayınca menü kapanır.
: > "$LOG"
vkbd click 900 300 right
wait_for 5 has menu-open
vkbd click 200 300 left
wait_for 5 has menu-closed

# 4) Esc Esc ile çıkınca da kapanır.
: > "$LOG"
vkbd click 900 300 left
vkbd click 900 300 right
wait_for 5 has menu-open
vkbd key Escape
vkbd key Escape
wait_for 5 has menu-closed

# 5) Diyalog klavyeyi alır, kapanınca ana pencereye döner.
: > "$LOG"
vkbd click 900 300 left
vkbd type d
wait_for 5 has dialog-open
sleep 0.4
shot popup_dialog
GREEN="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/popup_dialog.ppm" green 640 0 1280 768 | cut -d, -f1)"
echo "diyalog yeşil piksel: $GREEN"
[ "$GREEN" -gt 10000 ] || { echo "BAŞARISIZ: diyalog görünmüyor ($GREEN)" >&2; exit 1; }
vkbd type x
wait_for 5 has "key dialog x"
vkbd type q
wait_for 5 has dialog-closed
vkbd type z
wait_for 5 has "key main z"
nvim_cmd "$SOCK" "Nvgui close"
wait_for 5 sh -c "! pgrep -f [g]tk_app.py >/dev/null"

# 6) Açılış ekranı kapanınca asıl pencere split'i doldurur ve klavyeyi alır.
LOG="$OUT/gtk_splash.txt"
: > "$LOG"
nvim_cmd "$SOCK" "only"
nvim_cmd "$SOCK" "Nvgui run python3 $E2E_DIR/gtk_app.py $LOG --splash"
wait_for 10 grep -qE '^size 6[0-9][0-9] 7[0-9][0-9]$' "$LOG"
tail -1 "$LOG"
vkbd click 900 300 left
vkbd type k
wait_for 5 has "key main k"
