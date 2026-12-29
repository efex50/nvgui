# Telescope stres testi (issue #1): gerçek klavyeyle seçici aç/kapa, hızlı gezinme, yeniden
# boyutlandırma, terminal ve gömülü uygulama açıkken. Süreç yaşamalı, GUI 1 sn içinde yanıtlamalı,
# FD/bellek/süreç sızıntısı olmamalı. Tur sayısı: NVGUI_STRESS_TURS, tohum: NVGUI_STRESS_SEED.
PLUGINS="${NVGUI_PLUGIN_DIR:-/opt/nvim-plugins}"
[ -d "$PLUGINS/telescope-file-browser.nvim" ] || PLUGINS=/work/target/tmp/plugins
for p in plenary.nvim telescope.nvim telescope-file-browser.nvim; do
  [ -d "$PLUGINS/$p" ] || { echo "eksik eklenti: $PLUGINS/$p" >&2; exit 1; }
done

P="$XDG_RUNTIME_DIR/karisik"
mkdir -p "$P/alt dizin"
encode() { timeout 5 ffmpeg -nostdin -v error "$@"; }
encode -f lavfi -i color=red:s=640x480 -frames:v 1 -update 1 "$P/resim.png"
encode -f lavfi -i testsrc=s=1920x1080 -frames:v 1 -update 1 "$P/büyük resim.jpg"
encode -f lavfi -i color=lime:s=480x270:r=5 -t 2 -c:v ffv1 "$P/film.mkv"
encode -f lavfi -i sine=d=1 -c:a flac "$P/ses.flac"
printf 'bozuk' >"$P/bozuk.png"
: >"$P/boş.pdf"
python3 - "$P" <<'PY'
import sys
# En küçük geçerli tek sayfalık PDF.
objs = [b"<</Type/Catalog/Pages 2 0 R>>", b"<</Type/Pages/Kids[3 0 R]/Count 1>>",
        b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 400]>>"]
out, offs = bytearray(b"%PDF-1.4\n"), []
for i, o in enumerate(objs, 1):
    offs.append(len(out)); out += b"%d 0 obj\n%s\nendobj\n" % (i, o)
x = len(out)
out += b"xref\n0 4\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % o for o in offs)
out += b"trailer\n<</Size 4/Root 1 0 R>>\nstartxref\n%d\n%%%%EOF\n" % x
open(sys.argv[1] + "/belge.pdf", "wb").write(out)
PY
printf '漢字 かな 한글 😀👨‍👩‍👧 é\n%.0s' $(seq 1 200) >"$P/漢字かな한글😀.txt"
seq 1 5000 >"$P/a \"tırnaklı\" \`ters\`.txt"
printf 'x\n' >"$P/-tire.txt"
printf '%0600d\n' 0 >"$P/uzun_satır.txt"

export XDG_CONFIG_HOME="$XDG_RUNTIME_DIR/config"
export XDG_STATE_HOME="$XDG_RUNTIME_DIR/state"
export XDG_DATA_HOME="$XDG_RUNTIME_DIR/data"
mkdir -p "$XDG_CONFIG_HOME/nvim"
SOCK="$XDG_RUNTIME_DIR/nvim-tel.sock"
cat >"$XDG_CONFIG_HOME/nvim/init.lua" <<LUA
vim.opt.rtp:append({ "$NVGUI_LUA_DIR", "$PLUGINS/plenary.nvim", "$PLUGINS/telescope.nvim",
  "$PLUGINS/telescope-file-browser.nvim" })
vim.o.swapfile = false
vim.o.title = true
vim.cmd.cd([[$P]])
vim.fn.serverstart("$SOCK")
-- Neovim kapanırsa nedeni görünsün (test yanlışlıkla mı kapattı, yoksa çöktü mü).
vim.api.nvim_create_autocmd("VimLeavePre", { callback = function()
  vim.fn.writefile({ "cmd=" .. vim.fn.histget(":", -1), "ft=" .. vim.bo.filetype,
    "wins=" .. #vim.api.nvim_list_wins(), "dying=" .. vim.v.dying }, "$OUT/nvim-exit.txt")
end })
require("nvgui").setup({})
local telescope = require("telescope")
telescope.setup({})
telescope.load_extension("file_browser")
telescope.load_extension("nvgui")
local b = require("telescope.builtin")
vim.keymap.set({ "n", "i", "t" }, "<F2>", function() b.find_files() end)
vim.keymap.set({ "n", "i", "t" }, "<F3>", function() telescope.extensions.file_browser.file_browser() end)
vim.keymap.set({ "n", "i", "t" }, "<F4>", function() b.buffers() end)
vim.keymap.set({ "n", "i", "t" }, "<F5>", function() b.live_grep() end)
LUA

# Neovim'in çıkış durumu kayda geçsin.
printf '#!/bin/sh\nnvim "$@"\nrc=$?\necho "rc=$rc" >"%s/nvim-status.txt"\nexit $rc\n' "$OUT" >"$XDG_RUNTIME_DIR/nvim-wrap"
chmod +x "$XDG_RUNTIME_DIR/nvim-wrap"
NVIM_LOG_FILE="$OUT/nvim.log" RUST_BACKTRACE=1 NVGUI_LOG=info nvgui --nvim "$XDG_RUNTIME_DIR/nvim-wrap" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
wait_for_sock "$SOCK"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win

timeout "${NVGUI_STRESS_TIMEOUT:-55}" python3 "$E2E_DIR/telescope_stress.py" \
  --sock "$SOCK" --fifo "$XDG_RUNTIME_DIR/vkbd.fifo" --pid "$gui_pid" --log "$OUT/nvgui.log" \
  --turns "${NVGUI_STRESS_TURS:-40}" --seed "${NVGUI_STRESS_SEED:-1}" || {
  shot kaldi || true
  cp -r "$XDG_STATE_HOME/nvim/nvgui/crash" "$OUT/crash" 2>/dev/null || true
  exit 1
}
shot son
kill -0 "$gui_pid"
nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
# Panik ya da hatalı çıkış raporu oluşmamalı.
[ ! -d "$XDG_STATE_HOME/nvim/nvgui/crash" ] || { cat "$XDG_STATE_HOME/nvim/nvgui/crash/"* >&2; exit 1; }
! grep -q 'panicked' "$OUT/nvgui.log"
