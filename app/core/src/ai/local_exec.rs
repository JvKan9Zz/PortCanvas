//! Local file operations and general shell execution with cross-platform process-tree cancellation.
use super::{
    diagnostics::{ensure_readable, is_link, redact, scoped_path},
    diff::{replace_unique, TurnFileTracker},
    Diagnostics,
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_COPY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 2_000;
const MAX_SHELL_COMMAND_LEN: usize = 16 * 1024;
const MAX_PIPE_CAPTURE_BYTES: usize = 256 * 1024;

pub(super) fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

pub(super) fn check_path(path: &Path) -> Result<()> {
    ensure_readable(path)?;
    let parts: Vec<_> = path
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    ensure!(
        !parts.iter().any(|part| matches!(
            part.as_str(),
            ".git"
                | ".aws"
                | ".azure"
                | "gcloud"
                | "cookies"
                | "cookies-journal"
                | "login data"
                | "local state"
                | ".npmrc"
                | ".netrc"
                | ".pgpass"
        )),
        "不能访问敏感凭据文件。"
    );
    let system = if cfg!(windows) {
        parts.first().is_some_and(|p| {
            matches!(
                p.as_str(),
                "windows"
                    | "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "$recycle.bin"
                    | "system volume information"
            )
        })
    } else {
        parts.first().is_some_and(|p| {
            matches!(
                p.as_str(),
                "system" | "library" | "usr" | "etc" | "bin" | "sbin" | "dev" | "proc" | "sys"
            )
        })
    };
    ensure!(!system, "不能访问系统关键目录。");
    Ok(())
}

pub(super) fn resolve(path: &Path, base: Option<&Path>, allow_missing: bool) -> Result<PathBuf> {
    let full = if path.is_absolute() {
        path.to_owned()
    } else {
        base.map(Path::to_owned)
            .or_else(home)
            .context("没有可用的本机目录。")?
            .join(path)
    };
    let full = dunce::simplified(&full);
    ensure!(full.is_absolute(), "本机路径须为绝对路径。");
    #[cfg(windows)]
    ensure!(
        matches!(full.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::Disk(_))),
        "仅支持本机磁盘路径。"
    );
    check_path(full)?;
    let volume: PathBuf = full
        .components()
        .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        .collect();
    let safe = scoped_path(&volume, full, allow_missing)?;
    let safe = if safe.exists() {
        dunce::canonicalize(&safe)?
    } else {
        let mut resolved = None;
        for ancestor in safe.ancestors().skip(1) {
            if ancestor.exists() {
                let meta = fs::symlink_metadata(ancestor)?;
                ensure!(
                    meta.is_dir() && !is_link(&meta),
                    "目标父路径不是有效目录。"
                );
                let canon = dunce::canonicalize(ancestor)?;
                let suffix = safe.strip_prefix(ancestor)?;
                resolved = Some(canon.join(suffix));
                break;
            }
        }
        resolved.context("本机路径缺少有效的父目录。")?
    };
    check_path(&safe)?;
    Ok(safe)
}

pub(super) fn file_path(
    diagnostics: &Diagnostics,
    input: &Path,
    base: Option<&Path>,
    missing: bool,
) -> Result<PathBuf> {
    let path = resolve(input, base, missing)?;
    ensure!(
        !diagnostics.is_protected(&path),
        "不能通过本机工具访问应用保护目录。"
    );
    Ok(path)
}

fn read(path: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && !is_link(&meta) && meta.len() <= MAX_FILE,
        "请选择不超过 16 MiB 的普通文本文件。"
    );
    let mut text = String::new();
    use std::io::Read;
    fs::File::open(path)?
        .take(MAX_FILE + 1)
        .read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= MAX_FILE, "文件超过可读取上限。");
    ensure!(!text.contains('\0'), "仅支持 UTF-8 文本文件。");
    Ok(text)
}

pub(super) fn listed(diagnostics: &Diagnostics, root: &Path) -> Result<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(root)?.take(MAX_ENTRIES) {
        let entry = entry?;
        let path = entry.path();
        if check_path(&path).is_err()
            || diagnostics.is_protected(&path)
            || is_link(&entry.metadata()?)
        {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() || kind.is_file() {
            names.push(format!(
                "{}{}",
                entry.file_name().to_string_lossy(),
                if kind.is_dir() { "/" } else { "" }
            ));
        }
    }
    names.sort_unstable();
    Ok(redact(&names.join("\n")))
}

fn search(root: &Path, diagnostics: &Diagnostics, query: &str) -> Result<String> {
    ensure!(!query.is_empty(), "搜索词不能为空。");
    let mut waiting = vec![root.to_owned()];
    let mut remaining = MAX_ENTRIES;
    let mut found = Vec::new();
    while let Some(dir) = waiting.pop() {
        for entry in fs::read_dir(dir)?.take(remaining).flatten() {
            let path = entry.path();
            let kind = entry.file_type()?;
            remaining -= 1;
            if check_path(&path).is_err()
                || diagnostics.is_protected(&path)
                || kind.is_symlink()
                || entry.metadata().is_ok_and(|meta| is_link(&meta))
            {
                continue;
            }
            if kind.is_dir() {
                waiting.push(path);
            } else if kind.is_file() {
                if let Ok(text) = read(&path) {
                    for (i, line) in redact(&text).lines().enumerate() {
                        if line.contains(query) {
                            found.push(format!(
                                "{}:{}: {}",
                                path.display(),
                                i + 1,
                                line.chars().take(240).collect::<String>()
                            ));
                            if found.len() == 80 {
                                return Ok(redact(&found.join("\n")));
                            }
                        }
                    }
                }
            }
        }
        if remaining == 0 {
            break;
        }
    }
    Ok(redact(&found.join("\n")))
}

