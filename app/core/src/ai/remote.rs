use super::{
    diff::{replace_unique, sha256_hex},
    line_diff, redact, Approval, FileChange, FileChangeKind, Permission, RemoteDeviceIdentity,
    ToolContext, ToolRequest, TurnFileTracker,
};
use crate::{session::DeviceManager, ssh::SshConnection};
use anyhow::{bail, ensure, Context, Result};
use russh_sftp::{
    client::{error::Error as SftpError, SftpSession},
    protocol::{OpenFlags, StatusCode},
};
use serde_json::json;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

const MAX_REMOTE_TEXT_BYTES: usize = 4 * 1024 * 1024;
const MAX_REMOTE_TRANSFER_BYTES: usize = 16 * 1024 * 1024;
const MAX_REMOTE_SNAPSHOT_BYTES: usize = 256 * 1024;

pub fn is_forbidden_linux_system_path(path: &str) -> bool {
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let Some(first) = parts.first().copied() else {
        return true;
    };
    matches!(
        first,
        "etc" | "usr" | "bin" | "sbin" | "lib" | "lib32" | "lib64" | "boot" | "sys" | "proc" | "dev"
    )
}

pub fn is_remote_match_program(path: &str) -> bool {
    path.split(['/', '\\']).any(|part| {
        part.trim_end_matches([' ', '.'])
            .eq_ignore_ascii_case("match_program")
    })
}

fn contains_private_key(bytes: &[u8]) -> bool {
    bytes
        .windows(b"PRIVATE KEY".len())
        .any(|window| window.eq_ignore_ascii_case(b"PRIVATE KEY"))
}

fn posix_parent(path: &str) -> Result<String> {
    let trimmed = path.trim_end_matches('/');
    let index = trimmed.rfind('/').context("远端路径无效。")?;
    if index == 0 {
        Ok("/".into())
    } else {
        Ok(trimmed[..index].to_owned())
    }
}

fn is_sftp_not_found(err: &SftpError) -> bool {
    matches!(err, SftpError::Status(status) if status.status_code == StatusCode::NoSuchFile)
}

pub fn resolve_remote_path(
    folder: Option<&RemoteFolder>,
    path: &str,
    for_mutation: bool,
) -> Result<String> {
    ensure!(
        !path.is_empty() && !path.chars().any(char::is_control) && !path.contains('\\'),
        "请选择有效的远端路径。"
    );
    let target = if path.starts_with('/') {
        let trimmed = path.trim_end_matches('/');
        let normalized = if trimmed.is_empty() { "/" } else { trimmed };
        if for_mutation {
            ensure!(
                !is_forbidden_linux_system_path(normalized),
                "禁止修改或删除远端 Linux 系统关键目录。"
            );
        }
        ensure!(
            normalized != "/" && allowed_parts(&normalized[1..]),
            "请提供合法的非敏感远端路径。"
        );
        normalized.to_owned()
    } else {
        let folder = folder.context("请先在文件页打开已连接设备的文件夹，或提供远端绝对路径。")?;
        ensure!(
            allowed_parts(path),
            "请使用所选设备文件夹内的相对路径。"
        );
        let full = format!("{}/{path}", folder.root);
        if for_mutation {
            ensure!(
                !is_forbidden_linux_system_path(&full),
                "禁止修改或删除远端 Linux 系统关键目录。"
            );
        }
        full
    };
    Ok(target)
}

enum RemoteRead<'a> {
    List,
    Lines { start: usize, count: usize },
    Search(&'a str),
    Preview { old: &'a str, new: &'a str },
}

#[derive(Clone)]
pub struct RemoteFolder {
    generation: u64,
    root: String,
}

