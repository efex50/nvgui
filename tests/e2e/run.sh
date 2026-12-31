#!/bin/sh
# Gerçek pencere testi: ekransız Sway + kalıcı vkbd içinde tek senaryo çalıştırır.
# Kullanım (konteynerde): tests/e2e/run.sh <senaryo.sh>
set -eu

SCENARIO="$1"
SCENARIO_NAME="$(basename "$SCENARIO" .sh)"
E2E_DIR="$(cd "$(dirname "$0")" && pwd)"
export E2E_DIR
export B="${B:-/target/debug}"
export OUT="${OUT:-/tmp/e2e/$SCENARIO_NAME}"
mkdir -p "$OUT"
rm -f "$OUT"/*.ppm "$OUT"/*.log "$OUT"/*.txt "$OUT"/*.typ "$OUT"/*.pdf "$OUT"/vkbd.ready 2>/dev/null || true

export XDG_RUNTIME_DIR="$(mktemp -d)"
chmod 700 "$XDG_RUNTIME_DIR"
export HOME="${E2E_HOME:-$(mktemp -d)}"
export LANG=C.UTF-8 LC_ALL=C.UTF-8
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1
export NVGUI_LUA_DIR="${NVGUI_LUA_DIR:-/work}"
export PATH="$B:$PATH"

VKBD_BIN="${VKBD_BIN:-$B/vkbd}"
if [ ! -x "$VKBD_BIN" ]; then
  echo "HATA: vkbd binary bulunamadı: $VKBD_BIN" >&2
  exit 1
fi

sway_pid=""
vkbd_pid=""
EXTRA_PIDS=""
cleanup() {
  for p in $EXTRA_PIDS; do
    kill "$p" 2>/dev/null || true
  done
  if [ -n "$vkbd_pid" ]; then
    kill "$vkbd_pid" 2>/dev/null || true
    wait "$vkbd_pid" 2>/dev/null || true
  fi
  exec 3>&-
  if [ -n "$sway_pid" ]; then
    kill "$sway_pid" 2>/dev/null || true
    wait "$sway_pid" 2>/dev/null || true
  fi
  # Kapanan süreç ev dizinine hâlâ yazıyorsa `rm` "dizin boş değil" diye kalır.
  n=0
  for p in $EXTRA_PIDS; do
    while kill -0 "$p" 2>/dev/null && [ "$n" -lt 60 ]; do
      n=$((n + 1))
      sleep 0.05
    done
  done
  rm -rf "$XDG_RUNTIME_DIR"
  if [ -z "${E2E_HOME:-}" ]; then
    rm -rf "$HOME"
  fi
}
trap cleanup EXIT

cat > "$XDG_RUNTIME_DIR/sway.conf" <<C
output HEADLESS-1 resolution 1280x800
input * xkb_layout ${E2E_LAYOUT:-tr}
default_border none
seat * hide_cursor 0
C

sway -c "$XDG_RUNTIME_DIR/sway.conf" >"$OUT/sway.log" 2>&1 &
sway_pid=$!

i=0
while ! ls "$XDG_RUNTIME_DIR"/wayland-? >/dev/null 2>&1; do
  i=$((i + 1))
  [ "$i" -lt 100 ] || { echo "sway açılmadı"; tail -20 "$OUT/sway.log"; exit 1; }
  sleep 0.05
done
export WAYLAND_DISPLAY="$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-? | head -1)")"
export SWAYSOCK="$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock | head -1)"

mkfifo "$XDG_RUNTIME_DIR/vkbd.fifo"
exec 3<>"$XDG_RUNTIME_DIR/vkbd.fifo"
"$VKBD_BIN" --layout "${E2E_VKBD_LAYOUT:-tr}" --width 1280 --height 800 <&3 >"$OUT/vkbd.ready" 2>"$OUT/vkbd.log" &
vkbd_pid=$!

i=0
while ! swaymsg -t get_inputs 2>/dev/null | grep -q 'keyboard'; do
  kill -0 "$vkbd_pid" 2>/dev/null || { echo "vkbd çöktü"; cat "$OUT/vkbd.log"; exit 1; }
  i=$((i + 1))
  [ "$i" -lt 100 ] || { echo "vkbd input görünmedi"; cat "$OUT/vkbd.log"; exit 1; }
  sleep 0.05
done
# Sway sanal klavyeyi seat'e bağlaması için kısa senkronizasyon.
sleep 0.1

track_pid() { EXTRA_PIDS="$EXTRA_PIDS $1"; }
vkbd() { printf '%s\n' "$*" >&3; }
shot() { grim -t ppm "$OUT/$1.ppm"; }
wait_for() {
  _secs="$1"; shift
  _end=$(($(date +%s%3N) + _secs * 1000))
  while ! "$@"; do
    if [ "$(date +%s%3N)" -ge "$_end" ]; then
      echo "ZAMAN AŞIMI (${_secs}s): $*" >&2
      return 1
    fi
    sleep 0.05
  done
}
wait_for_nvgui_win() {
  wait_for 10 sh -c "swaymsg -t get_tree 2>/dev/null | grep -q '\"app_id\"' || swaymsg -t get_tree 2>/dev/null | grep -q '\"title\": \"nvgui'"
}
wait_for_sock() {
  wait_for "${2:-10}" test -S "$1"
}
nvim_lua() {
  python3 "$E2E_DIR/nvim_rpc.py" "$1" lua "$2"
}
nvim_cmd() {
  python3 "$E2E_DIR/nvim_rpc.py" "$1" cmd "$2"
}
nvim_wait_attached() {
  wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$1" wait_attached
}
assert_eq() {
  if [ "$1" != "$2" ]; then
    echo "BAŞARISIZ: beklenen='$2' gelen='$1' (${3:-})" >&2
    exit 1
  fi
}
# Hücre dikdörtgenindeki renk oranı koşulu (CW, CH: hücre pikselleri) sağlanana kadar bekler: renk <ad> <satır> <sütun> <satır sayısı> <sütun sayısı> <r> <g> <b> <en az> <en çok>
renk() {
  python3 - "$E2E_DIR" "$OUT/$1.ppm" "$CW" "$CH" "$@" <<'PY'
import subprocess, sys, time
sys.path.insert(0, sys.argv[1])
from ppm_check import load_ppm
path, cw, ch, name = sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), sys.argv[5]
r, c, rows, cols, R, G, B = map(int, sys.argv[6:13])
low, high = map(float, sys.argv[13:15])
end = time.monotonic() + 8
while True:
    subprocess.run(["grim", "-t", "ppm", path], check=True)
    w, h, px = load_ppm(path)
    n = good = 0
    for y in range(r * ch + 1, (r + rows) * ch - 1, 3):
        for x in range(c * cw + 1, (c + cols) * cw - 1, 3):
            o = (y * w + x) * 3
            n += 1
            good += all(abs(px[o + i] - v) < 12 for i, v in enumerate((R, G, B)))
    if low <= good / n <= high:
        print(f"{name}: oran={good / n:.3f}")
        break
    if time.monotonic() > end:
        sys.exit(f"BAŞARISIZ: {name} oran={good / n:.3f}, beklenen {low}..{high}")
    time.sleep(0.1)
PY
}

echo "=== E2E: $SCENARIO_NAME ==="
. "$SCENARIO"
echo "=== GEÇTİ: $SCENARIO_NAME ==="
