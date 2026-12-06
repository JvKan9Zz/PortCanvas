#!/usr/bin/env bash
set -euo pipefail

ARCH_LABEL="$1"
ARTIFACT_RUN_ID="$2"
RUN_TMUX="${3:-0}"

out="$RUNNER_TEMP/portcanvas-v086-final-${ARCH_LABEL}"
mkdir -p "$out"
exec > >(tee "$out/proof.log") 2>&1

echo "=== Host Info ($ARCH_LABEL) ==="
sw_vers
uname -m

art="$RUNNER_TEMP/art-final-${ARCH_LABEL}"
rm -rf "$art"
mkdir -p "$art"
gh run download "$ARTIFACT_RUN_ID" -n PortCanvas-macOS-universal-test -D "$art"
ls -la "$art"

echo "=== Install Release Candidate PortCanvas_0.8.6_universal.dmg ==="
rm -rf /Applications/PortCanvas.app /Applications/.PortCanvas-update-*
mnt="$RUNNER_TEMP/mnt-final-${ARCH_LABEL}"
mkdir -p "$mnt"
hdiutil attach "$art"/PortCanvas_0.8.6_universal.dmg -nobrowse -readonly -mountpoint "$mnt"
ditto "$mnt/PortCanvas.app" /Applications/PortCanvas.app
hdiutil detach "$mnt" -force || true

/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' /Applications/PortCanvas.app/Contents/Info.plist
/usr/bin/codesign --verify --deep --strict --all-architectures /Applications/PortCanvas.app

# Seed realistic v0.8.6 data (user log + hidden AI log + AI transcript)
data="$RUNNER_TEMP/final-data-${ARCH_LABEL}"
rm -rf "$data"
mkdir -p "$data/ai/sessions" "$data/logs"
python3 - "$data" <<'PY'
from pathlib import Path
import datetime, json, sys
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
        {"role": "user", "text": "检查苹果电脑的 v0.8.6 方案 C 通顶侧栏、单帧呈现与多机运行互斥"},
        {"role": "assistant", "text": "## v0.8.6 macOS 终验\n\n方案 C 通顶侧栏、减少动态效果单点终端硬门禁、多机隔离与运行互斥均已就绪。\n\n| 平台 | 状态 |\n| --- | --- |\n| macOS Universal | v0.8.6 通过 |", "duration_ms": 1400},
    ],
}
(data / "ai/channels.json").write_text(json.dumps(settings, ensure_ascii=False), encoding="utf-8")
(data / f"ai/sessions/{session}.json").write_text(json.dumps(transcript, ensure_ascii=False), encoding="utf-8")
project = {"name": "demo", "source": "manual:demo", "key": "001122", "folder": "project-demo-001122"}
day = "2026-12-06"
for rid, origin, tkey, cmd, started in [
    ("11111111-2222-4333-8444-555555555551", "user", "terminal-1", "python3 demo_user_v086.py", "2026-12-06T03:00:00.000Z"),
    ("11111111-2222-4333-8444-555555555552", "ai", "ai", "echo ai_internal_probe_v086", "2026-12-06T03:01:00.000Z"),
]:
    run_dir = data / "logs" / project["folder"] / day / rid
    run_dir.mkdir(parents=True, exist_ok=True)
    meta = {
        "schema": "wcs.run/1", "id": rid, "sourceKey": tkey, "kind": "command",
        "origin": origin, "terminalKey": tkey, "project": project, "day": day,
        "command": cmd, "cwd": "/home/bcsh/demo", "device": "macOS-VM",
        "startedAt": started, "endedAt": started, "status": "succeeded",
        "exitCode": 0, "gaps": [], "complete": True,
    }
    (run_dir / "run.json").write_text(json.dumps(meta, ensure_ascii=False, indent=2), encoding="utf-8")
    (run_dir / "output.log").write_text(f"$ {cmd}\nok\n", encoding="utf-8")
PY

echo "=== Enable Reduce Motion ON for Hard-Fail Single-Click Terminal Gate ==="
defaults write com.apple.universalaccess reduceMotion -bool true || true

WCS_DATA_DIR="$data" PORTCANVAS_WORKBENCH_REPORT="$out/shutdown.json" \
  /Applications/PortCanvas.app/Contents/MacOS/PortCanvasNative > "$out/application.log" 2>&1 &
pid=$!
sleep 2
xcrun swift .github/v086-proof/final_vm_proof.swift "$pid" "$out/shots" "$ARCH_LABEL"
for i in $(seq 1 15); do
  if ! kill -0 "$pid" 2>/dev/null; then break; fi
  sleep 1
done
pkill -9 -f PortCanvasNative || true

if [[ "$RUN_TMUX" == "1" ]]; then
  echo "=== Install & Run Real tmux 3-Computer Isolation + Zombie 32x15 + Run-Guard Proof ==="
  if ! command -v tmux >/dev/null 2>&1; then
    brew install tmux
  fi
  tmux -V
  # Pull latest feat/v0.8.6 resources so we test the exact committed log-bootstrap.py, log-shell.bash, run-guard.py
  git fetch origin feat/v0.8.6 --depth=1
  src_dir="$RUNNER_TEMP/feat-v086-src"
  rm -rf "$src_dir"
  mkdir -p "$src_dir"
  git archive origin/feat/v0.8.6 -- app/core/resources/ | tar -x -C "$src_dir"
  python3 .github/v086-proof/tmux_multidevice_proof.py "$src_dir"
fi

echo "=== FINAL PROOF ($ARCH_LABEL) SUCCEEDED ==="
