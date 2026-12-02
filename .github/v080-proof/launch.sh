#!/usr/bin/env bash
set -euo pipefail

package="$RUNNER_TEMP/portcanvas-package"
evidence="$RUNNER_TEMP/portcanvas-v080-proof"
application="$RUNNER_TEMP/portcanvas-v080-app"
data="$RUNNER_TEMP/portcanvas-v080-data"
mkdir -p "$evidence" "$application" "$data/ai/sessions"
exec > >(tee "$evidence/launch.log") 2>&1

sw_vers
uname -m
source_revision=46f3c56cec45ec1adc458ccacb10df8775dd24fd
git merge-base --is-ancestor "$source_revision" HEAD
printf 'Packaging source: %s
' "$source_revision"
(cd "$package" && shasum -a 256 --check SHA256SUMS)
tar -xzf "$package/PortCanvas_0.8.0_universal.app.tar.gz" -C "$application"
app="$application/PortCanvas.app"
binary="$app/Contents/MacOS/PortCanvasNative"
test "$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$app/Contents/Info.plist")" = 0.8.0
lipo -verify_arch arm64 x86_64 "$binary"
codesign --verify --deep --strict --verbose=2 "$app"

python3 - "$data" <<'PY'
from pathlib import Path
import datetime
import json
import sys

data = Path(sys.argv[1])
channel = "147c15bd-ee35-4eb5-b397-b501310829fb"
session = "ebd64366-3395-43e9-85ab-e46ba44aa439"
settings = {
    "channels": [{
        "id": channel, "preset": 8, "protocol": "open_ai", "name": "Ollama",
        "baseUrl": "http://127.0.0.1:11434/v1", "model": "fixture",
        "models": ["fixture"], "enabledModels": ["fixture"],
    }],
    "defaultChannel": channel,
    "webSearchEnabled": False,
}
transcript = {
    "id": session, "title": "中文渲染验证",
    "channelId": channel, "model": "fixture", "workspace": None,
    "updatedAt": datetime.datetime.now(datetime.timezone.utc).isoformat(),
    "messages": [
        {"role": "user", "text": "检查苹果电脑的中文渲染"},
        {"role": "assistant", "text": "## 中文渲染验证\n\n原生助手页面显示正常。\n\n| 平台 | 状态 |\n| --- | --- |\n| macOS | 正常 |", "duration_ms": 2400},
    ],
}
for path, value in [(data / "ai/channels.json", settings), (data / f"ai/sessions/{session}.json", transcript)]:
    path.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")
PY

WCS_DATA_DIR="$data" PORTCANVAS_WORKBENCH_REPORT="$evidence/shutdown.json" \
  "$binary" > "$evidence/application.log" 2>&1 &
app_pid=$!
trap 'if kill -0 "$app_pid" 2>/dev/null; then kill "$app_pid"; fi' EXIT

xcrun swift .github/v080-proof/visual.swift "$app_pid" "$evidence" | tee "$evidence/visual.log"
for i in {1..25}; do
  if ! kill -0 "$app_pid" 2>/dev/null; then break; fi
  sleep 1
done
if kill -0 "$app_pid" 2>/dev/null; then
  echo "Packaged app did not quit"
  exit 1
fi
wait "$app_pid"
test -s "$evidence/shutdown.json"
python3 - "$evidence/shutdown.json" <<'CHECK'
import json
import sys
with open(sys.argv[1], encoding="utf-8") as report:
    state = json.load(report)
assert state["language"] is False
material = state["material"]["nativeMaterial"]
assert material["nativeSystemMaterial"] is True
print(f"AppKit material: {material['style']}, normal shutdown verified")
CHECK
cat "$evidence/application.log"