pub(super) enum FileAction<'a> {
    List(&'a Path),
    Read(&'a Path, Option<usize>, Option<usize>),
    Search(&'a Path, &'a str),
    Copy(&'a Path, &'a Path),
    Write(&'a Path, &'a str),
    Edit(&'a Path, &'a str, &'a str),
    Delete(&'a Path),
}

pub(super) fn file_action(
    diagnostics: &Diagnostics,
    base: Option<&Path>,
    action: FileAction<'_>,
    tracker: Option<&mut TurnFileTracker>,
) -> Result<String> {
    let path = |input: &Path, missing| file_path(diagnostics, input, base, missing);
    let (target, value) = match action {
        FileAction::List(root) => return listed(diagnostics, &path(root, false)?),
        FileAction::Read(input, start, lines) => {
            let resolved = path(input, false)?;
            let start = start.unwrap_or(1).max(1);
            let count = lines.unwrap_or(200).clamp(1, 2000);
            let text = super::diagnostics::read_lines(&resolved, start, count)?;
            return Ok(text
                .lines()
                .enumerate()
                .map(|(n, line)| format!("{}: {line}", start + n))
                .collect::<Vec<_>>()
                .join("\n"));
        }
        FileAction::Search(root, query) => return search(&path(root, false)?, diagnostics, query),
        FileAction::Copy(from, to) => {
            let src = path(from, false)?;
            let dst = path(to, true)?;
            super::diagnostics::ensure_editable_path(&dst)?;
            let meta = fs::symlink_metadata(&src)?;
            ensure!(
                meta.is_file() && !is_link(&meta) && meta.len() <= MAX_COPY_BYTES,
                "复制仅支持不超过 128 MiB 的普通文件。"
            );
            let text_trackable = meta.len() <= MAX_FILE
                && read(&src).is_ok()
                && (!dst.exists() || read(&dst).is_ok());
            if !text_trackable {
                if dst.exists() {
                    let dst_meta = fs::symlink_metadata(&dst)?;
                    ensure!(dst_meta.is_file() && !is_link(&dst_meta), "目标路径不是普通文件。");
                } else if let Some(parent) = dst.parent() {
                    if !parent.as_os_str().is_empty() && !parent.exists() {
                        fs::create_dir_all(parent)?;
                    }
                }
                let copied = fs::copy(&src, &dst)?;
                return Ok(format!(
                    "Copied {} -> {} ({copied} bytes)",
                    redact(&src.display().to_string()),
                    redact(&dst.display().to_string())
                ));
            }
            proposed_edit(diagnostics, base, FileAction::Copy(from, to))?
        }
        action => proposed_edit(diagnostics, base, action)?,
    };
    if let Some(tracker) = tracker {
        tracker.apply_local(&target, value.as_deref())?;
    } else {
        super::diff::write_snapshot(&target, value.as_deref())?;
    }
    Ok(format!(
        "{} {}",
        if value.is_some() {
            "Updated"
        } else {
            "Deleted"
        },
        redact(&target.display().to_string())
    ))
}

pub(super) fn edit_preview(
    diagnostics: &Diagnostics,
    base: Option<&Path>,
    action: FileAction<'_>,
) -> Result<String> {
    if let FileAction::Copy(from, to) = action {
        let src = file_path(diagnostics, from, base, false)?;
        let dst = file_path(diagnostics, to, base, true)?;
        let meta = fs::symlink_metadata(&src)?;
        ensure!(
            meta.is_file() && !is_link(&meta) && meta.len() <= MAX_COPY_BYTES,
            "复制仅支持不超过 128 MiB 的普通文件。"
        );
        if meta.len() > MAX_FILE || read(&src).is_err() || (dst.exists() && read(&dst).is_err()) {
            return Ok(format!(
                "Copy binary or large file ({} bytes):\n{} -> {}",
                meta.len(),
                redact(&src.display().to_string()),
                redact(&dst.display().to_string())
            ));
        }
    }
    let (path, after) = proposed_edit(diagnostics, base, action)?;
    let before = path.exists().then(|| read(&path)).transpose()?;
    super::diff::edit_preview(&path.to_string_lossy(), before.as_deref(), after.as_deref())
}

fn proposed_edit(
    diagnostics: &Diagnostics,
    base: Option<&Path>,
    action: FileAction<'_>,
) -> Result<(PathBuf, Option<String>)> {
    let path = |input: &Path, missing| file_path(diagnostics, input, base, missing);
    let (target, value) = match action {
        FileAction::Copy(from, to) => (path(to, true)?, Some(read(&path(from, false)?)?)),
        FileAction::Write(to, text) => (path(to, true)?, Some(text.to_owned())),
        FileAction::Edit(to, old, new) => {
            let target = path(to, false)?;
            super::diagnostics::ensure_editable_path(&target)?;
            let text = read(&target)?;
            (target, Some(replace_unique(text, old, new)?))
        }
        FileAction::Delete(to) => (path(to, false)?, None),
        _ => bail!("此操作不会改变文件。"),
    };
    super::diagnostics::ensure_editable_path(&target)?;
    if target.exists() {
        read(&target)?;
    }
    if let Some(text) = &value {
        ensure!(
            text.len() <= MAX_FILE as usize && !text.contains('\0'),
            "写入仅支持不超过 16 MiB 的 UTF-8 文本。"
        );
    }
    Ok((target, value))
}

fn words(command: &str) -> Result<Vec<String>> {
    ensure!(
        command.len() <= 4096
            && !command.chars().any(|ch| matches!(
                ch,
                '|' | '>'
                    | '<'
                    | ';'
                    | '&'
                    | '$'
                    | '\x60'
                    | '%'
                    | '!'
                    | '('
                    | ')'
                    | '\r'
                    | '\n'
                    | '\0'
            )),
        "本机命令仅支持单条带字面参数的命令。"
    );
    let mut output = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for ch in command.chars() {
        match (quote, ch) {
            (Some(open), close) if open == close => quote = None,
            (None, '\'' | '"') => quote = Some(ch),
            (None, ch) if ch.is_whitespace() => {
                if !current.is_empty() {
                    output.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    ensure!(quote.is_none(), "本机命令引号未闭合。");
    if !current.is_empty() {
        output.push(current);
    }
    ensure!(!output.is_empty(), "请输入本机命令。");
    Ok(output)
}

fn is_safe_readonly_git(args: &[String]) -> bool {
    let Some((sub, rest)) = args.split_first() else {
        return false;
    };
    if rest.iter().any(|arg| {
        let lower = arg.to_ascii_lowercase();
        lower == "-c"
            || lower.starts_with("-c=")
            || lower.starts_with("--config")
            || lower.starts_with("--exec-path")
            || lower.starts_with("--ext-diff")
            || lower.starts_with("--output")
            || lower == "-o"
            || lower.starts_with("--textconv")
            || lower.starts_with("--upload-pack")
            || lower.starts_with("--git-dir")
            || lower.starts_with("--work-tree")
    }) {
        return false;
    }
    match sub.as_str() {
        "status" => rest
            .iter()
            .all(|a| matches!(a.as_str(), "--short" | "-s" | "--branch" | "-b" | "--porcelain")),
        "branch" => rest
            .iter()
            .all(|a| matches!(a.as_str(), "--show-current" | "--list" | "-a" | "--all" | "-v")),
        "rev-parse" => {
            !rest.is_empty()
                && rest.iter().all(|a| {
                    matches!(
                        a.as_str(),
                        "--show-toplevel"
                            | "--abbrev-ref"
                            | "--short"
                            | "--is-inside-work-tree"
                            | "HEAD"
                    )
                })
        }
        "diff" => rest.iter().all(|a| {
            matches!(
                a.as_str(),
                "--stat" | "--name-only" | "--name-status" | "--cached" | "--staged" | "--check"
            ) || (!a.starts_with('-') && !a.contains(".."))
        }),
        "log" => {
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--oneline" | "--stat" | "--decorate" | "--graph" => idx += 1,
                    "-n" => {
                        let Some(next) = rest.get(idx + 1) else {
                            return false;
                        };
                        if !next.chars().all(|c| c.is_ascii_digit()) || next.is_empty() {
                            return false;
                        }
                        idx += 2;
                    }
                    other if other.starts_with("-n") && other.len() > 2 => {
                        if !other[2..].chars().all(|c| c.is_ascii_digit()) {
                            return false;
                        }
                        idx += 1;
                    }
                    _ => return false,
                }
            }
            true
        }
        "show" => rest.iter().all(|a| {
            matches!(a.as_str(), "--stat" | "--name-only" | "--oneline" | "HEAD")
                || (!a.starts_with('-')
                    && a.len() <= 40
                    && a.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '^' | '~' | '.' | '_' | '-')))
        }),
        _ => false,
    }
}

pub(super) fn brokered_copy(command: &str) -> Option<(String, PathBuf, PathBuf)> {
    let tokens = words(command).ok()?;
    let [name, source, destination] = tokens.as_slice() else { return None };
    let prefix = name.to_ascii_lowercase();
    if matches!(prefix.as_str(), "cp" | "copy" | "copy-item")
        && !source.starts_with('-') && !destination.starts_with('-')
    {
        return Some((prefix, source.into(), destination.into()));
    }
    None
}

pub(super) fn readonly(command: &str) -> bool {
    words(command).is_ok_and(|v| match v.as_slice() {
        [name] => matches!(
            name.to_ascii_lowercase().as_str(),
            "pwd" | "get-location" | "ls" | "dir" | "get-childitem"
        ),
        [name, value] => {
            let name = name.to_ascii_lowercase();
            match name.as_str() {
                "ls" | "dir" | "get-childitem" | "cat" | "type" | "get-content" => {
                    !value.starts_with('-')
                }
                "where" | "which" => {
                    !value.starts_with('-')
                        && !value.is_empty()
                        && value
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                }
                "python" | "rustc" | "cargo" => value == "--version",
                "node" => value == "--version" || value == "-v",
                "git" => is_safe_readonly_git(&v[1..]),
                _ => false,
            }
        }
        [name, query, path] if name == "rg" => !query.starts_with('-') && !path.starts_with('-'),
        [name, rest @ ..] if name.eq_ignore_ascii_case("git") => is_safe_readonly_git(rest),
        _ => false,
    })
}

fn executable(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| {
                dir.join(if cfg!(windows) {
                    format!("{name}.exe")
                } else {
                    name.into()
                })
            })
            .find(|p| p.is_file() && !p.to_string_lossy().contains("WindowsApps"))
    })
}

