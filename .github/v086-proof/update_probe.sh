#!/usr/bin/env bash
set -euo pipefail

out="$RUNNER_TEMP/portcanvas-v086-update-probe"
mkdir -p "$out"
exec > >(tee "$out/probe.log") 2>&1

echo "=== Host Info ==="
sw_vers
uname -m
id
ls -ld /Applications

dl="$RUNNER_TEMP/probe-dl"
mkdir -p "$dl"
curl -fL --retry 3 -o "$dl/PortCanvas_0.8.4_universal.dmg" \
  "https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.8.4/PortCanvas_0.8.4_universal.dmg"

echo "=== TEST 1: Real v0.8.4 -> v0.8.5 via macOS LaunchServices (open -n -a /Applications/PortCanvas.app) ==="
rm -rf /Applications/PortCanvas.app /Applications/.PortCanvas-update-*
mnt="$RUNNER_TEMP/mnt-084"
mkdir -p "$mnt"
hdiutil attach "$dl/PortCanvas_0.8.4_universal.dmg" -nobrowse -readonly -mountpoint "$mnt"
cp -R "$mnt/PortCanvas.app" /Applications/PortCanvas.app
hdiutil detach "$mnt" -force || true

# Launch via macOS LaunchServices (`open`), exactly like double-clicking in Finder / Launchpad!
data_ls="$RUNNER_TEMP/probe-data-ls"
mkdir -p "$data_ls"
open -n -a /Applications/PortCanvas.app --env WCS_DATA_DIR="$data_ls"
sleep 3
pid="$(pgrep -n -f '/Applications/PortCanvas.app/Contents/MacOS/PortCanvasNative' || true)"
echo "LaunchServices PID=$pid"
ps -p "${pid:-0}" -o pid,ppid,user,args || true
xcrun swift .github/v086-proof/update_probe.swift update "$pid" "$out/ls-update-gui" || echo "LS_UPDATE_SWIFT_RC=$?"

for i in $(seq 1 25); do
  cur_ver="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' /Applications/PortCanvas.app/Contents/Info.plist 2>/dev/null || echo missing)"
  procs="$(pgrep -fl PortCanvasNative || true)"
  stages="$(ls -d /Applications/.PortCanvas-update-* 2>/dev/null || true)"
  echo "[LS t=${i}s] installed_ver=$cur_ver | procs=$(echo "$procs" | tr '\n' ';') | stages=$stages"
  if [[ "$cur_ver" == "0.8.5" ]] && echo "$procs" | grep -q "/Applications/PortCanvas.app/Contents/MacOS/PortCanvasNative" && [[ -z "$stages" ]]; then
    echo "LS_UPDATE_RESULT=SUCCESS"
    break
  fi
  sleep 1
done
for f in /Applications/.PortCanvas-update-*/helper.log; do
  if [[ -f "$f" ]]; then
    echo "=== LS HELPER LOG ($f) ==="
    cat "$f"
  fi
done
find "$data_ls" -name '*.log' -maxdepth 3 2>/dev/null | while read -r lf; do
  echo "--- $lf ---"
  cat "$lf"
done || true
pkill -9 -f PortCanvasNative || true

echo "=== TEST 2: Release v0.8.6 (cd08794 run 47641365120) single-click Terminal ZERO-hover ==="
rm -rf /Applications/PortCanvas.app /Applications/.PortCanvas-update-*
art="$RUNNER_TEMP/art-086"
mkdir -p "$art"
gh run download 47641365120 -n PortCanvas-macOS-universal-test -D "$art"
ls -la "$art"
mnt86="$RUNNER_TEMP/mnt-086"
mkdir -p "$mnt86"
hdiutil attach "$art"/PortCanvas_0.8.6_universal.dmg -nobrowse -readonly -mountpoint "$mnt86"
ditto "$mnt86/PortCanvas.app" /Applications/PortCanvas.app
hdiutil detach "$mnt86" -force || true

echo "--- Case 2A: Reduce Motion ON (default on macos-26 VM) ---"
defaults write com.apple.universalaccess reduceMotion -bool true || true
data_rm_on="$RUNNER_TEMP/probe-data-086-rm-on"
mkdir -p "$data_rm_on"
WCS_DATA_DIR="$data_rm_on" /Applications/PortCanvas.app/Contents/MacOS/PortCanvasNative > "$out/v086-rm-on.log" 2>&1 &
pid_rm_on=$!
sleep 2
xcrun swift .github/v086-proof/update_probe.swift reduce-motion "$pid_rm_on" "$out/rm-on-gui" || echo "RM_ON_RC=$?"
pkill -9 -f PortCanvasNative || true

echo "--- Case 2B: Reduce Motion OFF ---"
defaults write com.apple.universalaccess reduceMotion -bool false || true
data_rm_off="$RUNNER_TEMP/probe-data-086-rm-off"
mkdir -p "$data_rm_off"
WCS_DATA_DIR="$data_rm_off" /Applications/PortCanvas.app/Contents/MacOS/PortCanvasNative > "$out/v086-rm-off.log" 2>&1 &
pid_rm_off=$!
sleep 2
xcrun swift .github/v086-proof/update_probe.swift reduce-motion "$pid_rm_off" "$out/rm-off-gui" || echo "RM_OFF_RC=$?"
pkill -9 -f PortCanvasNative || true

echo "=== v086-rm-on.log ==="
cat "$out/v086-rm-on.log" || true
echo "=== v086-rm-off.log ==="
cat "$out/v086-rm-off.log" || true
echo "=== ALL PROBES FINISHED ==="
