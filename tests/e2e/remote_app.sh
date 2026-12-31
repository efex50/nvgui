# :Nvgui remote — gerçek sshd + waypipe + gecikmeli/kesilebilir vekil: parola/host anahtarı,
# iki uygulama tek bağlantı, tuhaf argümanlar, kapatma/kopma/donma, uzakta artık süreç yok.
export NO_AT_BRIDGE=1
SSH_PORT=2220 SSHD_PORT=2221
. "$E2E_DIR/sshd.sh"
ssh-keygen -q -t ed25519 -N sifre -f "$SSHD/locked"
cat "$SSHD/locked.pub" >> "$SSHD/authorized"
# `uzak` sormadan girer; `kilitli` bilinmeyen host anahtarı ve anahtar parolası sorar.
cat > "$SSHD/client" <<C
Host uzak kilitli
  HostName 127.0.0.1
  Port $SSH_PORT
  User root
  IdentitiesOnly yes
Host uzak
  IdentityFile $SSHD/id
  StrictHostKeyChecking no
  UserKnownHostsFile /dev/null
  LogLevel ERROR
Host kilitli
  IdentityFile $SSHD/locked
  UserKnownHostsFile $SSHD/known
C
printf '#!/bin/sh\nexec /usr/bin/ssh -F %s "$@"\n' "$SSHD/client" > "$SSHD/bin/ssh"
cp "$SSHD/client" "$HOME/.ssh/config"

fail() { echo "BAŞARISIZ: $*" >&2; exit 1; }
SOCK="$XDG_RUNTIME_DIR/nvim-remote.sock"
printf 'yerel satır\n' > "$OUT/yerel.txt"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" "$OUT/yerel.txt" >/dev/null 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui=$!
track_pid "$gui"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "set splitright noequalalways"

