# MPRIS: GUI'de çalan müzik veri yolundan yönetilir; q, kapanış ve kill -9 adı kaldırır.
for bin in dbus-daemon busctl mpv ffmpeg; do
  command -v "$bin" >/dev/null || { echo "$bin yok (containers/Containerfile.dev)" >&2; exit 1; }
done
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --nofork --nopidfile >"$OUT/dbus.log" 2>&1 &
track_pid $!
wait_for_sock "$XDG_RUNTIME_DIR/bus"
SOCK="$XDG_RUNTIME_DIR/nvim-mpris.sock"
SONG="$OUT/şarkı bir.flac"
timeout 10 ffmpeg -nostdin -v error -y -f lavfi -i sine=d=120 -metadata title=Deniz -metadata artist=Özne "$SONG"

nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_lua "$SOCK" "require('nvgui').setup({ music = { mpris = true }, mpv = { args = { '--ao=null' } } })"
nvim_cmd "$SOCK" "Nvgui music $(printf '%s' "$SONG" | sed 's/ /\\ /g')"

name() { busctl --user --no-legend list | grep -o 'org\.mpris\.MediaPlayer2\.nvgui\.instance[0-9]*' | head -1; }
prop() { busctl --user get-property "$(name)" /org/mpris/MediaPlayer2 org.mpris.MediaPlayer2.Player "$1"; }
playing() { [ "$(prop PlaybackStatus)" = "s \"$1\"" ]; }
call() { busctl --user call "$(name)" /org/mpris/MediaPlayer2 org.mpris.MediaPlayer2.Player "$1"; }
wait_for 10 sh -c "busctl --user --no-legend list | grep -q MediaPlayer2.nvgui"
wait_for 10 playing Playing
titled() { prop Metadata | grep -q Deniz; }
wait_for 10 titled
call PlayPause
wait_for 5 playing Paused
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return require('nvgui.music').status():find('⏸', 1, true) ~= nil"
shot duraklatildi
call PlayPause
wait_for 5 playing Playing
shot caliyor
gone() { ! busctl --user --no-legend list | grep -q MediaPlayer2.nvgui; }
# Pencere q ile kapanınca müzik ve ad sürer; müzik kapanınca kalkar.
vkbd type "q"
sleep 0.5
playing Playing
nvim_lua "$SOCK" "require('nvgui.music').close()"
wait_for 5 gone
wait_for 5 sh -c "! pgrep -x nvgui-mpris >/dev/null"

nvim_cmd "$SOCK" "Nvgui music $(printf '%s' "$SONG" | sed 's/ /\\ /g')"
wait_for 10 sh -c "busctl --user --no-legend list | grep -q MediaPlayer2.nvgui"
kids="$(pgrep -P "$nvim_pid" -x mpv || true)"
kill -9 "$nvim_pid"
wait_for 5 gone
wait_for 5 sh -c "! pgrep -x nvgui-mpris >/dev/null"
# kill -9 sonrası sahipsiz kalan mpv bu senaryonun sürecidir.
for p in $kids; do kill "$p" 2>/dev/null || true; done
