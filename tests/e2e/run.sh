#!/bin/sh
# Gerçek pencere testi: ekransız Sway içinde bir senaryo çalıştırır.
# Kullanım (konteynerde): tests/e2e/run.sh <senaryo.sh> ; çıktılar $OUT altında.
set -eu
export OUT="${OUT:-/tmp/e2e}"; mkdir -p "$OUT"
export XDG_RUNTIME_DIR="$(mktemp -d)"; chmod 700 "$XDG_RUNTIME_DIR"
export LANG=C.UTF-8 LC_ALL=C.UTF-8
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 HOME="${E2E_HOME:-$(mktemp -d)}"
cat > "$XDG_RUNTIME_DIR/sway.conf" <<C
output HEADLESS-1 resolution 1280x800
input * xkb_layout ${E2E_LAYOUT:-tr}
default_border none
seat * hide_cursor 0
C
sway -c "$XDG_RUNTIME_DIR/sway.conf" >"$OUT/sway.log" 2>&1 &
sway_pid=$!
trap 'kill $sway_pid 2>/dev/null || true; wait $sway_pid 2>/dev/null || true' EXIT
i=0; while ! ls "$XDG_RUNTIME_DIR"/wayland-? >/dev/null 2>&1; do
  i=$((i+1)); [ $i -lt 100 ] || { echo "sway açılmadı"; tail -20 "$OUT/sway.log"; exit 1; }; sleep 0.05
done
export WAYLAND_DISPLAY="$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-? | head -1)")"
export SWAYSOCK="$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock | head -1)"
# Kalıcı sanal klavye: yoksa her wtype klavyeyi takıp çıkarır ve ilk tuşu kaybolur.
wtype -s 300000 -k Shift_L 2>/dev/null & kbd_pid=$!
trap 'kill $kbd_pid $sway_pid 2>/dev/null || true; wait $sway_pid 2>/dev/null || true' EXIT
sleep 0.3
shot() { grim -t ppm "$OUT/$1.ppm"; }
. "$1"
