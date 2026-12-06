#!/usr/bin/env bash
set -euo pipefail

expected_arch="${1:-$(uname -m)}"
package="${2:?package dir required}"
evidence="$RUNNER_TEMP/portcanvas-v086-proof"
mount_dir="$RUNNER_TEMP/portcanvas-v086-mnt"
application="$RUNNER_TEMP/portcanvas-v086-app"
data="$RUNNER_TEMP/portcanvas-v086-data"
mkdir -p "$evidence" "$mount_dir" "$application" "$data/ai/sessions" "$data/logs"
exec > >(tee "$evidence/launch.log") 2>&1

echo "=== Host Info ==="
sw_vers
uname -m
test "$(uname -m)" = "$expected_arch"
xcode-select -p || true
xcrun swift --version || true

echo "=== Verify PR #84 v0.8.6 Universal Artifact ==="
ls -la "$package"
(cd "$package" && shasum -a 256 -c SHA256SUMS)
python3 - "$package/validation.json" <<'PY'
import json, sys
v = json.loads(open(sys.argv[1], encoding="utf-8").read())
print("validation.json:", json.dumps(v, ensure_ascii=False))
assert v.get("version") == "0.8.6", f"unexpected version: {v.get('version')}"
PY

dmg="$package/PortCanvas_0.8.6_universal.dmg"
echo "DMG SHA-256: $(shasum -a 256 "$dmg" | awk '{print $1}')"
hdiutil verify "$dmg"

echo "=== Mount DMG & Install PortCanvas.app ==="
hdiutil attach -nobrowse -readonly -mountpoint "$mount_dir" "$dmg"
cleanup_all() {
  if [[ -n "${app_pid:-}" ]] && kill -0 "$app_pid" 2>/dev/null; then
    kill "$app_pid" || true
  fi
  if mount | grep -Fq "$mount_dir"; then
    hdiutil detach "$mount_dir" -force || true
  fi
}
trap cleanup_all EXIT

ditto "$mount_dir/PortCanvas.app" "$application/PortCanvas.app"
hdiutil detach "$mount_dir"

app="$application/PortCanvas.app"
binary="$app/Contents/MacOS/PortCanvasNative"
version="$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$app/Contents/Info.plist")"
echo "Bundle version: $version"
test "$version" = "0.8.6"
lipo -info "$binary"
lipo "$binary" -verify_arch arm64 x86_64
codesign --verify --deep --strict --verbose=2 "$app"

echo "=== Seed Isolated Test Data (AI session + User/AI logs) ==="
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
    "id": session, "title": "v0.8.6 渲染验证",
    "channelId": channel, "model": "fixture", "workspace": None,
    "updatedAt": datetime.datetime.now(datetime.timezone.utc).isoformat(),
    "messages": [
        {"role": "user", "text": "检查苹果电脑的 v0.8.6 方案 C 通顶侧栏与单帧呈现修复（含全角括号）"},
        {"role": "assistant", "text": "## v0.8.6 macOS 实窗验证\n\n方案 C 侧边栏、单帧立即提交与日志窄窗按钮均已生效。\n\n| 平台 | 状态 |\n| --- | --- |\n| macOS Universal | v0.8.6 正常 |", "duration_ms": 1800},
    ],
}
(data / "ai/channels.json").write_text(json.dumps(settings, ensure_ascii=False), encoding="utf-8")
(data / f"ai/sessions/{session}.json").write_text(json.dumps(transcript, ensure_ascii=False), encoding="utf-8")

project = {"name": "demo", "source": "manual:demo", "key": "001122", "folder": "project-demo-001122"}
day = "2026-12-06"
user_id = "11111111-2222-4333-8444-555555555551"
ai_id = "11111111-2222-4333-8444-555555555552"
for rid, origin, tkey, cmd, started in [
    (user_id, "user", "terminal-1", "python3 demo_user_v086.py", "2026-12-06T03:00:00.000Z"),
    (ai_id, "ai", "ai", "echo ai_internal_probe_v086", "2026-12-06T03:01:00.000Z"),
]:
    run_dir = data / "logs" / project["folder"] / day / rid
    run_dir.mkdir(parents=True, exist_ok=True)
    meta = {
        "schema": "wcs.run/1",
        "id": rid,
        "sourceKey": tkey,
        "kind": "command",
        "origin": origin,
        "terminalKey": tkey,
        "project": project,
        "day": day,
        "command": cmd,
        "cwd": "/home/bcsh/demo",
        "device": "macOS-VM",
        "startedAt": started,
        "endedAt": started,
        "status": "succeeded",
        "exitCode": 0,
        "gaps": [],
        "complete": True,
    }
    (run_dir / "run.json").write_text(json.dumps(meta, ensure_ascii=False, indent=2), encoding="utf-8")
    (run_dir / "output.log").write_text(f"$ {cmd}\nok\n", encoding="utf-8")
PY

echo "=== Launch Packaged PortCanvas.app ($expected_arch) ==="
WCS_DATA_DIR="$data" PORTCANVAS_WORKBENCH_REPORT="$evidence/shutdown.json" \
  "$binary" > "$evidence/application.log" 2>&1 &
app_pid=$!

sleep 1
ps -o pid,ppid,comm,args -p "$app_pid" || true

xcrun swift .github/v086-proof/visual.swift "$app_pid" "$evidence" "$expected_arch" | tee "$evidence/visual.log"

for i in {1..25}; do
  if ! kill -0 "$app_pid" 2>/dev/null; then break; fi
  sleep 1
done
if kill -0 "$app_pid" 2>/dev/null; then
  echo "Packaged app did not quit cleanly"
  exit 1
fi
wait "$app_pid"
unset app_pid

echo "=== Verify Disk, Idle Stability & Shutdown Report ==="
session_count="$(ls -1 "$data/ai/sessions"/*.json | wc -l | tr -d ' ')"
echo "Saved AI session count after lazy '+ 新建对话' click: $session_count"
test "$session_count" = "1"
test -s "$evidence/shutdown.json"
test -s "$evidence/visual.json"
python3 - "$evidence/shutdown.json" "$evidence/visual.json" <<'CHECK'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as report:
    state = json.load(report)
with open(sys.argv[2], encoding="utf-8") as vis:
    visual = json.load(vis)

print("visual.json:", json.dumps(visual, ensure_ascii=False, indent=2))
assert state["language"] is False, f"expected Chinese default, got {state['language']}"
material = state["material"]["nativeMaterial"]
assert material["nativeSystemMaterial"] is True
geom_len = len(state["material"].get("geometry", []))
hb_ticks = state["material"].get("heartbeatTicks", 0)
print(f"AppKit material: {material['style']}, terminalVisible={state.get('terminalVisible')}, geometrySamples={geom_len}, heartbeatTicks={hb_ticks}")

assert state.get("terminalVisible") is True, "terminalVisible should be True at shutdown"
assert visual["deviceChineseHeading"] is True, "deviceChineseHeading failed"
assert visual["logsUserFilter"] is True, "logsUserFilter failed"
assert visual["logsUserRunBeforeHover"] is True, "logsUserRunBeforeHover failed (single-frame lag on Logs!)"
assert visual["logsHidesAiRun"] is True, "logsHidesAiRun failed"
assert visual["assistantTranscript"] is True, "assistantTranscript failed"
assert visual["terminalDrawerBeforeHover"] is True, "terminalDrawerBeforeHover failed (single-frame lag on Terminal!)"
print("ALL v0.8.6 STRICT VISUAL & NO-HOVER ASSERTIONS PASSED!")
CHECK
echo "=== Application Log ==="
cat "$evidence/application.log"
