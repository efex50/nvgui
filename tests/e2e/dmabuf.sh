# DMA-BUF: GPU ile çizen uygulama (mpv vulkan ve opengl) shm yolundakiyle aynı görüntüyü verir
export NVGUI_LOG=info,nvgui_gpu=debug
SRC=smptebars
run_mpv() { # <ad> <mpv çıkış ayarı…>
  name="$1"; shift
  SOCK="$XDG_RUNTIME_DIR/$name.sock"
  nvim --clean --headless --listen "$SOCK" -u NONE --cmd "set rtp+=$NVGUI_LUA_DIR" >/dev/null 2>"$OUT/nvim.log" &
  track_pid $!
  wait_for 5 test -S "$SOCK"
  nvgui --server "$SOCK" 2>"$OUT/$name.log" &
  app=$!
  track_pid "$app"
  wait_for_nvgui_win
  nvim_wait_attached "$SOCK"
  # Duran renkli desen; her karede yeni tampon gönderilir.
  nvim_cmd "$SOCK" "Nvgui run mpv --no-config --no-osc --no-input-default-bindings --osd-level=0 --loop=inf --msg-level=all=v --log-file=$OUT/$name.mpv $* av://lavfi:$SRC=size=640x480:rate=60"
  : > "$OUT/$name.mpv"
  wait_for 15 grep -q 'first video frame after restart shown' "$OUT/$name.mpv"
  sleep 1.5
  shot "$name"
}
stop() {
  nvim_cmd "$SOCK" "qa!" || true
  wait_for 5 sh -c "! kill -0 $app 2>/dev/null"
}
cpu() { # süreç CPU tick'i, 2 saniyede
  a="$(awk '{print $14+$15}' "/proc/$app/stat")"; sleep 2; b="$(awk '{print $14+$15}' "/proc/$app/stat")"
  echo "$1: nvgui CPU $((b - a)) tick / 2 sn"
}
same() {
  D="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/shm.ppm" "$OUT/$1.ppm" 0 0 1280 760 12)"
  echo "$1 ile shm farkı: $D"
  python3 -c "import sys; sys.exit(float('$D') > 0.01)" || { echo "BAŞARISIZ: $1 görüntüsü farklı" >&2; exit 1; }
}
used_dmabuf() { grep -q 'ilk DMA-BUF karesi' "$OUT/$1.log"; }
# Referans: aynı çizici, DMA-BUF kapalı (Mesa kareyi wl_shm ile yollar).
NVGUI_NO_DMABUF=1 run_mpv shm --vo=gpu --gpu-api=opengl --gpu-context=wayland --gpu-sw=yes; cpu shm; stop
if used_dmabuf shm; then exit 1; fi
run_mpv vulkan --vo=gpu --gpu-api=vulkan --gpu-context=waylandvk; cpu vulkan; stop
run_mpv egl --vo=gpu --gpu-api=opengl --gpu-context=wayland; cpu egl
stop
used_dmabuf vulkan
used_dmabuf egl
if grep -E 'WARN|ERROR' "$OUT/egl.log" "$OUT/vulkan.log" | grep -i dma; then exit 1; fi
# Hareketli görüntü donmuyor: tamponlar geri veriliyor.
SRC=testsrc
run_mpv moving --vo=gpu --gpu-api=opengl --gpu-context=wayland
sleep 1
shot moving2
D="$(python3 "$E2E_DIR/ppm_check.py" diff_frac "$OUT/moving.ppm" "$OUT/moving2.ppm" 0 0 640 760 12)"
echo "hareketli görüntüde 1 sn'lik fark: $D"
python3 -c "import sys; sys.exit(float('$D') < 0.002)" || { echo "BAŞARISIZ: video dondu" >&2; exit 1; }
stop
same vulkan
same egl
