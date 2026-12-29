# Pano ve yapıştırma (#6, #7): Neovim yazmacı -> foot, masaüstü <-> gömülü uygulama <->
# Neovim; metin ve PNG, iki yönde de.
SOCK="$XDG_RUNTIME_DIR/nvim-clip.sock"
export GDK_BACKEND=wayland NO_AT_BRIDGE=1
python3 - "$OUT" <<'PY'
import struct, sys, zlib
def png(path, rgb):
    def ch(t, b):
        return struct.pack(">I", len(b)) + t + b + struct.pack(">I", zlib.crc32(t + b))
    raw = b"".join(b"\0" + bytes(rgb) * 40 for _ in range(30))
    open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + ch(b"IHDR", struct.pack(">IIBBBBB", 40, 30, 8, 2, 0, 0, 0))
                           + ch(b"IDAT", zlib.compress(raw)) + ch(b"IEND", b""))
png(sys.argv[1] + "/masaustu.png", (255, 0, 0))
png(sys.argv[1] + "/inner.log.png", (0, 200, 0))
png(sys.argv[1] + "/goruntu.png", (0, 0, 255))
PY
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" \
  >/dev/null 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "set splitright"

HOST="$OUT/host.log"
INNER="$OUT/inner.log"
: > "$HOST"; : > "$INNER"
python3 "$E2E_DIR/clip_app.py" "$HOST" --title host --cmd "$OUT/host.cmd" 2>"$OUT/host.err" &
track_pid $!
wait_for 10 grep -q ready "$HOST"
# Pencere sway ağacına "ready"den sonra girer.
wait_for 10 swaymsg -q '[title="host"] focus' 2>/dev/null
sleep 0.3
focus() { swaymsg "[title=\"$1\"] focus" >/dev/null; sleep 0.3; }
# Masaüstü uygulaması odaktayken komut verilir; sonra nvgui'ye dönülür.
host() { focus host; printf '%s\n' "$*" > "$OUT/host.cmd"; sleep 0.4; }
gui() { swaymsg '[app_id="nvgui"] focus' >/dev/null; sleep 0.4; }
lua_is() { [ "$(nvim_lua "$SOCK" "$1" 2>/dev/null)" = "$2" ]; }
last() { tail -n 1 "$1"; }
last_is() { [ "$(last "$1")" = "$2" ]; }
host_gets() {
  host get
  wait_for 5 last_is "$HOST" "$1" || { echo "masaüstü panosu: $(last "$HOST")" >&2; return 1; }
}
gui

# 1) #6: `2yy` + `p` foot içindeki `cat > dosya`ya bire bir ve bir kez yapışır.
nvim_lua "$SOCK" "vim.api.nvim_buf_set_lines(0, 0, -1, false, {'ağaç ŞİĞÜÖÇ ıi', 'ikinci \"satır\" \`x\`', 'üçüncü'})"
nvim_cmd "$SOCK" "Nvgui run foot"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and l[1].state == 'Ready'
"
FOOT_BUF="$(nvim_lua "$SOCK" "return require('nvgui').list()[1].buf")"
sleep 0.5
vkbd type i
sleep 0.2
vkbd "type cat > $OUT/pasted.txt"
vkbd key Return
sleep 0.3
vkbd key ctrl+backslash
sleep 0.2
vkbd key ctrl+w
vkbd type h
sleep 0.2
vkbd type gg2yy
vkbd key ctrl+w
vkbd type l
sleep 0.2
lua_is "return vim.api.nvim_get_current_buf()" "$FOOT_BUF"
vkbd type p
sleep 1
lua_is "return vim.v.errmsg" ""
vkbd key ctrl+d
wait_for 5 test -s "$OUT/pasted.txt"
printf 'ağaç ŞİĞÜÖÇ ıi\nikinci "satır" `x`\n' > "$OUT/beklenen.txt"
assert_eq "$(sha256sum <"$OUT/pasted.txt")" "$(sha256sum <"$OUT/beklenen.txt")" "yapıştırılan: $(cat "$OUT/pasted.txt")"
shot clip_foot
echo "yapıştırma bire bir"

# 2) Masaüstü -> Neovim `+` ve foot.
host "text masaüstünden ğ 'x'"
gui
vkbd key ctrl+backslash
sleep 0.2
vkbd key ctrl+w
vkbd type h
vkbd type Go
vkbd key Escape
vkbd type '"+p'
wait_for 5 lua_is "return vim.fn.getline('.')" "masaüstünden ğ 'x'"
vkbd key ctrl+w
vkbd type l
vkbd type i
sleep 0.2
vkbd "type cat > $OUT/desk.txt"
vkbd key Return
sleep 0.3
vkbd key ctrl+shift+v
sleep 0.5
vkbd key Return
vkbd key ctrl+d
wait_for 5 test -s "$OUT/desk.txt"
assert_eq "$(cat "$OUT/desk.txt")" "masaüstünden ğ 'x'" "masaüstü -> foot"
vkbd key ctrl+backslash
sleep 0.2

# 3) Neovim `"+y` -> masaüstü.
vkbd key ctrl+w
vkbd type h
vkbd type 'gg"+yy'
sleep 0.3
host_gets "text 'ağaç ŞİĞÜÖÇ ıi\n'"
gui

# 4) Gömülü uygulama -> masaüstü ve Neovim.
nvim_cmd "$SOCK" "only"
nvim_cmd "$SOCK" "Nvgui run python3 $E2E_DIR/clip_app.py $INNER --title inner"
wait_for 10 grep -q ready "$INNER"
sleep 0.5
vkbd type i
sleep 0.3
vkbd type c
wait_for 5 grep -q 'copied text' "$INNER"
sleep 0.4
host_gets "text 'uygulamadan ğ 🙂'"
gui
wait_for 5 lua_is "return vim.fn.getreg('+')" "uygulamadan ğ 🙂"

# 5) Masaüstü -> gömülü uygulama: metin ve PNG.
host "text dışarıdan"
gui
vkbd type v
wait_for 5 last_is "$INNER" "text 'dışarıdan'"
host "png $OUT/masaustu.png"
gui
vkbd type v
wait_for 5 last_is "$INNER" "image 40 30 255 0 0"

# 6) Gömülü uygulama -> masaüstü: PNG.
vkbd type i
wait_for 5 grep -q 'copied png' "$INNER"
sleep 0.4
host_gets "image 40 30 0 200 0"
gui

# 7) `nvgui-image` görüntüleyicisinde `y`.
vkbd key ctrl+backslash
sleep 0.2
nvim_cmd "$SOCK" "only | enew | Nvgui image $OUT/goruntu.png"
sleep 1.5
vkbd type y
sleep 1
shot clip_image
host_gets "image 40 30 0 0 255"

nvim_cmd "$SOCK" "qa!" || true
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
