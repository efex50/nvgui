# Kaçış: tek Esc uygulamaya ulaşır, çift Esc Neovim'e döner ve uygulama Esc görmez, ayar canlı değişir
SOCK="$XDG_RUNTIME_DIR/nvim-escape.sock"
cat > "$OUT/init.lua" <<'EOF'
EOF
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"

NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
gui_pid=$!
track_pid "$gui_pid"
nvim_wait_attached "$SOCK"
wait_for_nvgui_win

# foot başlat ve Ready olmasını bekle.
nvim_cmd "$SOCK" "Nvgui run foot"
wait_for 10 python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "
local l = require('nvgui').list()
return #l == 1 and l[1].state == 'Ready'
"
# i ile passthrough odağa geç.
vkbd type i
sleep 0.2


# Foot içinde gelen ham baytları $1 dosyasına yazan okuyucu başlatır (3 sn sessizlikte biter).
start_reader() {
  vkbd "type bash -c 'touch $OUT/$1.on; k=; while IFS= read -rsn1 -t 2 c; do k=\$k\$c; done; printf %q \"\$k\" > $OUT/$1.txt'"
  vkbd key Return
  wait_for 5 test -e "$OUT/$1.on"
  sleep 0.2
}
rm -f "$OUT"/*.on "$OUT"/*.txt

# 1) Tek Esc ve ardından harf, sırasıyla uygulamaya gider.
start_reader tek
vkbd key Escape
sleep 0.6
vkbd key Escape
vkbd type a
wait_for 6 test -s "$OUT/tek.txt"
assert_eq "$(cat "$OUT/tek.txt")" "\$'\E\Ea'" "tek Esc uygulamaya ulaşmalı"

# 2) Çift Esc Neovim'e döndürür; uygulama hiçbir şey görmez.
start_reader cift
vkbd key Escape
vkbd key Escape
sleep 0.1
vkbd "type :call writefile(['ok'], '$OUT/geri.txt')"
vkbd key Return
wait_for 5 test -s "$OUT/geri.txt"
wait_for 6 test -s "$OUT/cift.txt"
assert_eq "$(cat "$OUT/cift.txt")" "''" "çift Esc uygulamaya sızmamalı"

# 3) setup() çalışırken etkili olur: F12 çıkarır, çift Esc artık uygulamaya gider.
nvim_lua "$SOCK" "require('nvgui').setup({ escape = '<F12>' })" >/dev/null
sleep 0.2
vkbd type i
sleep 0.2
start_reader ayar
vkbd key Escape
vkbd key Escape
wait_for 6 test -s "$OUT/ayar.txt"
assert_eq "$(cat "$OUT/ayar.txt")" "\$'\E\E'" "özel ayarda çift Esc uygulamaya gitmeli"
vkbd key F12
sleep 0.1
vkbd "type :call writefile(['ok'], '$OUT/f12.txt')"
vkbd key Return
wait_for 5 test -s "$OUT/f12.txt"
