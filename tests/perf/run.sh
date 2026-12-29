#!/bin/sh
# Performans ölçümleri. Kullanım: tests/perf/run.sh [video remote startup scroll]
# Sonuçlar target/perf/<ad>/<ad>.json ve tests/perf/results/<ad>.json dosyalarına,
# tablo docs/PERFORMANCE.md dosyasına yazılır.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
[ "$#" -gt 0 ] || set -- video remote startup scroll
scripts/dev cargo build --release --workspace
mkdir -p target/perf tests/perf/results
for name in "$@"; do
  rm -rf "target/perf/$name"
  mkdir -p "target/perf/$name"
  E2E_OUT="$root/target/perf/$name" scripts/dev timeout 180 env B=/target/release PERF_DIR=/work/tests/perf \
    OUT=/tmp/e2e tests/e2e/run.sh "/work/tests/perf/$name.sh"
  cp "target/perf/$name/$name.json" "tests/perf/results/$name.json"
done
python3 tests/perf/report.py
