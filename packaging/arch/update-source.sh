#!/bin/sh
# PKGBUILD'i itilmiş bir commit'e sabitler: ./update-source.sh [commit]  (varsayılan origin/main)
set -eu
cd "$(dirname "$0")"
commit=$(git rev-parse "${1:-origin/main}^{commit}")
count=$(git rev-list --count "$commit")
version=$(git show "$commit:Cargo.toml" | sed -n 's/^version = "\(.*\)"/\1/p' | head -1)
tmp=$(mktemp); trap 'rm -f "$tmp"' EXIT
curl -fsSL -o "$tmp" "https://github.com/efex50/nvgui/archive/$commit.tar.gz"
sum=$(sha256sum "$tmp" | cut -d' ' -f1)
old=$(sed -n "s/^sha256sums=('\([0-9a-f]*\)'.*/\1/p" PKGBUILD)
sed -i -e "s/^_commit=.*/_commit=$commit/" -e "s/^_count=.*/_count=$count/" \
  -e "s/^pkgver=.*/pkgver=$version.r$count/" -e "s/^pkgrel=.*/pkgrel=1/" -e "s/$old/$sum/" PKGBUILD
echo "PKGBUILD: $version.r$count ($commit)"
