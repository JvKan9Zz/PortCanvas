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

echo "=== 1. Download live v0.8.4 DMG and v0.8.5 tar.gz from GitHub Releases ==="
dl="$RUNNER_TEMP/probe-dl"
mkdir -p "$dl"
curl -fL --retry 3 -o "$dl/PortCanvas_0.8.4_universal.dmg" \
  "https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.8.4/PortCanvas_0.8.4_universal.dmg"
curl -fL --retry 3 -o "$dl/PortCanvas_0.8.5_universal.app.tar.gz" \
  "https://github.com/JvKan9Zz/PortCanvas/releases/download/updater-assets/PortCanvas_0.8.5_universal.app.tar.gz"

echo "=== 2. Install v0.8.4 into /Applications/PortCanvas.app ==="
rm -rf /Applications/PortCanvas.app /Applications/.PortCanvas-update-*
mnt="$RUNNER_TEMP/mnt-084"
mkdir -p "$mnt"
hdiutil attach "$dl/PortCanvas_0.8.4_universal.dmg" -nobrowse -readonly -mountpoint "$mnt"
ditto "$mnt/PortCanvas.app" /Applications/PortCanvas.app
hdiutil detach "$mnt" -force || true

echo "--- Inspect /Applications/PortCanvas.app (v0.8.4) ---"
ls -ld /Applications/PortCanvas.app /Applications/PortCanvas.app/Contents
/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' /Applications/PortCanvas.app/Contents/Info.plist
/usr/bin/codesign --verify --deep --strict --all-architectures /Applications/PortCanvas.app 2>&1 || echo "CODESIGN_VERIFY_084_FAILED=$?"
/usr/bin/codesign --display --verbose=4 /Applications/PortCanvas.app 2>&1 || true

echo "--- Inspect extracted v0.8.5 tar.gz ---"
ext="$RUNNER_TEMP/ext-085"
mkdir -p "$ext"
tar -xzf "$dl/PortCanvas_0.8.5_universal.app.tar.gz" -C "$ext"
/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$ext/PortCanvas.app/Contents/Info.plist"
/usr/bin/codesign --verify --deep --strict --all-architectures "$ext/PortCanvas.app" 2>&1 || echo "CODESIGN_VERIFY_085_FAILED=$?"
/usr/bin/codesign --display --verbose=4 "$ext/PortCanvas.app" 2>&1 || true

echo "=== 3. Run REAL UNMODIFIED GUI v0.8.4 -> v0.8.5 In-App Update ==="
data="$RUNNER_TEMP/probe-data-084"
mkdir -p "$data"
WCS_DATA_DIR="$data" /Applications/PortCanvas.app/Contents/MacOS/PortCanvasNative > "$out/v084-app.log" 2>&1 &
pid=$!
sleep 2
xcrun swift .github/v086-proof/update_probe.swift update "$pid" "$out/update-gui" || echo "UPDATE_PROBE_SWIFT_RC=$?"

echo "=== 4. Wait 25s for helper + replacement launch ==="
for i in $(seq 1 25); do
  cur_ver="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' /Applications/PortCanvas.app/Contents/Info.plist 2>/dev/null || echo missing)"
  procs="$(pgrep -fl PortCanvasNative || true)"
  stages="$(ls -la /Applications/.PortCanvas-update-* 2>/dev/null || true)"
  echo "[t=${i}s] installed_ver=$cur_ver | procs=$(echo "$procs" | tr '\n' ';')"
  if [[ "$cur_ver" == "0.8.5" ]] && echo "$procs" | grep -q "/Applications/PortCanvas.app/Contents/MacOS/PortCanvasNative" && [[ -z "$stages" ]]; then
    echo "SUCCESS: Replacement v0.8.5 launched and stage cleaned!"
    break
  fi
  sleep 1
done

echo "--- Final installed version & stage/logs dump ---"
/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' /Applications/PortCanvas.app/Contents/Info.plist || true
ls -la /Applications/.PortCanvas-update-* 2>&1 || echo "No stage dirs left"
for f in /Applications/.PortCanvas-update-*/helper.log; do
  if [[ -f "$f" ]]; then
    echo "=== HELPER LOG ($f) ==="
    cat "$f"
  fi
done
echo "=== v084-app.log ==="
cat "$out/v084-app.log" || true
echo "=== debuglogs ==="
find "$data" "$HOME/Library/Application Support/PortCanvas" -name '*.log' -maxdepth 3 2>/dev/null | while read -r lf; do
  echo "--- $lf ---"
  cat "$lf"
done
pkill -9 -f PortCanvasNative || true

echo "=== 5. Check Release v0.8.6 (cd08794 run 47641365120) under Reduce Motion ON ==="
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

# Enable Reduce Motion via macOS Accessibility defaults
defaults write com.apple.universalaccess reduceMotion -bool true
killall cfprefsd || true
sleep 1

data86="$RUNNER_TEMP/probe-data-086-rm"
mkdir -p "$data86"
WCS_DATA_DIR="$data86" /Applications/PortCanvas.app/Contents/MacOS/PortCanvasNative > "$out/v086-rm-app.log" 2>&1 &
pid86=$!
sleep 2
xcrun swift .github/v086-proof/update_probe.swift reduce-motion "$pid86" "$out/rm-gui" || echo "RM_PROBE_SWIFT_RC=$?"
pkill -9 -f PortCanvasNative || true
defaults write com.apple.universalaccess reduceMotion -bool false || true
echo "=== v086-rm-app.log ==="
cat "$out/v086-rm-app.log" || true
echo "=== PROBE FINISHED ==="
