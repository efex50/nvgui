# PDF notları (#19) ve alıntı aktarma (#20): fareyle seçim, vurgu, çizim, kalıcılık, alıntı
SOCK="$XDG_RUNTIME_DIR/nvim-notes.sock"
export XDG_STATE_HOME="$XDG_RUNTIME_DIR/state"
export NVGUI_PDFIUM_LIB=/work/target/pdfium/lib/libpdfium.so
P="$OUT/notlar"; rm -rf "$P"; mkdir -p "$P"
python3 "$E2E_DIR/notes_make.py" "$P/kitap.pdf" "ALINTI SATIRI BURADA" "ikinci satir"
printf '@book{yazar2020,\n  title = {Deneme Kitabi},\n  author = {Yazar, A.},\n  file = {kitap.pdf},\n}\n' > "$P/kaynak.bib"
SUM="$(sha256sum "$P/kitap.pdf")"
nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" --cmd "cd $P" >/dev/null 2>"$OUT/nvim.log" &
nvim_pid=$!
track_pid "$nvim_pid"
wait_for_sock "$SOCK"
NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
track_pid $!
nvim_wait_attached "$SOCK"
wait_for_nvgui_win
until_lua() { wait_for "$1" python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$2" || { nvim_lua "$SOCK" "return vim.fn.execute('messages')" >&2; shot hata; exit 1; }; }
bar() { until_lua 6 "for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.wo[w].winbar:find([==[$1]==], 1, true) then return true end end return false"; }
px() { PYTHONPATH="$E2E_DIR" python3 -B "$E2E_DIR/pixels.py" "$@"; }
see() { # <ad> <renk> <en az> [en çok]
  i=0
  while [ "$i" -lt 25 ]; do
    shot "$1"
    n="$(px count "$OUT/$1.ppm" "$2")"
    [ "$n" -ge "$3" ] && [ "$n" -le "${4:-9999999}" ] && { echo "$1: $2 $n piksel"; return 0; }
    sleep 0.2; i=$((i + 1))
  done
  echo "BAŞARISIZ: $1 $2 = $n (beklenen $3..${4:-})" >&2; exit 1
}
saved() { nvim_lua "$SOCK" "local d = vim.fn.stdpath('state') .. '/nvgui/pdf-notes/' local f = vim.fn.glob(d .. '*.json', false, true)[1] if not f then return '' end return (vim.iter(vim.json.decode(table.concat(vim.fn.readfile(f))).items):map(function(i) return i.kind end):join(','))"; }
# Kayıt çizimden sonra, eşzamansız yazılır.
saved_is() { [ "$(saved | tr -d '"')" = "$1" ]; }
line_box() { # <satır no>: X0 Y0 X1 Y1 Y
  shot olcum
  set -- $(px ink "$OUT/olcum.ppm" | sed -n "${1}p")
  X0=$1; Y0=$2; X1=$3; Y1=$4; Y=$(((Y0 + Y1) / 2))
}

nvim_cmd "$SOCK" "Nvgui pdf kitap.pdf"
bar "1/1"
nvim_cmd "$SOCK" "only"
sleep 0.8
line_box 1
echo "satır kutusu: $X0 $Y0 $X1 $Y1"

# 1) Seçim kipi: sürükleme kaydırmaz, metni seçer; y kopyalar.
vkbd type v
bar "[seçim]"
vkbd drag $((X0 + 3)) "$Y" $((X1 - 3)) "$Y"
see not_secim select 5000
vkbd type y
until_lua 5 "return vim.fn.getreg('\"'):find('ALINTI SATIRI BURADA', 1, true) ~= nil"

# 2) H vurgular (renk 1); özgün PDF değişmez.
vkbd type H
see not_vurgu yellow 5000
wait_for 5 saved_is "highlight"

# 3) Çizim (renk 2, kalın), ardından yakınlaşınca vurgu metinle büyür.
vkbd type 'D2>>>>'
vkbd drag 200 600 700 600
see not_cizim green 1000
vkbd key esc
wait_for 5 saved_is "highlight,draw"
BIG="$(px count "$OUT/not_cizim.ppm" yellow)"
vkbd type '++'
sleep 0.8
see not_yakin yellow $((BIG + BIG / 4))
vkbd type 0

# 4) Yer imi ve liste.
vkbd type 'maM'
until_lua 5 "return vim.bo.filetype == 'nvgui-pdf-notes' and vim.api.nvim_buf_line_count(0) == 3"
shot not_liste
vkbd type q

# 5) Kapatıp açınca yüklenir.
vkbd type q
wait_for 5 sh -c "! pgrep -x nvgui-pdf >/dev/null"
nvim_cmd "$SOCK" "only | enew | Nvgui pdf kitap.pdf"
see not_tekrar yellow 5000
see not_tekrar green 1000

# 6) X imleç altındaki çizimi siler, u geri alır.
vkbd move 450 600
sleep 0.5
vkbd type X
see not_silindi green 0 0
vkbd type u
see not_geri green 1000

# 7) Alıntı: solda Markdown, sağda PDF.
# Önizleme değil düz metin: ölçülen ilk satır PDF'in satırı olsun.
nvim_lua "$SOCK" "require('nvgui').setup({ markdown = { auto = false } })"
nvim_cmd "$SOCK" "leftabove vsplit yazi.md"
nvim_lua "$SOCK" "vim.api.nvim_buf_set_lines(0, 0, -1, false, { '# Notlar' })"
vkbd key ctrl+w; vkbd type l
# Bölünen pencerede sayfa yeniden çizilene kadar ölçü değişir (yazılımsal çizimde yavaş).
i=0; eski=
while [ "$i" -lt 20 ]; do
  sleep 0.5; line_box 1
  [ "$X0 $Y0 $X1 $Y1" = "$eski" ] && break
  eski="$X0 $Y0 $X1 $Y1"; i=$((i + 1))
done
vkbd type v
bar "[seçim]"
vkbd drag $((X0 + 2)) "$Y" $((X1 - 2)) "$Y"
# Seçim vurgunun üstüne biner (renk karışır): kopyalayarak doğrulanır.
nvim_lua "$SOCK" "vim.fn.setreg('\"', '')"
i=0
while [ "$i" -lt 10 ]; do
  sleep 1; vkbd type y; sleep 0.5
  case "$(nvim_lua "$SOCK" "return vim.fn.getreg('\"') ~= ''")" in *rue*) break ;; esac
  i=$((i + 1))
done
until_lua 5 "return vim.fn.getreg('\"'):find('ALINTI SATIRI BURADA', 1, true) ~= nil"
shot alinti_secim
vkbd type c
until_lua 6 "local t = table.concat(vim.api.nvim_buf_get_lines(vim.fn.bufnr('yazi.md'), 0, -1, false), '\n') return t:find('> ALINTI SATIRI BURADA', 1, true) ~= nil and t:find('— [@yazar2020, s. 1]', 1, true) ~= nil"
shot alinti
# Kaynak kaydı yoksa anahtar uydurulmaz.
rm "$P/kaynak.bib"
vkbd type c
until_lua 6 "local t = table.concat(vim.api.nvim_buf_get_lines(vim.fn.bufnr('yazi.md'), 0, -1, false), '\n') return t:find('(kitap.pdf#page=1)', 1, true) ~= nil"
assert_eq "$(sha256sum "$P/kitap.pdf")" "$SUM" "özgün PDF değişti"
kill -0 "$nvim_pid"
