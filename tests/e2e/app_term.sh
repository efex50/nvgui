# Terminal köprüsü: :terminal içindeki dış program (ratatui-nvgui, textual-nvgui protokolü) hücrelere resim koyar.
SOCK="$XDG_RUNTIME_DIR/nvim-term.sock"
ffmpeg -y -nostdin -v error -f lavfi -i "color=0x00ff00:s=400x200" -frames:v 1 "$OUT/yesil.png"
cat > "$OUT/program.py" <<'PY'
# Yalnız standart kitaplık: $NVIM soketine msgpack-rpc, terminale yer tutucu hücreler.
import os, socket, struct, sys, tty
def pack(v):
    if isinstance(v, int): return b"\xce" + struct.pack(">I", v)
    if isinstance(v, str): b = v.encode(); return b"\xdb" + struct.pack(">I", len(b)) + b
    if isinstance(v, list): return b"\xdd" + struct.pack(">I", len(v)) + b"".join(map(pack, v))
    return b"\xdf" + struct.pack(">I", len(v)) + b"".join(pack(k) + pack(x) for k, x in v.items())
s = socket.socket(socket.AF_UNIX); s.connect(os.environ["NVIM"]); s.settimeout(10)
s.sendall(pack([0, 1, "nvim_get_api_info", []]))
r = s.recv(65536)  # [1, 1, nil, [kanal, ...]]: 94 01 01 c0 92 <kanal>
assert r[:5] == b"\x94\x01\x01\xc0\x92" and r[5] < 128, r[:8]
chan = r[5]
def lua(ad, arg): s.sendall(pack([2, "nvim_exec_lua", [f'require("nvgui.embed").{ad}(...)', [arg]]]))
lua("hello", {"chan": chan, "pid": os.getpid(), "v": 1})
lua("set", {"chan": chan, "id": 7, "kind": "image", "path": sys.argv[1], "rows": 16, "cols": 60, "background": "#101010"})
D = lambda n: chr(0x300 + n)
def ciz(menu):
    o = "\x1b[?25l\x1b[2J"
    for y in range(16):
        o += f"\x1b[{y+3};61H" + "".join("\U0010EEEE" + D(7) + D(y) + D(x // 112) + D(x % 112) for x in range(60))
    if menu:
        for y in range(6): o += f"\x1b[{y+7};81H" + " " * 20
    sys.stdout.write(o); sys.stdout.flush()
tty.setraw(0); menu = False; ciz(menu)
while True:
    k = os.read(0, 1)
    if k == b" ": menu = not menu; ciz(menu)
    elif k == b"k": os._exit(3)
    elif k == b"q": break
PY
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR termguicolors" 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
lua() { python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" lua "$1"; }
until_lua() { wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1"; }
CW=$((1280 / $(lua "return vim.o.columns")))
CH=$((800 / $(lua "return vim.o.lines")))
baslat() { lua "R, E = require('nvgui.app').run({ 'python3', '$OUT/program.py', '$OUT/yesil.png' }, { placement = 'current', title = 'deneme' }) return tostring(E)"; }
bitti() { wait_for 5 sh -c "! pgrep -P $gui_pid -f nvgui-image >/dev/null"; }
assert_eq "$(baslat)" nil "program başlamadı"
renk resim 5 75 10 30 0 255 0 1 1
renk disi 0 0 40 59 0 255 0 0 0
# Program tuşu alır ve resmin üstüne menü açar.
until_lua "return vim.api.nvim_get_mode().mode == 't'"
vkbd key space
renk menu 6 80 6 20 0 255 0 0 0
renk menu_yani 6 70 6 9 0 255 0 1 1
vkbd key space
renk menu_kapandi 6 80 6 20 0 255 0 1 1
# Normal çıkış: buffer kapanır, üretici gider.
vkbd type q
until_lua "return R.closed()"
bitti
renk cikti 0 0 40 150 0 255 0 0 0
# Çöken program da iz bırakmaz; buffer hata okunsun diye kalır.
assert_eq "$(baslat)" nil "program ikinci kez başlamadı"
renk yeniden 5 75 10 30 0 255 0 1 1
until_lua "return vim.api.nvim_get_mode().mode == 't'"
vkbd type k
bitti
renk coktu 0 0 40 150 0 255 0 0 0
assert_eq "$(lua "return tostring(R.closed())")" false "çöken programın buffer'ı kapandı"
nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
