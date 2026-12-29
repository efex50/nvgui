# Kabul 3: Çalışma sırasında keymap değişimi ve düzen grubu (tr <-> us) geçişi
SOCK="$XDG_RUNTIME_DIR/nvim-keymap.sock"

nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"

NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win

nvim_cmd "$SOCK" "Nvgui run foot"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and l[1].state == 'Ready'
"
vkbd type i
sleep 0.2

# cat satırı parça parça yazabilir (yavaş makinede tuşlar kabuk kipini değiştirmeden gelir);
# satır sonu yazılmadan okunmaz.
line_done() { [ -f "$1" ] && [ "$(wc -l <"$1")" -ge 1 ]; }

# 1) Grup 0 (tr): evdev 26, 27, 39 -> ğüş
vkbd "type cat > $OUT/g0.txt"
vkbd key Return
sleep 0.1
vkbd raw 26
vkbd raw 27
vkbd raw 39
vkbd key Return
vkbd key ctrl+d
wait_for 5 line_done "$OUT/g0.txt"
G0="$(cat "$OUT/g0.txt")"
echo "grup 0='$G0'"
assert_eq "$G0" "ğüş" "grup 0 (tr)"

# 2) Düzen grubu değişimi: tr,us içinde grup 1 (us) -> evdev 26, 27, 39 -> [];
vkbd "type cat > $OUT/g1.txt"
vkbd key Return
sleep 0.1
vkbd group 1
sleep 0.15
vkbd raw 26
vkbd raw 27
vkbd raw 39
vkbd key Return
vkbd group 0
vkbd key ctrl+d
wait_for 5 line_done "$OUT/g1.txt"
G1="$(cat "$OUT/g1.txt")"
echo "grup 1='$G1'"
assert_eq "$G1" "[];" "grup 1 (us)"
grep -q "düzen grubu güncellendi" "$OUT/nvgui.log" || {
  echo "BAŞARISIZ: düzen grubu güncelleme logu yok" >&2; exit 1;
}

# 3) Tam keymap değişimi: tr,us -> us -> evdev 26, 27, 39 -> [];
vkbd "type cat > $OUT/km_us.txt"
vkbd key Return
sleep 0.1
vkbd keymap us
wait_for 5 grep -q "keymap güncellendi" "$OUT/nvgui.log"
sleep 0.15
vkbd raw 26
vkbd raw 27
vkbd raw 39
vkbd key Return
vkbd key ctrl+d
wait_for 5 line_done "$OUT/km_us.txt"
KM_US="$(cat "$OUT/km_us.txt")"
echo "keymap us='$KM_US'"
assert_eq "$KM_US" "[];" "keymap us"

# 4) Tam keymap değişimi: us -> tr -> evdev 26, 27, 39 -> ğüş
vkbd keymap tr
sleep 0.25
vkbd "type cat > $OUT/km_tr.txt"
vkbd key Return
sleep 0.1
vkbd raw 26
vkbd raw 27
vkbd raw 39
vkbd key Return
vkbd key ctrl+d
wait_for 5 line_done "$OUT/km_tr.txt"
KM_TR="$(cat "$OUT/km_tr.txt")"
echo "keymap tr='$KM_TR'"
assert_eq "$KM_TR" "ğüş" "keymap tr"

nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
