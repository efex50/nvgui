# Gerçek snacks.nvim, fzf-lua ve oil.nvim ile resim, PDF, video ve müzik önizlemesi.
# NVGUI_PICKERS_DIR: üç deponun (snacks.nvim, fzf-lua, oil.nvim) kopyalandığı klasör.
D="${NVGUI_PICKERS_DIR:-}"
if [ -z "$D" ] || [ ! -d "$D/snacks.nvim" ] || [ ! -d "$D/fzf-lua" ] || [ ! -d "$D/oil.nvim" ]; then
  echo "ATLANDI: NVGUI_PICKERS_DIR içinde snacks.nvim, fzf-lua ve oil.nvim yok"
  return 0 2>/dev/null || exit 0
fi
command -v fzf >/dev/null || { echo "fzf yok (containers/Containerfile.dev)" >&2; exit 1; }
export NVGUI_PDFIUM_LIB="${NVGUI_PDFIUM_LIB:-/work/target/pdfium/lib/libpdfium.so}"
SOCK="$XDG_RUNTIME_DIR/nvim-pickers.sock"
P="$XDG_RUNTIME_DIR/medya"
mkdir -p "$P"
encode() { timeout 10 ffmpeg -nostdin -v error "$@"; }
encode -f lavfi -i color=red:s=320x240 -frames:v 1 -update 1 "$P/a-resim.png"
python3 "$E2E_DIR/pdf_make.py" "$P/b-belge.pdf" 2 0,0,1
encode -f lavfi -i color=lime:s=480x270:r=5 -t 2 -c:v ffv1 "$P/c-film.mkv"
encode -f lavfi -i color=blue:s=256x256 -frames:v 1 -update 1 "$XDG_RUNTIME_DIR/mavi.png"
encode -f lavfi -i sine=d=2 -i "$XDG_RUNTIME_DIR/mavi.png" -map 0:a -map 1:v -c:a flac -c:v copy \
  -disposition:v:0 attached_pic "$P/d-kapak.flac"
printf 'düz metin satırı\n' >"$P/e-not.txt"

nvim --clean --headless --listen "$SOCK" -u NONE \
  --cmd "set rtp+=$NVGUI_LUA_DIR,$D/snacks.nvim,$D/fzf-lua,$D/oil.nvim" --cmd "cd $P" \
  >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_lua "$SOCK" "
  require('snacks').setup({ picker = { enabled = true } })
  require('oil').setup({})
  require('nvgui').setup({ preview = { snacks = true, fzf_lua = true, oil = true } })"

