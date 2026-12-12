"""Run against the release helper with an isolated WCS_TEST_ROOT."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

exe = Path(sys.argv[1]).resolve()
cmd = os.environ["COMSPEC"]
pwsh = r"C:\Program Files\PowerShell\7\pwsh.exe"
python = sys.executable

def run(program, args, roots=(), success=True, seconds=12):
    req = dict(protocol=1, mode="workspace-write" if roots else "read-only",
               writableRoots=list(map(str, roots)), cwd=str(a), program=program,
               args=args, timeoutSeconds=seconds)
    p = subprocess.run([exe, "--run"], input=json.dumps(req).encode(), capture_output=True,
                       timeout=seconds+10, creationflags=subprocess.CREATE_NO_WINDOW)
    assert (p.returncode == 0) == success, (args, p.returncode, p.stderr[:600], p.stdout[:200])
    return p

with tempfile.TemporaryDirectory(dir=os.environ["WCS_TEST_ROOT"]) as base:
    a, b = Path(base)/"A", Path(base)/"B"
    a.mkdir()
    b.mkdir()
    for root in [a,b]: subprocess.run(["icacls",str(root),"/grant",os.environ["USERNAME"]+":(OI)(CI)F"],check=True,stdout=subprocess.DEVNULL)
    victim = b/"keep.txt"
    victim.write_text("keep")
    for prog, args in [(cmd, ["/d","/c","echo OK"]),
                       (pwsh, ["-NoProfile","-NonInteractive","-Command","echo OK"]),
                       (python, ["-c","print('OK')"])]:
        for roots in [(), (a,)]:
            assert b"OK" in run(prog,args,roots).stdout
        print("startup",prog,"OK",flush=True)
    tmp = Path(run(python, ["-c","import os; assert os.getenv('TMP')==os.getenv('TEMP'); p=os.getenv('TMP'); open(p+'/file','w'); print(p)"], (a,)).stdout.decode().strip())
    assert tmp.parent.name == "portcanvas-sandbox" and not tmp.exists()
    run(cmd, ["/d","/c","echo hello>inside"], (a,))
    assert (a/"inside").is_file()
    run(cmd, ["/d","/c","echo hello>forbidden"], (),False)
    run(cmd, ["/d","/c","del inside"])
    assert (a/"inside").exists() and not (a/"forbidden").exists()
    for roots in [(), (a,)]:
        run(cmd, ["/d","/c",r"echo nope>..\B\outside"], roots,False)
        run(cmd, ["/d","/c",r"del ..\B\keep.txt"],roots)
        run(pwsh, ["-NoProfile","-Command",r"Remove-Item ..\B\keep.txt -ErrorAction Stop"], roots,False)
        run(pwsh, ["-NoProfile","-Command",r"Set-Content ..\B\outside nope -ErrorAction Stop"],roots,False)
        assert victim.read_text()=="keep" and not (b/"outside").exists()
        if not roots:
            run(pwsh, ["-NoProfile","-Command",r"Set-Content ..\B\inside yes"], (b,))
            assert (b/"inside").is_file()
    victim.unlink()
    run(cmd, ["/d","/c","del inside"],(a,))
    assert not (a/"inside").exists()
    p=run(python,["-c","import sys;sys.stdout.write('a'*300000);sys.stderr.write('b'*300000);sys.exit(7)"],(a,),False)
    assert p.returncode==7 and len(p.stdout)==len(p.stderr)==262144
    p=run(cmd,["/c","echo unsafe"],[Path(tempfile.gettempdir())],False)
    assert "overlap" in json.loads(p.stderr)["sandboxError"]
    child="import time; time.sleep(3); open('escaped','w')"
    p=run(python,["-c",f"import sys,subprocess,time;subprocess.Popen([sys.executable,'-c',{child!r}]);open('started','w');time.sleep(10)"],(a,),False,2)
    assert "timeout" in json.loads(p.stderr)["sandboxError"] and (a/"started").exists()
    time.sleep(2)
    assert not (a/"escaped").exists()
    print("WINDOWS_SANDBOX_TESTS=OK")
