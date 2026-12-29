# SyncTeX (#21): .tex'ten PDF'e ileri arama, PDF'ten Ctrl+tık ve gs ile geri arama.
# Konteynerde LaTeX yok: .synctex.gz, biçim belgesine göre elle üretilir (iki kaynak dosyalı proje).
SOCK="$XDG_RUNTIME_DIR/nvim-synctex.sock"
export XDG_STATE_HOME="$XDG_RUNTIME_DIR/state"
export NVGUI_PDFIUM_LIB=/work/target/pdfium/lib/libpdfium.so
P="$OUT/proje"; rm -rf "$P"; mkdir -p "$P/bölüm"
python3 "$E2E_DIR/notes_make.py" "$P/ana.pdf" "ANA DOSYA SATIRI" "BOLUM SATIRI"
printf 'bir\niki\nANA DOSYA SATIRI\n\\input{bölüm/alt}\n' > "$P/ana.tex"
printf '%% !TEX root = ../ana.tex\nBOLUM SATIRI\nson\n' > "$P/bölüm/alt.tex"
python3 - "$P" <<'PY'
import gzip, sys
p = sys.argv[1]
sp = lambda pt: round(pt * 65781.76)
rows = [
    "SyncTeX Version:1", f"Input:1:{p}/./ana.tex", "Output:pdf", "Magnification:1000", "Unit:1",
    "X Offset:0", "Y Offset:0", "Content:", "!100", f"Input:2:{p}/bölüm/alt.tex", "{1",
    f"(1,3:{sp(20)},{sp(60)}:{sp(230)},{sp(15)},{sp(4)}", ")",
    f"(2,2:{sp(20)},{sp(140)}:{sp(230)},{sp(15)},{sp(4)}", ")",
    "}1", "Postamble:", "Count:2", "Post scriptum:", "",
]
open(f"{p}/ana.synctex.gz", "wb").write(gzip.compress("\n".join(rows).encode()))
PY
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" --cmd "cd $P" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
until_lua() { wait_for "$1" python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$2" || { nvim_lua "$SOCK" "return vim.fn.execute('messages')" >&2; shot hata; exit 1; }; }
px() { PYTHONPATH="$E2E_DIR" python3 -B "$E2E_DIR/pixels.py" "$@"; }
see() { # <ad> <en az> <en çok>
  i=0
  while [ "$i" -lt 25 ]; do
    shot "$1"
    n="$(px count "$OUT/$1.ppm" sync)"
    [ "$n" -ge "$2" ] && [ "$n" -le "$3" ] && { echo "$1: vurgu $n piksel"; return 0; }
    sleep 0.1; i=$((i + 1))
  done
  echo "BAŞARISIZ: $1 vurgu = $n" >&2; exit 1
}
at() { # <dosya sonu> <satır>
  wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return vim.api.nvim_buf_get_name(0):sub(-#[==[$1]==]) == [==[$1]==] and vim.api.nvim_win_get_cursor(0)[1] == $2" \
    || { nvim_lua "$SOCK" "return vim.api.nvim_buf_get_name(0) .. ' ' .. vim.api.nvim_win_get_cursor(0)[1] .. ' ' .. #vim.api.nvim_list_wins() .. vim.fn.execute('messages')" >&2; shot hata; exit 1; }
}

# 1) İleri: kapalı PDF açılır, bölge ~1 sn vurgulanır.
nvim_cmd "$SOCK" "edit ana.tex | 3"
nvim_cmd "$SOCK" "Nvgui synctex"
see st_ileri 3000 999999
see st_sondu 0 0
at ana.tex 3

# 2) Geri: ikinci satıra Ctrl+tık, henüz açık olmayan bölüm dosyası düzenleme penceresine gelir.
shot olcum
set -- $(px ink "$OUT/olcum.ppm" | sed -n 2p)
X=$((($1 + $3) / 2)); Y=$((($2 + $4) / 2))
set -- $(px ink "$OUT/olcum.ppm" | sed -n 1p)
X1=$((($1 + $3) / 2)); Y1=$((($2 + $4) / 2))
echo "satırlar: $X1,$Y1 $X,$Y"
vkbd keydown 29; sleep 0.1; vkbd click "$X" "$Y"; sleep 0.1; vkbd keyup 29
at bölüm/alt.tex 2
until_lua 3 "return #vim.api.nvim_tabpage_list_wins(0) == 2"
shot st_geri
# Dosya açıksa o pencereye gidilir.
vkbd keydown 29; sleep 0.1; vkbd click "$X1" "$Y1"; sleep 0.1; vkbd keyup 29
at ana.tex 3
# Ctrl bırakıldıktan sonra düz tık yalnız PDF penceresine odaklanır, kaynağa atlamaz.
vkbd click "$X" "$Y"
sleep 0.5
until_lua 3 "local names = {} for _, w in ipairs(vim.api.nvim_list_wins()) do names[#names + 1] = vim.fs.basename(vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(w))) end return vim.tbl_contains(names, 'ana.tex') and not vim.tbl_contains(names, 'alt.tex')"

# 3) gs: fare altındaki yer (odak PDF penceresinde).
vkbd move "$X" "$Y"
vkbd type gs
at bölüm/alt.tex 2

# 4) Alt dosyadan ileri (`% !TEX root`), açık PDF penceresi kullanılır.
nvim_cmd "$SOCK" "Nvgui synctex"
see st_alt 3000 999999
until_lua 3 "return #vim.api.nvim_tabpage_list_wins(0) == 2"

# 5) Veri yoksa PDF açık kalır, kısa ileti.
rm "$P/ana.synctex.gz"
vkbd key ctrl+w; vkbd type l
sleep 0.2
vkbd type r
sleep 0.8
vkbd type gs
until_lua 5 "return vim.fn.execute('messages'):find('SyncTeX verisi yok', 1, true) ~= nil"
shot st_yok
kill -0 "$nvim_pid"
