"""Detect active user code executions across PortCanvas tmux sessions and interactive TTYs."""
import base64
import json
import os
import re
import shlex
import subprocess
import sys

config = json.loads(sys.argv[1])
current_session = str(config.get('currentSession') or '')
own_sessions = set(str(s) for s in (config.get('ownSessions') or []))
include_self = bool(config.get('includeSelf', False))

SESSION_RE = re.compile(r'^wcs-[a-f0-9]{16}-logs$')
WRAPPERS = {
    'sudo', 'env', 'nohup', 'time', 'timeout', 'nice', 'ionice',
    'stdbuf', 'setsid', 'xvfb-run', 'taskset', 'chrt', 'command', 'exec',
}
SHELLS = {'bash', 'sh', 'dash', 'zsh', 'fish', 'ash', 'csh', 'tcsh', 'ksh'}
PASSIVE_BINS = {
    'login', 'su', 'less', 'more', 'most', 'man', 'info',
    'vim', 'vi', 'nvim', 'nano', 'emacs', 'pico', 'ed', 'micro',
    'top', 'htop', 'btop', 'atop', 'iotop', 'nvtop', 'jtop', 'watch',
    'tail', 'head', 'cat', 'tac', 'nl', 'bat', 'od', 'hexdump', 'xxd', 'strings',
    'ls', 'll', 'la', 'dir', 'vdir', 'tree', 'pwd', 'cd', 'echo', 'printf', 'true', 'false',
    'ps', 'pgrep', 'pstree', 'pidof', 'lsof', 'fuser', 'ss', 'netstat', 'ip', 'ifconfig',
    'iwconfig', 'iw', 'nmcli', 'ping', 'ping6', 'traceroute', 'tracepath', 'mtr', 'dig',
    'nslookup', 'host', 'whois', 'df', 'du', 'free', 'uptime', 'uname', 'whoami', 'id',
    'groups', 'who', 'w', 'last', 'hostname', 'date', 'cal', 'printenv', 'locale',
    'grep', 'egrep', 'fgrep', 'rg', 'ag', 'ack', 'find', 'fd', 'locate', 'which', 'whereis',
    'type', 'file', 'stat', 'readlink', 'realpath', 'basename', 'dirname', 'wc', 'sort',
    'uniq', 'cut', 'tr', 'paste', 'join', 'comm', 'diff', 'cmp', 'colordiff', 'md5sum',
    'sha1sum', 'sha256sum', 'sha512sum', 'cksum', 'sum', 'base64', 'jq', 'yq',
    'journalctl', 'dmesg', 'lsusb', 'lspci', 'lsblk', 'blkid', 'lsmod', 'v4l2-ctl',
    'i2cdetect', 'i2cget', 'gpio', 'git', 'tmux', 'screen', 'ssh', 'sftp', 'scp', 'rsync',
    'curl', 'wget', 'tar', 'gzip', 'gunzip', 'bzip2', 'xz', 'zip', 'unzip',
    'mkdir', 'rmdir', 'rm', 'cp', 'mv', 'ln', 'touch', 'chmod', 'chown', 'chgrp',
    'apt', 'apt-get', 'apt-cache', 'dpkg', 'snap', 'pip', 'pip3', 'systemctl', 'service',
    'kill', 'pkill', 'killall', 'sleep', 'clear', 'reset', 'tput', 'stty', 'tty',
    'x11vnc', 'xvfb', 'xorg', 'agetty', 'getty', 'dbus-daemon', 'dbus-launch',
    'sed', 'awk', 'gawk', 'mawk', 'xargs', 'tee', 'yes', 'seq', 'expr', 'bc',
}
PYTHON_SAFE_MODS = {
    'pip', 'sysconfig', 'site', 'platform', 'json.tool',
    'py_compile', 'compileall', 'venv', 'ensurepip', 'inspect',
}
PIP_SAFE_SUBS = {'list', 'show', 'freeze', 'check', 'debug', 'config', 'help', '-v', '--version', '-V', '-h', '--help'}
SYSTEM_PREFIXES = ('/sbin/', '/usr/sbin/', '/lib/', '/usr/lib/', '/usr/libexec/', '/usr/share/', '/etc/')
USER_EXEC_PREFIXES = ('./', '../', '~/', '/home/', '/root/', '/tmp/', '/var/tmp/', '/mnt/', '/media/', '/data/')


