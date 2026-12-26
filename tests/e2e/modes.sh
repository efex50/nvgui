# Kabul 4d: --embed ve --server (pencere kapanınca sunucu yaşar, yeniden bağlanmada tutarlı durum)
# 1) --embed testi
EMBED_FILE="$OUT/embed.txt"
: > "$EMBED_FILE"
NVGUI_LOG=info nvgui --clean "$EMBED_FILE" 2>"$OUT/nvgui_embed.log" &
embed_pid=$!
track_pid "$embed_pid"
wait_for_nvgui_win
sleep 0.5
vkbd type iMerhabaEmbed
vkbd key Escape
sleep 0.1
vkbd type :w
vkbd key Return
wait_for 5 grep -q MerhabaEmbed "$EMBED_FILE"
shot modes_embed
vkbd type :qa!
vkbd key Return
wait_for 5 sh -c "! kill -0 $embed_pid 2>/dev/null"

# 2) --server testi: pencere kapanınca sunucu yaşar, tekrar bağlanınca çökme yok + proxy/surface tutarlı
SOCK="$XDG_RUNTIME_DIR/nvim-server.sock"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"

NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui_s1.log" &
g1=$!
track_pid "$g1"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win

nvim_cmd "$SOCK" "Nvgui triangle"
nvim_cmd "$SOCK" "Nvgui run foot"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 2 and l[1].state == 'Ready' and l[2].state == 'Ready'
"
shot modes_server1

# Pencereyi kapat (sunucuya :qa! göndermeden!).
swaymsg kill >/dev/null
wait_for 5 sh -c "! kill -0 $g1 2>/dev/null"

# Sunucu hâlâ yaşamalı!
kill -0 "$nvim_pid" || { echo "BAŞARISIZ: pencere kapanınca nvim sunucusu öldü" >&2; exit 1; }
SERVER_SURFACES="$(nvim_lua "$SOCK" "return #require('nvgui').list()")"
assert_eq "$SERVER_SURFACES" "2" "sunucuda açık surface sayısı"

# İkinci kez bağlan: çökme yok ve eşlemeler tutarlı (proxy metni veya temiz yeniden bağlama).
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
g2=$!
track_pid "$g2"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
sleep 0.6
shot modes_server2

kill -0 "$g2" || { echo "BAŞARISIZ: yeniden bağlanmada nvgui çöktü" >&2; exit 1; }
STATES="$(nvim_lua "$SOCK" "
local out = {}
for _, s in ipairs(require('nvgui').list()) do
  out[#out+1] = s.kind .. ':' .. s.state
end
return table.concat(out, ',')
")"
echo "yeniden bağlanma sonrası durumlar: $STATES"
nvim_lua "$SOCK" "
local lines = {}
for _, s in ipairs(require('nvgui').list()) do
  for _, ln in ipairs(vim.api.nvim_buf_get_lines(s.buf, 0, -1, false)) do
    lines[#lines+1] = ln
  end
end
return table.concat(lines, '\n')
" > "$OUT/proxy_text.txt"
grep -q '\[nvgui ' "$OUT/proxy_text.txt" || { echo "BAŞARISIZ: proxy metni bulunamadı" >&2; exit 1; }

nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! kill -0 $g2 2>/dev/null"
