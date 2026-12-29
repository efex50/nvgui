# E2: video split'te oynar ve Neovim tuşlarıyla yönetilir; müzik pencere kapalıyken sürer; çökme oturumu etkilemez
SOCK="$XDG_RUNTIME_DIR/nvim-media.sock"
M="$OUT/medya"; mkdir -p "$M/muzik"
# Medyayı mpv'nin kendi kodlayıcısı üretir (konteynerde ffmpeg yok).
enc() { mpv --no-config --really-quiet "$@"; }
enc "av://lavfi:testsrc2=size=1920x1080:rate=60" --length=12 --ovc=mpeg4 --ovcopts=b=8000000 --o="$M/video.mkv"
for i in 1 2 3; do enc "av://lavfi:sine=frequency=$((i * 220))" --length=60 --no-video --oac=flac --o="$M/muzik/$i.flac"; done
: > "$M/muzik/\`touch kabuk\`.flac"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" --cmd "cd $M" \
  --cmd "lua require('nvgui').setup({ mpv = { prewarm = false } })" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
lua() { python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" lua "$1"; }
until_lua() { wait_for "$1" python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$2"; }
nvim_lua "$SOCK" "require('nvgui').setup({ mpv = { args = { '--no-config', '--ao=null' } } })"
V="local v = require('nvgui.video').current() if not v then return false end"

# 1) Video: görüntü gelir ve akar.
nvim_cmd "$SOCK" "Nvgui video $M/video.mkv"
until_lua 15 "$V return v.duration > 11 and v.time_pos > 0.5"
shot vid1; sleep 0.5; shot vid2
D="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/vid1.ppm" "$OUT/vid2.ppm" 0 0 1280 700 12)"
echo "video akışı farkı: $D"
python3 -c "import sys; sys.exit(float('$D') < 0.002)" || { echo "BAŞARISIZ: video akmıyor" >&2; exit 1; }

# Sığdırılmış 16:9 görüntünün iki yanı siyahtır; taşan görüntüde kırmızı sol kenara dayanır.
R="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/vid1.ppm" red 0 20 200 380 | cut -d, -f1)"
[ "$R" -eq 0 ] || { echo "BAŞARISIZ: video pencereye sığmıyor ($R)" >&2; exit 1; }

# 2) Tuşlar: duraklat, sar, tam ekran ve geri dönüş.
vkbd key space
until_lua 5 "$V return v.paused"
nvim_lua "$SOCK" "local v = require('nvgui.video').current() v.player:command({ 'seek', 2, 'absolute+exact' })"
until_lua 5 "$V return math.abs(v.time_pos - 2) < 0.2"
vkbd type l
until_lua 5 "$V return v.time_pos > 6"
vkbd type f
until_lua 5 "return #vim.api.nvim_list_tabpages() == 2 and vim.o.laststatus == 0"
sleep 0.7; shot vid_full
vkbd type f
until_lua 5 "return #vim.api.nvim_list_tabpages() == 1 and vim.o.laststatus ~= 0"

# 3) Gizlenince duraklar, görününce sürer.
nvim_lua "$SOCK" "local v = require('nvgui.video').current() v.player:command({ 'seek', 0, 'absolute' })"
vkbd key space
until_lua 5 "$V return not v.paused"
nvim_cmd "$SOCK" "tabnew"
until_lua 5 "$V return v.paused"
nvim_cmd "$SOCK" "tabclose"
until_lua 5 "$V return not v.paused"

# 4) 1080p60: kare atlama (nvgui içinde) ve tek başına mpv ile karşılaştırma.
nvim_lua "$SOCK" "local v = require('nvgui.video').current() v.player:command({ 'seek', 0, 'absolute' })"
sleep 1
Q="_G.drop = nil local p = require('nvgui.video').current().player p:command({ 'get_property', 'frame-drop-count' }, function(_, d) _G.drop = d end)"
nvim_lua "$SOCK" "$Q"; until_lua 5 "return _G.drop ~= nil"; D1="$(lua "return _G.drop")"
sleep 5
nvim_lua "$SOCK" "$Q"; until_lua 5 "return _G.drop ~= nil"; D2="$(lua "return _G.drop")"
echo "nvgui içinde 5 sn'de atlanan kare: $((D2 - D1)) / 300"
nvim_lua "$SOCK" "require('nvgui.video').current().player:set('pause', true)"
cat >"$OUT/say.lua" <<'L'
mp.observe_property("time-pos", "number", function(_, t)
  if not t then return end
  if not first then first = mp.get_property_number("frame-drop-count", 0) t0 = t end
  if t - t0 >= 5 then
    print("atlanan=" .. (mp.get_property_number("frame-drop-count", 0) - first))
    mp.command("quit")
  end
end)
L
timeout 20 mpv --no-config --ao=null --hwdec=auto-safe --fullscreen --start=1 --script="$OUT/say.lua" "$M/video.mkv" >"$OUT/tek_mpv.log" 2>&1 || true
D3="$(sed -n 's/.*atlanan=\([0-9]*\).*/\1/p' "$OUT/tek_mpv.log" | tail -1)"
[ -n "$D3" ] || { echo "BAŞARISIZ: tek başına mpv ölçülemedi" >&2; tail -3 "$OUT/tek_mpv.log" >&2; exit 1; }
echo "tek başına mpv, 5 sn: $D3 / 300"

