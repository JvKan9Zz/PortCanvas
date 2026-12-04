use super::{diff::replace_unique, line_diff, redact, Approval, Permission, ToolRequest};
use crate::session::DeviceManager;
use anyhow::{ensure, Context, Result};
use std::time::Duration;
use tokio::io::{AsyncReadExt, BufReader};
use tokio_util::sync::CancellationToken;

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

    pub async fn execute(
        &self,
        devices: &DeviceManager,
        request: &ToolRequest,
        permission: Permission,
        approved: bool,
        cancel: &CancellationToken,
    ) -> Result<String> {
        ensure!(
            approved || request.approval(permission) == Approval::Automatic,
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
                    old.len() <= 128 * 1024 && new.len() <= 128 * 1024 && !old.contains('\0') && !new.contains('\0'),
                    "请选择 128 KiB 以内的文本改动。"
                );
                (path.as_str(), RemoteRead::Preview { old, new })
            }
            _ => anyhow::bail!("该工具不用于访问远端文件。"),
        };
        ensure!(
            path.is_empty() || allowed_parts(path),
            "请使用所选设备文件夹内的相对路径。"
        );
        let (generation, connection) = devices.connection_with_generation()?;
        ensure!(
            generation == self.generation,
            "设备连接已变化，请重新选择设备文件夹。"
        );
        let target = if path.is_empty() {
            self.root.clone()
        } else {
            format!("{}/{path}", self.root)
        };
        let read = async {
            let session = connection.sftp().await?;
            let result = async {
                let canonical_root = session.canonicalize(self.root.as_str()).await?;
                let canonical_target = session.canonicalize(target.as_str()).await?;
                ensure!(
                    canonical_root == self.root && canonical_target == target,
                    "无法操作链接路径。"
                );
                let metadata = session.symlink_metadata(target.as_str()).await?;
                if !matches!(operation, RemoteRead::List) {
                    ensure!(metadata.file_type().is_file(), "请选择远端普通文件。");
                    let mut bytes = Vec::new();
                    let file = session.open(target.as_str()).await?;
                    let mut file = BufReader::new(file).take(2 * 1024 * 1024 + 1);
                    file.read_to_end(&mut bytes).await?;
                    ensure!(bytes.len() <= 2 * 1024 * 1024, "远端文件超过 2 MiB。");
                    let text =
                        std::str::from_utf8(&bytes).context("请选择 UTF-8 编码的远端文本文件。")?;
                    ensure!(!text.contains('\0'), "请选择远端文本文件。");
                    if let RemoteRead::Preview { old, new } = operation {
                        return preview_edit(path, text, old, new);
                    }
                    let text = redact(text);
                    let output = match operation {
                        RemoteRead::Lines { start, count } => text.lines()
                            .skip(start.max(1) - 1).take(count.clamp(1, 500))
                            .collect::<Vec<_>>().join("\n"),
                        RemoteRead::Search(query) => text.lines().enumerate()
                            .filter(|(_, line)| line.contains(query)).take(100)
                            .map(|(index, line)| format!("{} | {line}", index + 1))
                            .collect::<Vec<_>>().join("\n"),
                        RemoteRead::List | RemoteRead::Preview { .. } => unreachable!(),
                    };
                    Ok(output.chars().take(64 * 1024).collect())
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
                        .take(256)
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
            result = tokio::time::timeout(Duration::from_secs(15), read) => result.context("读取设备文件超时。")?,
        }?;
        ensure!(
            devices.generation() == generation,
            "设备连接已变化，请重新选择设备文件夹。"
        );
        Ok(result)
    }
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
    ensure!(output.len() <= 64 * 1024, "改动预览超过 64 KiB，请缩小改动范围。");
    Ok(output)
}

fn allowed_parts(path: &str) -> bool {
    path.split('/').all(|part| {
        let lower = part.to_ascii_lowercase();
        !part.is_empty()
            && !part.starts_with('.')
            && !part.contains(['\0', '\\'])
            && !matches!(
                lower.as_str(),
                "shadow" | "gshadow" | "passwd" | "credentials" | "secrets" | "private"
                    | "devices.json" | "channels.json" | "password.txt"
            )
            && !lower.starts_with("id_")
            && ![".key", ".pem", ".pfx", ".ppk", ".p12"]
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
        for path in [
            "../outside.txt", "/absolute", ".ssh/config", "private/debug.txt",
            "keys/id_ed25519", "project/Channels.json", "project/export.P12",
            "secrets/note.txt", "keys\\public.txt", "source//main.rs",
        ] {
            assert!(!allowed_parts(path), "{path}");
        }
        assert!(RemoteFolder::new(3, "/home/operator/.ssh").is_none());
    }
}
