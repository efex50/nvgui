SOCK="$XDG_RUNTIME_DIR/nvim-perf.sock"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
WAYLAND_DEBUG=1 nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
nvgui_pid=$!
track_pid "$nvgui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
PYTHONPATH="$PERF_DIR:${PYTHONPATH:-}" python3 "$PERF_DIR/scroll.py" "$SOCK" "$nvgui_pid" "$nvim_pid" "$OUT/nvgui.log" >&3