impl RemoteFolder {
    pub fn new(generation: u64, root: &str) -> Option<Self> {
        let root = root.trim_end_matches('/');
        (root.starts_with('/') && allowed_parts(&root[1..])).then(|| Self {
            generation,
            root: root.to_owned(),
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub async fn execute(
        &self,
        devices: &DeviceManager,
        request: &ToolRequest,
        permission: Permission,
        approved: bool,
        cancel: &CancellationToken,
    ) -> Result<String> {
        execute_remote_read(devices, Some(self), request, permission, approved, cancel).await
    }
}

pub(crate) async fn execute_remote_read(
    devices: &DeviceManager,
    folder: Option<&RemoteFolder>,
    request: &ToolRequest,
    permission: Permission,
    approved: bool,
    cancel: &CancellationToken,
) -> Result<String> {
    ensure!(
        approved || request.approval_with_remote(permission, folder) == Approval::Automatic,
        "此工具须经批准后执行。"
    );
    let (path, operation) = match request {
        ToolRequest::ListRemoteFiles { path } => (path.as_str(), RemoteRead::List),
        ToolRequest::ReadRemoteFile {
            path,
            start_line,
            lines,
        } => (
            path.as_str(),
            RemoteRead::Lines { start: start_line.unwrap_or(1), count: lines.unwrap_or(200) },
        ),
        ToolRequest::SearchRemoteFile { path, query } => {
            ensure!(!query.is_empty() && query.len() <= 1024, "请输入 1–1024 字节的搜索词。");
            (path.as_str(), RemoteRead::Search(query))
        }
        ToolRequest::PreviewRemoteEdit { path, old, new } => {
            ensure!(!path.is_empty() && !path.chars().any(char::is_control), "请选择有效的远端文件。");
            ensure!(!old.is_empty(), "请提供要替换的原文。");
            ensure!(
                old.len() <= 512 * 1024 && new.len() <= 512 * 1024 && !old.contains('\0') && !new.contains('\0'),
                "请选择 512 KiB 以内的文本改动。"
            );
            (path.as_str(), RemoteRead::Preview { old, new })
        }
        _ => anyhow::bail!("该工具不用于访问远端文件。"),
    };
    let (generation, connection) = devices.connection_with_generation()?;
    let (check_root, resolved_target) = if path.is_empty() {
        if let Some(folder) = folder {
            ensure!(
                generation == folder.generation,
                "设备连接已变化，请重新选择设备文件夹。"
            );
            (Some(folder.root.clone()), Some(folder.root.clone()))
        } else {
            ensure!(
                matches!(operation, RemoteRead::List),
                "请提供远端文件路径，或先在文件页打开设备文件夹。"
            );
            (None, None)
        }
    } else if path.starts_with('/') {
        let target = resolve_remote_path(folder, path, false)?;
        (None, Some(target))
    } else {
        let folder = folder.context("请提供远端绝对路径，或先在文件页打开已连接设备的文件夹。")?;
        ensure!(
            generation == folder.generation,
            "设备连接已变化，请重新选择设备文件夹。"
        );
        ensure!(
            allowed_parts(path),
            "请使用所选设备文件夹内的相对路径。"
        );
        (Some(folder.root.clone()), Some(format!("{}/{path}", folder.root)))
    };
    let read = async {
        let session = connection.sftp().await?;
        let result = async {
            let target = match resolved_target {
                Some(target) => {
                    if let Some(root) = check_root.as_deref() {
                        let canonical_root = session.canonicalize(root).await?;
                        ensure!(canonical_root == root, "无法操作链接路径。");
                    }
                    let canonical_target = session.canonicalize(target.as_str()).await?;
                    ensure!(canonical_target == target, "无法操作链接路径。");
                    target
                }
                None => {
                    let home = session.canonicalize(".").await?;
                    let trimmed = home.trim_end_matches('/');
                    ensure!(
                        trimmed.starts_with('/') && (trimmed.len() == 1 || allowed_parts(&trimmed[1..])),
                        "无法解析远端主目录。"
                    );
                    trimmed.to_owned()
                }
            };
            let metadata = session.symlink_metadata(target.as_str()).await?;
            if !matches!(operation, RemoteRead::List) {
                ensure!(metadata.file_type().is_file(), "请选择远端普通文件。");
                let mut bytes = Vec::new();
                let file = session.open(target.as_str()).await?;
                let mut file = BufReader::new(file).take(MAX_REMOTE_TEXT_BYTES as u64 + 1);
                file.read_to_end(&mut bytes).await?;
                ensure!(bytes.len() <= MAX_REMOTE_TEXT_BYTES, "远端文件超过 4 MiB。");
                let text =
                    std::str::from_utf8(&bytes).context("请选择 UTF-8 编码的远端文本文件。")?;
                ensure!(!text.contains('\0'), "请选择远端文本文件。");
                if let RemoteRead::Preview { old, new } = operation {
                    return preview_edit(path, text, old, new);
                }
                let text = redact(text);
                let output = match operation {
                    RemoteRead::Lines { start, count } => text.lines()
                        .skip(start.max(1) - 1).take(count.clamp(1, 2000))
                        .collect::<Vec<_>>().join("\n"),
                    RemoteRead::Search(query) => text.lines().enumerate()
                        .filter(|(_, line)| line.contains(query)).take(500)
                        .map(|(index, line)| format!("{} | {line}", index + 1))
                        .collect::<Vec<_>>().join("\n"),
                    RemoteRead::List | RemoteRead::Preview { .. } => unreachable!(),
                };
                Ok(output.chars().take(256 * 1024).collect())
            } else {
                ensure!(metadata.is_dir(), "请选择远端文件夹。");
                let names: Vec<_> = session
                    .read_dir(target.as_str())
                    .await?
                    .filter_map(|entry| {
                        let name = entry.file_name();
                        (allowed_parts(&name) && !entry.file_type().is_symlink())
                            .then_some(name)
                    })
                    .take(1000)
                    .collect();
                Ok(redact(&names.join("\n")))
            }
        }
        .await;
        let _ = session.close().await;
        result
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => anyhow::bail!("请求已停止。"),
        result = tokio::time::timeout(Duration::from_secs(30), read) => result.context("读取设备文件超时。")?,
    }?;
    ensure!(
        devices.generation() == generation,
        "设备连接已变化，请重新选择设备文件夹。"
    );
    Ok(result)
}

fn preview_edit(path: &str, before: &str, old: &str, new: &str) -> Result<String> {
    ensure!(redact(before) == before, "含敏感信息的文件无法生成改动预览。");
    let after = replace_unique(before.to_owned(), old, new)?;
    ensure!(redact(&after) == after, "含敏感信息的内容无法生成改动预览。");
    let (_, _, hunks) = line_diff(before, &after)?;
    if hunks.is_empty() {
        return Ok("拟议内容与远端文件相同。".into());
    }
    let output = format!("远端改动预览，文件未修改。\n--- a/{path}\n+++ b/{path}\n{hunks}");
    ensure!(output.len() <= 256 * 1024, "改动预览超过 256 KiB，请缩小改动范围。");
    Ok(output)
}

async fn sftp_read_bytes(session: &SftpSession, target: &str, max_bytes: usize) -> Result<Vec<u8>> {
    let canonical = session.canonicalize(target).await?;
    ensure!(canonical == target, "无法操作链接路径。");
    let meta = session.symlink_metadata(target).await?;
    ensure!(meta.file_type().is_file(), "请选择远端普通文件。");
    let mut bytes = Vec::new();
    let file = session.open(target).await?;
    let mut reader = BufReader::new(file).take((max_bytes + 1) as u64);
    reader.read_to_end(&mut bytes).await?;
    ensure!(bytes.len() <= max_bytes, "远端文件超过允许的大小上限。");
    Ok(bytes)
}

async fn sftp_write_bytes(session: &SftpSession, target: &str, bytes: &[u8]) -> Result<()> {
    ensure!(
        !is_forbidden_linux_system_path(target),
        "禁止修改或删除远端 Linux 系统关键目录。"
    );
    let parent = posix_parent(target)?;
    let canonical_parent = session.canonicalize(parent.as_str()).await?;
    ensure!(canonical_parent == parent, "无法操作链接目录。");
    ensure!(
        !is_forbidden_linux_system_path(&canonical_parent) || canonical_parent == "/",
        "禁止修改或删除远端 Linux 系统关键目录。"
    );
    match session.symlink_metadata(target).await {
        Ok(meta) => {
            ensure!(meta.file_type().is_file(), "请选择远端普通文件。");
            let canonical_target = session.canonicalize(target).await?;
            ensure!(canonical_target == target, "无法操作链接路径。");
            ensure!(
                !is_forbidden_linux_system_path(&canonical_target),
                "禁止修改或删除远端 Linux 系统关键目录。"
            );
        }
        Err(err) if is_sftp_not_found(&err) => {}
        Err(err) => return Err(err.into()),
    }
    let mut file = session
        .open_with_flags(
            target,
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
        )
        .await?;
    file.write_all(bytes).await?;
    file.flush().await?;
    file.shutdown().await?;
    Ok(())
}

fn verified_device_identity(connection: &SshConnection) -> Result<RemoteDeviceIdentity> {
    let identity = RemoteDeviceIdentity {
        address: connection.profile.address(),
        username: connection.profile.username.clone(),
        host_fingerprint: connection.host_fingerprint.clone(),
    };
    ensure!(identity.is_complete(), "当前远端连接缺少已验证的设备身份。");
    Ok(identity)
}

pub(crate) async fn execute_remote_control(
    devices: &DeviceManager,
    folder: Option<&RemoteFolder>,
    workspace: Option<&ToolContext>,
    request: &ToolRequest,
    approved: bool,
    tracker: Option<&Arc<Mutex<TurnFileTracker>>>,
    cancel: &CancellationToken,
) -> Result<String> {
    let (generation, connection) = devices.connection_with_generation()?;
    let device_identity = verified_device_identity(&connection)?;
    if let Some(folder) = folder {
        if !matches!(
            request,
            ToolRequest::WriteRemoteFile { path, .. }
                | ToolRequest::EditRemoteFile { path, .. }
                | ToolRequest::DeleteRemoteFile { path }
                if path.starts_with('/')
        ) && !matches!(
            request,
            ToolRequest::UploadRemoteFile { remote_path, .. }
                | ToolRequest::DownloadRemoteFile { remote_path, .. }
                if remote_path.starts_with('/')
        ) {
            ensure!(
                generation == folder.generation,
                "设备连接已变化，请重新选择设备文件夹。"
            );
        }
    }

    let operation = async {
        match request {
            ToolRequest::WriteRemoteFile { path, content } => {
                let target = resolve_remote_path(folder, path, true)?;
                ensure!(
                    approved || !is_remote_match_program(&target),
                    "比赛程序目录中的改动须经批准。"
                );
                ensure!(
                    content.len() <= MAX_REMOTE_TEXT_BYTES && !content.contains('\0'),
                    "远端写入内容须为 4 MiB 以内的文本。"
                );
                ensure!(
                    redact(content) == *content && !contains_private_key(content.as_bytes()),
                    "禁止写入包含敏感凭据或私钥的内容。"
                );
                let session = connection.sftp().await?;
                let res = async {
                    let before = match session.symlink_metadata(target.as_str()).await {
                        Ok(meta) => {
                            ensure!(meta.file_type().is_file(), "请选择远端普通文件。");
                            let bytes =
                                sftp_read_bytes(&session, &target, MAX_REMOTE_TEXT_BYTES).await?;
                            let text = String::from_utf8(bytes)
                                .context("远端原文件不是 UTF-8 文本，无法安全覆盖。")?;
                            ensure!(
                                redact(&text) == text && !contains_private_key(text.as_bytes()),
                                "含敏感信息的远端文件禁止通过助手覆盖。"
                            );
                            Some(text)
                        }
                        Err(err) if is_sftp_not_found(&err) => None,
                        Err(err) => return Err(err.into()),
                    };
                    sftp_write_bytes(&session, &target, content.as_bytes()).await?;
                    if let Some(tracker) = tracker {
                        tracker.lock().unwrap().record_remote(
                            device_identity.clone(),
                            &target,
                            before.as_deref(),
                            Some(content),
                        );
                    }
                    Ok("远端文件已保存。".to_owned())
                }
                .await;
                let _ = session.close().await;
                res
            }
            ToolRequest::EditRemoteFile { path, old, new } => {
                let target = resolve_remote_path(folder, path, true)?;
                ensure!(
                    approved || !is_remote_match_program(&target),
                    "比赛程序目录中的改动须经批准。"
                );
                ensure!(!old.is_empty(), "请提供要替换的原文。");
                ensure!(
                    old.len() <= MAX_REMOTE_TEXT_BYTES
                        && new.len() <= MAX_REMOTE_TEXT_BYTES
                        && !old.contains('\0')
                        && !new.contains('\0'),
                    "远端编辑内容须为 4 MiB 以内的文本。"
                );
                ensure!(
                    redact(new) == *new && !contains_private_key(new.as_bytes()),
                    "禁止写入包含敏感凭据或私钥的内容。"
                );
                let session = connection.sftp().await?;
                let res = async {
                    let bytes = sftp_read_bytes(&session, &target, MAX_REMOTE_TEXT_BYTES).await?;
                    let before = String::from_utf8(bytes)
                        .context("请选择 UTF-8 编码的远端文本文件。")?;
                    ensure!(!before.contains('\0'), "请选择远端文本文件。");
                    ensure!(
                        redact(&before) == before && !contains_private_key(before.as_bytes()),
                        "含敏感信息的远端文件禁止通过助手编辑。"
                    );
                    let revised = replace_unique(before.clone(), old, new)?;
                    ensure!(
                        revised.len() <= MAX_REMOTE_TEXT_BYTES
                            && redact(&revised) == revised
                            && !contains_private_key(revised.as_bytes()),
                        "替换后的内容超过限制或包含敏感凭据。"
                    );
                    sftp_write_bytes(&session, &target, revised.as_bytes()).await?;
                    if let Some(tracker) = tracker {
                        tracker.lock().unwrap().record_remote(
                            device_identity.clone(),
                            &target,
                            Some(&before),
                            Some(&revised),
                        );
                    }
                    Ok("远端文件已更新。".to_owned())
                }
                .await;
                let _ = session.close().await;
                res
            }
            ToolRequest::DeleteRemoteFile { path } => {
                let target = resolve_remote_path(folder, path, true)?;
                ensure!(approved, "删除远端文件须经明确批准。");
                let session = connection.sftp().await?;
                let res = async {
                    let canonical = session.canonicalize(target.as_str()).await?;
                    ensure!(canonical == target, "无法删除链接路径。");
                    ensure!(
                        !is_forbidden_linux_system_path(&canonical),
                        "禁止修改或删除远端 Linux 系统关键目录。"
                    );
                    let meta = session.symlink_metadata(target.as_str()).await?;
                    ensure!(meta.file_type().is_file(), "仅支持删除远端普通文件。");
                    let before = if meta.len() <= MAX_REMOTE_SNAPSHOT_BYTES as u64 {
                        sftp_read_bytes(&session, &target, MAX_REMOTE_SNAPSHOT_BYTES)
                            .await
                            .ok()
                            .and_then(|bytes| String::from_utf8(bytes).ok())
                            .filter(|text| {
                                !text.contains('\0')
                                    && redact(text) == *text
                                    && !contains_private_key(text.as_bytes())
                            })
                    } else {
                        None
                    };
                    session.remove_file(target.as_str()).await?;
                    if let (Some(tracker), Some(before)) = (tracker, before) {
                        tracker.lock().unwrap().record_remote(
                            device_identity.clone(),
                            &target,
                            Some(&before),
                            None,
                        );
                    }
                    Ok("远端文件已删除。".to_owned())
                }
                .await;
                let _ = session.close().await;
                res
            }
            ToolRequest::UploadRemoteFile {
                local_path,
                remote_path,
            } => {
                let workspace = workspace.context("请先选择工作区。")?;
                let resolved_local = workspace.readable_local_file(local_path)?;
                let target = resolve_remote_path(folder, remote_path, true)?;
                ensure!(
                    approved || !is_remote_match_program(&target),
                    "比赛程序目录中的改动须经批准。"
                );
                let meta = std::fs::metadata(&resolved_local)?;
                ensure!(meta.is_file(), "请选择本机普通文件。");
                ensure!(
                    meta.len() <= MAX_REMOTE_TRANSFER_BYTES as u64,
                    "单次上传文件不能超过 16 MiB。"
                );
                let bytes = std::fs::read(&resolved_local)?;
                ensure!(
                    !contains_private_key(&bytes),
                    "禁止上传包含私钥内容的敏感文件。"
                );
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    ensure!(redact(text) == text, "禁止上传包含敏感凭据的文本文件。");
                }
                let session = connection.sftp().await?;
                let res = async {
                    sftp_write_bytes(&session, &target, &bytes).await?;
                    Ok(json!({
                        "localPath": redact(&local_path.display().to_string()),
                        "remotePath": target,
                        "bytes": bytes.len(),
                    })
                    .to_string())
                }
                .await;
                let _ = session.close().await;
                res
            }
            ToolRequest::DownloadRemoteFile {
                remote_path,
                local_path,
            } => {
                let workspace = workspace.context("请先选择工作区。")?;
                let resolved_local = workspace.writable_local_file(local_path, true)?;
                ensure!(
                    approved || !super::tools::is_match_program_path(&resolved_local),
                    "比赛程序目录中的改动须经批准。"
                );
                let target = resolve_remote_path(folder, remote_path, false)?;
                let session = connection.sftp().await?;
                let res = async {
                    let bytes = sftp_read_bytes(&session, &target, MAX_REMOTE_TRANSFER_BYTES).await?;
                    ensure!(
                        !contains_private_key(&bytes),
                        "禁止下载包含私钥内容的敏感文件。"
                    );
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        ensure!(redact(text) == text, "禁止下载包含敏感凭据的文本文件。");
                    }
                    crate::profiles::atomic_bytes(&resolved_local, &bytes)?;
                    Ok(json!({
                        "remotePath": target,
                        "localPath": redact(&local_path.display().to_string()),
                        "bytes": bytes.len(),
                    })
                    .to_string())
                }
                .await;
                let _ = session.close().await;
                res
            }
            _ => bail!("该工具不属于远端 SFTP 控制接口。"),
        }
    };

    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => bail!("请求已停止。"),
        result = tokio::time::timeout(Duration::from_secs(30), operation) => {
            result.context("远端文件操作超时。")?
        }
    }?;
    ensure!(
        devices.generation() == generation,
        "设备连接已变化，请重新操作。"
    );
    Ok(result)
}

