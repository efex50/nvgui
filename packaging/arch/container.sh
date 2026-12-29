#!/bin/bash
# test.sh tarafından temiz konteynerde koşulur.
set -euo pipefail
export CARGO_BUILD_JOBS=$JOBS
step() { echo; echo "=== $* ==="; }
# Aynalar ara sıra duraksıyor; indirme birkaç kez yeniden denenir.
get() {
  local try
  for try in 1 2 3; do
    pacman --noconfirm --needed --disable-download-timeout "$@" >/dev/null && return 0
    echo "pacman başarısız (deneme $try)" >&2
    sleep 5
  done
  return 1
}

step "temiz sisteme derleme araçları"
get -Syu base-devel
useradd -m builder
install -d -o builder /build
cp /pkg/* /build/
chown -R builder /build
# Bağımlılık listesi PKGBUILD'den gelir; elle yinelenmez.
mapfile -t deps < <(cd /build && runuser -u builder -- makepkg --printsrcinfo |
  awk -F' = ' '$1 ~ /^\t(make)?depends$/ && $2 != "vulkan-driver" && $2 != "ttf-font" { print $2 }')
get -S --asdeps "${deps[@]}" vulkan-swrast ttf-dejavu

step "makepkg"
(cd /build && runuser -u builder -- env CARGO_BUILD_JOBS="$JOBS" makepkg --noconfirm)
pkg=$(echo /build/nvgui-*.pkg.tar.zst)
cp "$pkg" /out/

step "kurulum"
pacman -Qlq >/tmp/once.txt
pacman -U --noconfirm "$pkg"
pacman -Qlq nvgui >/tmp/dosyalar.txt
version=$(nvgui --version)
echo "$version"
[[ $version == "nvgui 0.1.0"* ]]
! ldd /usr/lib/nvgui/bin/* | grep "not found"

step "require(\"nvgui\")"
runuser -u builder -- nvim --clean --headless -u NONE \
  --cmd "set rtp+=/usr/lib/nvgui/share/nvgui" \
  -c 'lua assert(require("nvgui").protocol_version == 1) io.write("require ok\n")' -c 'qa!'

step "test araçları (vkbd, sway)"
get -S sway grim python-msgpack procps-ng
# sway paketi cap_sys_nice taşır; yetkisiz konteynerde exec engellenir.
setcap -r "$(readlink -f "$(command -v sway)")"
commit=$(sed -n 's/^_commit=//p' /build/PKGBUILD)
(cd "/build/src/nvgui-$commit" && runuser -u builder -- env CARGO_HOME=/build/src/cargo-home \
  CARGO_TARGET_DIR=/build/src/target cargo build --frozen --release -p vkbd)

step "sway içinde açılış, PDFium, Lua eklentileri"
install -d -o builder /tmp/smoke
runuser -u builder -- env B=/usr/lib/nvgui/bin VKBD_BIN=/build/src/target/release/vkbd \
  NVGUI_LUA_DIR=/usr/lib/nvgui/share/nvgui OUT=/tmp/smoke \
  timeout 90 /src/tests/e2e/run.sh /src/packaging/arch/smoke.sh ||
  { cp -r /tmp/smoke/. /out/; tail -40 /tmp/smoke/nvgui.log; exit 1; }
cp /tmp/smoke/*.ppm /tmp/smoke/*.log /out/

step "kaldırma"
pacman -Rns --noconfirm nvgui
left=0
while IFS= read -r path; do
  # Başka paketlerin de sahip olduğu dizinler kalır.
  if [ -e "$path" ] && ! { [ -d "$path" ] && pacman -Qoq "$path" >/dev/null 2>&1; }; then
    grep -qxF "$path" /tmp/once.txt || { echo "artık: $path"; left=1; }
  fi
done </tmp/dosyalar.txt
[ ! -e /usr/lib/nvgui ] && [ ! -e /usr/bin/nvgui ] || left=1
[ "$left" = 0 ]
echo "kaldırma sonrası dosya kalmadı"
echo "=== ARCH PAKET SINAMASI GEÇTİ ==="
