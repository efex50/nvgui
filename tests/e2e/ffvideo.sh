# Ekransız Sway içinde gerçek Canvas, FFmpeg ve Neovim.
SOCK="$XDG_RUNTIME_DIR/ffvideo.sock"
M="$OUT/ffvideo"
mkdir -p "$M"
media_file() {
  timeout 15 ffmpeg -y -nostdin -v error -f lavfi -i "$1" -c:v mpeg4 -threads 3 -q:v 5 "$M/$2.mkv"
}
media_file "testsrc2=s=1920x1080:r=60:d=12" film
media_file "color=green:s=320x180:r=30:d=1" bir
media_file "color=red:s=320x180:r=30:d=1" iki
printf 'bozuk\n' > "$M/bozuk.mkv"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" --cmd "cd $M" 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
lua() { python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" lua "$1"; }
until_lua() { wait_for 5 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1"; }
V="local v = require('nvgui.video').current() if not v then return false end"
gone() { ! kill -0 "$1" 2>/dev/null; }
nvim_cmd "$SOCK" "Nvgui video --backend=ffmpeg film.mkv"
until_lua "$V return v.backend == 'ffmpeg' and v.duration > 11 and v.time_pos > 0.4"
pid=$(lua "$V return v.player.pid")
shot a
sleep 0.6
shot b
D=$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/a.ppm" "$OUT/b.ppm" 0 20 1280 370 12)
python3 -c "assert float('$D') > 0.002, 'video akmıyor'"
R=$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/a.ppm" red 0 20 200 370 | cut -d, -f1)
assert_eq "$R" 0 "görüntü bölmeye sığmadı"
vkbd key space
until_lua "$V return v.paused"
lua "$V v.player:command({'seek',2,'absolute+exact'})"
until_lua "$V return math.abs(v.time_pos-2)<0.1"
vkbd type l
until_lua "$V return math.abs(v.time_pos-7)<0.1"
vkbd type f
until_lua "$V return v.fullscreen and #vim.api.nvim_list_tabpages()==2 and vim.o.laststatus==0"
sleep 0.6
shot tam
vkbd type f
until_lua "$V return not v.fullscreen and #vim.api.nvim_list_tabpages()==1 and vim.o.laststatus~=0"
lua "$V v.player:command({'seek',0,'absolute'})"
vkbd key space
until_lua "$V return not v.paused and v.time_pos<2"
nvim_cmd "$SOCK" tabnew
until_lua "$V return v.paused"
nvim_cmd "$SOCK" tabclose
until_lua "$V return not v.paused and v.time_pos>0.4"
drop() { lua "$V local n v.player:command({'get_property','frame-drop-count'},function(e,d) assert(not e) n=d end) return n"; }
d1=$(drop)
sleep 5
d2=$(drop)
echo "1080p60, beş saniyede atlanan kare $((d2-d1))/300"
lua "$V vim.cmd('bwipeout! '..v.surface.buf)"
until_lua "return not vim.api.nvim_get_mode().blocking and require('nvgui.video').current()==nil"
wait_for 4 gone "$pid"

lua "require('nvgui').setup({video={backend='ffmpeg'}})"
nvim_cmd "$SOCK" "Nvgui video bir.mkv bozuk.mkv iki.mkv"
until_lua "$V return v.ended and v.player._resume.path:find('iki.mkv',1,true) ~= nil"
until_lua "$V return vim.wo.winbar:find('bitti',1,true) ~= nil and vim.fn.execute('messages'):find('bozuk.mkv',1,true) ~= nil"
sleep 0.3
shot bitti
R=$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/bitti.ppm" red 0 20 1280 380 | cut -d, -f1)
[ "$R" -gt 1000 ] || { echo "Son kare görünmüyor" >&2; exit 1; }
vkbd key space
until_lua "$V return not v.ended and not v.paused and v.time_pos>0 and v.time_pos<0.9"
nvim_cmd "$SOCK" "Nvgui video bozuk.mkv"
until_lua "$V return v.failed ~= nil"
nvim_cmd "$SOCK" "Nvgui video film.mkv"
until_lua "$V return not v.failed and v.duration>11 and v.time_pos>0.2"
pid=$(lua "$V return v.player.pid")
[ "$(cat "/proc/$pid/comm")" = nvgui-video ]
children=$(cat "/proc/$pid/task/$pid/children")
kill -KILL "$pid"
until_lua "return require('nvgui.video').current()==nil and not vim.api.nvim_get_mode().blocking"
for child in $children; do wait_for 3 gone "$child"; done
kill -0 "$nvim_pid"
nvim_cmd "$SOCK" "Nvgui video film.mkv"
until_lua "$V return v.duration>11"
pid=$(lua "$V return v.player.pid")
vkbd type q
wait_for 4 gone "$pid"
until_lua "return require('nvgui.video').current()==nil"
