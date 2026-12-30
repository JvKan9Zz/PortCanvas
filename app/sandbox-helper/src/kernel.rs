use super::{Mode, Request};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{JobObjects::*, SystemServices::*, Threading::*},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn status(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}
fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

// LocalAlloc ownership for converted SIDs, descriptors and merged ACLs.
struct Local(*mut std::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}
fn sid(s: &str) -> Result<Local> {
    let mut p = null_mut();
    unsafe {
        check(ConvertStringSidToSidW(wide(s).as_ptr(), &mut p))?;
    }
    Ok(Local(p))
}
fn key(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}
fn write_sid(path: &Path, domain: &str) -> Result<Local> {
    let bytes = Sha256::digest(format!("PortCanvas/{domain}\0{}", key(path)));
    let n = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    sid(&format!("S-1-4-{}-{}", n(0), n(4)))
}
fn ntfs(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() || !path.is_dir() {
        return Err("expected absolute directory".into());
    }
    let p = path.canonicalize()?;
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&p)?;
    let mut name = [0; 32];
    let mut flags = 0;
    unsafe {
        check(GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            name.as_mut_ptr(),
            32,
        ))?;
    }
    if !name.starts_with(&wide("NTFS")) || flags & FILE_PERSISTENT_ACLS == 0 {
        return Err("sandbox requires NTFS with persistent ACLs".into());
    }
    Ok(p)
}
const BOTH: u32 = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
const MODIFY: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE;
unsafe fn has(acl: *mut ACL, kind: u32, mask: u32, s: PSID) -> Result<bool> {
    if acl.is_null() {
        return Ok(false);
    }
    for i in 0..(*acl).AceCount {
        let mut p = null_mut();
        check(GetAce(acl, i as _, &mut p))?;
        let a = &*p.cast::<ACCESS_ALLOWED_ACE>();
        if a.Header.AceType as u32 == kind
            && a.Header.AceFlags as u32 == BOTH
            && a.Mask == mask
            && EqualSid(std::ptr::addr_of!(a.SidStart) as PSID, s) != 0
        {
            return Ok(true);
        }
    }
    Ok(false)
}
unsafe fn entry(s: PSID, mode: ACCESS_MODE, mask: u32, flags: u32) -> EXPLICIT_ACCESS_W {
    let mut e = EXPLICIT_ACCESS_W::default();
    BuildTrusteeWithSidW(&mut e.Trustee, s);
    e.grfAccessPermissions = mask;
    e.grfAccessMode = mode;
    e.grfInheritance = flags;
    e
}
unsafe fn merge(old: *mut ACL, entries: &[EXPLICIT_ACCESS_W]) -> Result<Local> {
    let mut p = null_mut();
    status(SetEntriesInAclW(
        entries.len() as _,
        entries.as_ptr(),
        old,
        &mut p,
    ))?;
    Ok(Local(p.cast()))
}
unsafe fn grant(path: &Path, write: PSID, world: PSID, low: PSID) -> Result<()> {
    let path = wide(path);
    let (mut d, mut s, mut sd) = (null_mut(), null_mut(), null_mut());
    status(GetNamedSecurityInfoW(
        path.as_ptr(),
        SE_FILE_OBJECT,
        DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
        null_mut(),
        null_mut(),
        &mut d,
        &mut s,
        &mut sd,
    ))?;
    let _sd = Local(sd);
    if d.is_null() {
        return Err("missing directory DACL".into());
    }
    let mut entries = Vec::new();
    if !has(d, ACCESS_DENIED_ACE_TYPE, FILE_DELETE_CHILD, world)? {
        entries.push(entry(world, DENY_ACCESS, FILE_DELETE_CHILD, BOTH))
    }
    if !has(d, ACCESS_ALLOWED_ACE_TYPE, MODIFY, write)? {
        entries.push(entry(write, GRANT_ACCESS, MODIFY, BOTH))
    }
    if !has(
        s,
        SYSTEM_MANDATORY_LABEL_ACE_TYPE,
        SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
        low,
    )? {
        let mut buf = [0u32; 32];
        let acl = buf.as_mut_ptr().cast();
        check(InitializeAcl(acl, size_of_val(&buf) as _, ACL_REVISION))?;
        check(AddMandatoryAce(
            acl,
            ACL_REVISION,
            BOTH,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            low,
        ))?;
        status(SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null(),
            acl,
        ))?;
    }
    if !entries.is_empty() {
        let acl = merge(d, &entries)?;
        status(SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl.0.cast(),
            null(),
        ))?;
    }
    Ok(())
}
unsafe fn info(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<Vec<usize>> {
    let mut len = 0;
    GetTokenInformation(token, class, null_mut(), 0, &mut len);
    if GetLastError() != ERROR_INSUFFICIENT_BUFFER || len == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut buf = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
    check(GetTokenInformation(
        token,
        class,
        buf.as_mut_ptr().cast(),
        len,
        &mut len,
    ))?;
    Ok(buf)
}
unsafe fn token(sids: &[Local], low: PSID, temp: Option<PSID>) -> Result<OwnedHandle> {
    let mut src = null_mut();
    check(OpenProcessToken(
        GetCurrentProcess(),
        TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY,
        &mut src,
    ))?;
    let _src = OwnedHandle::from_raw_handle(src);
    let groups = info(src, TokenGroups)?;
    let g = &*groups.as_ptr().cast::<TOKEN_GROUPS>();
    let logon = std::slice::from_raw_parts(g.Groups.as_ptr(), g.GroupCount as usize)
        .iter()
        .find(|a| a.Attributes & SE_GROUP_LOGON_ID as u32 == SE_GROUP_LOGON_ID as u32)
        .ok_or("missing logon SID")?;
    let restrict: Vec<_> = std::iter::once(logon.Sid)
        .chain(sids.iter().map(|s| s.0))
        .map(|s| SID_AND_ATTRIBUTES {
            Sid: s,
            Attributes: 0,
        })
        .collect();
    let mut t = null_mut();
    check(CreateRestrictedToken(
        src,
        DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED,
        0,
        null(),
        0,
        null(),
        restrict.len() as _,
        restrict.as_ptr(),
        &mut t,
    ))?;
    let result = OwnedHandle::from_raw_handle(t);
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: low,
            Attributes: SE_GROUP_INTEGRITY as _,
        },
    };
    check(SetTokenInformation(
        t,
        TokenIntegrityLevel,
        (&label as *const TOKEN_MANDATORY_LABEL).cast(),
        size_of_val(&label) as u32 + GetLengthSid(low),
    ))?;
    if let Some(s) = temp {
        let buf = info(t, TokenDefaultDacl)?;
        let old = (*buf.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl;
        let acl = merge(old, &[entry(s, GRANT_ACCESS, GENERIC_ALL, 0)])?;
        let new = TOKEN_DEFAULT_DACL {
            DefaultDacl: acl.0.cast(),
        };
        check(SetTokenInformation(
            t,
            TokenDefaultDacl,
            (&new as *const TOKEN_DEFAULT_DACL).cast(),
            size_of_val(&new) as _,
        ))?;
    }
    Ok(result)
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    let mut n = 0;
    for c in s.chars() {
        if c == '\\' {
            n += 1;
            continue;
        }
        if c == '"' {
            n = n * 2 + 1
        }
        out.push_str(&"\\".repeat(n));
        n = 0;
        out.push(c);
    }
    out.push_str(&"\\".repeat(n * 2));
    out.push('"');
    out
}
fn drain(mut r: io::PipeReader) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    r.by_ref().take(256 * 1024).read_to_end(&mut data)?;
    io::copy(&mut r, &mut io::sink())?;
    Ok(data)
}
unsafe fn launch(r: Request, t: HANDLE) -> Result<i32> {
    let job = CreateJobObjectW(null(), null());
    if job.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    let guard = OwnedHandle::from_raw_handle(job);
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    check(SetInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
        size_of_val(&limits) as _,
    ))?;
    let (out, wo) = io::pipe()?;
    let (err, we) = io::pipe()?;
    let (input, w) = io::pipe()?;
    drop(w);
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as _,
        dwFlags: STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW,
        wShowWindow: 0,
        hStdInput: input.as_raw_handle(),
        hStdOutput: wo.as_raw_handle(),
        hStdError: we.as_raw_handle(),
        ..Default::default()
    };
    for h in [si.hStdInput, si.hStdOutput, si.hStdError] {
        check(SetHandleInformation(
            h,
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        ))?
    }
    let mut line = quote(&r.program);
    let cmd = Path::new(&r.program)
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("cmd"));
    for (i, a) in r.args.iter().enumerate() {
        line.push(' ');
        if cmd && i > 0 && r.args[i - 1].eq_ignore_ascii_case("/c") {
            line.push_str(a)
        } else if cmd && a.starts_with('/') {
            line.push_str(a)
        } else {
            line.push_str(&quote(a))
        }
    }
    if line.contains('\0') || line.encode_utf16().count() >= 32767 {
        return Err("invalid command line".into());
    }
    let mut pi = PROCESS_INFORMATION::default();
    check(CreateProcessAsUserW(
        t,
        null(),
        wide(line).as_mut_ptr(),
        null(),
        null(),
        1,
        CREATE_SUSPENDED,
        null(),
        wide(r.cwd).as_ptr(),
        &si,
        &mut pi,
    ))?;
    let _process = OwnedHandle::from_raw_handle(pi.hProcess);
    let _thread = OwnedHandle::from_raw_handle(pi.hThread);
    drop((wo, we, input));
    if let Err(e) = check(AssignProcessToJobObject(job, pi.hProcess)) {
        check(TerminateProcess(pi.hProcess, 125))?;
        return Err(e.into());
    }
    if ResumeThread(pi.hThread) == u32::MAX {
        return Err(io::Error::last_os_error().into());
    }
    let stdout = thread::spawn(move || drain(out));
    let stderr = thread::spawn(move || drain(err));
    let wait = WaitForSingleObject(pi.hProcess, r.timeout_seconds * 1000);
    if wait == WAIT_FAILED {
        return Err(io::Error::last_os_error().into());
    }
    drop(guard);
    let out = stdout.join().map_err(|_| "stdout failed")??;
    let err = stderr.join().map_err(|_| "stderr failed")??;
    if wait != WAIT_OBJECT_0 {
        return Err("sandbox timeout".into());
    }
    let mut code = 0;
    check(GetExitCodeProcess(pi.hProcess, &mut code))?;
    io::stdout().write_all(&out)?;
    io::stderr().write_all(&err)?;
    Ok(code as i32)
}
pub fn run(r: Request) -> Result<i32> {
    ntfs(&r.cwd)?;
    let parent = ntfs(&env::temp_dir())?.join("portcanvas-sandbox");
    let mut roots = Vec::new();
    let profile = env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .ok_or("missing profile")?
        .canonicalize()?;
    for path in &r.writable_roots {
        let root = ntfs(path)?;
        let a = PathBuf::from(key(&root));
        let b = PathBuf::from(key(&parent));
        if root.parent().is_none()
            || Path::new(&key(&profile)).starts_with(&a)
            || a.starts_with(&b)
            || b.starts_with(&a)
        {
            return Err("unsafe or overlapping writable root".into());
        }
        roots.push(root);
    }
    fs::create_dir_all(&parent)?;
    if ntfs(&parent)? != parent {
        return Err("redirected temporary parent".into());
    }
    let tmp = tempfile::Builder::new()
        .rand_bytes(24)
        .tempdir_in(&parent)?;
    let low = sid("S-1-16-4096")?;
    let mut sids = vec![sid("S-1-1-0")?];
    for root in &roots {
        sids.push(write_sid(root, "workspace")?)
    }
    let temp = if r.mode == Mode::WorkspaceWrite {
        sids.push(write_sid(tmp.path(), "temporary")?);
        Some(sids.last().unwrap().0)
    } else {
        None
    };
    // One request per process. Set the environment before starting any threads.
    for k in ["TMP", "TEMP"] {
        env::set_var(
            k,
            tmp.path()
                .to_str()
                .ok_or("invalid temp path")?
                .trim_start_matches(r"\\?\"),
        )
    }
    let result = unsafe {
        let token = token(&sids, low.0, temp).map_err(|e| format!("restricted token: {e}"))?;
        for (p, s) in roots
            .iter()
            .chain(std::iter::once(&tmp.path().to_owned()))
            .zip(&sids[1..])
        {
            grant(p, s.0, sids[0].0, low.0).map_err(|e| {
                if e.downcast_ref::<io::Error>().and_then(io::Error::raw_os_error)
                    == Some(ERROR_ACCESS_DENIED as i32)
                {
                    if p == tmp.path() {
                        return "无法设置沙箱临时目录权限。请检查当前用户对临时目录的访问权限。".to_owned();
                    }
                    return format!(
                        "无法设置工作区或信任目录「{}」的沙箱权限。请在文件夹“属性 → 安全”中确认当前用户有权修改权限和完整性标签。可为该目录单独授予当前用户“完全控制”，或在“设置 → 技能”中关闭严格内核沙箱。",
                        p.display().to_string().trim_start_matches(r"\\?\")
                    );
                }
                format!("directory ACL: {e}")
            })?;
        }
        launch(r, token.as_raw_handle()).map_err(|e| format!("restricted process: {e}").into())
    };
    // A transient file lock during cleanup must not replace the command result.
    let _ = tmp.close();
    result
}
