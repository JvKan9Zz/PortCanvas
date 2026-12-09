#!/usr/bin/env python3
"""Cloud live-window smoke verification for the built macOS ARM64 PortCanvas.app."""
import argparse
import json
import os
import platform
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path


def write_test_wallpaper(path: Path, w: int = 1280, h: int = 720) -> None:
    """Create a 16:9 gradient + circle-grid PNG to verify native glass and adaptive crop."""
    raw = bytearray()
    step = 160
    rad = 42
    for y in range(h):
        raw.append(0)
        dy_c = (y % step) - step // 2
        fy = y / max(1, h - 1)
        for x in range(w):
            dx_c = (x % step) - step // 2
            fx = x / max(1, w - 1)
            d2 = dx_c * dx_c + dy_c * dy_c
            if (rad - 4) ** 2 <= d2 <= rad * rad:
                r, g, b = 250, 236, 130
            elif d2 < (rad - 4) ** 2:
                r, g, b = 52, 136, 224
            else:
                r = int(28 + 90 * fx + 45 * fy)
                g = int(54 + 110 * (1.0 - fy) + 40 * fx)
                b = int(112 + 100 * (1.0 - fx) + 30 * fy)
            raw.extend((r, g, b))

    def chunk(tag: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + tag
            + data
            + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        )

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 6))
        + chunk(b"IEND", b"")
    )
    path.write_bytes(png)


HELPER_OBJC = r"""
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc < 3) {
            return 2;
        }
        pid_t target = (pid_t)atoi(argv[2]);
        if (strcmp(argv[1], "find") == 0) {
            CFArrayRef list = CGWindowListCopyWindowInfo(kCGWindowListOptionAll, kCGNullWindowID);
            if (!list) return 1;
            NSArray *windows = (__bridge_transfer NSArray *)list;
            for (NSDictionary *info in windows) {
                NSNumber *owner = info[(__bridge NSString *)kCGWindowOwnerPID];
                if (!owner || owner.intValue != (int)target) continue;
                NSNumber *layer = info[(__bridge NSString *)kCGWindowLayer];
                if (layer && layer.intValue != 0) continue;
                NSDictionary *bounds = info[(__bridge NSString *)kCGWindowBounds];
                double w = [bounds[@"Width"] doubleValue];
                double h = [bounds[@"Height"] doubleValue];
                if (w >= 400.0 && h >= 300.0) {
                    NSNumber *wid = info[(__bridge NSString *)kCGWindowNumber] ?: @0;
                    NSString *name = info[(__bridge NSString *)kCGWindowName] ?: @"";
                    NSDictionary *out = @{@"id": wid, @"width": @(w), @"height": @(h), @"name": name};
                    NSData *data = [NSJSONSerialization dataWithJSONObject:out options:0 error:nil];
                    if (data) {
                        fwrite(data.bytes, 1, data.length, stdout);
                        fputc('\n', stdout);
                    }
                    return 0;
                }
            }
            return 1;
        }
        if (strcmp(argv[1], "quit") == 0) {
            NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:target];
            if (!app) {
                puts("missing");
                return 0;
            }
            puts([app terminate] ? "sent" : "failed");
            return 0;
        }
        return 2;
    }
}
"""


def build_helper(work_dir: Path) -> Path:
    src = work_dir / "smoke_helper.m"
    exe = work_dir / "smoke_helper"
    src.write_text(HELPER_OBJC, encoding="utf-8")
    res = subprocess.run(
        [
            "/usr/bin/clang",
            "-fobjc-arc",
            "-O2",
            "-framework",
            "AppKit",
            "-framework",
            "CoreGraphics",
            "-framework",
            "Foundation",
            str(src),
            "-o",
            str(exe),
        ],
        text=True,
        capture_output=True,
        timeout=60,
    )
    if res.returncode != 0:
        raise SystemExit(
            f"Failed to compile macOS smoke helper (exit {res.returncode})\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}"
        )
    return exe


def find_window(helper: Path, pid: int) -> dict | None:
    res = subprocess.run(
        [str(helper), "find", str(pid)],
        text=True,
        capture_output=True,
        timeout=10,
    )
    if res.returncode == 0 and res.stdout.strip():
        return json.loads(res.stdout.strip().splitlines()[-1])
    return None


def terminate_app(helper: Path, pid: int) -> bool:
    res = subprocess.run(
        [str(helper), "quit", str(pid)],
        text=True,
        capture_output=True,
        timeout=10,
    )
    return "sent" in res.stdout


