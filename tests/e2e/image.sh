# E1: resimler doğru renk ve yönle görünür, yakınlaşınca net, Telescope tek süreçle gezer
SOCK="$XDG_RUNTIME_DIR/nvim-image.sock"
IMG="$OUT/resimler"
mkdir -p "$IMG"
python3 - "$IMG" <<'PY'
import struct, sys, zlib
d = sys.argv[1]
def png(path, w, h, px, exif=None):
    def ch(t, b):
        return struct.pack(">I", len(b)) + t + b + struct.pack(">I", zlib.crc32(t + b))
    raw = b"".join(b"\0" + b"".join(bytes(px(x, y)) for x in range(w)) for y in range(h))
    out = b"\x89PNG\r\n\x1a\n" + ch(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    if exif:
        out += ch(b"eXIf", exif)
    open(path, "wb").write(out + ch(b"IDAT", zlib.compress(raw)) + ch(b"IEND", b""))
R, G, B = (255, 0, 0, 255), (0, 200, 0, 255), (0, 0, 255, 255)
png(f"{d}/a_kirmizi.png", 400, 300, lambda x, y: R)
png(f"{d}/b_yesil.png", 400, 300, lambda x, y: G)
png(f"{d}/c_mavi.png", 400, 300, lambda x, y: B)
# Üst yarı kırmızı, alt yarı mavi; yön 6 (saat yönünde 90°) -> sol mavi, sağ kırmızı.
tiff = b"MM\0*" + struct.pack(">IHHHIHHI", 8, 1, 0x112, 3, 1, 6, 0, 0)
png(f"{d}/d_yon.png", 300, 400, lambda x, y: R if y < 200 else B, tiff)
open(f"{d}/e_bozuk.png", "wb").write(open(f"{d}/c_mavi.png", "rb").read()[:60])
open(f"{d}/f_metin.txt", "w").write("duz metin\n")
open(f"{d}/g.svg", "w").write('<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300"><rect width="400" height="300" fill="#00f"/></svg>')
PY
nvim --clean --headless --listen "$SOCK" -u NONE \
  --cmd "set rtp+=$NVGUI_LUA_DIR,/opt/nvim-plugins/plenary.nvim,/opt/nvim-plugins/telescope.nvim" \
  --cmd "cd $IMG" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "runtime plugin/telescope.lua"

count() { # <görüntü> <renk> <x0> <x1>
  python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/$1.ppm" "$2" "$3" 0 "$4" 760 | cut -d, -f1
}
see() { # <ad> <renk> <x0> <x1> <en az> : görünene kadar bekler
  i=0
  while [ "$i" -lt 25 ]; do
    shot "$1"
    n="$(count "$1" "$2" "$3" "$4")"
    [ "$n" -ge "$5" ] && { echo "$1: $2 $n piksel"; return 0; }
    sleep 0.2; i=$((i + 1))
  done
  echo "BAŞARISIZ: $1 için $2 görünmedi ($n)" >&2; exit 1
}
producers() { pgrep -xc nvgui-image || true; }

# 0) `:Show` türü kendisi bulur: uzantısız PNG resim, metin dosyası düzenleyici olur.
cp "$IMG/b_yesil.png" "$OUT/uzantisiz"
vkbd type ":Show $OUT/uzantisiz"; vkbd key enter
see ac_resim green 0 1280 60000
nvim_cmd "$SOCK" "Show $IMG/f_metin.txt"
python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return vim.fn.getline(1) == 'duz metin' and vim.bo.buftype == ''"

# 1) Renk, dosya değiştirme, EXIF yönü, SVG.
nvim_cmd "$SOCK" "Nvgui image a_kirmizi.png"
see img_red red 0 1280 60000
# Winbar resmin üstünde görünür kalır.
python3 -c "
d=open('$OUT/img_red.ppm','rb').read()[-1280*800*3:]
n=sum(min(d[i:i+3])>150 for i in range(0,1280*16*3,3))
print('winbar yazı pikseli:',n); raise SystemExit(n<40)" || { echo "BAŞARISIZ: winbar görünmüyor" >&2; exit 1; }
nvim_cmd "$SOCK" "Nvgui image c_mavi.png"
see img_blue blue 0 1280 60000
nvim_cmd "$SOCK" "Nvgui image d_yon.png"
see img_yon red 640 1280 30000
[ "$(count img_yon blue 0 640)" -ge 30000 ] || { echo "BAŞARISIZ: EXIF yönü" >&2; exit 1; }
nvim_cmd "$SOCK" "Nvgui image g.svg"
see img_svg blue 0 1280 60000
[ "$(producers)" -le 1 ] || { echo "BAŞARISIZ: $(producers) üretici" >&2; exit 1; }
# 2) Bozuk dosya oturumu düşürmez, sonraki resim gelir.
nvim_cmd "$SOCK" "Nvgui image e_bozuk.png"
sleep 0.7
shot img_bad
nvim_cmd "$SOCK" "Nvgui image a_kirmizi.png"
see img_again red 0 1280 60000
nvim_cmd "$SOCK" "bwipeout!"
wait_for 5 sh -c "! pgrep -x nvgui-image >/dev/null"

# 3) Telescope: hızlı gezinti son seçileni gösterir, tek süreç kalır.
nvim_lua "$SOCK" "
require('telescope').load_extension('nvgui')
require('telescope.builtin').find_files({ find_command = { 'sh', '-c', 'ls *.png | grep -v bozuk; ls *.txt' },
  layout_config = { width = 0.95, preview_width = 0.6 }, sorting_strategy = 'ascending' })"
sleep 1
for _ in 1 2 3 4 5; do
  vkbd key Down; vkbd key Down; vkbd key Down; vkbd key Down
  vkbd key Down
  [ "$(producers)" -le 1 ] || { echo "BAŞARISIZ: Telescope'ta $(producers) üretici" >&2; exit 1; }
done
sleep 0.5
nvim_lua "$SOCK" "
local s = require('telescope.actions.state')
local p = s.get_current_picker(vim.api.nvim_get_current_buf())
for row = 0, 10 do
  local e = p.manager:get_entry(p:get_index(row))
  if e and e[1] == 'b_yesil.png' then p:set_selection(row) end
end"
see img_tel green 500 1280 20000
[ "$(count img_tel red 500 1280)" -lt 2000 ] || { echo "BAŞARISIZ: eski önizleme kaldı" >&2; exit 1; }
nvim_lua "$SOCK" "require('telescope.actions').close(vim.api.nvim_get_current_buf())"
# Liste hiç yenilenmese de ilk önizleme görünür (Telescope'un gecikmeli buffer'ı tuvali ezmemeli).
wait_for 5 sh -c "! pgrep -x nvgui-image >/dev/null"
nvim_lua "$SOCK" "require('telescope.builtin').find_files({ find_command = { 'echo', 'c_mavi.png' } })"
see tel_tek blue 700 1280 3000
nvim_lua "$SOCK" "require('telescope.actions').close(vim.api.nvim_get_current_buf())"
wait_for 5 sh -c "! pgrep -x nvgui-image >/dev/null"
wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "return #require('nvgui').list() == 0"
kill -0 "$nvim_pid"

# 4) `nvgui resim.png`: GUI bağlanmadan önce okunan resim de görüntülenir, :w dosyayı ezmez.
nvim_cmd "$SOCK" "qa!" || true
SUM="$(sha256sum "$IMG/c_mavi.png")"
nvgui --clean "$IMG/c_mavi.png" 2>"$OUT/nvgui2.log" &
track_pid $!
wait_for_nvgui_win
see img_start blue 0 1280 60000
vkbd type ':w!'
vkbd key Return
sleep 0.3
assert_eq "$(sha256sum "$IMG/c_mavi.png")" "$SUM" "resim dosyası değişti"
