#!/bin/sh
# Tüm E2E kabul senaryolarını bağımsız olarak koşar, özet ve çıkış kodu üretir.
set -u

E2E_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_OUT="${OUT:-/tmp/e2e}"
mkdir -p "$ROOT_OUT"

SCENARIOS="
foot.sh
escape.sh
ime.sh
apps.sh
idle_cpu.sh
modes.sh
unicode.sh
triangle.sh
typst.sh
markdown.sh
jupyter.sh
pan.sh
keymap.sh
popup.sh
workspace.sh
session.sh
tty.sh
remote.sh
remote_app.sh
connect.sh
connect_time.sh
audio.sh
dmabuf.sh
clipboard.sh
dnd.sh
float.sh
clipboard_remote.sh
image.sh
media.sh
ffvideo.sh
app.sh
app_term.sh
window.sh
preview.sh
telescope.sh
pdf.sh
pycanvas.sh
gallery.sh
pdf_notes.sh
synctex.sh
manage.sh
color.sh
gitdiff.sh
mpris.sh
pickers.sh
"

# Argüman verilirse yalnızca o senaryolar: all.sh popup workspace
if [ "$#" -gt 0 ]; then
  SCENARIOS="$(printf '%s.sh\n' "$@")"
fi

PASS=0
FAIL=0
SKIP=0
SUMMARY=""

for s in $SCENARIOS; do
  name="$(basename "$s" .sh)"
  scen_out="$ROOT_OUT/$name"
  mkdir -p "$scen_out"
  start_ts="$(date +%s)"
  if [ "$name" = "keymap" ]; then
    extra_env="E2E_LAYOUT=tr,us E2E_VKBD_LAYOUT=tr,us"
  else
    extra_env=""
  fi
  limit=90
  if [ "$name" = "ffvideo" ]; then limit=60; fi
  if [ "$name" = "preview" ] || [ "$name" = "ime" ]; then limit=60; fi
  # ControlPersist=60 temizliği beklenir.
  if [ "$name" = "remote_app" ]; then limit=180; fi
  # Üç eklenti, her biri dört tür ve üç kapatma yolu.
  if [ "$name" = "pickers" ]; then limit=180; fi
  if timeout "$limit" env $extra_env OUT="$scen_out" "$E2E_DIR/run.sh" "$E2E_DIR/$s"; then
    dur="$(($(date +%s) - start_ts))"
    PASS=$((PASS + 1))
    SUMMARY="${SUMMARY}GEÇTİ  ${name} (${dur}s)\n"
  else
    rc=$?
    # 77: gerekli program yok, senaryo koşmadı.
    if [ "$rc" -eq 77 ] && [ -z "${E2E_STRICT:-}" ]; then
      SKIP=$((SKIP + 1))
      SUMMARY="${SUMMARY}ATLANDI ${name}\n"
      continue
    fi
    dur="$(($(date +%s) - start_ts))"
    FAIL=$((FAIL + 1))
    SUMMARY="${SUMMARY}KALDI  ${name} (rc=${rc}, ${dur}s)\n"
    if [ -f "$scen_out/nvgui.log" ]; then
      echo "--- $name nvgui.log (son 20 satır) ---"
      tail -n 20 "$scen_out/nvgui.log"
    fi
  fi
done

echo ""
echo "================ E2E ÖZET ================"
printf "%b" "$SUMMARY"
echo "Toplam: $PASS geçti, $FAIL kaldı, $SKIP atlandı"
[ "$FAIL" -eq 0 ]
