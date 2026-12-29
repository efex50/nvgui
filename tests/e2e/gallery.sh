# Dizin galerisi (#22) ve kaydedilmemiş SVG'nin canlı önizlemesi (#18)
SOCK="$XDG_RUNTIME_DIR/nvim-gallery.sock"
IMG="$OUT/dizin"
rm -rf "$IMG"; mkdir -p "$IMG"
svg() { printf '<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300"><rect width="400" height="300" fill="%s"/></svg>\n' "$1"; }
svg '#f00' > "$IMG/a1.svg"
svg '#0c0' > "$IMG/a2.svg"
svg '#00f' > "$IMG/a10.svg"
echo metin > "$IMG/a3.txt"
export XDG_STATE_HOME="$XDG_RUNTIME_DIR/state"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" --cmd "cd $IMG" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
until_lua() { wait_for "$1" python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$2"; }
bar() {
  until_lua 6 "for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.wo[w].winbar:find([==[$1]==], 1, true) then return true end end return false" \
    || { python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" lua "return vim.wo.winbar .. ' | ' .. vim.fn.execute('messages')" >&2; shot hata; exit 1; }
}
see() { # <ad> <renk> <x0> <x1> <en az>
  i=0
  while [ "$i" -lt 25 ]; do
    shot "$1"
    n="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/$1.ppm" "$2" "$3" 0 "$4" 760 | cut -d, -f1)"
    [ "$n" -ge "$5" ] && { echo "$1: $2 $n piksel"; return 0; }
    sleep 0.2; i=$((i + 1))
  done
  echo "BAŞARISIZ: $1 için $2 görünmedi ($n)" >&2; exit 1
}

# 1) Gezinme: doğal sıra, metin dosyası atlanır, uçta sarar.
nvim_cmd "$SOCK" "Nvgui image a1.svg"
bar "1/3 a1.svg"; see gal_1 red 0 1280 60000
vkbd type ']'; bar "2/3 a2.svg"; see gal_2 green 0 1280 60000
vkbd type n; bar "3/3 a10.svg"; see gal_3 blue 0 1280 60000
vkbd type ']'; bar "1/3 a1.svg"; see gal_sar red 0 1280 60000
vkbd type '['; bar "3/3 a10.svg"
vkbd type '2p'; bar "1/3 a1.svg"
# Hızlı ardışık geçişte son seçim görünür, tek süreç kalır.
vkbd type ']]]]]'; bar "3/3 a10.svg"; see gal_hizli blue 0 1280 60000
[ "$(pgrep -xc nvgui-image)" -eq 1 ] || { echo "BAŞARISIZ: süreç sayısı" >&2; exit 1; }
# Yeni dosya sonraki geçişte görünür.
svg '#0c0' > "$IMG/a11.svg"
vkbd type ']'; bar "4/4 a11.svg"; see gal_yeni green 0 1280 60000
vkbd type ':bwipeout!'; vkbd key enter
wait_for 5 sh -c "! pgrep -x nvgui-image >/dev/null"

# 2) Canlı SVG: kaydedilmemiş metin sağda, kaynak solda.
nvim_cmd "$SOCK" "only | edit canli.svg"
nvim_lua "$SOCK" "vim.api.nvim_buf_set_lines(0, 0, -1, false, { '<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"400\" height=\"300\">', '<rect width=\"400\" height=\"300\" fill=\"#f00\"/>', '</svg>' })"
nvim_cmd "$SOCK" "Nvgui svg"
see svg_ilk red 640 1280 60000
vkbd type '2G0f#lct"00f'; vkbd key esc
see svg_yazildi blue 640 1280 60000
# Yazarken (ekleme kipinde) de güncellenir; geçersiz ara XML son görüntüyü korur.
vkbd type '2Go<circle'
bar "SVG satır"
see svg_hata blue 640 1280 60000
vkbd type ' cx="200" cy="150" r="140" fill="#0c0"/>'
see svg_duzeldi green 640 1280 30000
until_lua 5 "for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.wo[w].winbar:find('Hata', 1, true) then return false end end return true"
vkbd key esc
[ ! -e "$IMG/canli.svg" ] || { echo "BAŞARISIZ: önizleme dosyayı yazdı" >&2; exit 1; }

# 3) Yakınlık güncellemede korunur.
vkbd key ctrl+w; vkbd type l
vkbd type '+++'
sleep 0.5
zoom() { nvim_lua "$SOCK" "local b = vim.api.nvim_get_current_buf() return string.format('%.3f', require('nvgui.canvas')._view(b, vim.api.nvim_get_current_win()).zoom)"; }
Z="$(zoom)"
vkbd key ctrl+w; vkbd type h
vkbd type 'Go<!-- not -->'; vkbd key esc
sleep 0.6
vkbd key ctrl+w; vkbd type l
assert_eq "$(zoom)" "$Z" "yakınlık korunmalı"
shot svg_yakin
vkbd key ctrl+w; vkbd type h
vkbd type ':bwipeout!'; vkbd key enter
wait_for 5 sh -c "! pgrep -x nvgui-image >/dev/null"
kill -0 "$nvim_pid"
