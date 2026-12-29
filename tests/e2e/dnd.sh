# Dosya bırakma (#8): masaüstü uygulamasından Neovim penceresine ve gömülü uygulamaya.
SOCK="$XDG_RUNTIME_DIR/nvim-dnd.sock"
export GDK_BACKEND=wayland NO_AT_BRIDGE=1
DIR="$OUT/dosyalar"
mkdir -p "$DIR"
printf 'BIRINCI\n' > "$DIR/boş luk 'ğ'.txt"
printf 'IKINCI\n' > "$DIR/-ikinci %20 #.txt"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" \
  >/dev/null 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
SRC="$OUT/src.log"
: > "$SRC"
python3 "$E2E_DIR/clip_app.py" "$SRC" --title src --drag "$DIR/boş luk 'ğ'.txt" "$DIR/-ikinci %20 #.txt" \
  2>"$OUT/src.err" &
track_pid $!
wait_for 10 grep -q ready "$SRC"
sleep 0.5
# Sway yan yana döşer: nvgui solda (0-640), kaynak sağda.
nvim_cmd "$SOCK" "set splitright | vsplit | enew"
sleep 0.5
lua_is() { [ "$(nvim_lua "$SOCK" "$1" 2>/dev/null)" = "$2" ]; }
names() {
  nvim_lua "$SOCK" "local out = {} for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    out[#out+1] = vim.fn.getbufline(vim.api.nvim_win_get_buf(w), 1)[1] or '' end return table.concat(out, ',')"
}
orange() {
  python3 -c "
d=open('$OUT/$1.ppm','rb').read()[-1280*800*3:]
print(sum(d[i]>240 and abs(d[i+1]-136)<12 and d[i+2]<12 for y in range(800) for i in range(y*3840+$2*3,y*3840+$3*3,3)))"
}

# 1) Sürüklerken hedef pencere vurgulanır, ayrılınca temizlenir.
vkbd press 960 400
sleep 0.2
for x in 900 800 700 600 500 400 300 200 120; do vkbd move "$x" 300; sleep 0.04; done
sleep 0.5
shot dnd_hover
[ "$(orange dnd_hover 0 320)" -gt 500 ] || { echo "BAŞARISIZ: hedef vurgulanmadı" >&2; exit 1; }
[ "$(orange dnd_hover 330 640)" -lt 100 ] || { echo "BAŞARISIZ: yanlış pencere vurgulandı" >&2; exit 1; }
for x in 300 500 700 900; do vkbd move "$x" 300; sleep 0.04; done
sleep 0.5
shot dnd_left
[ "$(orange dnd_left 0 640)" -lt 100 ] || { echo "BAŞARISIZ: ayrılınca vurgu kaldı" >&2; exit 1; }
vkbd release
sleep 0.5

# 2) Sol pencereye bırak: ilki orada, ikincisi bölünerek.
vkbd drag 960 400 120 300
wait_for 5 lua_is "return #vim.api.nvim_tabpage_list_wins(0)" 3
sleep 0.5
NAMES="$(names)"
echo "pencereler: $NAMES"
case "$NAMES" in *BIRINCI*) ;; *) echo "BAŞARISIZ: ilk dosya açılmadı" >&2; exit 1;; esac
case "$NAMES" in *IKINCI*) ;; *) echo "BAŞARISIZ: ikinci dosya açılmadı" >&2; exit 1;; esac
lua_is "return vim.fn.getline(1)" BIRINCI
lua_is "return vim.fn.win_screenpos(0)[2] == 1" true
shot dnd_open

# 3) Gömülü uygulamanın üstüne bırakma ona DnD olarak gider.
INNER="$OUT/inner.log"
: > "$INNER"
nvim_cmd "$SOCK" "only | enew"
nvim_cmd "$SOCK" "Nvgui run python3 $E2E_DIR/clip_app.py $INNER --title inner"
wait_for 10 grep -q ready "$INNER"
sleep 0.8
vkbd drag 960 400 480 400
wait_for 5 grep -q '^drop file://' "$INNER"
grep '^drop' "$INNER"
grep -q '^drop file://.*%C4%9F.*file://.*%2520' "$INNER"
shot dnd_app

nvim_cmd "$SOCK" "qa!" || true
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
