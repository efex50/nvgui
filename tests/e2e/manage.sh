# Issue #10-#15: çökert, `r`, günlük, yönetici, stats, profil, çalışma alanı, checkhealth.
SOCK="$XDG_RUNTIME_DIR/nvim-manage.sock"
export XDG_STATE_HOME="$HOME/durum"
mkdir -p "$OUT/iş dizini"
printf 'kalan dosya\n' >"$OUT/iş dizini/a b.txt"

nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" \
  >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=trace nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win

lua() { nvim_lua "$SOCK" "$1"; }
wait_lua() { wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1"; }
has_line() { wait_lua "return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\n'):find('$1', 1, true) ~= nil"; }
screen_has() {
  wait_lua "for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if vim.bo[b].filetype == '$1' then
      return table.concat(vim.api.nvim_buf_get_lines(b, 0, -1, false), '\n'):find('$2', 1, true) ~= nil
    end
  end"
}

# Gerçek foot bir profilden açılır; env değeri yalnızca ona gider.
lua "require('nvgui').setup({ profiles = { kabuk = {
  argv = { 'foot', 'sh', '-c', 'echo \$NVGUI_SIR > \"$OUT/env.txt\"; exec sh' },
  cwd = '$OUT/iş dizini', env = { NVGUI_SIR = 'e2e-gizli-5521' } } } })"
nvim_cmd "$SOCK" "edit $OUT/iş\\ dizini/a\\ b.txt"
nvim_cmd "$SOCK" "set splitright"
nvim_cmd "$SOCK" "Nvgui run @kabuk"
wait_lua "local l = require('nvgui').list() return #l == 1 and l[1].state == 'Ready' and l[1].pid ~= nil"
wait_for 10 test -s "$OUT/env.txt"
assert_eq "$(cat "$OUT/env.txt")" "e2e-gizli-5521" "env alt sürece gitmedi"
FOOT_BUF="$(lua "return require('nvgui').list()[1].buf")"
FOOT_PID="$(lua "return require('nvgui').list()[1].pid")"

nvim_cmd "$SOCK" "Nvgui triangle"
wait_lua "local l = require('nvgui').list() return #l == 2 and l[2].state == 'Ready'"
TRI_BUF="$(lua "return require('nvgui').list()[2].buf")"
sleep 0.5
shot iki_uygulama

# 1) foot'u çökert: aynı buffer'da hata ve sinyal görünür, `r` yeniden başlatır.
kill -KILL "$FOOT_PID"
wait_lua "return require('nvgui.lifecycle').get($FOOT_BUF).state == 'Disconnected'"
lua "vim.api.nvim_set_current_win(vim.fn.win_findbuf($FOOT_BUF)[1])"
has_line "r ile yeniden"
has_line "Sinyal: 9"
sleep 0.4
shot cokme
vkbd type r
wait_lua "local e = require('nvgui.lifecycle').get($FOOT_BUF)
return e.state == 'Ready' and e.info.pid ~= nil and e.info.pid ~= $FOOT_PID"
assert_eq "$(lua "return vim.api.nvim_get_current_buf()")" "$FOOT_BUF" "buffer değişti"
sleep 0.5
shot yeniden

# 2) Çöken programın çıktısı günlükte.
nvim_cmd "$SOCK" "Nvgui run sh -c 'echo e2e-hata-satiri >&2; exit 4'"
wait_lua "local l = require('nvgui').list() return #l == 3 and l[3].state == 'Disconnected'"
BAD_BUF="$(lua "return require('nvgui').list()[3].buf")"
nvim_cmd "$SOCK" "lua require('nvgui.lifecycle').log($BAD_BUF)"
screen_has nvgui_log 'e2e-hata-satiri'
screen_has nvgui_log 'Çıkış kodu 4'
sleep 0.4
shot gunluk
vkbd type q
nvim_cmd "$SOCK" "Nvgui close $BAD_BUF"

# 3) Yönetici ve stats; başka sekmedeyken uygulamalar gizli sayılır.
nvim_cmd "$SOCK" "Nvgui manager"
screen_has nvgui_manager triangle
screen_has nvgui_manager Kapananlar
sleep 0.4
shot yonetici
vkbd type q
nvim_cmd "$SOCK" "Nvgui stats"
screen_has nvgui_stats 'Etkin 2   Gizli 0'
screen_has nvgui_stats 'MiB'
sleep 1.3
shot stats
nvim_cmd "$SOCK" "tabnew"
screen_has nvgui_stats 'Etkin 0   Gizli 2'
nvim_cmd "$SOCK" "tabclose"
nvim_cmd "$SOCK" "Nvgui stats"
wait_lua "for _, b in ipairs(vim.api.nvim_list_bufs()) do
  if vim.bo[b].filetype == 'nvgui_stats' then return false end
end return true"

# 4) checkhealth GUI'yi ve ekran kartını görür.
nvim_cmd "$SOCK" "checkhealth nvgui"
screen_has checkhealth 'bağlı, protokol'
sleep 0.4
shot saglik
nvim_cmd "$SOCK" "tabclose"

# 5) Çalışma alanı: kaydet, her şeyi kapat, geri yükle.
nvim_cmd "$SOCK" "Nvgui workspace save e2e"
WS="$XDG_STATE_HOME/nvim/nvgui/workspaces/e2e.json"
wait_for 5 test -s "$WS"
assert_eq "$(stat -c %a "$WS")" "600" "profil izni"
if grep -q 'e2e-gizli-5521' "$WS"; then echo "BAŞARISIZ: env değeri kaydedildi" >&2; exit 1; fi
lua "for _, s in ipairs(require('nvgui').list()) do require('nvgui').close(s.buf) end vim.cmd('silent! only')"
wait_lua "return #require('nvgui').list() == 0"
nvim_cmd "$SOCK" "Nvgui workspace load e2e"
wait_lua "local l = require('nvgui').list()
return #l == 2 and l[1].state == 'Ready' and l[2].state == 'Ready'"
assert_eq "$(lua "return #vim.api.nvim_tabpage_list_wins(0)")" "3" "bölme sayısı"
sleep 0.8
shot geri_yuklendi

if grep -q 'e2e-gizli-5521' "$OUT/nvgui.log"; then
  echo "BAŞARISIZ: env değeri nvgui günlüğünde" >&2
  exit 1
fi

nvim_cmd "$SOCK" "qa!"
wait_for 8 sh -c "! kill -0 $gui_pid 2>/dev/null"
wait_for 8 sh -c "! pgrep -x foot >/dev/null && ! pgrep -f '[n]vgui-canvas-triangle' >/dev/null"
