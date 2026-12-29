# `nvgui --connect takma-ad`: yalnızca nvim olan sunucu, kopma, nvssh oturumu, --install
export NO_AT_BRIDGE=1
SSH_PORT=2210 SSHD_PORT=2211
. "$E2E_DIR/sshd.sh"
# Kullanıcının ~/.ssh/config takma adı.
cat > "$SSHD/client" <<C
Host efes
  HostName 127.0.0.1
  Port $SSH_PORT
  User root
C
sed -i "s|-F none|-F $SSHD/client|" "$SSHD/bin/ssh"
remote() { ssh efes "$@"; }
RHOME="$(remote 'echo $HOME')"
SOCK="$RHOME/.local/state/nvgui/nvim/0.sock"
window() { swaymsg -t get_tree | grep -q '"app_id"'; }
no_window() { ! window; }
lua_is() { [ "$(nvim_lua "$1" "$2" 2>/dev/null)" = "$3" ]; }
has_ui() { lua_is "$1" "return #vim.api.nvim_list_uis()" "${2:-1}"; }
fail() { echo "BAŞARISIZ: $*" >&2; exit 1; }
if remote 'command -v nvgui' >/dev/null; then fail "sunucuda nvgui olmamalıydı"; fi

# 1) Çıplak ad yeter: sunucuda yalnızca nvim var, oturum 0 açılır.
mkdir -p "$RHOME/proje dizini"
nvgui --connect efes --dir "proje dizini" 2>"$OUT/plain.log" &
conn=$!
track_pid "$conn"
wait_for 20 test -S "$SOCK"
wait_for 15 window
wait_for 10 has_ui "$SOCK"
grep -q 'sunucuda nvgui yok' "$OUT/plain.log"
lua_is "$SOCK" "return vim.fn.getcwd()" "$RHOME/proje dizini" || fail "--dir uygulanmadı"
NVIM="$(cat "${SOCK%.sock}.pid")"
sleep 0.5
vkbd type imerhaba
wait_for 5 lua_is "$SOCK" "return vim.api.nvim_get_current_line()" merhaba
vkbd key Escape
sleep 0.5
shot con_plain

# 2) Sunucudaki nvim bu makinede program başlatamaz.
nvim_lua "$SOCK" "for _, ui in ipairs(vim.api.nvim_list_uis()) do vim.rpcnotify(ui.chan, 'nvgui', 'spawn_wayland', {buf = vim.api.nvim_get_current_buf(), argv = {'touch', '$OUT/kacak'}, cwd = '/'}) end"
wait_for 5 grep -q 'isteği yok sayıldı' "$OUT/plain.log"
sleep 0.5
[ ! -e "$OUT/kacak" ] || fail "uzak nvim yerelde program çalıştırdı"

# 3) Bağlantı kopunca aynı nvim'e dönülür.
kill -USR1 "$PROXY"
wait_for 20 grep -q 'yeniden bağlanıldı' "$OUT/plain.log"
wait_for 15 window
wait_for 10 has_ui "$SOCK"
kill -0 "$NVIM"
lua_is "$SOCK" "return vim.api.nvim_get_current_line()" merhaba || fail "metin kayboldu"

# 4) Pencereyi kapatmak oturumu bitirmez; yeniden bağlanınca sürer; listede görünür.
swaymsg kill >/dev/null
wait_for 10 sh -c "! kill -0 $conn 2>/dev/null"
rc=0; wait "$conn" || rc=$?
assert_eq "$rc" 0 "düz pencere çıkış kodu"
kill -0 "$NVIM"
nvgui --connect efes --list-sessions | grep -q "^0	düz$" || fail "oturum listede yok"
nvgui --connect efes 0 2>"$OUT/again.log" &
conn=$!
track_pid "$conn"
wait_for 15 has_ui "$SOCK"
assert_eq "$(cat "${SOCK%.sock}.pid")" "$NVIM" "aynı nvim"
# :q oturumu bitirir, istemci temiz çıkar.
nvim_cmd "$SOCK" "qa!" || true
rc=0; wait "$conn" || rc=$?
assert_eq "$rc" 0 ":qa çıkış kodu"
wait_for 5 no_window

