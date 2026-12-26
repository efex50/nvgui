# Önizlemeyi elle gezdirme: yön tuşları, içindeyken tuşlar, fareyle sürükleme, zoom'da merkez ve sınırlar
SOCK="$XDG_RUNTIME_DIR/nvim-pan.sock"
TYP="$OUT/belge.typ"
cat > "$TYP" <<'EOF'
#set page(width: 400pt, height: 600pt)
#for i in range(12) [ = Sayfa #i
#pagebreak(weak: true) ]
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

# Önizlemenin görünümü: "x y zoom"
view() {
  nvim_lua "$SOCK" "
for _, w in ipairs(vim.api.nvim_list_wins()) do
  local e = require('nvgui.lifecycle').get(vim.api.nvim_win_get_buf(w))
  if e and e.kind == 'canvas' then
    local vp = require('nvgui.canvas')._view(vim.api.nvim_win_get_buf(w), w)
    return string.format('%d %d %.3f', vp.scroll_x, vp.scroll_y, vp.zoom)
  end
end"
}
expect_view() {
  i=0
  while :; do
    got="$(view | tr -d '"')"
    [ "$got" = "$1" ] && { echo "$2: $got"; return 0; }
    i=$((i + 1))
    [ "$i" -lt 30 ] || { echo "BAŞARISIZ: $2: beklenen '$1', gelen '$got'" >&2; exit 1; }
    sleep 0.1
  done
}
scroll_y() { view | tr -d '"' | cut -d' ' -f2; }

shot pan_0
# 1) Normal modda yön tuşları.
vkbd key ctrl+w
vkbd type l
vkbd key Down
vkbd key Down
vkbd key Down
expect_view "0 120 1.000" "3 kez aşağı ok"
vkbd key Up
expect_view "0 80 1.000" "yukarı ok"
sleep 0.4
shot pan_1
D="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/pan_0.ppm" "$OUT/pan_1.ppm" 640 0 1280 760 12)"
python3 -c "import sys; sys.exit(0 if float('$D') > 0.001 else 1)" || { echo "BAŞARISIZ: görüntü kaymadı ($D)" >&2; exit 1; }
vkbd type gg
expect_view "0 0 1.000" "gg"

# 2) i ile içine gir: tuşlar üreticiye gider; Esc Esc çıkarır.
vkbd type i
sleep 0.2
vkbd key Down
expect_view "0 40 1.000" "içindeyken aşağı ok"
vkbd key Escape
vkbd key Escape
sleep 0.1
vkbd "type :call writefile(['ok'], '$OUT/geri.txt')"
vkbd key Return
wait_for 5 test -s "$OUT/geri.txt"

# 3) Sürükleme: içerik fareyi izler; sürükleme sonrası odak önizlemede kalır, kaynağa atlamaz.
vkbd drag 900 500 900 300
expect_view "0 240 1.000" "200 px sürükleme"
vkbd key Down
expect_view "0 280 1.000" "sürükleme sonrası ok tuşu"

# 4) Uzaklaşınca belge sonuna tam inilir ve aşılmaz.
vkbd type G
sleep 0.4
END1="$(scroll_y)"
vkbd type 0
vkbd type --
sleep 0.5
vkbd type G
sleep 0.5
END2="$(scroll_y)"
echo "belge sonu: zoom 1 -> $END1, zoom 0.64 -> $END2"
python3 - "$END1" "$END2" <<'PY'
import sys
a, b = map(float, sys.argv[1:])
view = 768.0
want = (a + view) * 0.64 - view
sys.exit(0 if abs(b - want) < 80 else f"BAŞARISIZ: son {b}, beklenen ~{want:.0f}")
PY

# 5) Yakınlaşma görünen yerin ortasını korur.
vkbd type 0
sleep 0.3
for _ in 1 2 3 4 5; do vkbd key Page_Down; done
sleep 0.4
Y1="$(scroll_y)"
vkbd type ++
sleep 0.6
Y2="$(scroll_y)"
echo "zoom öncesi y=$Y1, sonrası y=$Y2"
python3 - "$Y1" "$Y2" <<'PY'
import sys
a, b = map(float, sys.argv[1:])
want = (a + 384) * 1.5625 - 384
sys.exit(0 if abs(b - want) < 6 else f"BAŞARISIZ: {b}, beklenen ~{want:.0f}")
PY
shot pan_zoom
