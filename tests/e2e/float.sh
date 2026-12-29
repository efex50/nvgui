# Büyütme ve yüzen pencere (#16): foot F11, :Nvgui float, fareyle taşıma, katman sırası.
SOCK="$XDG_RUNTIME_DIR/nvim-float.sock"
export GDK_BACKEND=wayland NO_AT_BRIDGE=1
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" \
  >/dev/null 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
lua_is() { [ "$(nvim_lua "$SOCK" "$1" 2>/dev/null)" = "$2" ]; }
nvim_cmd "$SOCK" "set splitright mouse=a"
# Kırmızı arka plan (OSC 11): büyüyünce de tüm yüzey kırmızıdır. Yazılan dosyaya eklenir.
cat > "$OUT/red.sh" <<SH
#!/bin/sh
printf '\033]11;#ff0000\007'
exec cat >> "$OUT/typed.txt"
SH
chmod +x "$OUT/red.sh"
nvim_lua "$SOCK" "require('nvgui').spawn({ argv = { 'foot', '--override=key-bindings.fullscreen=Mod1+Return', '$OUT/red.sh' } })"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and l[1].state == 'Ready'
"
BUF="$(nvim_lua "$SOCK" "return require('nvgui').list()[1].buf")"
sleep 0.8
red() { # <görüntü>
  python3 -c "
d=open('$OUT/$1.ppm','rb').read()[-1280*800*3:]
print(sum(d[i]>150 and d[i+1]<90 and d[i+2]<90 for i in range(0,len(d),3)))"
}
shot float_split
SPLIT="$(red float_split)"

# 1) Uygulama F11 ile tam ekran ister; çıkınca düzen ve uygulama odağı geri gelir.
vkbd type i
sleep 0.3
vkbd key alt+Return
wait_for 5 lua_is "return #vim.api.nvim_list_tabpages()" 2
sleep 0.8
shot float_full
FULL="$(red float_full)"
[ "$FULL" -gt $((SPLIT * 3 / 2)) ] || { echo "BAŞARISIZ: büyümedi ($SPLIT -> $FULL)" >&2; exit 1; }
vkbd type buyukken
vkbd key Return
wait_for 5 grep -q buyukken "$OUT/typed.txt"
vkbd key alt+Return
wait_for 5 lua_is "return #vim.api.nvim_list_tabpages()" 1
sleep 0.8
vkbd type sonra
vkbd key Return
wait_for 5 grep -q sonra "$OUT/typed.txt"
lua_is "return #vim.api.nvim_tabpage_list_wins(0)" 2
lua_is "return vim.api.nvim_get_current_buf()" "$BUF"
shot float_restored

# 2) :Nvgui float köşeye alır; altındaki metin görünür kalır, yüzen üstte örter.
vkbd key ctrl+backslash
sleep 0.3
nvim_cmd "$SOCK" "Nvgui float"
wait_for 5 lua_is "return require('nvgui.float').is_floating($BUF)" true
sleep 1
shot float_float
corner() { # <görüntü> <x0> <y0> <x1> <y1>: kırmızı piksel
  python3 -c "
d=open('$OUT/$1.ppm','rb').read()[-1280*800*3:]
print(sum(d[i]>150 and d[i+1]<90 and d[i+2]<90 for y in range($3,$5) for i in range(y*3840+$2*3,y*3840+$4*3,3)))"
}
[ "$(corner float_float 840 480 1270 770)" -gt 40000 ] || { echo "BAŞARISIZ: sağ altta değil" >&2; exit 1; }
[ "$(corner float_float 0 0 700 400)" -lt 1000 ] || { echo "BAŞARISIZ: köşe dışında çizildi" >&2; exit 1; }

# 3) Kenarlığından fareyle taşınır, sağ alt köşeden boyutlanır.
cfg() { nvim_lua "$SOCK" "for _, w in ipairs(vim.api.nvim_list_wins()) do local c = vim.api.nvim_win_get_config(w)
  if c.relative ~= '' then return c.row..' '..c.col..' '..c.width..' '..c.height end end return ''"; }
cell() { nvim_lua "$SOCK" "return math.floor($1)"; }
set -- $(cfg)
ROW=$1 COL=$2 W=$3 H=$4
COLS="$(nvim_lua "$SOCK" "return vim.o.columns")"
LINES_="$(nvim_lua "$SOCK" "return vim.o.lines")"
px() { echo $(( ($1 * 1280) / COLS + 640 / COLS )); }
py() { echo $(( ($1 * 800) / LINES_ + 400 / LINES_ )); }
vkbd drag "$(px $((COL + 5)))" "$(py $ROW)" "$(px $((COL + 5 - 40)))" "$(py $((ROW - 10)))"
sleep 0.8
set -- $(cfg)
echo "taşıma: $ROW $COL -> $1 $2"
[ "$1" -lt "$ROW" ] && [ "$2" -lt "$COL" ] || { echo "BAŞARISIZ: fareyle taşınmadı" >&2; exit 1; }
ROW=$1 COL=$2
vkbd drag "$(px $((COL + W + 1)))" "$(py $((ROW + H + 1)))" "$(px $((COL + W + 11)))" "$(py $((ROW + H + 5)))"
sleep 0.8
set -- $(cfg)
echo "boyut: $W x $H -> $3 x $4"
[ "$3" -gt "$W" ] && [ "$4" -gt "$H" ] || { echo "BAŞARISIZ: boyutlanmadı" >&2; exit 1; }
shot float_moved

# 4) Üstteki yüzen pencere (ör. seçici) gömülü yüzeyi örter.
before="$(red float_moved)"
nvim_lua "$SOCK" "local b = vim.api.nvim_create_buf(false, true)
  local c = vim.api.nvim_win_get_config(require('nvgui.float') and vim.tbl_filter(function(w) return vim.api.nvim_win_get_config(w).relative ~= '' end, vim.api.nvim_list_wins())[1])
  _G.over = vim.api.nvim_open_win(b, false, {relative='editor', row=c.row+2, col=c.col+2, width=20, height=5, zindex=200, style='minimal', border='single'})"
sleep 0.8
shot float_covered
[ "$(red float_covered)" -lt $((before - 8000)) ] || { echo "BAŞARISIZ: üstteki pencere örtmedi" >&2; exit 1; }
nvim_lua "$SOCK" "vim.api.nvim_win_close(_G.over, true)"

# 5) Tekrarında eski yerine döner; yüzenken kapatılınca süreç kalmaz.
nvim_cmd "$SOCK" "Nvgui float $BUF"
wait_for 5 lua_is "return #vim.api.nvim_tabpage_list_wins(0)" 2
sleep 0.5
shot float_back
nvim_cmd "$SOCK" "Nvgui float $BUF"
FOOT_PID="$(pgrep -x foot | head -1)"
nvim_lua "$SOCK" "for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.api.nvim_win_get_config(w).relative ~= '' then vim.api.nvim_set_current_win(w) end end"
nvim_cmd "$SOCK" "q"
wait_for 8 sh -c "! kill -0 $FOOT_PID 2>/dev/null"
wait_for 5 lua_is "return #require('nvgui').list()" 0

# 6) Canvas da yüzer.
nvim_cmd "$SOCK" "only | Nvgui triangle"
sleep 1.5
nvim_cmd "$SOCK" "Nvgui float"
sleep 1
shot float_canvas
nvim_cmd "$SOCK" "qa!" || true
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
