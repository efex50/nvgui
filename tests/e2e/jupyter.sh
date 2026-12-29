# Jupyter: gerçek çekirdek, grafik bölmesi, tuşlarla pan/zoom, interrupt.
JPY="${NVGUI_JUPYTER_PYTHON:-$NVGUI_LUA_DIR/target/tmp/jvenv/bin/python}"
[ -x "$JPY" ] || JPY="$(command -v python3)"
if ! "$JPY" -c "import ipykernel, jupyter_client, matplotlib" >/dev/null 2>&1; then
  echo "ATLANDI: $JPY içinde ipykernel/jupyter_client/matplotlib yok (NVGUI_JUPYTER_PYTHON ile verin)"
  exit 77
else
  SOCK="$XDG_RUNTIME_DIR/nvim-jp.sock"
  PY="$OUT/analiz.py"
  cat > "$PY" <<'DOC'
# %%
import matplotlib.pyplot as plt
plt.plot(range(100), [(i * 37) % 100 for i in range(100)], color="red", linewidth=2)
plt.show()
# %%
while True:
    pass
DOC
  nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" "$PY" >/dev/null 2>"$OUT/nvim.log" &
  nvim_pid=$!
  track_pid "$nvim_pid"
  wait_for_sock "$SOCK"
  NVGUI_LOG=info nvgui --server "$SOCK" 2>"$OUT/nvgui.log" &
  gui_pid=$!
  track_pid "$gui_pid"
  nvim_wait_attached "$SOCK"
  wait_for_nvgui_win
  jp_wait() {
    wait_for "${2:-10}" python3 "$E2E_DIR/nvim_rpc.py" "$SOCK" wait_lua "$1"
  }
  nvim_lua "$SOCK" "require('nvgui').setup({ jupyter = { python = '$JPY' } })"
  nvim_cmd "$SOCK" "Nvgui jupyter run"
  jp_wait "local s = require('nvgui.jupyter').get() return s ~= nil and s.plot ~= nil and next(s.byreq) == nil" 40
  # Ekran koşulu sağlanana kadar bekler: jp_diff <yeni> <eski> <-gt|-lt> <oran>
  jp_diff() {
    i=0
    while :; do
      shot "$1"
      d="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/$2.ppm" "$OUT/$1.ppm" 640 0 1280 760 12)"
      python3 -c "import sys; sys.exit(0 if (float('$d') > $4) == ('$3' == '-gt') else 1)" && { echo "$1: fark=$d"; return 0; }
      i=$((i + 1))
      [ "$i" -lt 40 ] || { echo "BAŞARISIZ: $1 fark=$d (beklenen $3 $4)" >&2; return 1; }
      sleep 0.2
    done
  }
  i=0
  while :; do
    shot jp_plot
    n="$(python3 "$E2E_DIR/ppm_check.py" find_dominant_color "$OUT/jp_plot.ppm" red 640 0 1280 760 | cut -d, -f1)"
    [ "$n" -gt 1000 ] && break
    i=$((i + 1))
    [ "$i" -lt 40 ] || { echo "BAŞARISIZ: grafik görünmüyor (kırmızı=$n)" >&2; exit 1; }
    sleep 0.2
  done
  echo "grafik kırmızı=$n"
  nvim_lua "$SOCK" "vim.api.nvim_set_current_win(require('nvgui.jupyter').get().plot.win)"
  sleep 0.3
  vkbd type +++
  # Yakınlaştırma çekirdekte yeniden çizim olmalı: eksen aralığı daralır.
  jp_wait "for _, b in ipairs(vim.api.nvim_list_bufs()) do local s = require('nvgui.jupyter').get(b) if s then local l = s.limits return l ~= nil and not s.view.busy and not s.view.pending and l[1].xlim[2] - l[1].xlim[1] < 60 end end return false" 20
  jp_diff jp_zoom jp_plot -gt 0.02
  vkbd type l
  jp_diff jp_pan jp_zoom -gt 0.01
  vkbd type 0
  jp_diff jp_reset jp_plot -lt 0.005

  # Grafik bölmesinden verilen komutlar defterin çekirdeğine gider; döngü kesilir.
  nvim_lua "$SOCK" "for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(w)):match('analiz%.py') then vim.api.nvim_set_current_win(w) vim.api.nvim_win_set_cursor(w, {6, 0}) end end"
  nvim_cmd "$SOCK" "Nvgui jupyter run"
  sleep 1
  nvim_cmd "$SOCK" "Nvgui jupyter interrupt"
  jp_wait "return next(require('nvgui.jupyter').get().byreq) == nil" 20

  nvim_cmd "$SOCK" "qa!"
  wait_for 8 sh -c "! kill -0 $gui_pid 2>/dev/null"
fi