pub async fn revert_remote_changes(
    devices: &DeviceManager,
    changes: &[FileChange],
    cancel: &CancellationToken,
) -> Result<()> {
    let remote_changes: Vec<&FileChange> = changes
        .iter()
        .filter(|change| !change.reverted && change.remote)
        .collect();
    if remote_changes.is_empty() {
        return Ok(());
    }
    let (generation, connection) = devices.connection_with_generation()?;
    let current_identity = verified_device_identity(&connection)?;
    for change in &remote_changes {
        let Some(expected_device) = change
            .remote_device
            .as_ref()
            .filter(|device| device.is_complete())
        else {
            bail!("远端文件 {} 缺少原设备身份记录，无法安全撤销。", change.path);
        };
        if expected_device != &current_identity {
            bail!(
                "远端文件 {} 的原设备（{}@{}）与当前连接设备不匹配，请切回原设备后再撤销。",
                change.path,
                expected_device.username,
                expected_device.address
            );
        }
    }
    let operation = async {
        let session = connection.sftp().await?;
        let res = async {
            let mut plan: Vec<(&str, Option<&str>)> = Vec::with_capacity(remote_changes.len());
            let mut seen = std::collections::HashSet::new();
            for change in &remote_changes {
                let remote_path = change
                    .remote_path
                    .as_deref()
                    .or_else(|| change.path.strip_prefix("remote:"))
                    .context("远端撤销路径无效。")?;
                ensure!(
                    remote_path.starts_with('/')
                        && !is_forbidden_linux_system_path(remote_path)
                        && allowed_parts(&remote_path[1..]),
                    "远端撤销路径受限或无效。"
                );
                ensure!(seen.insert(remote_path), "撤销列表包含重复远端文件。");
                let (before, after) = match (
                    change.kind,
                    change.before.as_deref(),
                    change.after.as_deref(),
                ) {
                    (FileChangeKind::Created, None, Some(after)) => (None, Some(after)),
                    (FileChangeKind::Deleted, Some(before), None) => (Some(before), None),
                    (FileChangeKind::Modified, Some(before), Some(after)) => {
                        (Some(before), Some(after))
                    }
                    _ => bail!("远端文件 {} 的完整快照不可用，无法撤销。", change.path),
                };
                match after {
                    Some(expected) => {
                        let current_bytes =
                            sftp_read_bytes(&session, remote_path, MAX_REMOTE_TEXT_BYTES)
                                .await
                                .with_context(|| {
                                    format!("远端文件 {} 已不存在或无法读取，无法安全撤销。", change.path)
                                })?;
                        let actual_hash = sha256_hex(&current_bytes);
                        let expected_hash = change
                            .after_sha256
                            .as_deref()
                            .map(str::to_owned)
                            .unwrap_or_else(|| sha256_hex(expected.as_bytes()));
                        ensure!(
                            actual_hash == expected_hash && current_bytes == expected.as_bytes(),
                            "远端文件 {} 已被外部修改，无法安全撤销。",
                            change.path
                        );
                    }
                    None => match session.symlink_metadata(remote_path).await {
                        Err(err) if is_sftp_not_found(&err) => {}
                        Ok(_) => bail!("远端文件 {} 已被外部重建，无法安全撤销。", change.path),
                        Err(err) => return Err(err.into()),
                    },
                }
                plan.push((remote_path, before));
            }

            let (latest_generation, latest_connection) = devices.connection_with_generation()?;
            ensure!(
                latest_generation == generation
                    && verified_device_identity(&latest_connection)? == current_identity,
                "设备连接已变化，无法安全撤销。"
            );

            for (remote_path, before) in plan {
                match before {
                    Some(original) => {
                        sftp_write_bytes(&session, remote_path, original.as_bytes()).await?;
                    }
                    None => {
                        session.remove_file(remote_path).await?;
                    }
                }
            }
            Ok(())
        }
        .await;
        let _ = session.close().await;
        res
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => bail!("撤销已取消。"),
        result = tokio::time::timeout(Duration::from_secs(30), operation) => {
            result.context("撤销远端文件超时。")??;
        }
    }
    ensure!(
        devices.generation() == generation,
        "设备连接已变化，请确认远端文件状态。"
    );
    Ok(())
}