#[cfg(windows)]
fn apply_no_window(command: &mut tokio::process::Command) {
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn apply_no_window(_command: &mut tokio::process::Command) {}

#[cfg(windows)]
fn encode_pwsh_utf16le(script: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    STANDARD.encode(bytes)
}

#[cfg(windows)]
fn find_pwsh() -> Option<PathBuf> {
    let pwsh = PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe");
    pwsh.is_file()
        .then_some(pwsh)
        .or_else(|| executable("pwsh"))
}

fn shell_command(script: &str) -> tokio::process::Command {
    shell_at(script, false)
}

fn shell_at(script: &str, sandboxed: bool) -> tokio::process::Command {
    #[cfg(not(windows))]
    let _ = sandboxed;
    #[cfg(windows)]
    {
        let mut command = if let Some(path) = find_pwsh() {
            let enter = if sandboxed {
                "Set-Location -LiteralPath ([Environment]::CurrentDirectory) -ErrorAction Stop; "
            } else { "" };
            let wrapped = format!(
                "$PSStyle.OutputRendering='PlainText'; $OutputEncoding=[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); {enter}{script}"
            );
            let mut cmd = tokio::process::Command::new(path);
            cmd.args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-EncodedCommand",
                &encode_pwsh_utf16le(&wrapped),
            ]);
            cmd
        } else {
            let root = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
            let mut cmd = tokio::process::Command::new(root.join("System32/cmd.exe"));
            cmd.args(["/d", "/c", &format!("chcp 65001>nul & {script}")]);
            cmd
        };
        apply_no_window(&mut command);
        command
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut command = if Path::new("/bin/zsh").is_file() {
            tokio::process::Command::new("/bin/zsh")
        } else {
            tokio::process::Command::new("/bin/sh")
        };
        command.args(["-lc", script]);
        command.as_std_mut().process_group(0);
        command
    }
}