def sanitize_cmd(text):
    cleaned = ''.join(ch if (ch >= ' ' and ch != '\x7f') else ' ' for ch in text)
    cleaned = ' '.join(cleaned.split())
    return cleaned[:220]


def is_env_assign(tok):
    if '=' not in tok or tok.startswith('='):
        return False
    name = tok.split('=', 1)[0]
    return bool(re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]*', name))


def strip_wrappers(argv):
    i = 0
    n = len(argv)
    while i < n:
        while i < n and is_env_assign(argv[i]):
            i += 1
        if i >= n:
            break
        base = os.path.basename(argv[i]).lower()
        if base not in WRAPPERS:
            break
        i += 1
        if base == 'sudo':
            while i < n and argv[i].startswith('-'):
                opt = argv[i]
                i += 1
                if opt in ('-u', '-g', '-p', '-C', '-D', '-h', '-r', '-t', '-U') and i < n:
                    i += 1
                elif opt == '--':
                    break
        elif base == 'env':
            while i < n and (argv[i].startswith('-') or is_env_assign(argv[i])):
                opt = argv[i]
                i += 1
                if opt in ('-u', '-C', '-S') and i < n:
                    i += 1
                elif opt == '--':
                    break
        elif base == 'timeout':
            while i < n and argv[i].startswith('-'):
                opt = argv[i]
                i += 1
                if opt in ('-k', '-s', '--kill-after', '--signal') and i < n:
                    i += 1
                elif opt == '--':
                    break
            if i < n:
                i += 1  # duration
        elif base == 'nice':
            while i < n and argv[i].startswith('-'):
                opt = argv[i]
                i += 1
                if opt == '-n' and i < n:
                    i += 1
        elif base == 'ionice':
            while i < n and argv[i].startswith('-'):
                opt = argv[i]
                i += 1
                if opt in ('-c', '-n', '-p', '-P', '-u') and i < n:
                    i += 1
        elif base == 'stdbuf':
            while i < n and argv[i].startswith('-'):
                opt = argv[i]
                i += 1
                if opt in ('-i', '-o', '-e') and i < n:
                    i += 1
        elif base == 'xvfb-run':
            while i < n and argv[i].startswith('-'):
                opt = argv[i]
                i += 1
                if opt in ('-n', '-e', '-f', '-l', '-p', '-s', '-w') and i < n:
                    i += 1
        elif base == 'taskset':
            saw_list = False
            while i < n and argv[i].startswith('-'):
                opt = argv[i]
                i += 1
                if opt in ('-c', '--cpu-list') and i < n:
                    i += 1
                    saw_list = True
            if not saw_list and i < n:
                i += 1  # cpu mask
        elif base == 'chrt':
            while i < n and argv[i].startswith('-'):
                i += 1
            if i < n and argv[i].isdigit():
                i += 1
        elif base in ('nohup', 'time', 'setsid', 'command', 'exec'):
            while i < n and argv[i].startswith('-'):
                opt = argv[i]
                i += 1
                if opt == '--':
                    break
    return argv[i:]


def is_portcanvas_helper(argv):
    joined = ' '.join(argv)
    if 'base64.b64decode' in joined and 'exec(compile(' in joined:
        return True
    if any(tok in ('run-guard', 'log-bootstrap', 'WCSLOG', 'STUDIO_DESKTOP', 'PORTCANVAS_ENV') for tok in argv):
        return True
    return False


def is_hook_command(argv):
    if not argv:
        return True
    base = os.path.basename(argv[0]).lower()
    if base == 'tmux' and '-L' in argv and 'wcs-terminal' in argv:
        return True
    if base == 'base64' and any(a in ('-d', '-w', '0') for a in argv[1:]):
        return True
    if base == 'git' and 'rev-parse' in argv and '--show-toplevel' in argv:
        return True
    return False


def is_python_bin(base):
    return (
        base in ('python', 'python2', 'python3', 'pypy', 'pypy3', 'ipython', 'ipython3')
        or bool(re.fullmatch(r'python[23]\.\d+', base))
    )


