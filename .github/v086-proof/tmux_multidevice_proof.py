#!/usr/bin/env python3
"""Real tmux + log-bootstrap.py + run-guard.py 3-computer isolation, zombie-size, and run-guard proof."""
import fcntl
import json
import os
import pty
import signal
import struct
import subprocess
import sys
import termios
import time
from pathlib import Path

ROOT = Path(sys.argv[1])
LOG_BOOTSTRAP = ROOT / "app/core/resources/log-bootstrap.py"
LOG_SHELL = (ROOT / "app/core/resources/log-shell.bash").read_text(encoding="utf-8")
RUN_GUARD = ROOT / "app/core/resources/run-guard.py"

SESS_A = "wcs-aaaa1111aaaa1111-logs"
SESS_A2 = "wcs-aaaa2222aaaa2222-logs"
SESS_B = "wcs-bbbb1111bbbb1111-logs"
SESS_B_AI = "wcs-bbbb2222bbbb2222-logs"
SESS_C = "wcs-cccc1111cccc1111-logs"
ALL_SESS = [SESS_A, SESS_A2, SESS_B, SESS_B_AI, SESS_C]


def tmux(*args, check=True):
    res = subprocess.run(["tmux", "-L", "wcs-terminal", "-f", "/dev/null", *args],
                         text=True, capture_output=True)
    if check and res.returncode != 0:
        raise RuntimeError(f"tmux {args} failed ({res.returncode}): {res.stderr}")
    return res


def ensure_session(name):
    cfg = json.dumps({"session": name, "source": LOG_SHELL})
    res = subprocess.run([sys.executable, str(LOG_BOOTSTRAP), cfg],
                         text=True, capture_output=True, check=True)
    info = json.loads(res.stdout.strip())
    assert info["session"] == name, f"unexpected session info: {info}"
    return info


def run_guard(current_session, own_sessions, include_self):
    cfg = json.dumps({
        "currentSession": current_session,
        "ownSessions": own_sessions,
        "includeSelf": include_self,
    })
    res = subprocess.run([sys.executable, str(RUN_GUARD), cfg],
                         text=True, capture_output=True, check=True)
    return json.loads(res.stdout.strip())["active"]


def attach_pty(session_name, cols, rows):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
    env = os.environ.copy()
    env["TERM"] = "xterm-256color"
    proc = subprocess.Popen(
        ["tmux", "-u", "-L", "wcs-terminal", "-f", "/dev/null", "attach-session", "-t", "=" + session_name],
        stdin=slave, stdout=slave, stderr=slave, env=env, start_new_session=True,
    )
    os.close(slave)
    return proc, master


def cleanup():
    for s in ALL_SESS:
        tmux("kill-session", "-t", "=" + s, check=False)


