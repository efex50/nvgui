# Uygulama kiti: tek buffer'da iç pencereler; resim/video hücrelere oturur, menü üstünü örter, fare ve tuşlar uygulamaya gider.
SOCK="$XDG_RUNTIME_DIR/nvim-app.sock"
ffmpeg -y -nostdin -v error -f lavfi -i "color=0x00ff00:s=400x200" -frames:v 1 "$OUT/yesil.png"
ffmpeg -y -nostdin -v error -f lavfi -i "color=0x0000ff:s=300x300" -frames:v 1 "$OUT/mavi.png"
timeout 20 ffmpeg -y -nostdin -v error -f lavfi -i "testsrc2=s=640x360:r=30:d=20" -c:v mpeg4 -q:v 5 "$OUT/film.mkv"
cat > "$OUT/app.lua" <<'LUA'
vim.g.mapleader = " "
vim.o.mouse = "a"
_G.olay, _G.leader = {}, 0
vim.keymap.set("n", "<leader>x", function() _G.leader = _G.leader + 1 end)
function _G.baslat(dir)
  local app = require("nvgui.app").new({ title = "deneme" })
  _G.app = app
  _G.liste = app:window({ row = 0, col = 0, rows = 40, cols = 50, border = "single", title = "Liste" })
  for i = 0, 20 do _G.liste:put(i, 1, "Şarkı " .. i) end
  _G.resim = app:surface({ image = dir .. "/yesil.png", row = 2, col = 60, rows = 16, cols = 60, alt = "resim" })
  _G.video = app:surface({ video = dir .. "/film.mkv", row = 20, col = 60, rows = 16, cols = 60 })
  app:bind("<Space>", function() _G.olay[#_G.olay + 1] = "bosluk" end)
  app:on("mouse", function(e) if e.kind == "press" then _G.olay[#_G.olay + 1] = ("fare %d %d"):format(e.row, e.col) end end)
end
LUA
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" --cmd "luafile $OUT/app.lua" 2>"$OUT/nvim.log" &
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
echo "hücre: ${CW}x${CH}"
# Hücre dikdörtgenindeki renk oranı koşulu sağlanana kadar bekler: renk <ad> <satır> <sütun> <satır sayısı> <sütun sayısı> <r> <g> <b> <en az> <en çok>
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
once="$(lua "return #vim.api.nvim_list_wins()")"
lua "baslat('$OUT') return 1" >/dev/null
assert_eq "$(lua "return #vim.api.nvim_list_wins()")" "$once" "iç pencere nvim penceresi açtı"
# 400x200 resim 60x16 hücreye oranı korunarak sığar: ortası dolu, dışarı taşmaz.
renk resim 5 75 10 30 0 255 0 1 1
# Resmin kenar boşluğu pencerenin zemininde (varsayılan şemada #14161b).
renk kenar 2 60 1 60 20 22 27 1 1
renk resim_solu 0 0 40 59 0 255 0 0 0
renk resim_ustu 0 60 2 60 0 255 0 0 0

# Video akar.
shot video_a
sleep 0.5
shot video_b
D="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/video_a.ppm" "$OUT/video_b.ppm" $((60 * CW)) $((20 * CH)) $((120 * CW)) $((36 * CH)) 12)"
python3 -c "assert float('$D') > 0.002, 'video akmıyor: $D'"

# Menü boşluklarıyla birlikte resmi örter; kapanınca aynı yer geri gelir.
lua "menu = app:window({ row = 6, col = 80, rows = 6, cols = 20, z = 3, border = 'rounded', title = 'Yardım' }); menu:put(1, 2, 'q  çık') return 1" >/dev/null
renk menu 6 80 6 20 0 255 0 0 0
renk menu_yani 6 70 6 9 0 255 0 1 1
lua "menu:close() return 1" >/dev/null
renk menu_kapandi 6 80 6 20 0 255 0 1 1

# Taşıma ve kaynak değişimi.
lua "resim:move(2, 100) return 1" >/dev/null
renk tasindi 5 115 10 30 0 255 0 1 1
renk eski_yer 5 62 10 30 0 255 0 0 0
lua "resim:move(2, 60) resim:set_image('$OUT/mavi.png') return 1" >/dev/null
renk degisti 6 85 8 10 0 0 255 1 1

# Tuş ve fare uygulamada; çıkınca leader kullanıcıda (tuşlar arası beklemeyle).
until_lua "return vim.api.nvim_get_mode().mode == 't'"
vkbd key space
until_lua "return olay[1] == 'bosluk'"
vkbd "click $((90 * CW + 2)) $((8 * CH + 2)) left"
until_lua "return olay[2] == 'fare 8 90'"
vkbd key ctrl+backslash
vkbd key ctrl+n
until_lua "return vim.api.nvim_get_mode().mode == 'nt'"
vkbd key space
sleep 0.1
vkbd type x
until_lua "return leader == 1 and #olay == 2"

# İki pencere: yüzey ikisinde de görünür; sekme değişince kaybolur ve geri gelir.
nvim_cmd "$SOCK" "tabnew"
renk sekme 5 62 10 50 0 0 255 0 0
nvim_cmd "$SOCK" "tabclose"
renk sekme_donus 6 85 8 10 0 0 255 1 1

# Kapanış: yüzeyler, gizli buffer'lar ve üreticiler gider.
lua "app:close() return 1" >/dev/null
renk kapandi 0 0 40 150 0 0 255 0 0
wait_for 5 sh -c "! pgrep -P $gui_pid -f 'nvgui-(image|video)' >/dev/null"
# Hazır bekleyen mpv (Wayland) nvgui'nindir; uygulamanın canvas buffer'ları kalmaz.
assert_eq "$(lua "return #vim.tbl_filter(function(b) return (vim.api.nvim_buf_get_lines(b, 0, 1, false)[1] or ''):find('nvgui canvas', 1, true) ~= nil or vim.bo[b].buftype == 'terminal' end, vim.api.nvim_list_bufs())")" 0 "gizli buffer kaldı"
nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
