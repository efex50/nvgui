# Uzak pencerede pano (#7) ve bırakma (#8): varsayılan kapalı, `--clipboard` ya da yerel
# `setup({ clipboard = { remote = true } })` açar; uzaktakiler kendi aralarında hep paylaşır.
export GDK_BACKEND=wayland NO_AT_BRIDGE=1
SSH_PORT=2220 SSHD_PORT=2221
. "$E2E_DIR/sshd.sh"
RHOME="$(ssh -p $SSH_PORT root@127.0.0.1 'echo $HOME')"
SOCK="$RHOME/.local/state/nvgui/sessions/pano/nvim.sock"
HOST="$OUT/host.log"
INNER="$OUT/inner.log"
: > "$HOST"; : > "$INNER"
printf 'x\n' > "$OUT/birak.txt"
# Masaüstü uygulaması solda (0-640), uzak pencere sağda açılır.
python3 "$E2E_DIR/clip_app.py" "$HOST" --title host --cmd "$OUT/host.cmd" --drag "$OUT/birak.txt" \
  2>"$OUT/host.err" &
track_pid $!
wait_for 10 grep -q ready "$HOST"
# Pencere sway ağacına "ready"den sonra girer.
wait_for 10 swaymsg -q '[title="host"] focus' 2>/dev/null
window() { swaymsg -t get_tree | grep -q '"app_id": "nvgui'; }
no_window() { ! window; }
host() { swaymsg '[title="host"] focus' >/dev/null; sleep 0.3; printf '%s\n' "$*" > "$OUT/host.cmd"; sleep 0.5; }
gui() { swaymsg focus right >/dev/null; sleep 0.6; }
lua_is() { [ "$(nvim_lua "$SOCK" "$1" 2>/dev/null)" = "$2" ]; }
reg() { nvim_lua "$SOCK" "return (vim.fn.getreg('+'):gsub('\n', '/'))"; }
last() { tail -n 1 "$1"; }
last_is() { [ "$(last "$1")" = "$2" ]; }
host_gets() {
  host get
  wait_for 5 last_is "$HOST" "$1" || { echo "masaüstü panosu: $(last "$HOST")" >&2; return 1; }
}
inner_gets() {
  vkbd type v
  wait_for 5 last_is "$INNER" "$1" || { echo "uzak uygulama: $(cat "$INNER")" >&2; return 1; }
}
fail() { echo "BAŞARISIZ: $*" >&2; exit 1; }
connect() { # <günlük> [seçenek...]
  log="$1"; shift
  nvgui --connect "ssh://root@127.0.0.1:$SSH_PORT/pano" --remote-nvgui "$B/nvgui" "$@" 2>"$OUT/$log" &
  conn=$!
  track_pid "$conn"
  wait_for 20 test -S "$SOCK"
  wait_for 15 window
  nvim_wait_attached "$SOCK"
  sleep 1
}
disconnect() {
  swaymsg '[app_id="^nvgui"] kill' >/dev/null
  wait_for 10 sh -c "! kill -0 $conn 2>/dev/null"
  wait_for 5 no_window
}
app() { # Uzak oturumda pano uygulamasını açar ya da odaklar; tuşlar ona gider.
  vkbd key Escape
  nvim_cmd "$SOCK" "only | enew"
  : > "$INNER"
  nvim_cmd "$SOCK" "Nvgui run python3 $E2E_DIR/clip_app.py $INNER --title inner"
  wait_for 10 grep -q ready "$INNER"
  wait_for 10 lua_is "for _, a in ipairs(require('nvgui').list()) do
    if a.buf == vim.api.nvim_get_current_buf() then return a.state end end" Ready
  sleep 1
  vkbd type i
  sleep 0.3
}
leave_app() {
  vkbd key ctrl+backslash
  sleep 0.3
}

# 1) Varsayılan: masaüstü panosu sunucuya gitmez, sunucununki masaüstüne gelmez.
host "text gizli"
connect kapali.log
host "text gizli"
gui
[ "$(reg)" != gizli ] || fail "izinsiz masaüstü panosu uzak Neovim'e gitti"
app
vkbd type v
wait_for 5 grep -q '^text\|^image' "$INNER"
! grep -q gizli "$INNER" || fail "izinsiz masaüstü panosu uzak uygulamaya gitti"
# Uzaktakiler kendi aralarında paylaşır: uygulama -> Neovim -> uygulama.
vkbd type c
wait_for 5 lua_is "return vim.fn.getreg('+')" "uygulamadan ğ 🙂"
leave_app
nvim_cmd "$SOCK" "only | enew"
nvim_lua "$SOCK" "vim.fn.setreg('+', 'uzaktan ğ')"
sleep 0.3
app
inner_gets "text 'uzaktan ğ'"
leave_app
host_gets "text 'gizli'"
gui
# Pencereye bırakılan dosya kopyalanmaz; açık bir ileti çıkar.
nvim_cmd "$SOCK" "only | enew | messages clear"
vkbd drag 320 400 960 400
wait_for 5 lua_is "return vim.fn.execute('messages'):find('dosya bu bilgisayarda', 1, true) ~= nil" true
nvim_lua "$SOCK" "return vim.fn.execute('messages')"
lua_is "return vim.api.nvim_buf_get_name(0)" "" || fail "uzak pencereye bırakılan dosya açıldı"
shot rem_clip_drop
disconnect

# 2) `--clipboard`: iki yönde de.
open_both() { # <günlük> [seçenek...]
  connect "$@"
  host "text masaüstünden ğ"
  gui
  wait_for 8 lua_is "return vim.fn.getreg('+')" "masaüstünden ğ"
  nvim_cmd "$SOCK" "only | enew"
  nvim_lua "$SOCK" "vim.fn.setreg('+', 'sunucudan ğ')"
  sleep 0.5
  host_gets "text 'sunucudan ğ'"
  gui
}
open_both acik.log --clipboard
app
host "text dışarıdan"
gui
inner_gets "text 'dışarıdan'"
vkbd type c
sleep 1
host_gets "text 'uygulamadan ğ 🙂'"
gui
leave_app
shot rem_clip_open
disconnect

# 3) Aynı izin yerel init.lua'dan: setup({ clipboard = { remote = true } }).
mkdir -p "$OUT/ayar/nvim"
echo "require('nvgui').setup({ clipboard = { remote = true } })" > "$OUT/ayar/nvim/init.lua"
XDG_CONFIG_HOME="$OUT/ayar" open_both ayar.log
nvim_cmd "$SOCK" "qa!" || true
wait "$conn" || true
wait_for 5 no_window