# 5) nvssh ile açılmış oturuma bağlanır.
ND="$SSHD/rt/nvssh-0"
mkdir -p "$ND"
nvim --clean --headless --listen "$ND/api.sock" </dev/null >/dev/null 2>&1 &
NPID=$!
track_pid "$NPID"
echo "$NPID" > "$ND/api.pid"
wait_for_sock "$ND/api.sock"
nvgui --connect efes/api 2>"$OUT/nvssh.log" &
conn=$!
track_pid "$conn"
wait_for 15 has_ui "$ND/api.sock"
nvim_cmd "$ND/api.sock" "qa!" || true
wait "$conn"
wait_for 5 no_window

# 6) --install: yabancı klasöre dokunmaz; paketten kurar, sonra tam oturum açar.
PKG="$XDG_RUNTIME_DIR/paket"
mkdir -p "$PKG/bin" "$PKG/share/nvgui"
cp "$B/nvgui" "$B/nvgui-present" "$B/nvgui-canvas-triangle" "$PKG/bin/"
cp -r /work/lua /work/plugin "$PKG/share/nvgui/"
mkdir -p "$RHOME/opt/nvgui"
echo benim > "$RHOME/opt/nvgui/not.txt"
if "$PKG/bin/nvgui" --connect efes --install 2>"$OUT/foreign.log"; then fail "yabancı klasöre kurdu"; fi
grep -q 'dokunulmadı' "$OUT/foreign.log"
assert_eq "$(ls "$RHOME/opt/nvgui")" not.txt "yabancı klasör"
mkdir "$RHOME/opt/nvgui/bin"
printf '#!/bin/sh\nexit 1\n' > "$RHOME/opt/nvgui/bin/nvgui"
chmod +x "$RHOME/opt/nvgui/bin/nvgui"
# Sunucudaki nvgui açılamıyorsa (ör. Vulkan yok) nedeni yazılır, düz pencere gelir.
nvgui --connect efes bozuk 2>"$OUT/broken.log" &
conn=$!
track_pid "$conn"
BROKEN="$RHOME/.local/state/nvgui/nvim/bozuk.sock"
wait_for 15 has_ui "$BROKEN"
grep -q 'oturum açamadı' "$OUT/broken.log"
nvim_cmd "$BROKEN" "qa!" || true
wait "$conn"
wait_for 5 no_window
"$PKG/bin/nvgui" --connect efes tam --install 2>"$OUT/install.log" &
conn=$!
track_pid "$conn"
FULL="$RHOME/.local/state/nvgui/sessions/tam/nvim.sock"
wait_for 30 test -S "$FULL"
nvim_wait_attached "$FULL"
wait_for 15 window
assert_eq "$(sha256sum <"$RHOME/opt/nvgui/bin/nvgui")" "$(sha256sum <"$PKG/bin/nvgui")" "kurulan program"
assert_eq "$(cat "$RHOME/opt/nvgui/not.txt")" benim "başka dosya korunmalı"
[ -z "$(ls -d "$RHOME"/opt/.nvgui.* 2>/dev/null)" ] || fail "geçici kurulum dizini kaldı"
nvim_cmd "$FULL" "Nvgui triangle"
wait_for 10 pgrep -f "$RHOME/opt/nvgui/bin/nvgui-canvas-triangle" >/dev/null
sleep 1
shot con_full
nvgui --connect efes --list-sessions | grep -q "^tam	tam$" || fail "tam oturum listede yok"
nvim_cmd "$FULL" "qa!" || true
rc=0; wait "$conn" || rc=$?
echo "tam oturum :qa çıkış kodu: $rc"
wait_for 5 no_window

# 6) Sunucudaki nvgui akışı bilmiyorsa (eski sürüm) pencere waypipe ile taşınır.
cat > "$XDG_RUNTIME_DIR/eski-nvgui" <<C
#!/bin/sh
[ "\$1" = --help ] && exit 0
exec "$B/nvgui" "\$@"
C
chmod +x "$XDG_RUNTIME_DIR/eski-nvgui"
nvgui --connect efes eski --remote-nvgui "$XDG_RUNTIME_DIR/eski-nvgui" 2>"$OUT/old.log" &
conn=$!
track_pid "$conn"
OLD="$RHOME/.local/state/nvgui/sessions/eski/nvim.sock"
wait_for 20 test -S "$OLD"
wait_for 15 pgrep -x waypipe >/dev/null
nvim_wait_attached "$OLD"
wait_for 15 window
nvim_cmd "$OLD" "qa!" || true
wait "$conn" || true
wait_for 5 no_window
