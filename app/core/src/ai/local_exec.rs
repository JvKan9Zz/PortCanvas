//! Bounded local operations. User-supplied command text does not go to a shell parser.
use super::{
    diagnostics::{ensure_readable, is_link, redact, scoped_path},
    diff::{replace_unique, TurnFileTracker},
    Diagnostics,
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const MAX_FILE: u64 = 128 * 1024;
const MAX_ENTRIES: usize = 2_000;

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
        let leaf = safe.file_name().context("本机路径缺少文件名。")?;
        dunce::canonicalize(safe.parent().context("本机路径缺少目录。")?)?.join(leaf)
    };
    check_path(&safe)?;
    Ok(safe)
}

fn file_path(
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
        "请选择不超过 128 KiB 的普通文本文件。"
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
            let text = redact(&read(&path(input, false)?)?);
            let start = start.unwrap_or(1).max(1);
            return Ok(text
                .lines()
                .enumerate()
                .skip(start - 1)
                .take(lines.unwrap_or(100).min(400))
                .map(|(n, line)| format!("{}: {line}", n + 1))
                .collect::<Vec<_>>()
                .join("\n"));
        }
        FileAction::Search(root, query) => return search(&path(root, false)?, diagnostics, query),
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
            let text = read(&target)?;
            (target, Some(replace_unique(text, old, new)?))
        }
        FileAction::Delete(to) => (path(to, false)?, None),
        _ => bail!("此操作不会改变文件。"),
    };
    if target.exists() {
        read(&target)?;
    }
    if let Some(text) = &value {
        ensure!(
            text.len() <= MAX_FILE as usize && !text.contains('\0'),
            "写入仅支持不超过 128 KiB 的 UTF-8 文本。"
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
                "python" | "rustc" | "cargo" => value == "--version",
                "node" => value == "--version" || value == "-v",
                _ => false,
            }
        }
        [name, query, path] if name == "rg" => !query.starts_with('-') && !path.starts_with('-'),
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

fn cwd_command() -> tokio::process::Command {
    if cfg!(windows) {
        let pwsh = PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe");
        if let Some(path) = pwsh
            .is_file()
            .then_some(pwsh)
            .or_else(|| executable("pwsh"))
        {
            let mut command = tokio::process::Command::new(path);
            command.args(["-NoProfile", "-NonInteractive", "-Command", "$PSStyle.OutputRendering='PlainText'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new(); (Get-Location).Path"]);
            command
        } else {
            let root = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
            let mut command = tokio::process::Command::new(root.join("System32/cmd.exe"));
            command.args(["/d", "/u", "/c", "cd"]);
            command
        }
    } else {
        let mut command = if Path::new("/bin/zsh").is_file() {
            let mut cmd = tokio::process::Command::new("/bin/zsh");
            cmd.arg("-f");
            cmd
        } else {
            tokio::process::Command::new("/bin/sh")
        };
        command.args(["-lc", "pwd"]);
        command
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
) -> Result<String> {
    ensure!(!cancel.is_cancelled(), "请求已停止。");
    let cwd = file_path(
        diagnostics,
        cwd.unwrap_or_else(|| Path::new("")),
        workspace,
        false,
    )?;
    ensure!(cwd.is_dir(), "本机命令需要有效目录。");
    let tokens = words(command)?;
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
        ("ls" | "dir" | "get-childitem", [path]) => return apply(FileAction::List(&target(path))),
        ("cat" | "type" | "get-content", [path]) => {
            return apply(FileAction::Read(&target(path), None, None))
        }
        ("rg", [query, path]) => return apply(FileAction::Search(&target(path), query)),
        ("cp" | "copy" | "copy-item", [source, destination]) => {
            return apply(FileAction::Copy(&target(source), &target(destination)))
        }
        ("rm" | "del" | "remove-item", [path]) => return apply(FileAction::Delete(&target(path))),
        _ => {}
    }
    let mut process = match (name.as_str(), args) {
        ("pwd" | "get-location", []) => cwd_command(),
        ("python" | "rustc" | "cargo" | "node", [arg]) if readonly(command) => {
            let path = executable(&name).context("未找到指定的本机工具。")?;
            let mut process = tokio::process::Command::new(path);
            if name == "python" {
                process.args(["-I", "-S"]);
            }
            process.arg(arg);
            process
        }
        _ => bail!("该命令没有受控执行入口，请使用本机文件工具或直接在终端运行。"),
    };
    process.current_dir(cwd).kill_on_drop(true);
    let timeout = Duration::from_secs(timeout.unwrap_or(30).clamp(1, 300));
    let output = tokio::select! {
        biased;
        _ = cancel.cancelled() => bail!("请求已停止。"),
        result = tokio::time::timeout(timeout, process.output()) => result.context("本机命令执行超时。")??,
    };
    let decode = |bytes: &[u8]| {
        if bytes.get(1) == Some(&0) {
            String::from_utf16_lossy(
                &bytes
                    .chunks_exact(2)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .collect::<Vec<_>>(),
            )
        } else {
            String::from_utf8_lossy(bytes).into_owned()
        }
    };
    let mut text = decode(&output.stdout);
    text.push_str(&decode(&output.stderr));
    let text: String = redact(&text).chars().take(12_000).collect();
    ensure!(
        output.status.success(),
        "本机命令失败（{}）。{text}",
        output.status
    );
    Ok(text)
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
        assert!(!readonly("rm notes.txt"));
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
}
