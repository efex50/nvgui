# Kabul 4g: Typst — kaydedilmemiş değişiklik, zoom netlik, scroll sınırı, tıklama->satır, hata/diagnostic
SOCK="$XDG_RUNTIME_DIR/nvim-typst.sock"
TYP="$OUT/belge.typ"
cat > "$TYP" <<'EOF'
#set page(width: 400pt, height: 600pt, margin: 24pt)
= Baslik Bir

Birinci paragraf metni burada yer alir.

#v(120pt)

#rect(width: 100%, height: 60pt, fill: rgb(0, 0, 255))

#v(120pt)

= Hedef Satir
EOF

nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" "$TYP" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"

NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "set splitright"

nvim_cmd "$SOCK" "Nvgui typst"
wait_for 15 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and l[1].state == 'Ready'
"
sleep 0.8
shot typst_init
TYP_BLUE="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/typst_init.ppm" blue 640 0 1280 760 | cut -d, -f1)"
echo "typst ilk mavi piksel: $TYP_BLUE"
[ "$TYP_BLUE" -gt 1000 ] || { echo "BAŞARISIZ: ilk typst önizlemesi görünmüyor ($TYP_BLUE)" >&2; exit 1; }

# 1) Kaydedilmemiş değişiklik görünür, diskte yok.
nvim_lua "$SOCK" "
vim.api.nvim_buf_set_lines(0, 1, 1, false, {'#rect(width: 100%, height: 50pt, fill: red)', '= Kaydedilmemis SIG'})
"
RED_OK=0
i=0
while [ "$i" -lt 25 ]; do
  sleep 0.2
  shot typst_unsaved
  R_CNT="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/typst_unsaved.ppm" red 640 0 1280 760 | cut -d, -f1)"
  if [ "$R_CNT" -gt 1000 ]; then
    echo "typst kaydedilmemiş kırmızı piksel: $R_CNT"
    RED_OK=1
    break
  fi
  i=$((i + 1))
done
[ "$RED_OK" -eq 1 ] || { echo "BAŞARISIZ: kaydedilmemiş typst değişikliği görünmedi" >&2; exit 1; }
if grep -q Kaydedilmemis "$TYP"; then
  echo "BAŞARISIZ: kaydedilmemiş metin diske yazılmış!" >&2
  exit 1
fi

# 2) Zoom sonrası netlik (edge_energy > 0 ve görüntü belirgin değişir).
EDGE1="$(python3 "$E2E_DIR/ppm_check.py" edge_energy "$OUT/typst_unsaved.ppm" 680 40 1240 600)"
nvim_lua "$SOCK" "
local b = require('nvgui').list()[1].buf
local cv_win
for _, w in ipairs(vim.api.nvim_list_wins()) do
  if vim.api.nvim_win_get_buf(w) == b then cv_win = w end
end
vim.api.nvim_set_current_win(cv_win)
"
vkbd type ++++
sleep 0.3
# Zoom ekranın ortasını korur; netliği metin üzerinde ölçmek için başa dön.
vkbd type gg
# Yük altında üretici geç çizebilir; tuş kaybolduysa süre dolunca yine kalır.
i=0
while [ "$i" -lt 20 ]; do
  sleep 0.25
  shot typst_zoom
  EDGE2="$(python3 "$E2E_DIR/ppm_check.py" edge_energy "$OUT/typst_zoom.ppm" 680 40 1240 600)"
  python3 -c "import sys; sys.exit(0 if float('$EDGE2') > 1.0 else 1)" && break
  i=$((i + 1))
done
Z_DIFF="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/typst_unsaved.ppm" "$OUT/typst_zoom.ppm" 640 0 1280 760 12)"
echo "typst zoom edge1=$EDGE1 edge2=$EDGE2 diff=$Z_DIFF"
python3 -c "import sys; sys.exit(0 if float('$Z_DIFF') > 0.05 and float('$EDGE2') > 1.0 else 1)" || {
  echo "BAŞARISIZ: typst zoom değişmedi/net değil" >&2; exit 1;
}

