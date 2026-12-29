# :Nvgui diff: gerçek depo, üç görünüm, kaydırıcı sürükleme, PDF'e eklenen sayfa, temizlik.
export NVGUI_PDFIUM_LIB="${NVGUI_PDFIUM_LIB:-/work/target/pdfium/lib/libpdfium.so}"
[ -f "$NVGUI_PDFIUM_LIB" ] || { echo "PDFium yok: $NVGUI_PDFIUM_LIB (scripts/fetch-pdfium)" >&2; exit 1; }
SOCK="$XDG_RUNTIME_DIR/nvim-gitdiff.sock"
REPO="$OUT/depo"
rm -rf "$REPO"
mkdir -p "$REPO"
cat >"$XDG_RUNTIME_DIR/uret.py" <<'PY'
import struct, sys, zlib
def png(path, w, h, px):
    def ch(t, b):
        return struct.pack(">I", len(b)) + t + b + struct.pack(">I", zlib.crc32(t + b))
    raw = b"".join(b"\0" + b"".join(bytes(px(x, y)) for x in range(w)) for y in range(h))
    open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + ch(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
                           + ch(b"IDAT", zlib.compress(raw)) + ch(b"IEND", b""))
def pdf(path, words):
    kids = " ".join(f"{4 + 2 * i} 0 R" for i in range(len(words)))
    objs = ["<< /Type /Catalog /Pages 2 0 R >>",
            f"<< /Type /Pages /Count {len(words)} /Kids [{kids}] /MediaBox [0 0 300 300] >>",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"]
    for i, word in enumerate(words):
        s = f"BT /F 48 Tf 40 150 Td ({word}) Tj ET"
        objs.append(f"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 3 0 R >> >> /Contents {5 + 2 * i} 0 R >>")
        objs.append(f"<< /Length {len(s)} >>\nstream\n{s}\nendstream")
    out, off = "%PDF-1.7\n", []
    for n, o in enumerate(objs, 1):
        off.append(len(out))
        out += f"{n} 0 obj\n{o}\nendobj\n"
    x = len(out)
    out += f"xref\n0 {len(objs) + 1}\n0000000000 65535 f \n" + "".join(f"{o:010} 00000 n \n" for o in off)
    out += f"trailer\n<< /Size {len(objs) + 1} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n"
    open(path, "w").write(out)
d, step = sys.argv[1], sys.argv[2]
if step == "eski":
    png(f"{d}/-boş luk.png", 400, 300, lambda x, y: (220, 0, 0))
    pdf(f"{d}/belge.pdf", ["Bir", "Iki", "Uc"])
else:
    png(f"{d}/-boş luk.png", 400, 360, lambda x, y: (0, 0, 220) if x < 200 else (220, 0, 0))
    pdf(f"{d}/belge.pdf", ["Bir", "Eklenen", "Iki", "Uc"])
PY
g() { git -C "$REPO" -c user.name=t -c user.email=t@example.invalid "$@"; }
g init -q
python3 "$XDG_RUNTIME_DIR/uret.py" "$REPO" eski
g add -A
g commit -qm eski
python3 "$XDG_RUNTIME_DIR/uret.py" "$REPO" yeni

nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" --cmd "cd $REPO" \
  >/dev/null 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
wait_lua() { wait_for 8 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1"; }
bar() { wait_lua "return vim.wo.winbar:find([[$1]], 1, true) ~= nil"; }
count() { python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/$1.ppm" "$2" "$3" 0 "$4" 800 | cut -d, -f1; }
atleast() { [ "$(count "$1" "$2" "$3" "$4")" -ge "$5" ] || { echo "BAŞARISIZ: $1 $2 [$3,$4] $(count "$1" "$2" "$3" "$4")" >&2; exit 1; }; }
atmost() { [ "$(count "$1" "$2" "$3" "$4")" -le "$5" ] || { echo "BAŞARISIZ: $1 $2 [$3,$4] $(count "$1" "$2" "$3" "$4")" >&2; exit 1; }; }
view() { sleep 0.6; shot "$1"; }

nvim_cmd "$SOCK" 'Nvgui diff -boş\ luk.png'
bar 'yan yana'
view yan
# Solda eski (kırmızı), sağda yeni (yarısı mavi).
atleast yan red 0 640 40000
atmost yan blue 0 640 100
atleast yan blue 640 1280 20000
vkbd type "2"
bar 'kaydırıcı'
view kaydirici
atleast kaydirici red 0 640 40000
atmost kaydirici blue 0 640 100
# Fareyle kaydırıcıyı sola çek: yeni sürümün mavi yarısı görünür.
vkbd drag 640 400 200 400
drawn() { shot kaydirildi; [ "$(count kaydirildi blue 200 640)" -ge 20000 ]; }
wait_for 5 drawn || atleast kaydirildi blue 200 640 20000
vkbd type "llll"
view kaydirildi_l
vkbd key tab
bar 'fark'
bar 'eşik 16'
bar 'değişti'
view fark
# Değişen pikseller eflatun vurgulanır; yalnız bir sürümde olan şerit turuncudur.
python3 - "$OUT/fark.ppm" <<'PY' || { echo "BAŞARISIZ: fark vurgusu" >&2; exit 1; }
import sys
px = open(sys.argv[1], 'rb').read()[-1280 * 800 * 3:]
pixels = [px[i:i + 3] for i in range(0, len(px), 3)]
changed = sum(r > 180 and g < 60 and b > 130 for r, g, b in pixels)
only = sum(r > 240 and 130 < g < 170 and b < 30 for r, g, b in pixels)
print("vurgu:", changed, "taşan:", only)
sys.exit(not (changed > 30000 and only > 5000))
PY
vkbd type "+"
bar 'eşik 20'
vkbd type "z"
view fark_yakin
vkbd type "1hhh"
bar 'yan yana'
view yan_yakin
vkbd type "q"
wait_lua "return #require('nvgui').list() == 0 and #vim.api.nvim_list_tabpages() == 1"
wait_for 5 sh -c "! pgrep -x nvgui-diff >/dev/null"

nvim_cmd "$SOCK" 'Nvgui diff belge.pdf'
bar 'sayfa 1/4'
view pdf1
vkbd type "J"
bar 'sayfa 2/4'
bar 'bu sürümde yok'
view pdf2_eksik
vkbd type "J3"
bar 'sayfa 3/4'
bar '0.00 değişti'
view pdf3_fark
nvim_cmd "$SOCK" "tabclose"
wait_lua "return #require('nvgui').list() == 0"
wait_for 5 sh -c "! pgrep -x nvgui-diff >/dev/null"
assert_eq "$(find "${TMPDIR:-/tmp}" -maxdepth 3 -name '*-nvgui-diff' | wc -l)" "0" "geçici dizin kaldı"