def classify_python(args, strict_external):
    i = 0
    n = len(args)
    while i < n:
        a = args[i]
        if a in ('-V', '--version', '-h', '--help'):
            return False
        if a == '-c':
            return i + 1 < n and bool(args[i + 1].strip())
        if a == '-m':
            if i + 1 >= n:
                return False
            mod = args[i + 1].lower()
            if mod == 'pip':
                sub = args[i + 2].lower() if i + 2 < n else ''
                return sub not in PIP_SAFE_SUBS and bool(sub)
            return mod not in PYTHON_SAFE_MODS
        if a in ('-W', '-X', '--check-hash-based-pycs'):
            i += 2
            continue
        if a == '--':
            i += 1
            break
        if a.startswith('-') and a != '-':
            i += 1
            continue
        break
    if i >= n:
        return False
    script = args[i]
    if strict_external and script.startswith(SYSTEM_PREFIXES + ('/usr/bin/networkd-dispatcher', '/usr/bin/unattended-upgrade')):
        return False
    return True


def classify_shell(args, strict_external):
    i = 0
    n = len(args)
    while i < n:
        a = args[i]
        if a in ('--version', '--help', '-n'):
            return False
        if a in ('--rcfile', '--init-file', '-o', '+o'):
            i += 2
            continue
        if a == '-c':
            if i + 1 >= n:
                return False
            inner = args[i + 1].strip()
            if not inner or 'wcs-terminal' in inner or 'HISTFILE=/dev/null' in inner:
                return False
            try:
                sub = shlex.split(inner)
            except ValueError:
                return False
            return bool(sub) and is_code_argv(sub, strict_external)
        if a == '--':
            i += 1
            break
        if a.startswith('-'):
            i += 1
            continue
        break
    if i >= n:
        return False
    script = args[i]
    if script.startswith('/dev/fd/') or script.startswith('/proc/self/fd/'):
        return False
    if strict_external and script.startswith(SYSTEM_PREFIXES):
        return False
    return True


def is_code_argv(raw_argv, strict_external=False):
    if not raw_argv or is_portcanvas_helper(raw_argv) or is_hook_command(raw_argv):
        return False
    argv = strip_wrappers(raw_argv)
    if not argv or is_portcanvas_helper(argv) or is_hook_command(argv):
        return False
    cmd = argv[0]
    base = os.path.basename(cmd).lower()
    args = argv[1:]
    if base in PASSIVE_BINS:
        return False
    if base in SHELLS:
        return classify_shell(args, strict_external)
    if is_python_bin(base):
        return classify_python(args, strict_external)
    if base == 'pytest':
        return not any(a in ('-V', '--version', '-h', '--help', '--collect-only') for a in args)
    if base == 'uv':
        return bool(args) and args[0] == 'run'
    if base in ('node', 'nodejs', 'ts-node', 'tsx'):
        if not args or args[0] in ('-v', '--version', '-h', '--help'):
            return False
        return True
    if base in ('deno', 'bun'):
        if not args or args[0] in ('-v', '-V', '--version', '-h', '--help', 'info', 'fmt', 'lint', 'check'):
            return False
        return args[0] in ('run', 'test', 'exec', 'dev') or not args[0].startswith('-')
    if base in ('ruby', 'perl', 'lua', 'luajit', 'php', 'julia', 'rscript'):
        if not args or args[0] in ('-v', '-V', '--version', '-h', '--help'):
            return False
        return True
    if base == 'java':
        return bool(args) and not any(a in ('-version', '--version', '-h', '-help', '--help') for a in args[:2])
    if base == 'dotnet':
        return bool(args) and (args[0] in ('run', 'test') or args[0].endswith('.dll'))
    if base in ('rosrun', 'roslaunch'):
        return not any(a in ('-h', '--help') for a in args[:1])
    if base == 'ros2':
        return bool(args) and args[0] in ('run', 'launch')
    if base == 'cargo':
        return bool(args) and args[0] in ('run', 'test', 'bench')
    if base == 'go':
        return bool(args) and args[0] in ('run', 'test')
    if base in ('npm', 'pnpm', 'yarn'):
        return bool(args) and args[0] in ('run', 'start', 'dev', 'test', 'exec')
    if base == 'make':
        return any(a in ('run', 'start', 'test', 'launch', 'sim') for a in args if not a.startswith('-'))
    if strict_external:
        if cmd.startswith(SYSTEM_PREFIXES + ('/bin/', '/usr/bin/')):
            return False
        return cmd.startswith(USER_EXEC_PREFIXES) or cmd.endswith(('.py', '.sh', '.out', '.bin', '.elf'))
    # Inside a PortCanvas tmux pane, any remaining non-passive, non-shell binary is user-launched.
    if cmd.startswith(SYSTEM_PREFIXES):
        return False
    return True


