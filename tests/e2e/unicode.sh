# Kabul 4e: Unicode (Türkçe, CJK, renkli 2-hücre emoji, birleşik), split, sekme, float, Telescope
SOCK="$XDG_RUNTIME_DIR/nvim-unicode.sock"
UNI_FILE="$OUT/unicode.txt"
TS_DIR="$OUT/tscope_dir"
mkdir -p "$TS_DIR"
printf 'ozel icerik\n' > "$TS_DIR/bul_beni_ozel_dosya.txt"
printf 'diger dosya\n' > "$TS_DIR/diger.txt"

python3 - "$UNI_FILE" <<'PY'
import sys
lines = [
    "TR: ağaç ŞİĞÜÖÇ ıi Örnek",
    "CJK: 日本語 中文 한국어",
    "😀",
    "COMB: e\u0301 a\u0302 o\u0308",
]
with open(sys.argv[1], "w", encoding="utf-8") as f:
    f.write("\n".join(lines) + "\n")
PY

nvim --clean --headless --listen "$SOCK" -u NONE \
  --cmd "set rtp+=$NVGUI_LUA_DIR,/opt/nvim-plugins/plenary.nvim,/opt/nvim-plugins/telescope.nvim" \
  "$UNI_FILE" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"

NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "cd $TS_DIR"
nvim_lua "$SOCK" "vim.opt.cursorline = false; vim.api.nvim_set_hl(0, 'Normal', { fg = '#ffffff', bg = '#1e1e1e' })"
sleep 0.4
shot uni_base

# 1) Emoji 2 hücre kaplamalı (Neovim strdisplaywidth + gerçek renkli piksel kontrolü).
EMOJI_W="$(nvim_lua "$SOCK" "return vim.fn.strdisplaywidth('😀')")"
assert_eq "$EMOJI_W" "2" "emoji hücre genişliği"

# 3. satır (0-tabanlı satır 2) sol üstteki emojiyi renkli piksellerle doğrula (imleç satır 1'de).
nvim_lua "$SOCK" "vim.api.nvim_win_set_cursor(0, {1, 0})"
sleep 0.2
shot uni_emoji
EMOJI_STATS="$(python3 "$E2E_DIR/ppm_check.py" colorful_pixels "$OUT/uni_emoji.ppm" 0 30 80 120 60)"
E_CNT="$(echo "$EMOJI_STATS" | cut -d, -f1)"
E_BINS="$(echo "$EMOJI_STATS" | cut -d, -f2)"
echo "emoji renkli piksel=$E_CNT renk_grubu=$E_BINS"
[ "$E_CNT" -ge 20 ] || { echo "BAŞARISIZ: emoji renkli çizilmedi (piksel=$E_CNT)" >&2; exit 1; }
[ "$E_BINS" -ge 2 ] || { echo "BAŞARISIZ: emoji tek renk görünüyor (grup=$E_BINS)" >&2; exit 1; }
E_BBOX="$(python3 "$E2E_DIR/ppm_check.py" find_non_bg_bbox "$OUT/uni_emoji.ppm" 0 32 40 50 30 30 30 20)"
E_X0="$(echo "$E_BBOX" | cut -d, -f2)"
E_X1="$(echo "$E_BBOX" | cut -d, -f4)"
E_SPAN=$((E_X1 - E_X0 + 1))
echo "emoji piksel genişliği: ${E_SPAN}px (x=$E_X0..$E_X1)"
[ "$E_SPAN" -ge 12 ] || { echo "BAŞARISIZ: emoji 2 hücre genişliğinde değil (${E_SPAN}px)" >&2; exit 1; }

# 2) Split ve Float görünür olmalı.
nvim_cmd "$SOCK" "vsplit"
sleep 0.2
shot uni_split
SPLIT_DIFF="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/uni_emoji.ppm" "$OUT/uni_split.ppm" 640 0 1280 760 10)"
python3 -c "import sys; sys.exit(0 if float('$SPLIT_DIFF') > 0.005 else 1)" || {
  echo "BAŞARISIZ: vsplit görünmedi (diff=$SPLIT_DIFF)" >&2; exit 1;
}

nvim_lua "$SOCK" "
local b = vim.api.nvim_create_buf(false, true)
vim.api.nvim_buf_set_lines(b, 0, -1, false, {'FLOAT: ŞİĞ 日本語 😀'})
vim.api.nvim_open_win(b, false, { relative='editor', row=5, col=20, width=32, height=3, border='single' })
"
sleep 0.2
shot uni_float
FLOAT_DIFF="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/uni_split.ppm" "$OUT/uni_float.ppm" 100 60 800 300 10)"
python3 -c "import sys; sys.exit(0 if float('$FLOAT_DIFF') > 0.005 else 1)" || {
  echo "BAŞARISIZ: float pencere görünmedi (diff=$FLOAT_DIFF)" >&2; exit 1;
}

# 3) Sekme (tabnew).
nvim_cmd "$SOCK" "tabnew"
sleep 0.2
shot uni_tab
TAB_CNT="$(nvim_lua "$SOCK" "return #vim.api.nvim_list_tabpages()")"
assert_eq "$TAB_CNT" "2" "sekme sayısı"
nvim_cmd "$SOCK" "tabclose"

# 4) Telescope ile dosya bulma.
nvim_cmd "$SOCK" "Telescope find_files"
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return vim.bo.filetype == 'TelescopePrompt'"
sleep 0.2
shot uni_telescope
vkbd type ozel_dosya
sleep 0.3
vkbd key Return
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
return vim.fn.fnamemodify(vim.api.nvim_buf_get_name(0), ':t') == 'bul_beni_ozel_dosya.txt'
"
shot uni_found

nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
