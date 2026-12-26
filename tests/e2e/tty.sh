# Kabul M4: aynı oturuma 100 kez terminal bağlanıp ayrılır, grafik görünüm eksiksiz döner
export GDK_BACKEND=wayland NO_AT_BRIDGE=1
LOG="$OUT/gtk.txt"
: > "$LOG"
has() { grep -qx "$1" "$LOG"; }
DIR="$HOME/.local/state/nvgui/sessions/dene"
SOCK="$DIR/nvim.sock"
color() { python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/$1.ppm" "$2" 640 0 1280 768 | cut -d, -f1; }
no_window() { ! swaymsg -t get_tree | grep -q '"app_id"\|"title": "nvgui'; }
open_window() {
  NVGUI_LOG=info nvgui --session dene --clean 2>>"$OUT/present.log" &
  win_pid=$!
  track_pid "$win_pid"
  wait_for 15 test -S "$DIR/present.sock"
  wait_for_nvgui_win
}

open_window
nvim_wait_attached "$SOCK"
nvim_cmd "$SOCK" "set splitright"
nvim_cmd "$SOCK" "Nvgui run python3 $E2E_DIR/gtk_app.py $LOG"
wait_for 10 grep -q '^size 6' "$LOG"
# Float pencere de her devirde geri gelmeli.
nvim_lua "$SOCK" "vim.api.nvim_open_win(vim.api.nvim_create_buf(false, true), false, {relative='editor', row=5, col=10, width=30, height=6, border='single'})" >/dev/null
sleep 0.6
shot ses_before_tty
B0="$(color ses_before_tty blue)"
python3 "$E2E_DIR/pty_ui.py" "$SOCK" 100
sleep 0.5
shot ses_after_tty
D="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/ses_before_tty.ppm" "$OUT/ses_after_tty.ppm" 0 0 1280 800 12)"
echo "terminal devri sonrası görüntü farkı: $D, mavi=$B0"
python3 -c "import sys; sys.exit(0 if float('$D') < 0.002 and $B0 > 300000 else 1)" || { echo "BAŞARISIZ: terminal devri görünümü bozdu" >&2; exit 1; }
vkbd click 900 300 left
vkbd type y
wait_for 5 has "key main y"
nvim_cmd "$SOCK" "qa!" || true
wait_for 5 sh -c "! kill -0 $win_pid 2>/dev/null"