def list_tmux_panes():
    try:
        res = subprocess.run(
            ['tmux', '-L', 'wcs-terminal', 'list-panes', '-a', '-F',
             '#{session_name}\t#{pane_id}\t#{pane_pid}\t#{pane_current_command}'],
            text=True, capture_output=True, timeout=2,
        )
    except Exception:
        return []
    if res.returncode != 0:
        return []
    panes = []
    for line in res.stdout.splitlines():
        parts = line.split('\t')
        if len(parts) < 4:
            continue
        sess, pane_id, pid_s, pcmd = parts[0], parts[1], parts[2], parts[3]
        if not SESSION_RE.fullmatch(sess):
            continue
        try:
            pane_pid = int(pid_s)
        except ValueError:
            continue
        panes.append((sess, pane_id, pane_pid, pcmd))
    return panes


def read_tmux_wcs_run(pane_id):
    try:
        res = subprocess.run(
            ['tmux', '-L', 'wcs-terminal', 'show-option', '-wqv', '-t', pane_id, '@wcs_run'],
            text=True, capture_output=True, timeout=1,
        )
        raw = res.stdout.strip()
        if not raw:
            return ''
        pkt = base64.b64decode(raw).decode('utf-8', 'replace')
        parts = pkt.split(';')
        if len(parts) >= 5 and parts[0] == 'begin' and parts[4]:
            return sanitize_cmd(base64.b64decode(parts[4]).decode('utf-8', 'replace'))
    except Exception:
        pass
    return ''


def scan_proc_linux():
    procs = {}
    for entry in os.listdir('/proc'):
        if not entry.isdigit():
            continue
        pid = int(entry)
        try:
            with open('/proc/{}/stat'.format(pid), 'r', encoding='utf-8', errors='replace') as fh:
                raw_stat = fh.read()
            lp = raw_stat.find('(')
            rp = raw_stat.rfind(')')
            if lp < 0 or rp <= lp:
                continue
            comm = raw_stat[lp + 1:rp]
            rest = raw_stat[rp + 2:].split()
            if len(rest) < 6:
                continue
            state = rest[0]
            if state in ('Z', 'X', 'x'):
                continue
            ppid = int(rest[1])
            pgrp = int(rest[2])
            tty_nr = int(rest[4])
            with open('/proc/{}/cmdline'.format(pid), 'rb') as fh:
                raw_cmd = fh.read()
            if not raw_cmd:
                continue
            argv = [part.decode('utf-8', 'replace') for part in raw_cmd.split(b'\x00') if part]
            if not argv:
                continue
            procs[pid] = {
                'pid': pid, 'ppid': ppid, 'pgrp': pgrp, 'tty': tty_nr,
                'comm': comm, 'argv': argv,
            }
        except OSError:
            continue
    return procs


def scan_proc_ps():
    procs = {}
    try:
        res = subprocess.run(
            ['ps', '-eo', 'pid=,ppid=,pgid=,stat=,tty=,args='],
            text=True, capture_output=True, timeout=2,
        )
    except Exception:
        return procs
    if res.returncode != 0:
        return procs
    for line in res.stdout.splitlines():
        parts = line.strip().split(None, 5)
        if len(parts) < 6:
            continue
        try:
            pid, ppid, pgrp = int(parts[0]), int(parts[1]), int(parts[2])
        except ValueError:
            continue
        stat, tty_s, args_s = parts[3], parts[4], parts[5]
        if 'Z' in stat or 'X' in stat:
            continue
        tty_val = 0 if tty_s in ('?', '??', '-') else tty_s
        try:
            argv = shlex.split(args_s)
        except ValueError:
            argv = args_s.split()
        if not argv:
            continue
        procs[pid] = {
            'pid': pid, 'ppid': ppid, 'pgrp': pgrp, 'tty': tty_val,
            'comm': os.path.basename(argv[0]), 'argv': argv,
        }
    return procs


