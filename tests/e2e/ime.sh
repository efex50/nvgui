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
nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $win_pid 2>/dev/null"

SOCK="$session_sock"
nvgui --headless --session ime --clean 2>"$OUT/headless.log" &
server_pid=$!
track_pid "$server_pid"
wait_for_sock "$session_dir/present.sock"
window present --session ime
check_ime
# Ayar değişmeden bağlanan yeni pencere de IME'yi açmalı.
window reattach --session ime
wait_for 3 seen enable 1
nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $win_pid 2>/dev/null"
wait_for 5 sh -c "! kill -0 $server_pid 2>/dev/null"
