# Kabul 4a: foot — Türkçe + AltGr, Ctrl+\ kaçış, resize (stty size), :hide/geri, SIGKILL
SOCK="$XDG_RUNTIME_DIR/nvim-foot.sock"
cat > "$OUT/init.lua" <<'EOF'
EOF
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"

NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win

# foot başlat ve Ready olmasını bekle.
nvim_cmd "$SOCK" "Nvgui run foot"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and l[1].state == 'Ready'
"
FOOT_BUF="$(nvim_lua "$SOCK" "return require('nvgui').list()[1].buf")"
wait_for 10 pgrep -x foot >/dev/null
FOOT_PID="$(pgrep -x foot | head -1)"

# i ile passthrough odağa geç.
vkbd type i
sleep 0.2

# 1) Türkçe + AltGr metni foot içindeki cat > dosyaya birebir ulaşmalı.
EXPECTED='ağaç ŞİĞÜÖÇ ıi @#{}[]\|'
vkbd "type cat > $OUT/foot_in.txt"
vkbd key Return
sleep 0.15
printf 'type %s\n' "$EXPECTED" >&3
vkbd key Return
sleep 0.1
vkbd key ctrl+d
wait_for 5 test -s "$OUT/foot_in.txt"
ACTUAL="$(cat "$OUT/foot_in.txt")"
assert_eq "$ACTUAL" "$EXPECTED" "foot Türkçe+AltGr"
shot foot_yazi

# 2) Shell PID ve ilk stty size değerini al.
vkbd "type echo \$\$ > $OUT/foot.pid; stty size > $OUT/size1.txt"
vkbd key Return
wait_for 5 test -s "$OUT/foot.pid"
wait_for 5 test -s "$OUT/size1.txt"
SHELL_PID="$(cat "$OUT/foot.pid")"
SIZE1="$(cat "$OUT/size1.txt")"

# 3) Ctrl+\ ile Neovim'e dön ve doğrula.
vkbd key ctrl+backslash
sleep 0.15
vkbd "type :call writefile(['ok'], '$OUT/back.txt')"
vkbd key Return
wait_for 5 test -s "$OUT/back.txt"

# 4) Split resize sonrası stty size değişmeli.
nvim_lua "$SOCK" "vim.api.nvim_win_set_width(0, 35)"
sleep 0.3
vkbd type i
sleep 0.15
vkbd "type stty size > $OUT/size2.txt"
vkbd key Return
wait_for 5 test -s "$OUT/size2.txt"
SIZE2="$(cat "$OUT/size2.txt")"
echo "foot stty size: '$SIZE1' -> '$SIZE2'"
if [ "$SIZE1" = "$SIZE2" ]; then
  echo "BAŞARISIZ: resize sonrası stty size değişmedi ($SIZE1)" >&2
  exit 1
fi
shot foot_resize

# 5) :hide ve geri çağırma sonrası aynı süreç yaşamalı.
vkbd key ctrl+backslash
sleep 0.15
nvim_cmd "$SOCK" "hide"
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and l[1].state == 'Suspended'
"
kill -0 "$FOOT_PID" || { echo "BAŞARISIZ: :hide sonrası foot öldü" >&2; exit 1; }
kill -0 "$SHELL_PID" || { echo "BAŞARISIZ: :hide sonrası shell öldü" >&2; exit 1; }

nvim_cmd "$SOCK" "vsplit | b $FOOT_BUF"
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and l[1].state == 'Ready'
"
FOOT_PID_AFTER="$(pgrep -x foot | head -1)"
assert_eq "$FOOT_PID_AFTER" "$FOOT_PID" "hide/restore foot PID"
kill -0 "$SHELL_PID" || { echo "BAŞARISIZ: restore sonrası shell öldü" >&2; exit 1; }

# 6) SIGKILL sonrası Neovim ve nvgui çalışmaya devam etmeli.
kill -KILL "$FOOT_PID"
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and (l[1].state == 'Disconnected' or l[1].state == 'Failed')
"
kill -0 "$gui_pid" || { echo "BAŞARISIZ: foot SIGKILL sonrası nvgui çöktü" >&2; exit 1; }
ALIVE_CHECK="$(nvim_lua "$SOCK" "return 'alive'")"
assert_eq "$ALIVE_CHECK" "alive" "SIGKILL sonrası Neovim"
shot foot_cokme

nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
