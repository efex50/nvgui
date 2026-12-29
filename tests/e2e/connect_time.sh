# Uzak açılış süresi: 40 ms gidiş dönüşte `--connect` başlangıcından ilk içeriğe
export NO_AT_BRIDGE=1
SSH_PORT=2220 SSHD_PORT=2221
. "$E2E_DIR/sshd.sh"
T="$OUT/ssh_times"
sed -i "2i echo \"\$(date +%s%3N) \$*\" | tr -s '[:space:]' ' ' | cut -c1-160 >> $T" "$SSHD/bin/ssh"
RHOME="$(ssh -p $SSH_PORT root@127.0.0.1 'echo $HOME')"
now() { date +%s%3N; }
content() { # pencere var ve grid çizilmiş (ortada "~" satırları ya da metin)
  swaymsg -t get_tree | grep -q '"app_id"'
}
measure() { # ad, oturum
  : > "$T"
  T0=$(now)
  nvgui --connect "ssh://root@127.0.0.1:$SSH_PORT/$2" --remote-nvgui "$B/nvgui" 2>"$OUT/ct_$1.log" &
  conn=$!
  track_pid $conn
  while ! content; do sleep 0.005; done
  T1=$(now)
  while :; do
    grim -t ppm "$OUT/ct.ppm"
    [ "$(python3 - "$OUT/ct.ppm" <<'P'
import sys
d=open(sys.argv[1],'rb').read(); print(int(len(set(d[-1280*3*400::997])) > 3))
P
)" = 1 ] && break
  done
  T2=$(now)
  echo "$1: pencere $((T1 - T0)) ms, içerik $((T2 - T0)) ms"
  while read -r t rest; do echo "   ssh +$((t - T0)) ms: $(echo "$rest" | cut -c1-110)"; done < "$T"
  sleep 0.5
}
measure yeni_oturum zaman
swaymsg kill >/dev/null; wait $conn || true
measure var_olan_oturum zaman
swaymsg kill >/dev/null; wait $conn || true
measure ucuncu zaman