wait_lua() { wait_for 8 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1"; }
pixels() {
  shot "$1"
  [ "$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/$1.ppm" "$2" 560 0 1280 760 | cut -d, -f1)" -gt 1500 ]
}
see() { wait_for 8 pixels "$1" "$2" || { echo "BAŞARISIZ: $1 önizlemesi ($2) görünmedi" >&2; exit 1; }; }
# Aynı anda en çok bir önizleme üreticisi.
producers() { n="$(pgrep -x 'nvgui-image|nvgui-pdf' | wc -l)"; [ "$n" -le 1 ]; }
single() {
  # Kapanan üretici sinyalden biraz sonra ölür.
  wait_for 4 producers || { echo "BAŞARISIZ: $n üretici: $1" >&2; exit 1; }
}
clean() {
  wait_for 5 sh -c "! pgrep -x 'nvgui-image|nvgui-pdf|ffmpeg|ffprobe' >/dev/null" \
    || { echo "BAŞARISIZ: süreç kaldı: $1" >&2; pgrep -ax 'nvgui-image|nvgui-pdf|ffmpeg|ffprobe'; exit 1; }
  wait_lua "return #require('nvgui').list() == 0" || { echo "BAŞARISIZ: canvas kaldı: $1" >&2; exit 1; }
  wait_lua "return #vim.api.nvim_list_wins() == 1" || { echo "BAŞARISIZ: pencere kaldı: $1" >&2; exit 1; }
}
four() { # <ad> <sonraki>: dört türü sırayla gösterir
  see "$1-resim" red; single "$1 resim"
  $2 2; see "$1-pdf" blue; single "$1 pdf"
  $2 3; see "$1-video" green; single "$1 video"
  $2 4; see "$1-muzik" blue; single "$1 müzik"
}
# Hızlı gezinme: ileri geri, son seçim görünür.
rapid() { # <ad> <seç>
  for _ in 1 2 3; do for i in 1 2 3 4 3 2; do $2 "$i"; done; single "$1 hızlı"; done
  $2 3
  see "$1-hizli" green
  sleep 0.5
  single "$1 son"
  [ "$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/$1-hizli.ppm" red 560 0 1280 760 | cut -d, -f1)" -lt 1500 ] \
    || { echo "BAŞARISIZ: $1 eski önizleme kaldı" >&2; exit 1; }
}

# snacks.nvim
snacks_open() {
  nvim_lua "$SOCK" "
    local items = {}
    for _, n in ipairs({ 'a-resim.png', 'b-belge.pdf', 'c-film.mkv', 'd-kapak.flac', 'e-not.txt' }) do
      items[#items + 1] = { file = '$P/' .. n, text = n }
    end
    require('snacks').picker.pick({ items = items, format = 'text', focus = 'list',
      layout = { layout = { box = 'horizontal', width = 0.95, height = 0.9,
        { box = 'vertical', border = 'rounded', { win = 'input', height = 1 }, { win = 'list' } },
        { win = 'preview', border = 'rounded', width = 0.6 } } } })"
  sleep 0.5
}
snacks_sel() { nvim_lua "$SOCK" "require('snacks').picker.get()[1].list:move($1, true)"; }
snacks_open
four snacks snacks_sel
rapid snacks snacks_sel
snacks_sel 5
wait_lua "for _, w in ipairs(vim.api.nvim_list_wins()) do
  if table.concat(vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(w), 0, -1, false)):find('düz metin satırı', 1, true) then return true end
end return false"
shot snacks-metin
snacks_sel 1; see snacks-donus red
vkbd key esc
clean "snacks Esc"
snacks_open; see snacks-yeniden red
vkbd key enter
wait_for 8 sh -c "[ \$(pgrep -x nvgui-image | wc -l) -le 1 ]"
# Seçim resmi görüntüleyicide açar; onu kapatınca hiçbir şey kalmaz.
sleep 0.5; shot snacks-secim
nvim_cmd "$SOCK" "silent! %bwipeout!"
clean "snacks seçim"
snacks_open; see snacks-q red
nvim_lua "$SOCK" "vim.api.nvim_win_close(require('snacks').picker.get()[1].list.win.win, true)"
clean "snacks :q"

# fzf-lua: seçim gerçek fzf içinde tuşlarla değişir.
fzf_at=1
fzf_sel() {
  while [ "$fzf_at" -lt "$1" ]; do vkbd key down; fzf_at=$((fzf_at + 1)); done
  while [ "$fzf_at" -gt "$1" ]; do vkbd key up; fzf_at=$((fzf_at - 1)); done
}
fzf_open() {
  fzf_at=1
  nvim_lua "$SOCK" "
    require('fzf-lua').fzf_exec({ 'a-resim.png', 'b-belge.pdf', 'c-film.mkv', 'd-kapak.flac', 'e-not.txt' }, {
      previewer = 'builtin', cwd = '$P', fzf_opts = { ['--layout'] = 'reverse' },
      actions = { enter = require('fzf-lua').actions.file_edit },
      winopts = { width = 0.95, height = 0.9, preview = { layout = 'horizontal', horizontal = 'right:60%' } } })"
  sleep 0.8
}
fzf_open
four fzf fzf_sel
rapid fzf fzf_sel
fzf_sel 5
wait_lua "for _, w in ipairs(vim.api.nvim_list_wins()) do
  if table.concat(vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(w), 0, -1, false)):find('düz metin satırı', 1, true) then return true end
end return false"
shot fzf-metin
fzf_sel 1; see fzf-donus red
vkbd key esc
clean "fzf Esc"
fzf_open; see fzf-yeniden red
vkbd key enter
sleep 0.8; shot fzf-secim
nvim_cmd "$SOCK" "silent! %bwipeout!"
clean "fzf seçim"
fzf_open; see fzf-q red
nvim_lua "$SOCK" "vim.api.nvim_win_close(0, true)"
clean "fzf :q"

# oil.nvim
oil_sel() { nvim_lua "$SOCK" "
  for _, w in ipairs(vim.api.nvim_list_wins()) do
    if vim.bo[vim.api.nvim_win_get_buf(w)].filetype == 'oil' then
      vim.api.nvim_set_current_win(w)
      vim.api.nvim_win_set_cursor(w, { $1, 0 })
      vim.api.nvim_exec_autocmds('CursorMoved', { buffer = vim.api.nvim_win_get_buf(w) })
    end
  end"; }
# Piksel denetimi sağ yarıya bakar.
nvim_cmd "$SOCK" "set splitright"
oil_open() {
  nvim_cmd "$SOCK" "Oil $P"
  wait_lua "return vim.bo.filetype == 'oil' and require('oil').get_cursor_entry() ~= nil"
  oil_sel 1
  nvim_lua "$SOCK" "require('oil').open_preview()"
}
oil_open
four oil oil_sel
rapid oil oil_sel
oil_sel 5
wait_lua "for _, w in ipairs(vim.api.nvim_list_wins()) do
  if table.concat(vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(w), 0, -1, false)):find('düz metin satırı', 1, true) then return true end
end return false"
shot oil-metin
oil_sel 1; see oil-donus red
# :q Oil penceresini kapatır; önizleme penceresi ayrıca kapatılır (Oil'in davranışı).
nvim_lua "$SOCK" "
  for _, w in ipairs(vim.api.nvim_list_wins()) do
    if vim.w[w].oil_preview then vim.api.nvim_win_close(w, true) end
  end"
nvim_cmd "$SOCK" "enew | silent! %bwipeout!"
clean "oil önizleme kapatma"
oil_open; see oil-yeniden red
nvim_lua "$SOCK" "require('oil').select()"
sleep 0.8; shot oil-secim
nvim_cmd "$SOCK" "silent! only | enew | silent! %bwipeout!"
clean "oil seçim"
kill -0 "$nvim_pid"