lua() { nvim_lua "$SOCK" "$1"; }
lua_true() { python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1" 2>/dev/null; }
state_is() { lua_true "local e = require('nvgui.lifecycle').get($1); return e ~= nil and e.state == '$2'"; }
text_has() { lua_true "return table.concat(vim.api.nvim_buf_get_lines($1, 0, -1, false), '\\n'):find('$2', 1, true) ~= nil"; }
text() { lua "return table.concat(vim.api.nvim_buf_get_lines($1, 0, -1, false), ' / ')"; }
last_buf() { lua "local l = require('nvgui').list(); return l[#l].buf"; }
first_ms() { lua "return require('nvgui.lifecycle').get($1).first_window_ms"; }
# Uzak uç aynı konteynerde: süreçler komut satırından tanınır.
remote_server() { pgrep -f '^([^ ]*/)?waypipe .* server ' >/dev/null; }
gone() { ! pgrep -f "$1" >/dev/null; }
masters() { pgrep -fc '^ssh: .*nvgui/ssh/.*\[mux\]' || true; }

[ "$(lua "return table.concat(vim.fn.getcompletion('Nvgui remote ', 'cmdline'), ',')")" = "kilitli,uzak" ] || fail "host tamamlaması"

# 1) Bilinmeyen anahtar ve parola: terminalde sorulur, Neovim yanıt verir, sonra uygulama açılır.
lua "require('nvgui').remote({ host = 'kilitli', argv = { 'foot', '-T', 'kilitli-foot' } })"
LOCKED="$(last_buf)"
term_has() { lua_true "for _, b in ipairs(vim.api.nvim_list_bufs()) do if vim.bo[b].buftype == 'terminal' and table.concat(vim.api.nvim_buf_get_lines(b, 0, -1, false), ''):find('$1', 1, true) then return true end end return false"; }
term_send() { lua "for _, b in ipairs(vim.api.nvim_list_bufs()) do if vim.bo[b].buftype == 'terminal' then vim.fn.chansend(vim.bo[b].channel, '$1\\n') end end"; }
wait_for 10 term_has 'yes/no'
assert_eq "$(lua "return 1 + 1")" 2 "soru beklerken Neovim"
[ ! -s "$SSHD/known" ] || fail "anahtar sorulmadan kaydedildi"
sleep 0.3
shot rapp_ask
term_send yes
wait_for 10 term_has 'passphrase'
term_send sifre
wait_for 20 state_is "$LOCKED" Ready
[ -s "$SSHD/known" ] || fail "anahtar kaydedilmedi"
! term_has '' || fail "kimlik doğrulama terminali açık kaldı"
lua "require('nvgui').close($LOCKED)"
wait_for 10 gone 'kilitli-foot'
lua "vim.cmd('silent! only')"

# 2) İki uygulama aynı hedefe; ilki tuhaf argümanlarla.
RDIR="$SSHD/uzak dizin \$x 'y'"
mkdir -p "$RDIR"
cat > "$RDIR/uyg ulama" <<C
#!/bin/sh
{ pwd; for a in "\$@"; do printf '%s\\0' "\$a"; done; } > "$OUT/args.bin"
exec foot -T uzak-foot sh -c 'exec sleep 901'
C
chmod +x "$RDIR/uyg ulama"
cat > "$OUT/open.lua" <<C
local dir = [==[$RDIR]==]
require('nvgui').remote({
  host = 'uzak',
  cwd = dir,
  argv = { dir .. '/uyg ulama', 'boşluk lu', "tek'tırnak", 'çift"tırnak', '\$HOME', '\`id\`', 'iki\\nsatır', '', 'ğüş İ' },
})
C
lua "dofile('$OUT/open.lua')"
A="$(last_buf)"
wait_for 20 state_is "$A" Ready
{ printf '%s\n' "$RDIR"; printf '%s\0' 'boşluk lu' "tek'tırnak" 'çift"tırnak' '$HOME' '`id`' 'iki
satır' '' 'ğüş İ'; } > "$OUT/args.want"
[ "$(sha256sum < "$OUT/args.want")" = "$(sha256sum < "$OUT/args.bin")" ] || fail "argümanlar/cwd değişti: $(od -c "$OUT/args.bin")"

LOG="$OUT/gtk log.txt"
: > "$LOG"
lua "vim.cmd('wincmd t')"
nvim_cmd "$SOCK" "Nvgui remote uzak python3 $E2E_DIR/gtk_app.py \"$LOG\""
B_BUF="$(last_buf)"
wait_for 20 state_is "$B_BUF" Ready
wait_for 10 grep -q '^size' "$LOG"
echo "ilk pencere (40 ms gidiş dönüş): yeni bağlantı $(first_ms "$A") ms, paylaşılan $(first_ms "$B_BUF") ms"
assert_eq "$(masters)" 2 "hedef başına tek ana bağlantı (uzak + kilitli)"
sleep 1
vkbd type i
sleep 0.3
vkbd type a
wait_for 5 grep -qx "key main a" "$LOG"
vkbd key ctrl+backslash
sleep 0.3
shot rapp_two

# 3) Birini kapatmak: uzakta süreci kalmaz, öteki yaşar.
lua "require('nvgui').close($A)"
wait_for 12 gone 'sleep 901'
wait_for 5 gone 'uzak-foot'
wait_for 5 gone 'uyg ulama'
state_is "$B_BUF" Ready || fail "öteki uygulama etkilendi: $(text "$B_BUF")"
pgrep -f '[g]tk_app.py' >/dev/null || fail "öteki uzak süreç öldü"

# 4) Bağlantı kopar: yalnız uzak yüzey düşer, neden okunur, yerel split düzenlenebilir.
kill -USR1 "$PROXY"
wait_for 15 state_is "$B_BUF" Disconnected
text_has "$B_BUF" 'SSH' || fail "neden okunmuyor: $(text "$B_BUF")"
echo "kopma: $(text "$B_BUF")"
wait_for 15 gone 'gtk_app.py'
wait_for 10 sh -c "! pgrep -x waypipe >/dev/null"
YEREL="$(lua "return vim.fn.bufnr('yerel.txt')")"
lua "vim.api.nvim_buf_set_lines($YEREL, -1, -1, false, { 'kopmadan sonra' }); vim.api.nvim_buf_call($YEREL, function() vim.cmd('silent write') end)"
grep -qx 'kopmadan sonra' "$OUT/yerel.txt" || fail "yerel dosya"
kill -0 "$gui" || fail "nvgui öldü"
shot rapp_cut

# 5) Ağ donar (kapanmadan susar): ssh canlılık denetimi ve uzak bekçi.
lua "vim.cmd('silent! only')"
lua "require('nvgui').remote({ host = 'uzak', argv = { 'foot', '-T', 'donan', 'sh', '-c', 'exec sleep 902' } })"
C_BUF="$(last_buf)"
lua "vim.cmd('wincmd t')"
lua "require('nvgui').spawn({ argv = { 'foot', '-T', 'yerel-foot' } })"
LOCAL_BUF="$(last_buf)"
wait_for 20 state_is "$C_BUF" Ready
wait_for 10 state_is "$LOCAL_BUF" Ready
kill -USR2 "$PROXY"
start="$(date +%s)"
wait_for 25 state_is "$C_BUF" Disconnected
echo "donma $(( $(date +%s) - start )) s sonra algılandı: $(text "$C_BUF")"
state_is "$LOCAL_BUF" Ready || fail "yerel uygulama etkilendi"
wait_for 20 gone 'sleep 902'
wait_for 10 sh -c "! pgrep -f '^([^ ]*/)?waypipe .* server ' >/dev/null"
echo "uzak süreçler donmadan $(( $(date +%s) - start )) s sonra temizlendi"
shot rapp_frozen

# 6) Ayrı hata iletileri.
lua "require('nvgui').remote({ host = 'uzak', argv = { 'boyle-komut-yok' } })"
E="$(last_buf)"
wait_for 20 state_is "$E" Failed
text_has "$E" 'uzakta komut bulunamadı' || fail "$(text "$E")"
lua "require('nvgui').remote({ host = 'ssh://root@127.0.0.1:1', argv = { 'foot' } })"
E="$(last_buf)"
wait_for 20 state_is "$E" Failed
text_has "$E" 'bağlantı reddedildi' || fail "$(text "$E")"

# waypipe kapanırken soketini siler; hata iletisi bundan önce gelebilir.
no_sockets() { [ -z "$(ls /tmp/waypipe-server-* /tmp/waypipe-client-* 2>/dev/null)" ]; }

# 7) Artık yok: uzak soket ve süreç, yerel waypipe. Son uygulama kapanınca ana bağlantı
# ControlPersist süresince yaşar, sonra kendiliğinden kapanır.
wait_for 10 no_sockets || fail "soket kaldı: $(ls /tmp/waypipe-*)"
CTL="$(lua "return (require('nvgui.remote').control_path('uzak:'))")"
master() { pgrep -f "^ssh: $CTL \\[mux\\]" >/dev/null; }
lua "require('nvgui').remote({ host = 'uzak', argv = { 'foot', 'sh', '-c', 'exec sleep 903' } })"
D="$(last_buf)"
wait_for 20 state_is "$D" Ready
lua "require('nvgui').close($D)"
closed="$(date +%s)"
wait_for 12 gone 'sleep 903'
wait_for 10 sh -c "! pgrep -x waypipe >/dev/null"
! remote_server || fail "uzakta waypipe kaldı"
master || fail "ana bağlantı hemen kapandı"
wait_for 75 sh -c "! pgrep -f '^ssh: $CTL \\[mux\\]' >/dev/null"
idle=$(( $(date +%s) - closed ))
echo "ana bağlantı son uygulamadan $idle s sonra kapandı"
[ "$idle" -ge 50 ] || fail "ControlPersist süresi dolmadan kapandı"
wait_for 10 no_sockets || fail "soket kaldı: $(ls /tmp/waypipe-*)"

nvim_cmd "$SOCK" "qa!"
wait_for 10 sh -c "! kill -0 $gui 2>/dev/null"
wait_for 5 sh -c "! pgrep -x waypipe >/dev/null"
