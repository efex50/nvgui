# Uzak yol: tek yön 0/20/50 ms. Uzak pencere kodu yalnızca ölçülür.
export NO_AT_BRIDGE=1
SSH_PORT=2200 SSHD_PORT=2201
. "$E2E_DIR/sshd.sh"
for delay in 0 20 50; do
  kill "$PROXY"
  wait "$PROXY" 2>/dev/null || true
  rm -f "$OUT/bytes"
  python3 "$E2E_DIR/cut_proxy.py" "$SSH_PORT" "$SSHD_PORT" "$delay" "$OUT/bytes" 2>"$OUT/proxy.log" &
  PROXY=$!
  track_pid "$PROXY"
  wait_for 5 sh -c "ssh -p $SSH_PORT root@127.0.0.1 true"
  DIR="$(ssh -p $SSH_PORT root@127.0.0.1 'echo $HOME')/.local/state/nvgui/sessions/perf$delay"
  launched="$(date +%s.%N)"
  nvgui --connect "ssh://root@127.0.0.1:$SSH_PORT/perf$delay" --remote-nvgui "$B/nvgui" 2>"$OUT/connect$delay.log" &
  conn=$!
  track_pid "$conn"
  PYTHONPATH="$PERF_DIR:${PYTHONPATH:-}" python3 "$PERF_DIR/remote.py" "$delay" "$DIR/nvim.sock" "$OUT/bytes" "$launched" >&3
  nvim_cmd "$DIR/nvim.sock" "qa!" || true
  wait "$conn" || true
done