def main():
    panes = list_tmux_panes()
    procs = scan_proc_linux() if os.path.isdir('/proc') else scan_proc_ps()

    children = {}
    for pid, info in procs.items():
        children.setdefault(info['ppid'], []).append(pid)

    self_ancestors = set()
    cur = os.getpid()
    while cur > 1 and cur not in self_ancestors:
        self_ancestors.add(cur)
        info = procs.get(cur)
        cur = info['ppid'] if info else 0

    tmux_pids = set()
    active = []

    for sess, pane_id, pane_pid, pcmd in panes:
        # Walk all descendants of this tmux pane (BFS) to mark ownership and find code processes.
        stack = list(children.get(pane_pid, []))
        desc = []
        tmux_pids.add(pane_pid)
        seen = {pane_pid}
        while stack:
            pid = stack.pop()
            if pid in seen:
                continue
            seen.add(pid)
            tmux_pids.add(pid)
            desc.append(pid)
            stack.extend(children.get(pid, []))

        if sess == current_session:
            if not include_self:
                continue
            source = 'current_tab'
        elif sess in own_sessions:
            source = 'other_tab'
        else:
            source = 'other_device'

        candidates = []
        for pid in desc:
            if pid in self_ancestors:
                continue
            info = procs.get(pid)
            if not info:
                continue
            if is_code_argv(info['argv'], strict_external=False):
                # Prefer deeper non-shell code processes over shell/wrapper parents.
                stripped = strip_wrappers(info['argv'])
                base = os.path.basename(stripped[0]).lower() if stripped else ''
                is_leaf_code = 0 if base in SHELLS else 1
                candidates.append((is_leaf_code, pid, info))

        if candidates:
            candidates.sort(key=lambda item: (item[0], item[1]), reverse=True)
            _, pid, info = candidates[0]
            active.append({
                'source': source,
                'session': sess,
                'pane': pane_id,
                'pid': pid,
                'command': sanitize_cmd(' '.join(info['argv'])),
            })
        else:
            # Fallback if /proc is restricted (e.g. hidepid=2) while tmux sees an active non-shell foreground binary.
            pcmd_low = os.path.basename(pcmd).lower()
            if pcmd_low and pcmd_low not in SHELLS and pcmd_low not in PASSIVE_BINS and pcmd_low not in WRAPPERS:
                cmd_text = read_tmux_wcs_run(pane_id) or sanitize_cmd(pcmd)
                active.append({
                    'source': source,
                    'session': sess,
                    'pane': pane_id,
                    'pid': pane_pid,
                    'command': cmd_text,
                })

    # Tier 2: External interactive terminal code executions (tty != 0, outside wcs-terminal).
    ext_candidates = []
    for pid, info in procs.items():
        if pid in tmux_pids or pid in self_ancestors:
            continue
        if not info['tty']:
            continue
        if is_code_argv(info['argv'], strict_external=True):
            ext_candidates.append(info)

    ext_pids = {info['pid'] for info in ext_candidates}
    seen_groups = set()
    for info in sorted(ext_candidates, key=lambda x: x['pid'], reverse=True):
        # Skip parent wrapper/shell if a child code process in ext_candidates is already present.
        has_code_child = any(c in ext_pids for c in children.get(info['pid'], []))
        if has_code_child:
            continue
        grp_key = (info['tty'], info['pgrp'])
        if grp_key in seen_groups:
            continue
        seen_groups.add(grp_key)
        active.append({
            'source': 'external_terminal',
            'session': '',
            'pane': '',
            'pid': info['pid'],
            'command': sanitize_cmd(' '.join(info['argv'])),
        })

    order = {'other_device': 0, 'other_tab': 1, 'external_terminal': 2, 'current_tab': 3}
    active.sort(key=lambda item: (order.get(item['source'], 9), item['pid']))
    print(json.dumps({'active': active[:8]}, ensure_ascii=False))


if __name__ == '__main__':
    main()