def capture_screen(out_png: Path, wid: int | None) -> str:
    if wid:
        r = subprocess.run(
            ["/usr/sbin/screencapture", "-x", "-l", str(wid), str(out_png)],
            capture_output=True,
            text=True,
            timeout=15,
        )
        if r.returncode == 0 and out_png.is_file() and out_png.stat().st_size > 0:
            return f"window:{wid}"
    r = subprocess.run(
        ["/usr/sbin/screencapture", "-x", str(out_png)],
        capture_output=True,
        text=True,
        timeout=15,
    )
    if r.returncode == 0 and out_png.is_file() and out_png.stat().st_size > 0:
        return "fullscreen"
    return f"unavailable:{(r.stderr or r.stdout).strip()[:160]}"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()

    binary = args.app / "Contents" / "MacOS" / "PortCanvasNative"
    if not binary.is_file():
        raise SystemExit(f"Missing macOS binary: {binary}")
    args.out.mkdir(parents=True, exist_ok=True)
    report_path = args.out / "workbench-report.json"

    with tempfile.TemporaryDirectory(prefix="portcanvas-macos-smoke-") as tmp:
        helper = build_helper(Path(tmp))
        data_dir = Path(tmp) / "data"
        bg_dir = data_dir / "backgrounds"
        bg_dir.mkdir(parents=True)
        wp_name = "0123456789abcdef0123456789abcdef.png"
        write_test_wallpaper(bg_dir / wp_name)
        settings = {
            "language": "zh-CN",
            "theme": "blue",
            "appearance": "light",
            "glassOpacity": 35,
            "glassQuality": "full",
            "backgroundImage": wp_name,
            "backgroundCrop": {"x": 0.125, "y": 0.0, "width": 0.75, "height": 1.0},
        }
        (data_dir / "settings.json").write_text(
            json.dumps(settings, ensure_ascii=False, indent=2), encoding="utf-8"
        )

        env = os.environ.copy()
        env["WCS_DATA_DIR"] = str(data_dir)
        env["PORTCANVAS_WORKBENCH_REPORT"] = str(report_path)

        proc = subprocess.Popen(
            [str(binary)],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        win = None
        deadline = time.monotonic() + 30.0
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                out, err = proc.communicate(timeout=5)
                raise SystemExit(
                    f"PortCanvasNative exited early with code {proc.returncode}\nSTDOUT:\n{out}\nSTDERR:\n{err}"
                )
            win = find_window(helper, proc.pid)
            if win:
                break
            time.sleep(0.5)

        if not win:
            proc.terminate()
            out, err = proc.communicate(timeout=10)
            raise SystemExit(
                f"Timed out waiting for PortCanvas window\nSTDOUT:\n{out}\nSTDERR:\n{err}"
            )

        # Allow initial wallpaper load, adaptive crop, and native NSGlassEffectView draw to settle.
        time.sleep(4.0)
        shot_path = args.out / "macos26_live_devices.png"
        shot_mode = capture_screen(shot_path, win.get("id"))

        # Request clean AppKit quit (exercises pc_should_terminate -> Rust shutdown -> report write).
        terminate_app(helper, proc.pid)
        try:
            out, err = proc.communicate(timeout=12)
        except subprocess.TimeoutExpired:
            terminate_app(helper, proc.pid)
            try:
                out, err = proc.communicate(timeout=8)
            except subprocess.TimeoutExpired:
                subprocess.run(
                    ["/usr/bin/osascript", "-e", 'tell application "PortCanvas" to quit'],
                    capture_output=True,
                    timeout=5,
                )
                try:
                    out, err = proc.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.terminate()
                    out, err = proc.communicate(timeout=5)
                    raise SystemExit(
                        f"PortCanvasNative did not exit cleanly after quit request\nSTDOUT:\n{out}\nSTDERR:\n{err}"
                    )

        if proc.returncode != 0:
            raise SystemExit(
                f"PortCanvasNative exited with non-zero code {proc.returncode}\nSTDOUT:\n{out}\nSTDERR:\n{err}"
            )

        if not report_path.is_file():
            raise SystemExit(
                f"Missing workbench report after clean exit: {report_path}\nSTDOUT:\n{out}\nSTDERR:\n{err}"
            )

        report = json.loads(report_path.read_text(encoding="utf-8"))
        mat = report.get("material", {})
        native_mat = mat.get("nativeMaterial") or {}
        policy = mat.get("policy") or {}
        os_info = mat.get("os") or {}
        bg = report.get("background", {})

        mac_ver = platform.mac_ver()[0]
        major = int(mac_ver.split(".")[0]) if mac_ver and mac_ver[0].isdigit() else 0
        policy_forces_solid = bool(
            policy.get("highContrast")
            or policy.get("transparencyOff")
            or policy.get("animationsOff")
            or policy.get("unavailable")
            or policy.get("energySaver")
            or policy.get("lowBattery")
        )
        if policy_forces_solid:
            expected_style = "solid"
        elif major >= 26:
            expected_style = "NSGlassEffectView"
        else:
            expected_style = "NSVisualEffectView"

        errors = []
        if not native_mat.get("nativeSystemMaterial"):
            errors.append(f"nativeSystemMaterial not active: {native_mat}")
        if native_mat.get("style") != expected_style:
            errors.append(
                f"expected native glass style {expected_style} (policy={policy}), got {native_mat.get('style')}"
            )
        if (mat.get("renderCount") or 0) <= 0:
            errors.append(f"renderCount must be > 0, got {mat.get('renderCount')}")
        if mat.get("error"):
            errors.append(f"material error: {mat.get('error')}")
        if not mat.get("subscriptionsReleased"):
            errors.append("material OS subscriptions were not cleanly released")
        if bg.get("saveError"):
            errors.append(f"background saveError: {bg.get('saveError')}")
        if (bg.get("textureUploads") or 0) <= 0:
            errors.append(f"background wallpaper did not upload: {bg}")

        summary = {
            "macOS": mac_ver,
            "arch": platform.machine(),
            "window": win,
            "screenshotMode": shot_mode,
            "screenshotBytes": shot_path.stat().st_size if shot_path.is_file() else 0,
            "nativeMaterial": native_mat,
            "policy": policy,
            "os": os_info,
            "expectedStyle": expected_style,
            "renderCount": mat.get("renderCount"),
            "backgroundUploads": bg.get("textureUploads"),
            "subscriptionsReleased": mat.get("subscriptionsReleased"),
            "errors": errors,
        }
        (args.out / "macos26_smoke_summary.json").write_text(
            json.dumps(summary, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        print(json.dumps(summary, ensure_ascii=False, indent=2))
        if errors:
            raise SystemExit("macOS cloud live-window smoke failed: " + "; ".join(errors))
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
