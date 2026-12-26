# Kabul M5: gerçek sshd + waypipe; 20 ms tek yön gecikme, kopma, donma, yeniden bağlanma
export NO_AT_BRIDGE=1
SSHD="$XDG_RUNTIME_DIR/sshd"
mkdir -p "$SSHD/rt" "$HOME/.ssh" /run/sshd
chmod 700 "$SSHD/rt"
chmod 700 "$HOME/.ssh"
ssh-keygen -q -t ed25519 -N '' -f "$SSHD/host"
ssh-keygen -q -t ed25519 -N '' -f "$SSHD/id"
cp "$SSHD/id.pub" "$SSHD/authorized"
chmod 600 "$SSHD/authorized"
# Konteynerin root hesabı kilitli gelir; parolasız ama anahtarla girilebilir yap.
[ -f /run/.containerenv ] || { echo "remote.sh yalnızca konteynerde koşar" >&2; exit 1; }
usermod -p '*' root
cat > "$SSHD/conf" <<C
Port 2201
ListenAddress 127.0.0.1
HostKey $SSHD/host
AuthorizedKeysFile $SSHD/authorized
PasswordAuthentication no
StrictModes no
PerSourcePenalties no
PidFile none
SetEnv XDG_RUNTIME_DIR=$SSHD/rt NVGUI_LUA_DIR=/work LANG=C.UTF-8 GDK_BACKEND=wayland NO_AT_BRIDGE=1 NVGUI_LOG=info
C
/usr/sbin/sshd -D -e -f "$SSHD/conf" 2>"$OUT/sshd.log" &
track_pid $!
python3 "$E2E_DIR/cut_proxy.py" 2200 2201 20 "$OUT/bytes" 2>"$OUT/proxy.log" &
PROXY=$!
track_pid "$PROXY"
# ssh ev dizinini HOME'dan değil parola dosyasından okur; ayarlar bir sarmalayıcıyla verilir.
mkdir -p "$SSHD/bin"
cat > "$SSHD/bin/ssh" <<C
#!/bin/sh
exec /usr/bin/ssh -F none -i $SSHD/id -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR "\$@"
C
chmod +x "$SSHD/bin/ssh"
export PATH="$SSHD/bin:$PATH"
wait_for 5 sh -c "ssh -p 2200 root@127.0.0.1 true"

URL="ssh://root@127.0.0.1:2200/uzak"
LOG="$OUT/gtk.txt"
: > "$LOG"
has() { grep -qx "$1" "$LOG"; }
# Oturum sunucuda, yani sshd'nin verdiği ev dizininde yaşar.
DIR="$(ssh -p 2200 root@127.0.0.1 'echo $HOME')/.local/state/nvgui/sessions/uzak"
SOCK="$DIR/nvim.sock"
window() { swaymsg -t get_tree | grep -q '"app_id"'; }
no_window() { ! window; }

# 1) Sunucuda nvgui yoksa anlaşılır hata.
if nvgui --connect "$URL" --remote-nvgui /yok/nvgui 2>"$OUT/missing.txt"; then exit 1; fi
grep -q 'nvgui bulunamadı' "$OUT/missing.txt"

# 2) Bağlan, uygulama aç, klavye ve fare çalışsın.
nvgui --connect "$URL" --remote-nvgui "$B/nvgui" 2>"$OUT/connect.log" &
conn=$!
track_pid "$conn"
wait_for 20 test -S "$DIR/present.sock"
wait_for 15 window
nvim_wait_attached "$SOCK"
nvim_cmd "$SOCK" "set splitright"
nvim_cmd "$SOCK" "Nvgui run python3 $E2E_DIR/gtk_app.py $LOG"
wait_for 10 grep -q '^size 6' "$LOG"
sleep 1
vkbd click 900 300 left
vkbd type a
wait_for 5 has "key main a"
SERVER="$(pgrep -f -- '--headless --session uzak' | head -1)"
APP="$(pgrep -f '[g]tk_app.py' | head -1)"
NVIM="$(pgrep -P "$SERVER" nvim)"
vkbd key Escape
vkbd key Escape
sleep 1
shot rem_before

# Yazma gecikmesi ve trafik (40 ms gidiş dönüş üzerinde).
B1="$(cat "$OUT/bytes")"
python3 "$E2E_DIR/latency.py" "$SOCK" "$OUT" >&3 2>"$OUT/latency.txt" || { cat "$OUT/latency.txt" >&2; exit 1; }
cat "$OUT/latency.txt"
B2="$(cat "$OUT/bytes")"
echo "20 tuş için sunucudan gelen veri: $(( (B2 - B1) / 1024 )) KiB"
nvim_lua "$SOCK" "for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.api.nvim_win_get_config(w).relative ~= '' then vim.api.nvim_win_close(w, true) end end"
nvim_cmd "$SOCK" "wincmd l"
sleep 0.5

same_processes() {
  kill -0 "$SERVER"; kill -0 "$APP"; kill -0 "$NVIM"
}
drop_with_key_down() {
  : > "$LOG"
  vkbd click 900 300 left
  vkbd keydown 35
  wait_for 5 has "key main h"
  kill "-$1" "$PROXY"
  wait_for "$2" has "release main h"
  vkbd keyup 35
  same_processes
  wait_for "$2" sh -c "[ \$(grep -c 'yeniden bağlanıldı' '$OUT/connect.log') -ge $3 ]"
  wait_for 15 window
  sleep 1
  # Kopmadan önce uygulamanın içindeydik; hâlâ oradayız. Karşılaştırma çerçevesiz yapılır.
  vkbd key Escape
  vkbd key Escape
  sleep 1
  shot "rem_after_$1"
  same_processes
  D="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/rem_before.ppm" "$OUT/rem_after_$1.ppm" 0 0 1280 800 12)"
  echo "$1 sonrası görüntü farkı: $D"
  python3 -c "import sys; sys.exit(0 if float('$D') < 0.002 else 1)" || { echo "BAŞARISIZ: yeniden bağlanınca görüntü eksik" >&2; exit 1; }
  : > "$LOG"
  vkbd click 900 300 left
  vkbd type b
  wait_for 5 has "key main b"
  if grep -q 'main h' "$LOG"; then echo "BAŞARISIZ: tuş takılı kaldı" >&2; exit 1; fi
  vkbd key Escape
  vkbd key Escape
}
# 3) Tuş basılıyken bağlantı kopar.
drop_with_key_down USR1 10 1
# 4) Tuş basılıyken ağ donar (kapanmadan susar); ssh canlılık denetimi yakalar.
drop_with_key_down USR2 30 2

# 5) Pencereyi kapatmak bağlantıyı bitirir, oturum sunucuda yaşar.
swaymsg kill >/dev/null
wait_for 10 sh -c "! kill -0 $conn 2>/dev/null"
rc=0; wait "$conn" || rc=$?
assert_eq "$rc" 0 "pencere kapatılınca çıkış kodu"
wait_for 5 no_window
same_processes
nvim_cmd "$SOCK" "qa!" || true
wait_for 5 sh -c "! kill -0 $SERVER 2>/dev/null"
