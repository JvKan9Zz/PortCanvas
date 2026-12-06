#!/usr/bin/env bash
set -euo pipefail

out="$RUNNER_TEMP/portcanvas-v086-ab"
mkdir -p "$out"
exec > >(tee "$out/ab.log") 2>&1

echo "=== Build arm64 PortCanvasNative (fast opt-level=2, no LTO, 8 codegen units) ==="
cargo --config 'profile.release.build-override.strip="none"' \
  --config 'profile.release.lto=false' \
  --config 'profile.release.codegen-units=8' \
  --config 'profile.release.opt-level=2' \
  build --manifest-path app/native-probe/Cargo.toml --locked --features gui --release \
  --bin PortCanvasNative --target aarch64-apple-darwin
bin="$CARGO_TARGET_DIR/aarch64-apple-darwin/release/PortCanvasNative"
ls -lh "$bin"

seed_data() {
  local data="$1"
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
        {"role": "user", "text": "检查苹果电脑的 v0.8.6 方案 C 通顶侧栏与单帧呈现修复（含全角括号）"},
        {"role": "assistant", "text": "## v0.8.6 macOS 实窗验证\n\n方案 C 侧边栏、单帧立即提交与日志窄窗按钮均已生效。\n\n| 平台 | 状态 |\n| --- | --- |\n| macOS Universal | v0.8.6 正常 |", "duration_ms": 1800},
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
}

run_case() {
  local label="$1"
  local extra_env="$2"
  local ev="$out/$label"
  local data="$RUNNER_TEMP/ab-data-$label"
  mkdir -p "$ev"
  seed_data "$data"
  echo "================ CASE: $label ($extra_env) ================"
  env WCS_DATA_DIR="$data" PORTCANVAS_WORKBENCH_REPORT="$ev/shutdown.json" ${extra_env:+$extra_env} \
    "$bin" > "$ev/application.log" 2>&1 &
  local pid=$!
  sleep 1
  xcrun swift .github/v086-proof/visual.swift "$pid" "$ev" "arm64-$label" | tee "$ev/visual.log" || true
  for i in {1..20}; do
    if ! kill -0 "$pid" 2>/dev/null; then break; fi
    sleep 1
  done
  if kill -0 "$pid" 2>/dev/null; then kill -9 "$pid" || true; fi
  wait "$pid" || true
  echo "[$label] application.log:"
  cat "$ev/application.log" || true
  python3 - "$ev/shutdown.json" "$ev/visual.json" <<'PY'
import json, sys
s = json.loads(open(sys.argv[1], encoding="utf-8").read())
v = json.loads(open(sys.argv[2], encoding="utf-8").read())
print("RESULT:", json.dumps({
    "arch": v.get("arch"),
    "renderCount": s["material"].get("renderCount"),
    "terminalVisible": s.get("terminalVisible"),
    "terminalDrawerBeforeHover": v.get("terminalDrawerBeforeHover"),
    "terminalDrawerAfterHover": v.get("terminalDrawerAfterHover"),
    "logsCleanSelectedFull": v.get("logsCleanSelectedFull"),
    "idleCpuSamples": v.get("idleCpuSamples"),
}, ensure_ascii=False, indent=2))
PY
}

run_case "none" "PORTCANVAS_TEST_COMMIT_MODE=none"
run_case "setneeds" "PORTCANVAS_TEST_COMMIT_MODE=setneeds"
run_case "redraw" "PORTCANVAS_TEST_COMMIT_MODE=redraw"
run_case "display" "PORTCANVAS_TEST_COMMIT_MODE=display"
echo "================ A/B DONE ================"
