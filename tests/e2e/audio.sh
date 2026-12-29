# Uzak oturumun sesi istemcide duyulur; görüntüyle farkı ölçülür; kopunca sürer; ses yokken pencere çalışır.
export NO_AT_BRIDGE=1
SSH_PORT=2230 SSHD_PORT=2231
. "$E2E_DIR/sshd.sh"
fail() { echo "BAŞARISIZ: $*" >&2; exit 1; }
URL="ssh://root@127.0.0.1:$SSH_PORT/ses"
SOCK="$(ssh -p $SSH_PORT root@127.0.0.1 'echo $HOME')/.local/state/nvgui/sessions/ses/nvim.sock"
window() { swaymsg -t get_tree | grep -q '"app_id"'; }
no_window() { ! window; }

# Sunucu ve istemci için ayrı PipeWire; donanım yok, wireplumber boş çıkış kurar.
audio_server() { # runtime dizini
  for p in pipewire wireplumber pipewire-pulse; do
    XDG_RUNTIME_DIR="$1" "$p" >"$OUT/$p-$2.log" 2>&1 &
    track_pid $!
    [ $p = pipewire ] && wait_for 5 test -S "$1/pipewire-0"
  done
  wait_for 10 sh -c "XDG_RUNTIME_DIR=$1 pactl info | grep -q 'Default Sink: [a-z]'"
}
audio_server "$XDG_RUNTIME_DIR" istemci

# 1 sn'de bir aynı anda beyaz ekran ve 1 kHz bip.
ffmpeg -nostdin -v error -y -f lavfi -i "color=c=black:s=320x180:r=50:d=30,drawbox=c=white:t=fill:enable='lt(mod(t,1),0.2)'" \
  -f lavfi -i "aevalsrc='0.5*sin(2*PI*1000*t)*lt(mod(t,1),0.2)':s=48000:d=30" -c:v mpeg4 -q:v 5 -c:a pcm_s16le "$XDG_RUNTIME_DIR/bip.mkv"

heard() { # sn, en az ses
  timeout "$1" parec --raw --format=s16le --rate=48000 --channels=2 --device=@DEFAULT_MONITOR@ > "$OUT/kayit.raw" || true
  python3 - "$OUT/kayit.raw" "$2" <<'P'
import array, sys
a = array.array("h", open(sys.argv[1], "rb").read()); peak = max(map(abs, a), default=0)
print("tepe genlik:", peak); sys.exit(peak < int(sys.argv[2]))
P
}

# 1) Sunucuda ses sunucusu yokken pencere yine çalışır.
nvgui --connect "$URL" --remote-nvgui "$B/nvgui" --audio 2>"$OUT/connect.log" &
conn=$!
track_pid "$conn"
wait_for 20 test -S "$SOCK"
wait_for 15 window
nvim_wait_attached "$SOCK"
wait_for 10 grep -q 'ses şu an taşınamıyor' "$OUT/connect.log"

# 2) Ses sunucusu sonradan gelince kendiliğinden başlar.
audio_server "$SSHD/rt" sunucu
wait_for 10 sh -c "XDG_RUNTIME_DIR=$SSHD/rt pactl list short sinks | grep -q nvgui-ses"
nvim_cmd "$SOCK" "Nvgui video $XDG_RUNTIME_DIR/bip.mkv"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return require('nvgui.video').current().time_pos > 0.3"
heard 3 3000 || fail "ses istemcide duyulmadı"
python3 "$E2E_DIR/av_sync.py" || fail "ses ile görüntü ayrı düştü"

# 3) Bağlantı kopup gelince ses sürer.
kill -USR1 "$PROXY"
wait_for 20 grep -q 'yeniden bağlanıldı' "$OUT/connect.log"
sleep 1
heard 3 3000 || fail "yeniden bağlanınca ses gelmedi"

# 4) --audio verilmeden hiçbir şey taşınmaz.
swaymsg kill >/dev/null
wait "$conn" || true
wait_for 5 no_window
nvgui --connect "$URL" --remote-nvgui "$B/nvgui" 2>"$OUT/sessiz.log" &
conn=$!
track_pid "$conn"
wait_for 15 window
sleep 1
if heard 2 100; then fail "izin verilmeden ses taşındı"; fi
nvim_cmd "$SOCK" "qa!" || true
wait "$conn" || true
wait_for 5 sh -c "! XDG_RUNTIME_DIR=$SSHD/rt pactl list short sinks | grep -q nvgui-ses"
