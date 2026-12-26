# E3: yüzlerce sayfada atlama, arama, içindekiler, bağlantı, metin; yer hatırlama, yeniden yükleme, bozuk ve şifreli dosya
SOCK="$XDG_RUNTIME_DIR/nvim-pdf.sock"
export XDG_STATE_HOME="$XDG_RUNTIME_DIR/state"
export NVGUI_PDFIUM_LIB=/work/target/pdfium/lib/libpdfium.so
P="$OUT/pdf"; rm -rf "$P"; mkdir -p "$P"
python3 "$E2E_DIR/pdf_make.py" "$P/buyuk.pdf" 300 1,0,0
head -c 900 "$P/buyuk.pdf" > "$P/bozuk.pdf"
cp /work/apps/nvgui-pdf/tests/fixtures/sifreli.pdf "$P/sifreli.pdf"
nvim --clean --headless --listen "$SOCK" -u NONE \
  --cmd "set rtp+=$NVGUI_LUA_DIR,/opt/nvim-plugins/plenary.nvim,/opt/nvim-plugins/telescope.nvim" \
  --cmd "cd $P" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
nvim_cmd "$SOCK" "runtime plugin/telescope.lua"
until_lua() { wait_for "$1" python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$2"; }
bar() { # <winbar'da beklenen düz metin>
  until_lua 6 "for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.wo[w].winbar:find([[$1]], 1, true) then return true end end return false" \
    || { python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" lua "return vim.wo.winbar .. ' | ' .. vim.fn.execute('messages')" >&2; shot hata; exit 1; }
}
see() { # <ad> <renk> <en az>
  i=0
  while [ "$i" -lt 25 ]; do
    shot "$1"
    n="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/$1.ppm" "$2" 0 0 1280 760 | cut -d, -f1)"
    [ "$n" -ge "$3" ] && { echo "$1: $2 $n piksel"; return 0; }
    sleep 0.2; i=$((i + 1))
  done
  echo "BAŞARISIZ: $1 için $2 görünmedi ($n)" >&2; exit 1
}

# 1) Açılış ve sayfaya atlama.
nvim_cmd "$SOCK" "Nvgui pdf buyuk.pdf"
bar "1/300"
nvim_cmd "$SOCK" "only"
sleep 0.4; shot pdf_ilk
vkbd type 77G
bar "77/300"
see pdf_77 green 20000
[ "$(ps -o rss= -C nvgui-pdf | tr -d ' ')" -lt 400000 ] || { echo "BAŞARISIZ: bellek" >&2; exit 1; }

# 2) Arama (22, 122, 222): 77'den ileriye 122; n, n ile sarar.
vkbd type /
sleep 0.2; vkbd type aranan; vkbd key enter
bar "122/300"; bar "2/3"
sleep 0.4; shot pdf_arama
vkbd type n; bar "222/300"
vkbd type n; bar "22/300"; bar "1/3"

# 3) İçindekiler: son bölüme atla.
vkbd type o
sleep 0.4; shot pdf_icindekiler
vkbd type G; vkbd key enter
bar "300/300"
nvim_lua "$SOCK" "for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.wo[w].winbar:find('/300', 1, true) then vim.api.nvim_set_current_win(w) end end vim.cmd('only')"

# 4) Bağlantı: iç hedefe gider; Launch eylemi listelenmez. Metin kopyalama.
vkbd type 1G; bar "1/300"
nvim_lua "$SOCK" "_G.sel = nil vim.ui.select = function(items, _, cb) _G.sel = #items cb(items[1], 1) end"
vkbd type f
bar "151/300"
until_lua 3 "return _G.sel == 1"
vkbd type yy
until_lua 5 "return vim.fn.getreg('\"'):find('Sayfa 151', 1, true) ~= nil"

# 5) Yakınlaşınca net (gözle bakılacak görüntü), yer korunur.
vkbd type +++
sleep 0.7; shot pdf_yakin
bar "151/300"
vkbd type 0

# 6) Dosya değişince yeniden yüklenir, yer korunur; yarım dosyada belge kalır.
python3 "$E2E_DIR/pdf_make.py" "$P/yeni.tmp" 300 0,0,1
mv "$P/yeni.tmp" "$P/buyuk.pdf"
see pdf_yeni blue 20000
bar "151/300"

# 7) Kapatıp açınca aynı sayfa.
vkbd type q
wait_for 5 sh -c "! pgrep -x nvgui-pdf >/dev/null"
nvim_cmd "$SOCK" "Nvgui pdf buyuk.pdf"
bar "151/300"
see pdf_hatirla blue 20000

# 8) Bozuk dosya: yalnızca hata metni.
nvim_cmd "$SOCK" "Nvgui pdf bozuk.pdf"
sleep 1; shot pdf_bozuk
kill -0 "$nvim_pid"

# 9) Şifreli dosya parola sorar.
python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" cmd "Nvgui pdf sifreli.pdf" &
sleep 1; shot pdf_parola
vkbd type gizli; vkbd key enter
bar "sifreli.pdf"; bar "1/"
vkbd type q
wait_for 5 sh -c "! pgrep -x nvgui-pdf >/dev/null"

# 10) Telescope önizlemesi tek süreçle çalışır ve kapanınca süreç bırakmaz.
nvim_lua "$SOCK" "require('telescope').setup({}) require('telescope').load_extension('nvgui') require('telescope.builtin').find_files({ default_text = 'buyuk' })"
wait_for 5 pgrep -x nvgui-pdf
sleep 0.8; shot pdf_telescope
[ "$(pgrep -xc nvgui-pdf)" -eq 1 ]
vkbd key esc; vkbd key esc
wait_for 5 sh -c "! pgrep -x nvgui-pdf >/dev/null"
kill -0 "$nvim_pid"