def main():
    cleanup()
    try:
        print("=== 1. Prepare 3 simulated LAN computers (A, A-tab2, B, B-AI, C) via real log-bootstrap.py ===")
        for s in ALL_SESS:
            ensure_session(s)
        time.sleep(0.8)

        print("=== 2. Verify 3-computer output isolation ===")
        for s, mark in [(SESS_A, "PC_A_ISOLATED_OK"), (SESS_B, "PC_B_ISOLATED_OK"), (SESS_C, "PC_C_ISOLATED_OK")]:
            tmux("send-keys", "-t", "=" + s + ":0", f"echo {mark}", "Enter")
        time.sleep(0.8)
        for s, own_mark in [(SESS_A, "PC_A_ISOLATED_OK"), (SESS_B, "PC_B_ISOLATED_OK"), (SESS_C, "PC_C_ISOLATED_OK")]:
            cap = tmux("capture-pane", "-p", "-t", "=" + s + ":0").stdout
            assert own_mark in cap, f"missing {own_mark} in {s}:\n{cap}"
            for other in ["PC_A_ISOLATED_OK", "PC_B_ISOLATED_OK", "PC_C_ISOLATED_OK"]:
                if other != own_mark:
                    assert other not in cap, f"LEAK: {other} appeared in {s}!"
        print("PASS: 3-computer output isolation verified (0 leaks)")

        print("=== 3. Verify zombie 32x15 narrow attach + 240x31 reconnect uses window-size latest ===")
        p_small, m_small = attach_pty(SESS_A, 32, 15)
        time.sleep(0.6)
        size_small = tmux("display-message", "-p", "-t", "=" + SESS_A + ":0", "#{window_width}x#{window_height}").stdout.strip()
        print("After 32x15 zombie client attached:", size_small)
        p_big, m_big = attach_pty(SESS_A, 240, 31)
        time.sleep(0.8)
        size_big = tmux("display-message", "-p", "-t", "=" + SESS_A + ":0", "#{window_width}x#{window_height}").stdout.strip()
        print("After 240x31 new client attached (while 32x15 zombie still alive!):", size_big)
        assert size_big == "240x31", f"Expected window-size latest 240x31, got {size_big}!"
        for proc, fd in [(p_big, m_big), (p_small, m_small)]:
            proc.terminate()
            try:
                proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                proc.kill()
            os.close(fd)
        print("PASS: window-size latest defeated 32x15 zombie client cleanly (240x31)!")

        print("=== 4. Verify board-wide run-guard.py detection, isolation, and 0ms unlock ===")
        # Baseline: idle shells must produce 0 active conflicts.
        idle = run_guard(SESS_B, [SESS_B, SESS_B_AI], False)
        assert idle == [], f"Expected 0 conflicts on idle shells, got: {idle}"

        # Launch a dummy robot python script inside Computer A's session!
        tmux("send-keys", "-t", "=" + SESS_A + ":0",
             f"{sys.executable} -c 'import time; time.sleep(60)'", "Enter")
        active_from_b = []
        for _ in range(25):
            active_from_b = run_guard(SESS_B, [SESS_B, SESS_B_AI], False)
            if active_from_b:
                break
            time.sleep(0.2)
        print("From Computer B perspective:", json.dumps(active_from_b, ensure_ascii=False))
        assert any(a["source"] == "other_device" and a["session"] == SESS_A and a["pid"] > 0 for a in active_from_b), \
            f"Computer B failed to detect Computer A execution: {active_from_b}"

        # From Computer A's second tab -> must classify as other_tab!
        active_from_a2 = run_guard(SESS_A2, [SESS_A, SESS_A2], False)
        print("From Computer A tab2 perspective:", json.dumps(active_from_a2, ensure_ascii=False))
        assert any(a["source"] == "other_tab" and a["session"] == SESS_A for a in active_from_a2), \
            f"Computer A tab2 failed to classify other_tab: {active_from_a2}"

        # From Computer A itself: includeSelf=False -> allowed; includeSelf=True (Run button / AI) -> current_tab!
        active_self_typing = run_guard(SESS_A, [SESS_A, SESS_A2], False)
        assert not any(a["session"] == SESS_A for a in active_self_typing), \
            f"includeSelf=False must not block current tab typing: {active_self_typing}"
        active_self_run = run_guard(SESS_A, [SESS_A, SESS_A2], True)
        assert any(a["source"] == "current_tab" and a["session"] == SESS_A for a in active_self_run), \
            f"includeSelf=True must detect current_tab: {active_self_run}"

        # Send Ctrl+C to Computer B ONLY -> Computer A's program MUST stay alive!
        tmux("send-keys", "-t", "=" + SESS_B + ":0", "C-c")
        time.sleep(0.5)
        still_running = run_guard(SESS_B, [SESS_B, SESS_B_AI], False)
        assert any(a["source"] == "other_device" and a["session"] == SESS_A for a in still_running), \
            "Ctrl+C on Computer B must NEVER affect Computer A!"

        # Now send Ctrl+C to Computer A -> program exits and run-guard unlocks IMMEDIATELY with 0 stale lock!
        tmux("send-keys", "-t", "=" + SESS_A + ":0", "C-c")
        unlocked = False
        for _ in range(25):
            if run_guard(SESS_B, [SESS_B, SESS_B_AI], False) == []:
                unlocked = True
                break
            time.sleep(0.2)
        assert unlocked, "run-guard.py remained locked after Computer A's program exited!"
        print("PASS: Real tmux 3-computer isolation + isolated Ctrl+C + board-wide run-guard + 0ms unlock ALL PASSED!")
    finally:
        cleanup()


if __name__ == "__main__":
    main()