fn allowed_parts(path: &str) -> bool {
    path.split('/').all(|part| {
        let lower = part.trim_end_matches([' ', '.']).to_ascii_lowercase();
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.contains(['\0', '\\'])
            && !matches!(
                lower.as_str(),
                ".ssh" | ".gnupg" | ".env" | "shadow" | "gshadow" | "passwd" | "credentials"
                    | "secrets" | "private" | "devices.json" | "channels.json" | "password.txt"
                    | "passphrase.txt" | "keyring" | "id_rsa" | "id_dsa" | "id_ecdsa"
                    | "id_ed25519"
            )
            && !lower.starts_with(".env.")
            && !lower.starts_with("id_")
            && ![".key", ".pem", ".pfx", ".ppk", ".p12", ".kdbx"]
                .iter()
                .any(|suffix| lower.ends_with(suffix))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_remote_roots_and_relative_paths_exclude_credential_files() {
        assert!(RemoteFolder::new(3, "/home/operator/project/").is_some());
        assert!(allowed_parts("source/module.rs"));
        assert!(allowed_parts(".bashrc"));
        assert!(allowed_parts(".config/app/settings.toml"));
        assert!(allowed_parts(".gitignore"));
        assert!(allowed_parts(".ros/log.txt"));
        for path in [
            "../outside.txt", "/absolute", ".ssh/config", ".gnupg/secring.gpg",
            ".env", "project/.env.local", "private/debug.txt",
            "keys/id_ed25519", "project/Channels.json", "project/export.P12",
            "secrets/note.txt", "keys\\public.txt", "source//main.rs",
        ] {
            assert!(!allowed_parts(path), "{path}");
        }
        assert!(RemoteFolder::new(3, "/home/operator/.ssh").is_none());
    }
}