# 4b) Video buffer'ı :bd ile silinince Neovim ENTER istemine takılmaz, süreç kalmaz.
nvim_lua "$SOCK" "vim.cmd('bwipeout! ' .. require('nvgui.video').current().surface.buf)"
until_lua 3 "return not vim.api.nvim_get_mode().blocking and require('nvgui.video').current() == nil"
wait_for 5 sh -c "! pgrep -x mpv >/dev/null"

# 4c) Listenin ikincisi başlar; bitince son kare kalır, <Space> baştan oynatır; bozuk dosya ileti verir.
enc "av://lavfi:color=c=0x00c000:size=320x180:rate=30" --length=1 --ovc=mpeg4 --o="$M/kisa1.mkv"
enc "av://lavfi:color=c=0xc00000:size=320x180:rate=30" --length=1 --ovc=mpeg4 --o="$M/kisa2.mkv"
head -c 4096 /dev/urandom > "$M/bozuk.mkv"
nvim_cmd "$SOCK" "Nvgui video $M/kisa1.mkv $M/kisa2.mkv"
until_lua 10 "$V return v.ended and v.player._resume.path:find('kisa2', 1, true) ~= nil"
sleep 0.4; shot bitti
R="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/bitti.ppm" red 0 20 1280 380 | cut -d, -f1)"
[ "$R" -gt 1000 ] || { echo "BAŞARISIZ: son kare görünmüyor" >&2; exit 1; }
lua "return vim.wo.winbar" | grep -q "bitti" || { echo "BAŞARISIZ: başlıkta bittiği yazmıyor" >&2; exit 1; }
vkbd key space
until_lua 5 "$V return not v.ended and not v.paused"
nvim_cmd "$SOCK" "Nvgui video $M/bozuk.mkv"
until_lua 5 "$V return v.failed ~= nil and vim.fn.execute('messages'):find('açılamadı', 1, true) ~= nil"
nvim_lua "$SOCK" "while require('nvgui.video').current() do require('nvgui.video').current():close() end"
wait_for 5 sh -c "! pgrep -x mpv >/dev/null"
nvim_cmd "$SOCK" "Nvgui video $M/video.mkv"
until_lua 10 "$V return v.time_pos > 0.2"

# 5) mpv çökünce Neovim ve arayüz yaşar.
pkill -KILL -x mpv
until_lua 5 "local v = require('nvgui.video').current() return not v or v.mpv_state == 'durdu'"
kill -0 "$nvim_pid"
nvim_lua "$SOCK" "local v = require('nvgui.video').current() if v then v:close() end"
wait_for 5 sh -c "! pgrep -x mpv >/dev/null"

# 6) Müzik: dizin çalınır, tuhaf dosya adı çalıştırılmaz, pencere kapanınca sürer, dd çalan parçayı kesmez.
nvim_cmd "$SOCK" "Nvgui music $M/muzik"
until_lua 5 "return require('nvgui.music').status():find('/%d%d:%d%d') ~= nil" || { lua "return require('nvgui.music').status() .. ' ' .. vim.fn.execute('messages') .. table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '|')" >&2; shot muzik_hata; exit 1; }
sleep 0.5; shot muzik
pgrep -xa mpv | grep -q -- "--no-video" || { echo "BAŞARISIZ: müzik video kipinde açıldı" >&2; exit 1; }
[ ! -e "$M/kabuk" ] || { echo "BAŞARISIZ: dosya adı kabukta çalıştı" >&2; exit 1; }
nvim_lua "$SOCK" "for i = 1, vim.api.nvim_buf_line_count(0) do if vim.fn.getline(i):find('2.flac', 1, true) then vim.cmd(i .. 'delete') break end end"
sleep 0.5
vkbd type q
sleep 0.3
A="$(lua "return require('nvgui.music').status()")"
sleep 1.5
C="$(lua "return require('nvgui.music').status()")"
echo "müzik: $A -> $C"
[ "$A" != "$C" ] || { echo "BAŞARISIZ: pencere kapanınca müzik durdu" >&2; exit 1; }
nvim_cmd "$SOCK" "Nvgui music next"
until_lua 5 "return require('nvgui.music').status():find('3', 1, true) ~= nil"
nvim_cmd "$SOCK" "qa!" || true
wait_for 5 sh -c "! pgrep -x mpv >/dev/null"
