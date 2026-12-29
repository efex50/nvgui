#!/bin/sh
# Temiz Arch konteynerinde derle, kur, sına, kaldır.
#   ./test.sh            çalışma ağacındaki kaynak (commit edilmemiş değişiklikler dahil)
#   ./test.sh --pinned   PKGBUILD'deki sabit commit ve sha256 ile, olduğu gibi
# NVGUI_ARCH_OUT: ekran görüntüleri, günlükler ve paket (varsayılan target/arch).
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
out=${NVGUI_ARCH_OUT:-$root/target/arch}
mode=${1:-tree}
name=nvgui-arch-test-$$
mkdir -p "$out"

# PDFium sabiti tek kaynaktan sapmasın.
for field in "_pdfium=$(sed -n 's/^ver=chromium\///p' "$root/scripts/fetch-pdfium")" \
  "$(sed -n 's/^sum=//p' "$root/scripts/fetch-pdfium")"; do
  grep -q "$field" "$root/packaging/arch/PKGBUILD" || {
    echo "PKGBUILD ile scripts/fetch-pdfium uyuşmuyor: $field" >&2; exit 1; }
done

work=$(mktemp -d "$out/work.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp "$root/packaging/arch/PKGBUILD" "$work/"
if [ "$mode" != "--pinned" ]; then
  commit=$(sed -n 's/^_commit=//p' "$work/PKGBUILD")
  (cd "$root" && git ls-files -co --exclude-standard -z |
    tar --null -T - --transform "s,^,nvgui-$commit/," -czf "$work/nvgui-$commit.tar.gz")
  sum=$(sha256sum "$work/nvgui-$commit.tar.gz" | cut -d' ' -f1)
  old=$(sed -n "s/^sha256sums=('\([0-9a-f]*\)'.*/\1/p" "$work/PKGBUILD")
  sed -i "s/$old/$sum/" "$work/PKGBUILD"
fi

podman run --rm --name "$name" --security-opt label=disable \
  -e JOBS="${CARGO_BUILD_JOBS:-4}" \
  -v "$root:/src:ro" -v "$work:/pkg" -v "$out:/out" \
  docker.io/library/archlinux:latest bash /src/packaging/arch/container.sh
