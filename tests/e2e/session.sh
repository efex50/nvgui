# Kabul M4: pencere kapanıp açılınca uygulama ve PDF sayfası durur; terminal devri; pencere çökmesi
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
two_pages() {
  python3 - "$1" <<'PY'
import sys
def page(n, rgb):
    c = f"{rgb} rg 0 0 612 792 re f\n".encode()
    return [f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {n + 1} 0 R >>".encode(),
            b"<< /Length %d >>\nstream\n%sendstream" % (len(c), c)]
objs = [b"<< /Type /Catalog /Pages 2 0 R >>", b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>"]
objs += page(3, "1 0 0") + page(5, "0 0 1")
out, offs = bytearray(b"%PDF-1.4\n"), []
for i, o in enumerate(objs, 1):
    offs.append(len(out))
    out += b"%d 0 obj\n%s\nendobj\n" % (i, o)
x = len(out)
out += f"xref\n0 {len(objs) + 1}\n0000000000 65535 f \n".encode()
out += b"".join(b"%010d 00000 n \n" % o for o in offs)
out += f"trailer\n<< /Size {len(objs) + 1} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n".encode()
open(sys.argv[1], "wb").write(out)
PY
}

export NVGUI_LOG=info
open_window
nvim_wait_attached "$SOCK"
SERVER="$(pgrep -f -- '--headless --session dene' | head -1)"
nvim_cmd "$SOCK" "set splitright"

# 1) PDF'te ikinci sayfaya geç, pencereyi kapat, aç: aynı sayfa.
two_pages "$OUT/iki.pdf"
nvim_lua "$SOCK" "require('nvgui').setup({ handlers = { pdf = { 'zathura' } } })"
nvim_cmd "$SOCK" "Nvgui open $OUT/iki.pdf"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return require('nvgui').list()[1].state == 'Ready'"
sleep 0.6
shot ses_p1
[ "$(color ses_p1 red)" -gt 50000 ] || { echo "BAŞARISIZ: ilk sayfa görünmüyor" >&2; exit 1; }
vkbd click 900 300 left
vkbd type J
sleep 0.5
shot ses_p2
P2="$(color ses_p2 blue)"
[ "$P2" -gt 50000 ] || { echo "BAŞARISIZ: ikinci sayfaya geçilmedi ($P2)" >&2; exit 1; }
ZPID="$(pgrep -x zathura)"
swaymsg kill >/dev/null
wait_for 5 sh -c "! kill -0 $win_pid 2>/dev/null"
wait_for 5 no_window
kill -0 "$SERVER"; kill -0 "$ZPID"

# Pencere yokken sunucu işlemciyi boş yere kullanmaz.
ticks() { awk '{print $14 + $15}' "/proc/$SERVER/stat"; }
T0="$(ticks)"; sleep 2; T1="$(ticks)"
echo "penceresiz 2 sn'de sunucu CPU: $((T1 - T0)) tik"
[ $((T1 - T0)) -le 4 ] || { echo "BAŞARISIZ: penceresiz oturum CPU yakıyor" >&2; exit 1; }

open_window
sleep 0.8
shot ses_back
P3="$(color ses_back blue)"
echo "PDF 2. sayfa mavi piksel: önce=$P2 sonra=$P3"
[ "$P3" = "$P2" ] || { echo "BAŞARISIZ: yeniden açınca sayfa farklı" >&2; exit 1; }
[ "$(pgrep -x zathura)" = "$ZPID" ]

# 2) Tuş basılıyken pencere çöker: uygulama bırakma alır.
nvim_cmd "$SOCK" "Nvgui close"
nvim_cmd "$SOCK" "only"
nvim_cmd "$SOCK" "Nvgui run python3 $E2E_DIR/gtk_app.py $LOG"
wait_for 10 grep -q '^size 6' "$LOG"
sleep 0.3
vkbd click 900 300 left
vkbd keydown 35
wait_for 5 has "key main h"
kill -9 "$win_pid"
wait_for 5 has "release main h"
vkbd keyup 35
wait_for 5 no_window

# 3) İkinci pencere birincinin yerini alır.
open_window
W1=$win_pid
sleep 0.3
open_window
wait_for 5 sh -c "! kill -0 $W1 2>/dev/null"
grep -q 'başka bir pencerede' "$OUT/present.log"

# 4) Yeni pencerede klavye çalışır.
sleep 0.6
vkbd click 900 300 left
vkbd type y
wait_for 5 has "key main y"

# 5) :qa oturumu bitirir, pencere ve uygulama kapanır.
assert_eq "$(nvgui --list-sessions)" "dene" "oturum listesi"
nvim_cmd "$SOCK" "qa!" || true
wait_for 5 sh -c "! kill -0 $win_pid 2>/dev/null"
wait_for 5 sh -c "! kill -0 $SERVER 2>/dev/null"
assert_eq "$(nvgui --list-sessions)" "" "kapanan oturum listede kalmamalı"

# Tam ekran isteği oturum penceresine de ulaşır.
nvgui --session tamekran --clean 2>"$OUT/fs.log" &
track_pid $!
FS_SOCK="$HOME/.local/state/nvgui/sessions/tamekran/nvim.sock"
wait_for_sock "$FS_SOCK"
nvim_wait_attached "$FS_SOCK"
sleep 0.6
fs_is() { swaymsg -t get_tree | python3 -c "
import json,sys
def walk(n):
  yield n
  for c in n.get('nodes', []) + n.get('floating_nodes', []): yield from walk(c)
sys.exit(not any(n.get('app_id') == 'nvgui' and n['fullscreen_mode'] == $1 for n in walk(json.load(sys.stdin))))"; }
nvim_cmd "$FS_SOCK" "Nvgui fullscreen"
wait_for 3 fs_is 1
nvim_cmd "$FS_SOCK" "Nvgui fullscreen"
wait_for 3 fs_is 0
nvim_cmd "$FS_SOCK" "qa!" || true