# 3) Kaydırma sınırları (negatif ve aşırı büyük değerler kırpılmalı).
vkbd type 0
sleep 0.3
nvim_lua "$SOCK" "
local w = vim.api.nvim_get_current_win()
local cv_b = vim.api.nvim_win_get_buf(w)
vim.g._vp_check = nil
local orig = require('nvgui')._on_viewport
require('nvgui')._on_viewport = function(win, sx, sy, z)
  vim.g._vp_check = { sx = sx, sy = sy, z = z }
  return orig(win, sx, sy, z)
end
require('nvgui.sync').notify('viewport', { win = w, scroll_x = -500.0, scroll_y = -500.0, zoom = 1.0 })
"
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return vim.g._vp_check ~= nil and vim.g._vp_check.sy == 0"
echo "negatif kaydırma sınırı OK"
nvim_lua "$SOCK" "
vim.g._vp_check = nil
local w = vim.api.nvim_get_current_win()
require('nvgui.sync').notify('viewport', { win = w, scroll_x = 999999.0, scroll_y = 999999.0, zoom = 1.0 })
"
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return vim.g._vp_check ~= nil and vim.g._vp_check.sy < 50000"
echo "üst kaydırma sınırı OK: $(nvim_lua "$SOCK" "return vim.g._vp_check.sy")"
# Sıfırla ve tıklama testi için başa dön.
vkbd type 0
sleep 0.4
shot typst_pre_click

# 4) Önizlemeye tıklayınca kaynak imleç doğru satıra gitmeli ('= Kaydedilmemis SIG' satırı -> satır 3).
CLICK_POS="$(python3 - "$E2E_DIR" "$OUT/typst_pre_click.ppm" <<'PY'
import sys
sys.path.insert(0, sys.argv[1])
from ppm_check import load_ppm
w, h, px = load_ppm(sys.argv[2])
# Kırmızı kutunun altındaki ilk koyu metin pikselini bul.
for y in range(130, 190):
    for x in range(650, 1000):
        o = (y * w + x) * 3
        if px[o] < 80 and px[o+1] < 80 and px[o+2] < 80:
            print(f"{x},{y}")
            sys.exit(0)
sys.exit("metin pikseli bulunamadı")
PY
)"
TEXT_X="$(echo "$CLICK_POS" | cut -d, -f1)"
TEXT_Y="$(echo "$CLICK_POS" | cut -d, -f2)"
echo "tıklama noktası: ($TEXT_X, $TEXT_Y)"
SRC_BUF="$(nvim_lua "$SOCK" "for _, b in ipairs(vim.api.nvim_list_bufs()) do if vim.api.nvim_buf_get_name(b):match('belge%.typ$') then return b end end")"
nvim_lua "$SOCK" "
for _, w in ipairs(vim.api.nvim_list_wins()) do
  if vim.api.nvim_win_get_buf(w) == $SRC_BUF then
    vim.api.nvim_set_current_win(w)
    vim.api.nvim_win_set_cursor(w, {14, 0})
  end
end
"
vkbd "click $TEXT_X $TEXT_Y left"
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
return vim.api.nvim_get_current_buf() == $SRC_BUF and vim.api.nvim_win_get_cursor(0)[1] == 3
"
echo "tıklama sonrası imleç satırı: $(nvim_lua "$SOCK" "return vim.api.nvim_win_get_cursor(0)[1]")"

# 5) Sözdizimi hatasında son görüntü kalır ve vim.diagnostic dolar.
nvim_lua "$SOCK" "vim.api.nvim_buf_set_lines($SRC_BUF, 0, 0, false, {'#let bozuk = ('})"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return #vim.diagnostic.get($SRC_BUF) > 0"
shot typst_error
ERR_DIFF="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/typst_pre_click.ppm" "$OUT/typst_error.ppm" 640 0 1280 760 12)"
echo "hata sonrası önizleme farkı: $ERR_DIFF"
python3 -c "import sys; sys.exit(0 if float('$ERR_DIFF') < 0.02 else 1)" || {
  echo "BAŞARISIZ: sözdizimi hatasında son görüntü korunmadı (diff=$ERR_DIFF)" >&2; exit 1;
}

# 6) Düzelince diagnostic temizlenir.
nvim_lua "$SOCK" "vim.api.nvim_buf_set_lines($SRC_BUF, 0, 1, false, {})"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return #vim.diagnostic.get($SRC_BUF) == 0"
echo "hata düzeldi, diagnostic temizlendi"

nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $gui_pid 2>/dev/null"
