swaymsg -q 'input * repeat_delay 600'
swaymsg -q 'input * repeat_rate 10'
# Sway giriş yöntemi olmadan text-input enter göndermeyebilir.
vkbd input-method
vkbd keymap de

wait_lua() {
  wait_for 3 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return $1"
}
events() {
  grep -Ec "zwp_text_input_v3[@#][0-9]+\.$1\b" "$LOG" || true
}
seen() { [ "$(events "$1")" -ge "$2" ]; }
# Tekrar hızı host'tan gelmeli: 600 ms gecikme + 10/sn ile 1,6 sn basılı tutuş ~11 karakter.
# Sabit varsayılan (400 ms, 25/sn) ~31 üretirdi.
check_repeat_rate() {
  vkbd key Escape
  wait_lua "vim.fn.mode() == 'n'"
  nvim_lua "$SOCK" "require('nvgui').setup({ ime = false }); vim.cmd('%delete _')"
  vkbd key i
  wait_lua "vim.fn.mode() == 'i'"
  vkbd keydown 45
  vkbd sleep 1600
  vkbd keyup 45
  vkbd key z
  wait_lua "vim.fn.getline(1):match('z$')"
  typed=$(nvim_lua "$SOCK" "return #vim.fn.getline(1) - 1")
  [ "$typed" -ge 6 ] && [ "$typed" -le 17 ] || {
    echo "BAŞARISIZ: tekrar hızı host'tan değil: $typed karakter" >&2
    exit 1
  }
  nvim_lua "$SOCK" "require('nvgui').setup({ ime = true })"
}

# Gömülü uygulama tekrarı kendisi üretir; hızı nvgui'nin bildirdiği değerden alır.
# Oturum (uzak pencere) yolunda bu bilgi taşınmadığından yalnız yerel pencere denenir.
check_app_repeat_rate() {
  typed_file="$XDG_RUNTIME_DIR/typed"
  printf '#!/bin/sh\ncat >"%s"\n' "$typed_file" >"$XDG_RUNTIME_DIR/tekrar.sh"
  chmod +x "$XDG_RUNTIME_DIR/tekrar.sh"
  vkbd key Escape
  wait_lua "vim.fn.mode() == 'n'"
  nvim_cmd "$SOCK" "Nvgui run foot $XDG_RUNTIME_DIR/tekrar.sh"
  wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua \
    "local l = require('nvgui').list() return #l == 1 and l[1].state == 'Ready'"
  wait_for 5 test -e "$typed_file"
  vkbd key i
  sleep 0.3
  vkbd keydown 45
  vkbd sleep 1600
  vkbd keyup 45
  vkbd key Return
  wait_for 3 test -s "$typed_file"
  typed=$(($(head -n1 "$typed_file" | tr -d '\n' | wc -m)))
  [ "$typed" -ge 6 ] && [ "$typed" -le 17 ] || {
    echo "BAŞARISIZ: gömülü uygulamada tekrar hızı host'tan değil: $typed karakter" >&2
    exit 1
  }
}

window() {
  LOG="$OUT/$1.log"
  shift
  WAYLAND_DEBUG=1 NVGUI_LOG=info nvgui "$@" 2>"$LOG" &
  win_pid=$!
  track_pid "$win_pid"
  nvim_wait_attached "$SOCK"
  wait_for_nvgui_win
  if [ "$SOCK" = "$session_sock" ]; then
    wait_for 4 grep -q 'oturuma bağlanıldı' "$LOG"
  fi
  wait_for 3 seen enter 1 || {
    echo "Sway text-input enter göndermedi, IME doğrulanamadı ($LOG)" >&2
    exit 1
  }
}

check_ime() {
  vkbd key i
  wait_lua "vim.fn.mode() == 'i'"
  vkbd keydown 45
  wait_lua "vim.fn.getline(1):match('^xxx')"
  vkbd keyup 45
  vkbd keydown 36
  wait_lua "vim.fn.getline(1):match('jjj')"
  vkbd keyup 36
  vkbd key dead_acute
  vkbd key e
  wait_lua "vim.fn.getline(1):match('^xxx+jjj+é$')"
  # Ölü tuş: ^ + a, giriş yöntemi kapalıyken de birleşir.
  vkbd key dead_circumflex
  vkbd key a
  wait_lua "vim.fn.getline(1):match('éâ$')"
  assert_eq "$(events enable)" 0 "IME başlangıçta kapalı olmalı"

  nvim_lua "$SOCK" "require('nvgui').setup({ ime = true })"
  wait_for 3 seen enable 1
  before=$(events disable)
  nvim_lua "$SOCK" "require('nvgui').setup({ ime = false })"
  wait_for 3 seen disable "$((before + 1))"
  before=$(events enable)
  nvim_lua "$SOCK" "require('nvgui').setup({ ime = true })"
  wait_for 3 seen enable "$((before + 1))"
}

export XDG_STATE_HOME="$XDG_RUNTIME_DIR/state"
session_dir="$XDG_STATE_HOME/nvgui/sessions/ime"
session_sock="$session_dir/nvim.sock"
SOCK="$XDG_RUNTIME_DIR/nvim-ime.sock"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
window nvgui --server "$SOCK"
check_ime
check_repeat_rate
check_app_repeat_rate
nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $win_pid 2>/dev/null"

SOCK="$session_sock"
nvgui --headless --session ime --clean 2>"$OUT/headless.log" &
server_pid=$!
track_pid "$server_pid"
wait_for_sock "$session_dir/present.sock"
window present --session ime
check_ime
check_repeat_rate
# Ayar değişmeden bağlanan yeni pencere de IME'yi açmalı.
window reattach --session ime
wait_for 3 seen enable 1
nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $win_pid 2>/dev/null"
wait_for 5 sh -c "! kill -0 $server_pid 2>/dev/null"