fn cwd_command() -> tokio::process::Command {
    #[cfg(windows)]
    {
        if find_pwsh().is_some() {
            shell_command("(Get-Location).Path")
        } else {
            shell_command("cd")
        }
    }
    #[cfg(unix)]
    {
        shell_command("pwd")
    }
}

#[cfg(windows)]
struct ProcessTreeGuard {
    job: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for ProcessTreeGuard {}
#[cfg(windows)]
unsafe impl Sync for ProcessTreeGuard {}

#[cfg(windows)]
impl ProcessTreeGuard {
    fn attach(child: &tokio::process::Child) -> Self {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_ALL_ACCESS};
        let Some(pid) = child.id() else {
            return Self {
                job: std::ptr::null_mut(),
            };
        };
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Self {
                    job: std::ptr::null_mut(),
                };
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                CloseHandle(job);
                return Self {
                    job: std::ptr::null_mut(),
                };
            }
            let proc_handle = OpenProcess(PROCESS_ALL_ACCESS, 0, pid);
            if !proc_handle.is_null() {
                let assigned = AssignProcessToJobObject(job, proc_handle);
                CloseHandle(proc_handle);
                if assigned == 0 {
                    CloseHandle(job);
                    return Self {
                        job: std::ptr::null_mut(),
                    };
                }
            }
            Self { job }
        }
    }

    fn kill_tree(&mut self) {
        if !self.job.is_null() {
            unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1);
                windows_sys::Win32::Foundation::CloseHandle(self.job);
            }
            self.job = std::ptr::null_mut();
        }
    }

    fn disarm(&mut self) {
        // Keep the KILL_ON_JOB_CLOSE handle until Drop so any lingering child processes
        // spawned by the shell are also cleaned up once the command completes.
    }
}

#[cfg(windows)]
impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        if !self.job.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.job);
            }
            self.job = std::ptr::null_mut();
        }
    }
}

#[cfg(unix)]
struct ProcessTreeGuard {
    pgid: Option<libc::pid_t>,
}

#[cfg(unix)]
impl ProcessTreeGuard {
    fn attach(child: &tokio::process::Child) -> Self {
        Self {
            pgid: child.id().map(|id| id as libc::pid_t),
        }
    }

    fn kill_tree(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            if pgid > 0 {
                unsafe {
                    libc::killpg(pgid, libc::SIGKILL);
                }
            }
        }
    }

    fn disarm(&mut self) {
        self.pgid = None;
    }
}

#[cfg(unix)]
impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        self.kill_tree();
    }
}

