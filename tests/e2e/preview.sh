# Telescope içinde resim, video karesi, gömülü kapak ve ses bilgisi.
SOCK="$XDG_RUNTIME_DIR/nvim-preview.sock"
P="$XDG_RUNTIME_DIR/medya"
mkdir -p "$P"
encode() { timeout 5 ffmpeg -nostdin -v error "$@"; }
encode -f lavfi -i color=red:s=320x240 -frames:v 1 -update 1 "$P/resim.png"
encode -f lavfi -i color=lime:s=480x270:r=5 -t 2 -c:v ffv1 "$P/film.mkv"
encode -f lavfi -i color=blue:s=256x256 -frames:v 1 -update 1 "$P/mavi.png"
encode -f lavfi -i sine=d=2 -i "$P/mavi.png" -map 0:a -map 1:v -c:a flac -c:v copy \
  -disposition:v:0 attached_pic -metadata title=Deniz "$P/kapak.flac"
encode -f lavfi -i sine=d=2 -c:a flac -metadata title=Kapaksiz "$P/ses.flac"
cp "$P/film.mkv" "$P/eksik.mkv"

nvim --clean --headless --listen "$SOCK" -u NONE \
  --cmd "set rtp+=$NVGUI_LUA_DIR,/opt/nvim-plugins/plenary.nvim,/opt/nvim-plugins/telescope.nvim" \
  --cmd "cd $P" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "runtime plugin/telescope.lua"

pixels() {
  shot "$1"
  count="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/$1.ppm" "$2" 560 0 1280 760 | cut -d, -f1)"
  [ "$count" -gt 10000 ]
}
choose() {
  nvim_lua "$SOCK" "
    local picker = require('telescope.actions.state').get_current_picker(vim.api.nvim_get_current_buf())
    for row = 0, 4 do
      local e = picker.manager:get_entry(picker:get_index(row))
      if e and e[1] == '$1' then picker:set_selection(row) return end
    end
    error('Seçilemedi: $1')"
}
visible() {
  wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
    for _, w in ipairs(vim.api.nvim_list_wins()) do
      local b = vim.api.nvim_win_get_buf(w)
      if table.concat(vim.api.nvim_buf_get_lines(b, 0, -1, false), ' '):find([[$1]], 1, true) then return true end
    end
    return false"
}

nvim_lua "$SOCK" "
  require('telescope').setup({})
  require('telescope').load_extension('nvgui')
  require('telescope.builtin').find_files({
    find_command = { 'printf', '%s\\n', 'resim.png', 'film.mkv', 'kapak.flac', 'ses.flac', 'eksik.mkv' },
    layout_config = { width = 0.95, preview_width = 0.6 },
    sorting_strategy = 'ascending',
  })"
wait_for 5 pixels resim red
choose film.mkv
wait_for 5 pixels film green
choose kapak.flac
wait_for 5 pixels kapak blue
choose ses.flac
visible 'Başlık: Kapaksiz'
# Önceki videonun başlığı metin önizlemesinde kalmaz.
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
  for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.wo[w].winbar ~= '' then return false end end
  return true"
shot ses

# Yalnız Neovim'in PATH'i değişir.
nvim_lua "$SOCK" "_G.eski_yol = vim.env.PATH vim.env.PATH = '$P'"
choose eksik.mkv
visible 'requires ffmpeg, mpv (Fedora: sudo dnf install ffmpeg-free mpv)'
shot eksik
nvim_lua "$SOCK" "
  require('telescope.actions').close(vim.api.nvim_get_current_buf())
  local eski = vim.notify
  local iletiler = {}
  vim.notify = function(msg) table.insert(iletiler, msg) end
  vim.cmd('Show film.mkv')
  vim.notify = eski
  vim.env.PATH = _G.eski_yol
  assert(#iletiler == 1 and iletiler[1] == 'nvgui video: requires mpv (Fedora: sudo dnf install mpv)', vim.inspect(iletiler))
  assert(#vim.api.nvim_list_wins() == 1)"
wait_for 5 sh -c "! pgrep -x 'nvgui-image|ffmpeg|ffprobe' >/dev/null"
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return #require('nvgui').list() == 0"
kill -0 "$nvim_pid"
