# mpv havuzu: bekleyen süreç, donuk kare, geri dönüşte konum, aynı anda iki video
SOCK="$XDG_RUNTIME_DIR/havuz.sock"
M="$OUT/m"
mkdir -p "$M"
# Her saniyesi başka renk: ekrandaki renk konumu söyler. Seyrek anahtar kare, ortadan dönüşü zorlar.
make() { # <dosya> <renk>...
  _f="$1"; shift; _n=0; _in=""; _map=""
  for _c in "$@"; do
    _in="$_in -f lavfi -i color=$_c:s=640x360:r=30:d=4"
    _map="$_map[$_n:v]"; _n=$((_n + 1))
  done
  # shellcheck disable=SC2086
  ffmpeg -y -nostdin -v error $_in -filter_complex "${_map}concat=n=$_n" -c:v libopenh264 -b:v 1M -g 600 "$_f"
}
make "$M/a.mp4" red lime blue yellow
make "$M/b.mp4" cyan magenta white orange
export XDG_STATE_HOME="$(mktemp -d)"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" --cmd "cd $M" 2>"$OUT/nvim.log" &
track_pid $!
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win

lua() { nvim_lua "$SOCK" "$1"; }
wait_lua() { wait_for "${2:-6}" python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1"; }
fail() { echo "BAŞARISIZ: $1" >&2; lua "return vim.inspect(require('nvgui.video_pool').status()) .. vim.fn.execute('messages')" >&2; exit 1; }
mpvs() { pgrep -x mpv | wc -l; }
# Sol (0) ya da sağ (1) yarının ortasındaki renk.
color() {
  grim -t ppm -g "$((160 + $1 * 640)),360 200x40" - | python3 -c "
import sys
d = sys.stdin.buffer.read()[-3 * 200 * 40:]
o = 3 * (200 * 20 + 100)
r, g, b = (int(v > 100) for v in d[o:o + 3])
print({(1,0,0):'red',(0,1,0):'lime',(0,0,1):'blue',(1,1,0):'yellow',(0,1,1):'cyan',(1,0,1):'magenta',(1,1,1):'white',(0,0,0):'black'}[r, g, b])"
}
see() { # <taraf> <renk>
  _i=0
  while [ "$_i" -lt 40 ]; do
    [ "$(color "$1")" = "$2" ] && return 0
    sleep 0.05; _i=$((_i + 1))
  done
  shot "yok_$2"
  fail "$1. bölmede $2 yok, görünen: $(color "$1")"
}
A="require('nvgui.video').current(_G.a.surface.buf)"
B="require('nvgui.video').current(_G.b.surface.buf)"

# 1) Hiç video yokken bir mpv hazır bekler ve listelerde görünmez.
wait_lua "local s = require('nvgui.video_pool').status() return #s == 1 and not s[1].busy" 8
wait_for 5 sh -c '[ "$(pgrep -x mpv | wc -l)" -eq 1 ]' || fail "bekleyen mpv yok"
[ "$(lua "return #require('nvgui').list()")" = 0 ] || fail "bekleyen mpv listede görünüyor"
WARM="$(pgrep -x mpv)"

# 2) İlk video bekleyen süreçte açılır.
nvim_cmd "$SOCK" "set splitright"
lua "_G.a = require('nvgui.video').open({ '$M/a.mp4' }, { placement = 'current' })"
see 0 red
[ "$(pgrep -x mpv)" = "$WARM" ] || fail "bekleyen süreç kullanılmadı"

# 3) Lime bölümünde duraklat; ikinci video aynı süreci alır, ilki donuk kalır.
wait_lua "return $A.time_pos > 5"
lua "vim.api.nvim_win_call(vim.fn.bufwinid(_G.a.surface.buf), function() vim.api.nvim_feedkeys(' ', 'xt', false) end)"
wait_lua "return $A.paused"
see 0 lime
T0="$(lua "return tostring($A.time_pos)" | tr -d '"')"
lua "_G.b = require('nvgui.video').open({ '$M/b.mp4' }, { placement = 'vsplit' })"
see 1 cyan
see 0 lime
[ "$(pgrep -x mpv)" = "$WARM" ] || fail "duraklatılmış videonun süreci kullanılmadı"
shot donuk

# 4) B duraklar, A kaldığı yerden sürer; B donuk kalır.
wait_lua "return $B.time_pos > 1"
lua "vim.api.nvim_set_current_win(vim.fn.bufwinid(_G.b.surface.buf)) vim.api.nvim_feedkeys(' ', 'xt', false)"
wait_lua "return $B.paused"
lua "vim.api.nvim_set_current_win(vim.fn.bufwinid(_G.a.surface.buf)) vim.api.nvim_feedkeys(' ', 'xt', false)"
wait_lua "return $A.player._write_raw ~= nil and $A.time_pos > $T0"
T1="$(lua "return tostring($A.time_pos)" | tr -d '"')"
python3 -c "import sys; t0, t1 = map(float, sys.argv[1:]); print(f'A {t0:.3f} -> {t1:.3f}'); sys.exit(not t0 <= t1 < t0 + 1)" "$T0" "$T1" || fail "A konumundan sürmedi"
see 0 lime
see 1 cyan
wait_lua "return $A.time_pos > 8.2"
see 0 blue
[ "$(pgrep -x mpv)" = "$WARM" ] || fail "geri dönüş yeni süreç açtı"

# 5) İki video aynı anda oynayınca ikinci süreç başlar.
lua "vim.api.nvim_set_current_win(vim.fn.bufwinid(_G.b.surface.buf)) vim.api.nvim_feedkeys(' ', 'xt', false)"
wait_lua "return $B.time_pos > 4.3"
see 1 magenta
[ "$(mpvs)" -eq 2 ] || fail "iki oynayan video için $(mpvs) mpv var"
[ "$(lua "return $A.paused")" = false ] || fail "A kendiliğinden durdu"

# 6) Aynı pencerede geçiş: boyut değişmese de yeni video görünür, süreç sayısı artmaz.
lua "$B:close() $A:close()"
wait_lua "local s = require('nvgui.video_pool').status() return #s == 1 and not s[1].busy" 5
rm -f "$XDG_STATE_HOME"/nvim/nvgui/mpv-watch-later/* # kapanan videonun konumu saklanır; baştan açılsın
lua "vim.cmd('silent! only') _G.a = require('nvgui.video').open({ '$M/a.mp4' }, { placement = 'current' })"
see 0 red
lua "_G.b = require('nvgui.video').open({ '$M/b.mp4' }, { placement = 'current' })"
see 0 cyan
wait_lua "return $B.engine and not $B.engine.loading and $B.time_pos > 0.5"
lua "vim.api.nvim_win_set_buf(0, _G.a.surface.buf)"
see 0 red
[ "$(mpvs)" -eq 1 ] || fail "aynı pencerede $(mpvs) mpv var"

# 7) Kapanan videonun süreci gider; Neovim kapanınca hiçbiri kalmaz.
lua "$A:close() $B:close()"
wait_for 5 sh -c '[ "$(pgrep -x mpv | wc -l)" -le 1 ]'
wait_lua "local s = require('nvgui.video_pool').status() return #s == 1 and not s[1].busy" 5
grep -E "panicked|ERROR nvgui" "$OUT/nvgui.log" && fail "günlükte hata"
nvim_cmd "$SOCK" "qa!"
wait_for 5 sh -c "! pgrep -x mpv >/dev/null"