async fn read_capped_pipe<R: AsyncRead + Unpin>(
    mut reader: R,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut captured = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let remaining = MAX_PIPE_CAPTURE_BYTES.saturating_sub(captured.len());
        if remaining > 0 {
            let take = remaining.min(n);
            captured.extend_from_slice(&buf[..take]);
            if take < n {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((captured, truncated))
}

fn decode_output_bytes(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[1] == 0 && bytes.len() % 2 == 0 {
        String::from_utf16_lossy(
            &bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

pub(super) async fn run(
    diagnostics: &Diagnostics,
    workspace: Option<&Path>,
    command: &str,
    cwd: Option<&Path>,
    timeout: Option<u64>,
    cancel: &CancellationToken,
    tracker: &std::sync::Mutex<TurnFileTracker>,
    sandbox: Option<&super::sandbox::Policy>,
) -> Result<String> {
    ensure!(!cancel.is_cancelled(), "请求已停止。");
    let trimmed = command.trim();
    ensure!(
        !trimmed.is_empty() && trimmed.len() <= MAX_SHELL_COMMAND_LEN && !trimmed.contains('\0'),
        "本机命令无效或超出长度限制。"
    );
    let cwd = file_path(
        diagnostics,
        cwd.unwrap_or_else(|| Path::new("")),
        workspace,
        false,
    )?;
    ensure!(cwd.is_dir(), "本机命令需要有效目录。");

    let component = if sandbox.is_some() {
        let path = super::sandbox::find(diagnostics)?;
        super::sandbox::probe(&path).await?;
        Some(path)
    } else { None };

    // Fast, zero-shell bounded path for simple file inspection/copy/delete commands.
    let mut process = if let Ok(tokens) = words(trimmed) {
        let args = &tokens[1..];
        let name = tokens[0].to_ascii_lowercase();
        let base = Some(cwd.as_path());
        let target = |text: &str| PathBuf::from(text);
        let apply = |action| {
            file_action(
                diagnostics,
                base,
                action,
                Some(&mut tracker.lock().unwrap()),
            )
        };
        match (name.as_str(), args) {
            ("ls" | "dir" | "get-childitem", []) => return apply(FileAction::List(Path::new(""))),
            ("ls" | "dir" | "get-childitem", [path]) if !path.starts_with('-') => {
                return apply(FileAction::List(&target(path)));
            }
            ("cat" | "type" | "get-content", [path]) if !path.starts_with('-') => {
                return apply(FileAction::Read(&target(path), None, None));
            }
            ("rg", [query, path]) if !query.starts_with('-') && !path.starts_with('-') => {
                return apply(FileAction::Search(&target(path), query));
            }
            ("cp" | "copy" | "copy-item", [source, destination])
                if !source.starts_with('-') && !destination.starts_with('-') =>
            {
                if sandbox.is_some() {
                    let src = file_path(diagnostics, &target(source), base, false)?;
                    let dst = file_path(diagnostics, &target(destination), base, true)?;
                    super::diagnostics::ensure_editable_path(&dst)?;
                    ensure!(src.is_file() && !dst.is_dir(), "复制仅支持普通文件。");
                    #[cfg(windows)]
                    ensure!(find_pwsh().is_some(), "沙箱文件命令需要 PowerShell 7。");
                    shell_at(&format!("Copy-Item -LiteralPath '{}' -Destination '{}' -ErrorAction Stop",
                        src.display().to_string().replace('\'', "''"), dst.display().to_string().replace('\'', "''")), true)
                } else {
                    return apply(FileAction::Copy(&target(source), &target(destination)));
                }
            }
            ("rm" | "del" | "remove-item", [path]) if !path.starts_with('-') => {
                if sandbox.is_some() {
                    let dst = file_path(diagnostics, &target(path), base, false)?;
                    super::diagnostics::ensure_editable_path(&dst)?;
                    ensure!(dst.is_file(), "删除仅支持普通文件。");
                    #[cfg(windows)]
                    ensure!(find_pwsh().is_some(), "沙箱文件命令需要 PowerShell 7。");
                    shell_at(&format!("Remove-Item -LiteralPath '{}' -ErrorAction Stop",
                        dst.display().to_string().replace('\'', "''")), true)
                } else {
                    return apply(FileAction::Delete(&target(path)));
                }
            }
            #[cfg(windows)]
            ("pwd" | "get-location", []) if sandbox.is_some() && find_pwsh().is_some() =>
                shell_at("(Get-Location).Path", true),
            ("pwd" | "get-location", []) => cwd_command(),
            ("python" | "rustc" | "cargo" | "node", [arg]) if readonly(trimmed) => {
                let path = executable(&name).context("未找到指定的本机工具。")?;
                let mut cmd = tokio::process::Command::new(path);
                if name == "python" {
                    cmd.args(["-I", "-S"]);
                }
                cmd.arg(arg);
                apply_no_window(&mut cmd);
                #[cfg(unix)]
                {
                    use std::os::unix::process::CommandExt;
                    cmd.as_std_mut().process_group(0);
                }
                cmd
            }
            ("git", _) if readonly(trimmed) => {
                let path = executable("git").context("未找到本机 git 工具。")?;
                let mut cmd = tokio::process::Command::new(path);
                cmd.args(["--no-pager", "-c", "core.fsmonitor=false", "-c", "core.untrackedCache=false"]);
                cmd.env("GIT_OPTIONAL_LOCKS", "0");
                cmd.arg(&args[0]);
                if matches!(args[0].as_str(), "diff" | "log" | "show") {
                    cmd.args(["--no-ext-diff", "--no-textconv"]);
                }
                cmd.args(&args[1..]);
                apply_no_window(&mut cmd);
                #[cfg(unix)]
                {
                    use std::os::unix::process::CommandExt;
                    cmd.as_std_mut().process_group(0);
                }
                cmd
            }
            ("where" | "which", [tool]) if readonly(trimmed) => {
                return match executable(tool) {
                    Some(found) => Ok(found.display().to_string()),
                    None => bail!("未找到指定的本机工具：{tool}"),
                };
            }
            _ => shell_at(trimmed, sandbox.is_some()),
        }
    } else {
        shell_at(trimmed, sandbox.is_some())
    };

    // Inherit the application's environment. Never load a workspace .env for PATH or proxies.
    let request = if let (Some(policy), Some(path)) = (sandbox, component) {
        let (helper, payload) = policy.wrap(&path, &process, &cwd, timeout.unwrap_or(30).clamp(1, 1800))?;
        process = helper;
        Some(payload)
    } else {
        process.current_dir(&cwd);
        None
    };
    process
        .stdin(if request.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = process.spawn().context("无法启动本机命令进程。")?;
    let mut tree_guard = ProcessTreeGuard::attach(&child);
    if let Some(payload) = request {
        use tokio::io::AsyncWriteExt;
        let mut input = child.stdin.take().context("无法连接沙箱组件。")?;
        tokio::select! {
            _ = cancel.cancelled() => bail!("请求已停止。"),
            result = tokio::time::timeout(Duration::from_secs(5), input.write_all(&payload)) =>
                result.context("沙箱请求超时。")??,
        }
    }
    let stdout_task = child
        .stdout
        .take()
        .map(|s| tokio::spawn(read_capped_pipe(s)));
    let stderr_task = child
        .stderr
        .take()
        .map(|s| tokio::spawn(read_capped_pipe(s)));

    let timeout = Duration::from_secs(timeout.unwrap_or(30).clamp(1, 1800));
    let wait_result = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            tree_guard.kill_tree();
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(t) = stdout_task { t.abort(); }
            if let Some(t) = stderr_task { t.abort(); }
            bail!("请求已停止。");
        }
        _ = tokio::time::sleep(timeout) => {
            tree_guard.kill_tree();
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(t) = stdout_task { t.abort(); }
            if let Some(t) = stderr_task { t.abort(); }
            bail!("本机命令执行超时。");
        }
        status = child.wait() => status?,
    };
    tree_guard.disarm();

    let (stdout_bytes, out_trunc) = match stdout_task {
        Some(task) => task.await.unwrap_or_else(|_| Ok((Vec::new(), false)))?,
        None => (Vec::new(), false),
    };
    let (stderr_bytes, err_trunc) = match stderr_task {
        Some(task) => task.await.unwrap_or_else(|_| Ok((Vec::new(), false)))?,
        None => (Vec::new(), false),
    };

    let mut text = decode_output_bytes(&stdout_bytes);
    if sandbox.is_some() && wait_result.code() == Some(125) && stdout_bytes.is_empty() {
        if let Ok(error) = serde_json::from_slice::<serde_json::Value>(&stderr_bytes) {
            if error["protocol"] == 1 {
                if let Some(message) = error["sandboxError"].as_str() {
                    bail!("内核沙箱执行失败。{}", redact(message).chars().take(1024).collect::<String>());
                }
            }
        }
    }
    let stderr_text = decode_output_bytes(&stderr_bytes);
    if !stderr_text.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&stderr_text);
    }
    let redacted = redact(&text);
    let char_count = redacted.chars().count();
    let mut final_text: String = redacted.chars().take(24_000).collect();
    if out_trunc || err_trunc || char_count > 24_000 {
        final_text.push_str("\n...[输出已截断]");
    }
    ensure!(
        wait_result.success(),
        "本机命令失败（{}）。{}",
        wait_result,
        final_text
    );
    Ok(final_text)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readonly_classification_rejects_shell_syntax_and_unapproved_flags() {
        for cmd in [
            "pwd|cat",
            "ls > out",
            "pwd && ls",
            "pwd;ls",
            "ls \x60pwd\x60",
            "ls $(pwd)",
            "ls %HOME%",
            "ls !PATH!",
            "python script.py",
            "git -c alias.x=!foo x",
            "cat \"unclosed",
        ] {
            assert!(!readonly(cmd), "{cmd}");
        }
        assert!(readonly("cat \"project notes.txt\""));
        assert!(readonly("rustc --version"));
        assert!(readonly("git status --short --branch"));
        assert!(readonly("git log --oneline -n 5"));
        assert!(readonly("where cargo"));
        assert!(!readonly("git diff --output=leak.txt"));
        assert!(!readonly("git status && echo pwn"));
        assert!(!readonly("rm notes.txt"));
    }

    #[tokio::test]
    async fn general_shell_requires_approval_in_smart_and_runs_utf8_and_pipes_when_approved() -> Result<()> {
        use crate::ai::{Approval, Permission, Skills, ToolContext, ToolRequest};
        let temp =
            tempfile::tempdir_in(std::env::var_os("WCS_TEST_ROOT").context("isolated test root")?)?;
        let root = dunce::canonicalize(temp.path())?;
        let workspace = root.join("workspace");
        fs::create_dir(&workspace)?;
        let diagnostics = Diagnostics::new(
            root.join("install"),
            root.join("data"),
            root.join("plugins"),
            root.join("logs"),
        );
        let context = ToolContext {
            diagnostics,
            workspace: Some(dunce::canonicalize(&workspace)?),
            devices: None,
            references: Vec::new(),
        };
        let tracker = std::sync::Mutex::new(TurnFileTracker::default());
        let cancel = CancellationToken::new();
        let skills = Skills::default();
        let shell_cmd = if cfg!(windows) {
            "Write-Output '你好_PortCanvas' | ForEach-Object { $_ + '_OK' }"
        } else {
            "printf '你好_PortCanvas' | sed 's/$/_OK/'"
        };
        let req = ToolRequest::RunLocalCommand {
            command: shell_cmd.into(),
            cwd: None,
            timeout_seconds: Some(15),
        };
        assert_eq!(req.approval(Permission::Smart), Approval::Required);
        assert_eq!(req.approval(Permission::Full), Approval::Automatic);
        assert!(req
            .execute_local(&context, &skills, Permission::Smart, false, &tracker, &cancel)
            .await
            .is_err());
        let out = req
            .execute_local(&context, &skills, Permission::Smart, true, &tracker, &cancel)
            .await?;
        assert!(out.contains("你好_PortCanvas_OK"), "unexpected output: {out}");
        Ok(())
    }

    #[tokio::test]
    async fn general_shell_cancellation_kills_grandchild_process_tree() -> Result<()> {
        use crate::ai::{Permission, Skills, ToolContext, ToolRequest};
        let temp =
            tempfile::tempdir_in(std::env::var_os("WCS_TEST_ROOT").context("isolated test root")?)?;
        let root = dunce::canonicalize(temp.path())?;
        let workspace = root.join("workspace");
        fs::create_dir(&workspace)?;
        let pid_file = workspace.join("grandchild.pid");
        let diagnostics = Diagnostics::new(
            root.join("install"),
            root.join("data"),
            root.join("plugins"),
            root.join("logs"),
        );
        let context = ToolContext {
            diagnostics,
            workspace: Some(dunce::canonicalize(&workspace)?),
            devices: None,
            references: Vec::new(),
        };
        let tracker = std::sync::Mutex::new(TurnFileTracker::default());
        let cancel = CancellationToken::new();
        let skills = Skills::default();

        // Spawn a shell that starts a sleeping grandchild process and writes the grandchild PID.
        let pid_path = pid_file.display().to_string();
        let command = if cfg!(windows) {
            format!(
                "$p = Start-Process -FilePath 'cmd.exe' -ArgumentList '/c ping -n 30 127.0.0.1 >nul' -WindowStyle Hidden -PassThru; Set-Content -Path '{}' -Value $p.Id; Wait-Process -Id $p.Id",
                pid_path.replace('\'', "''")
            )
        } else {
            format!(
                "sleep 30 & echo $! > '{}' ; wait",
                pid_path.replace('\'', "'\\''")
            )
        };
        let req = ToolRequest::RunLocalCommand {
            command,
            cwd: None,
            timeout_seconds: Some(30),
        };

        let cancel_trigger = cancel.clone();
        let pid_watch = pid_file.clone();
        let watcher = tokio::spawn(async move {
            for _ in 0..100 {
                if let Ok(content) = fs::read_to_string(&pid_watch) {
                    if let Ok(pid) = content.trim().parse::<u32>() {
                        cancel_trigger.cancel();
                        return Some(pid);
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            cancel_trigger.cancel();
            None
        });

        let res = req
            .execute_local(&context, &skills, Permission::Full, true, &tracker, &cancel)
            .await;
        assert!(res.is_err(), "expected cancellation error");
        let child_pid = watcher.await?.context("grandchild PID file was not written")?;

        // Give OS a brief moment to finalize process termination and verify grandchild is dead.
        tokio::time::sleep(Duration::from_millis(250)).await;
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
            use windows_sys::Win32::System::Threading::{
                GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            };
            unsafe {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, child_pid);
                if !handle.is_null() {
                    let mut code: u32 = 0;
                    let ok = GetExitCodeProcess(handle, &mut code);
                    CloseHandle(handle);
                    assert!(
                        ok == 0 || code != STILL_ACTIVE as u32,
                        "grandchild PID {child_pid} still active after tree cancel!"
                    );
                }
            }
        }
        #[cfg(unix)]
        {
            let alive = unsafe { libc::kill(child_pid as libc::pid_t, 0) == 0 };
            assert!(!alive, "grandchild PID {child_pid} still active after killpg!");
        }
        Ok(())
    }

    #[tokio::test]
    async fn cross_workspace_tools_keep_undo_and_reject_protected_or_unapproved_edits() -> Result<()>
    {
        use crate::ai::{Approval, Permission, Skills, ToolContext, ToolRequest};
        let temp =
            tempfile::tempdir_in(std::env::var_os("WCS_TEST_ROOT").context("isolated test root")?)?;
        let root = dunce::canonicalize(temp.path())?;
        let workspace = root.join("workspace");
        let other = root.join("other");
        let private = root.join("private");
        for folder in [&workspace, &other, &private] {
            fs::create_dir(folder)?;
        }
        let fixture = other.join("file.txt");
        fs::write(&fixture, "original")?;
        let diagnostics = Diagnostics::new(
            root.join("install"),
            root.join("data"),
            root.join("plugins"),
            root.join("logs"),
        );
        let context = ToolContext {
            diagnostics,
            workspace: Some(std::fs::canonicalize(workspace)?),
            devices: None,
            references: Vec::new(),
        };
        let tracker = std::sync::Mutex::new(TurnFileTracker::default());
        let cancel = CancellationToken::new();
        let skills = Skills::default();
        let read = ToolRequest::ReadLocalFile {
            path: fixture.clone(),
            start_line: None,
            lines: None,
        };
        assert_eq!(read.approval(Permission::Smart), Approval::Automatic);
        assert_eq!(
            read.execute_local(
                &context,
                &skills,
                Permission::Smart,
                false,
                &tracker,
                &cancel
            )
            .await?,
            "1: original"
        );
        let edit = ToolRequest::EditLocalFile {
            path: fixture.clone(),
            old: "original".into(),
            new: "changed".into(),
        };
        assert_eq!(edit.approval(Permission::Smart), Approval::Required);
        assert!(edit
            .execute_local(
                &context,
                &skills,
                Permission::Smart,
                false,
                &tracker,
                &cancel
            )
            .await
            .is_err());
        edit.execute_local(
            &context,
            &skills,
            Permission::Smart,
            true,
            &tracker,
            &cancel,
        )
        .await?;
        assert_eq!(fs::read_to_string(&fixture)?, "changed");
        context.revert_file_changes(&tracker.lock().unwrap().changes())?;
        assert_eq!(fs::read_to_string(&fixture)?, "original");
        let protected = ToolRequest::WriteLocalFile {
            path: private.join("example.txt"),
            content: "blocked".into(),
        };
        assert!(protected
            .execute_local(&context, &skills, Permission::Full, true, &tracker, &cancel)
            .await
            .is_err());
        cancel.cancel();
        assert!(read
            .execute_local(
                &context,
                &skills,
                Permission::Full,
                false,
                &tracker,
                &cancel
            )
            .await
            .is_err());
        Ok(())
    }

    #[test]
    fn protected_paths_are_rejected_before_io() {
        for path in [
            ".ssh/id_rsa",
            "private/updater/key",
            ".env.production",
            "browser/Cookies",
            "my-key.pem",
        ] {
            assert!(check_path(Path::new(path)).is_err(), "{path}");
        }
        assert!(check_path(Path::new("ordinary.rs")).is_ok());
    }

    #[tokio::test]
    async fn loosened_limits_support_nested_write_large_streaming_read_and_binary_copy() -> Result<()> {
        use crate::ai::{Permission, Skills, ToolContext, ToolRequest};
        let temp =
            tempfile::tempdir_in(std::env::var_os("WCS_TEST_ROOT").context("isolated test root")?)?;
        let root = dunce::canonicalize(temp.path())?;
        let workspace = root.join("workspace");
        fs::create_dir(&workspace)?;
        let diagnostics = Diagnostics::new(
            root.join("install"),
            root.join("data"),
            root.join("plugins"),
            root.join("logs"),
        );
        let context = ToolContext {
            diagnostics,
            workspace: Some(dunce::canonicalize(&workspace)?),
            devices: None,
            references: Vec::new(),
        };
        let tracker = std::sync::Mutex::new(TurnFileTracker::default());
        let cancel = CancellationToken::new();
        let skills = Skills::default();

        // 1. Nested missing parent dirs auto-created on write_local_file
        let nested = root.join("deep/a/b/note.txt");
        ToolRequest::WriteLocalFile {
            path: nested.clone(),
            content: "nested-ok".into(),
        }
        .execute_local(&context, &skills, Permission::Full, true, &tracker, &cancel)
        .await?;
        assert_eq!(fs::read_to_string(&nested)?, "nested-ok");

        // 2. Streaming read_local_file succeeds on >300 KiB file & truncates >600 KiB single line
        let big_log = root.join("big.log");
        let mut log_body = String::new();
        for i in 1..=6000 {
            log_body.push_str(&format!("log line {i:05} — payload padding 0123456789abcdef0123456789abcdef\n"));
        }
        fs::write(&big_log, &log_body)?;
        assert!(fs::metadata(&big_log)?.len() > 300 * 1024);
        let tail = ToolRequest::ReadLocalFile {
            path: big_log.clone(),
            start_line: Some(5995),
            lines: Some(6),
        }
        .execute_local(&context, &skills, Permission::Smart, false, &tracker, &cancel)
        .await?;
        assert!(tail.contains("5995: log line 05995"), "tail={tail}");
        assert!(tail.contains("6000: log line 06000"), "tail={tail}");

        let minified = root.join("minified.js");
        let huge_line = format!("var a='{}';\nsecond line\n", "x".repeat(600 * 1024));
        fs::write(&minified, &huge_line)?;
        let mini_out = ToolRequest::ReadLocalFile {
            path: minified,
            start_line: Some(1),
            lines: Some(2),
        }
        .execute_local(&context, &skills, Permission::Smart, false, &tracker, &cancel)
        .await?;
        assert!(mini_out.contains("...[line truncated]"), "mini_out len={}", mini_out.len());

        // 3. Binary copy_local_path works (with auto-created destination parent dir)
        let bin_src = root.join("sample.bin");
        let bin_dst = root.join("copied/dir/sample.bin");
        let bin_bytes: Vec<u8> = vec![0x89, 0x50, 0x4E, 0x47, 0x00, 0xFF, 0x42, 0x00];
        fs::write(&bin_src, &bin_bytes)?;
        let copy_msg = ToolRequest::CopyLocalPath {
            source: bin_src,
            destination: bin_dst.clone(),
        }
        .execute_local(&context, &skills, Permission::Full, true, &tracker, &cancel)
        .await?;
        assert!(copy_msg.contains("Copied"), "copy_msg={copy_msg}");
        assert_eq!(fs::read(&bin_dst)?, bin_bytes);
        Ok(())
    }
}
