# 1080p60 ve 4K30/60: mpv tek başına ve nvgui içinde. Klipler target/tmp'de saklanır.
CLIPS=/work/target/tmp/perf
mkdir -p "$CLIPS"
clip() {
  [ -s "$CLIPS/$1.mp4" ] || ffmpeg -hide_banner -loglevel error -y -f lavfi -i "testsrc2=size=$2:rate=$3" \
    -t 20 -pix_fmt yuv420p -c:v libopenh264 -b:v "$4" "$CLIPS/$1.mp4"
}
clip 1080p60 1920x1080 60 12M
clip 2160p30 3840x2160 30 30M
clip 2160p60 3840x2160 60 45M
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
PYTHONPATH="$PERF_DIR:${PYTHONPATH:-}" python3 "$PERF_DIR/video.py" "$SOCK" "$nvgui_pid" "$nvim_pid" "$OUT/nvgui.log" \
  "$CLIPS/1080p60.mp4" "$CLIPS/2160p30.mp4" "$CLIPS/2160p60.mp4" >&3
