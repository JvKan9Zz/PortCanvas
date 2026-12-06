#!/usr/bin/env bash
set -euo pipefail

pkg="${1:?package dir required}"
out="$RUNNER_TEMP/portcanvas-v086-diag"
mkdir -p "$out"
exec > >(tee "$out/diag.log") 2>&1

run_case() {
  local label="$1"
  local dmg="$2"
  local mnt="$RUNNER_TEMP/mnt-$label"
  local appdir="$RUNNER_TEMP/app-$label"
  local data="$RUNNER_TEMP/data-$label"
  mkdir -p "$mnt" "$appdir" "$data"

  echo "================ CASE: $label ================"
  hdiutil attach -nobrowse -readonly -mountpoint "$mnt" "$dmg"
  ditto "$mnt/PortCanvas.app" "$appdir/PortCanvas.app"
  hdiutil detach "$mnt"

  local bin="$appdir/PortCanvas.app/Contents/MacOS/PortCanvasNative"
  WCS_DATA_DIR="$data" PORTCANVAS_WORKBENCH_REPORT="$out/shutdown-$label.json" \
    "$bin" > "$out/app-$label.log" 2>&1 &
  local pid=$!

  sleep 5
  echo "[$label] ps after 5s idle:"
  ps -o pid,pcpu,time,rss -p "$pid" || true
  sleep 2
  echo "[$label] ps after 7s idle:"
  ps -o pid,pcpu,time,rss -p "$pid" || true

  echo "[$label] sampling 2s stack trace..."
  /usr/bin/sample "$pid" 2 1 -f "$out/sample-$label.txt" || true

  echo "[$label] ps after sample:"
  ps -o pid,pcpu,time,rss -p "$pid" || true

  kill -TERM "$pid" || true
  for i in {1..15}; do
    if ! kill -0 "$pid" 2>/dev/null; then break; fi
    sleep 1
  done
  kill -9 "$pid" 2>/dev/null || true
  wait "$pid" || true
  echo "[$label] top 45 lines of sample:"
  head -n 65 "$out/sample-$label.txt" || true
}

# 1. Published v0.8.5 baseline (NO pc_window_commit)
v085_dmg="$RUNNER_TEMP/PortCanvas_0.8.5_universal.dmg"
curl -fsSL --retry 3 -o "$v085_dmg" "https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.8.5/PortCanvas_0.8.5_universal.dmg"
run_case "v085" "$v085_dmg"

# 2. Candidate v0.8.6 (WITH pc_window_commit)
run_case "v086" "$pkg/PortCanvas_0.8.6_universal.dmg"

echo "================ DONE ================"
