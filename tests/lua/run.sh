#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

echo "==> plugin/nvgui.lua yükleme kontrolü"
timeout 15 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l /dev/stdin <<'EOF'
assert(vim.g.loaded_nvgui == true, "plugin/nvgui.lua yüklenmedi")
assert(vim.fn.exists(":Nvgui") == 2, ":Nvgui komutu tanımlanmadı")
local nvgui = require("nvgui")
assert(nvgui.protocol_version == 1, "protocol_version 1 olmalı")
print("OK: plugin yüklendi (setup() olmadan)")
EOF

echo "==> tests/lua/test_nvgui.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_nvgui.lua"

echo "==> tests/lua/test_window.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_window.lua"

echo "==> tests/lua/test_media.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_media.lua"

echo "==> tests/lua/test_rpc.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_rpc.lua"

echo "==> tests/lua/test_typst.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_typst.lua"

echo "==> tests/lua/test_html.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_html.lua"

echo "==> tests/lua/test_image.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_image.lua"

echo "==> tests/lua/test_pdf.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_pdf.lua"

echo "==> tests/lua/test_pdf_notes.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_pdf_notes.lua"

echo "==> tests/lua/test_citations.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_citations.lua"

echo "==> tests/lua/test_ffvideo.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_ffvideo.lua"

echo "==> tests/lua/test_mpv.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_mpv.lua"

echo "==> tests/lua/test_transfer.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_transfer.lua"

echo "==> tests/lua/test_canvas.lua"
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_canvas.lua"
echo "==> tests/lua/test_remote.lua"
timeout 60 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_remote.lua"
for t in apps workspace health; do
  echo "==> tests/lua/test_$t.lua"
  timeout 45 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_$t.lua"
done
echo "==> tests/lua/test_color.lua"
timeout 60 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_color.lua"

echo "==> tests/lua/test_diff.lua"
timeout 60 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_diff.lua"

echo "==> tests/lua/test_integrations.lua"
timeout 60 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_integrations.lua"

echo "==> tests/lua/test_mpris.lua"
# Gerçek D-Bus ve derlenmiş nvgui-mpris ister; biri yoksa nedeni yazılır.
MPRIS_BIN="${NVGUI_BIN_DIR:-${CARGO_TARGET_DIR:-$ROOT/target}/debug}"
if command -v dbus-run-session >/dev/null && [ -x "$MPRIS_BIN/nvgui-mpris" ]; then
  PATH="$MPRIS_BIN:$PATH" timeout 60 dbus-run-session -- \
    nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_mpris.lua"
else
  echo "ATLANDI: dbus-run-session ya da $MPRIS_BIN/nvgui-mpris yok (scripts/host cargo build -p nvgui-mpris)"
fi
echo "==> tests/lua/test_markdown.lua"
timeout 60 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -l "$ROOT/tests/lua/test_markdown.lua"

echo "==> tests/lua/test_jupyter.lua"
timeout 60 nvim --clean -n --headless -u NONE --cmd "set rtp+=$ROOT" -c "runtime plugin/nvgui.lua" -l "$ROOT/tests/lua/test_jupyter.lua"
echo "==> tests/python/test_jupyter.py"
timeout 60 python3 -m unittest "$ROOT/tests/python/test_jupyter.py"

echo "==> Tüm Lua testleri geçti"
