use super::diagnostics::{scoped_path, strip_root};
use crate::profiles::atomic_bytes;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Component, Path, PathBuf},
};

const MAX_SNAPSHOT_BYTES: usize = 128 * 1024;
const MAX_TURN_SNAPSHOT_BYTES: usize = 512 * 1024;
const MAX_DIFF_LINES: usize = 2_048;
const MAX_DIFF_PREVIEW_BYTES: usize = 32 * 1024;
const MAX_TURN_DIFF_PREVIEW_BYTES: usize = 256 * 1024;
const CONTEXT_LINES: usize = 3;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    Created,
    Modified,
    Deleted,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemoteDeviceIdentity {
    pub address: String,
    pub username: String,
    pub host_fingerprint: String,
}

impl RemoteDeviceIdentity {
    pub fn is_complete(&self) -> bool {
        !self.address.trim().is_empty()
            && !self.username.trim().is_empty()
            && !self.host_fingerprint.trim().is_empty()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FileChange {
    pub path: String,
    #[serde(default)]
    pub remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_device: Option<RemoteDeviceIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sha256: Option<String>,
    pub kind: FileChangeKind,
    pub added: u32,
    pub removed: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    pub diff: String,
    #[serde(default)]
    pub reverted: bool,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Clone, Eq, PartialEq)]
enum Snapshot {
    Missing,
    Text(String),
    Unavailable,
}

impl Snapshot {
    fn read(path: &Path) -> Result<Self> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::Missing),
            Err(error) => return Err(error.into()),
        };
        ensure!(file.metadata()?.is_file(), "请选择普通文件。");
        let mut bytes = Vec::new();
        file.take((MAX_SNAPSHOT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_SNAPSHOT_BYTES || bytes.contains(&0) {
            return Ok(Self::Unavailable);
        }
        Ok(String::from_utf8(bytes).map_or(Self::Unavailable, Self::Text))
    }

    fn replacement(value: Option<&str>) -> Self {
        match value {
            None => Self::Missing,
            Some(text) if text.len() <= MAX_SNAPSHOT_BYTES && !text.contains('\0') => {
                Self::Text(text.to_owned())
            }
            Some(_) => Self::Unavailable,
        }
    }

    fn as_text(&self) -> Option<&str> {
        match self {
            Self::Missing => Some(""),
            Self::Text(text) => Some(text),
            Self::Unavailable => None,
        }
    }

    fn stored(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }
}

struct TrackedFile {
    path: String,
    remote: bool,
    remote_path: Option<String>,
    remote_device: Option<RemoteDeviceIdentity>,
    before: Snapshot,
    after: Snapshot,
}

#[derive(Default)]
pub struct TurnFileTracker {
    files: BTreeMap<String, TrackedFile>,
}

impl TurnFileTracker {
    pub(crate) fn apply(
        &mut self,
        workspace: &Path,
        path: &Path,
        value: Option<&str>,
    ) -> Result<()> {
        let root = dunce::canonicalize(workspace)?;
        let relative = strip_root(path, &root).context("路径超出所选文件夹。")?;
        let relative = relative.to_str().context("文件路径不是有效文本。")?;
        let display = if cfg!(windows) {
            relative.replace('\\', "/")
        } else {
            relative.to_owned()
        };
        self.apply_named(path, display, value)
    }

    pub(crate) fn apply_local(&mut self, path: &Path, value: Option<&str>) -> Result<()> {
        let display = format!("local:{}", path.to_str().context("文件路径不是有效文本。")?);
        self.apply_named(path, display, value)
    }

    fn apply_named(&mut self, path: &Path, display: String, value: Option<&str>) -> Result<()> {
        let key = path_key(&path.to_string_lossy());
        let original = match self.files.get(&key) {
            Some(_) => None,
            None => Some(Snapshot::read(path)?),
        };
        write_snapshot(path, value)?;
        let after = Snapshot::replacement(value);
        if let Some(file) = self.files.get_mut(&key) {
            file.after = after;
        } else if let Some(before) = original {
            self.files.insert(
                key,
                TrackedFile {
                    path: display,
                    remote: false,
                    remote_path: None,
                    remote_device: None,
                    before,
                    after,
                },
            );
        }
        Ok(())
    }

    pub fn record_remote(
        &mut self,
        device: RemoteDeviceIdentity,
        remote_path: &str,
        before: Option<&str>,
        after: Option<&str>,
    ) {
        let display = format!("remote:{remote_path}");
        let key = format!(
            "remote:{}:{}:{}::{remote_path}",
            device.address, device.username, device.host_fingerprint
        );
        let after_snap = Snapshot::replacement(after);
        if let Some(file) = self.files.get_mut(&key) {
            file.after = after_snap;
        } else {
            self.files.insert(
                key,
                TrackedFile {
                    path: display,
                    remote: true,
                    remote_path: Some(remote_path.to_owned()),
                    remote_device: Some(device),
                    before: Snapshot::replacement(before),
                    after: after_snap,
                },
            );
        }
    }

    pub fn changes(&self) -> Vec<FileChange> {
        let mut remaining = MAX_TURN_SNAPSHOT_BYTES;
        let mut preview_remaining = MAX_TURN_DIFF_PREVIEW_BYTES;
        self.files
            .values()
            .filter_map(|file| {
                if file.before == file.after && file.before != Snapshot::Unavailable {
                    return None;
                }
                let kind = match (&file.before, &file.after) {
                    (Snapshot::Missing, _) => FileChangeKind::Created,
                    (_, Snapshot::Missing) => FileChangeKind::Deleted,
                    _ => FileChangeKind::Modified,
                };
                let (added, removed, diff) = file
                    .before
                    .as_text()
                    .zip(file.after.as_text())
                    .and_then(|(before, after)| line_diff(before, after).ok())
                    .map_or_else(
                        || (0, 0, "文件过大或不是 UTF-8 文本，无法生成 Diff。".into()),
                        |(added, removed, body)| {
                            let diff = preview(
                                &file.path,
                                kind,
                                body,
                                preview_remaining.min(MAX_DIFF_PREVIEW_BYTES),
                            );
                            preview_remaining = preview_remaining.saturating_sub(diff.len());
                            (added, removed, diff)
                        },
                    );
                let before = file.before.stored();
                let after = file.after.stored();
                let size = before.map_or(0, str::len) + after.map_or(0, str::len);
                let (before, after) = if size <= remaining {
                    remaining -= size;
                    (before.map(str::to_owned), after.map(str::to_owned))
                } else {
                    (None, None)
                };
                let after_sha256 = if file.remote {
                    file.after.stored().map(|text| sha256_hex(text.as_bytes()))
                } else {
                    None
                };
                Some(FileChange {
                    path: file.path.clone(),
                    remote: file.remote,
                    remote_path: file.remote_path.clone(),
                    remote_device: file.remote_device.clone(),
                    after_sha256,
                    kind,
                    added,
                    removed,
                    before,
                    after,
                    diff,
                    reverted: false,
                })
            })
            .collect()
    }
}

pub(super) fn edit_preview(path: &str, before: Option<&str>, after: Option<&str>) -> Result<String> {
    let kind = match (before, after) {
        (None, _) => FileChangeKind::Created,
        (_, None) => FileChangeKind::Deleted,
        _ => FileChangeKind::Modified,
    };
    let (_, _, body) = line_diff(before.unwrap_or_default(), after.unwrap_or_default())?;
    Ok(super::redact(&preview(path, kind, body, 4_000)))
}

fn preview(path: &str, kind: FileChangeKind, body: String, limit: usize) -> String {
    if limit < 128 {
        return "本轮 Diff 预览达到大小上限。".into();
    }
    let name = path.replace(['\r', '\n'], " ");
    let old = if kind == FileChangeKind::Created {
        "/dev/null".into()
    } else {
        format!("a/{name}")
    };
    let new = if kind == FileChangeKind::Deleted {
        "/dev/null".into()
    } else {
        format!("b/{name}")
    };
    let mut preview = format!("--- {old}\n+++ {new}\n{body}");
    if preview.len() > limit {
        let mut boundary = limit;
        while !preview.is_char_boundary(boundary) {
            boundary -= 1;
        }
        let end = preview[..boundary]
            .rfind('\n')
            .map_or(boundary, |index| index + 1);
        preview.truncate(end);
        preview.push_str("… Diff 预览已截断。\n");
    }
    preview
}

#[derive(Clone, Copy)]
enum Edit<'a> {
    Keep(&'a str),
    Add(&'a str),
    Remove(&'a str),
}

impl Edit<'_> {
    fn counts(&self) -> (usize, usize) {
        match self {
            Self::Keep(_) => (1, 1),
            Self::Remove(_) => (1, 0),
            Self::Add(_) => (0, 1),
        }
    }
}

pub(super) fn replace_unique(mut text: String, old: &str, new: &str) -> Result<String> {
    ensure!(!old.is_empty(), "请提供要替换的原文。");
    let matches: Vec<_> = text.match_indices(old).map(|(offset, _)| offset).take(9).collect();
    ensure!(
        !matches.is_empty(),
        "没有找到要替换的原文。请读取目标行并提供完全一致的文本。"
    );
    if matches.len() > 1 {
        let lines = matches.iter().take(8).map(|&offset| {
            (1 + text.as_bytes()[..offset].iter().filter(|&&byte| byte == b'\n').count())
                .to_string()
        }).collect::<Vec<_>>().join(", ");
        let more = if matches.len() > 8 { ", …" } else { "" };
        bail!("要替换的原文在多处匹配（行 {lines}{more}）。请扩大上下文，确保只匹配一次。");
    }
    let start = matches[0];
    text.replace_range(start..start + old.len(), new);
    Ok(text)
}

pub fn line_diff(before: &str, after: &str) -> Result<(u32, u32, String)> {
    if before == after {
        return Ok((0, 0, String::new()));
    }
    ensure!(
        before.len() <= MAX_SNAPSHOT_BYTES && after.len() <= MAX_SNAPSHOT_BYTES,
        "文件大小超过 Diff 上限。"
    );
    let all_old: Vec<_> = before.split_inclusive('\n').collect();
    let all_new: Vec<_> = after.split_inclusive('\n').collect();
    let prefix = all_old
        .iter()
        .zip(&all_new)
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = all_old[prefix..]
        .iter()
        .rev()
        .zip(all_new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old = &all_old[prefix..all_old.len() - suffix];
    let new = &all_new[prefix..all_new.len() - suffix];
    ensure!(
        old.len() <= MAX_DIFF_LINES && new.len() <= MAX_DIFF_LINES,
        "文件行数超过 Diff 上限。"
    );
    let stride = new.len() + 1;
    let mut lcs = vec![0_u16; (old.len() + 1) * stride];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            lcs[i * stride + j] = if old[i] == new[j] {
                lcs[(i + 1) * stride + j + 1] + 1
            } else {
                lcs[(i + 1) * stride + j].max(lcs[i * stride + j + 1])
            };
        }
    }
    let (mut i, mut j, mut added, mut removed) = (0, 0, 0, 0);
    let mut edits: Vec<_> = all_old[..prefix].iter().copied().map(Edit::Keep).collect();
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            edits.push(Edit::Keep(old[i]));
            i += 1;
            j += 1;
        } else if i < old.len()
            && (j == new.len() || lcs[(i + 1) * stride + j] >= lcs[i * stride + j + 1])
        {
            edits.push(Edit::Remove(old[i]));
            i += 1;
            removed += 1;
        } else {
            edits.push(Edit::Add(new[j]));
            j += 1;
            added += 1;
        }
    }
    edits.extend(
        all_old[all_old.len() - suffix..]
            .iter()
            .copied()
            .map(Edit::Keep),
    );
    Ok((added, removed, format_hunks(&edits)))
}

fn format_hunks(edits: &[Edit<'_>]) -> String {
    let mut hunks: Vec<std::ops::Range<usize>> = Vec::new();
    for (index, edit) in edits.iter().enumerate() {
        if matches!(edit, Edit::Keep(_)) {
            continue;
        }
        let start = index.saturating_sub(CONTEXT_LINES);
        let end = (index + CONTEXT_LINES + 1).min(edits.len());
        match hunks.last_mut() {
            Some(hunk) if hunk.end >= start => hunk.end = end,
            _ => hunks.push(start..end),
        }
    }
    let count = |range: std::ops::Range<usize>| {
        edits[range]
            .iter()
            .map(Edit::counts)
            .fold((0, 0), |(old, new), (a, b)| (old + a, new + b))
    };
    let mut body = String::new();
    let (mut cursor, mut old_before, mut new_before) = (0, 0, 0);
    for range in hunks {
        let (skip_old, skip_new) = count(cursor..range.start);
        old_before += skip_old;
        new_before += skip_new;
        let (old_count, new_count) = count(range.clone());
        let old_start = old_before + usize::from(old_count != 0);
        let new_start = new_before + usize::from(new_count != 0);
        body.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for edit in &edits[range.clone()] {
            let (prefix, text) = match edit {
                Edit::Keep(text) => (' ', *text),
                Edit::Add(text) => ('+', *text),
                Edit::Remove(text) => ('-', *text),
            };
            body.push(prefix);
            body.push_str(text);
            if !text.ends_with('\n') {
                body.push_str("\n\\ No newline at end of file\n");
            }
        }
        cursor = range.end;
        old_before += old_count;
        new_before += new_count;
    }
    body
}

/// Reverts edits in a caller-provided workspace. Application callers use the
/// ToolContext method to apply its additional protected-directory rules.
pub fn revert_file_changes(workspace: &Path, changes: &[FileChange]) -> Result<()> {
    let root = dunce::canonicalize(workspace)?;
    revert_with(changes, |path, missing| scoped_path(&root, path, missing))
}

pub(crate) fn revert_with(
    changes: &[FileChange],
    resolve: impl Fn(&Path, bool) -> Result<PathBuf>,
) -> Result<()> {
    let mut seen = HashSet::new();
    let mut plan = Vec::new();
    for change in changes.iter().filter(|change| !change.reverted) {
        let relative = Path::new(&change.path);
        ensure!(
            !relative.as_os_str().is_empty()
                && (change.path.starts_with("local:") || relative
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)))),
            "撤销路径须为工作区内的相对文件路径。"
        );
        let (before, after) = match (
            change.kind,
            change.before.as_deref(),
            change.after.as_deref(),
        ) {
            (FileChangeKind::Created, None, Some(after)) => (None, Some(after)),
            (FileChangeKind::Deleted, Some(before), None) => (Some(before), None),
            (FileChangeKind::Modified, Some(before), Some(after)) => (Some(before), Some(after)),
            _ => bail!("文件 {} 的完整快照不可用，无法撤销。", change.path),
        };
        let path = resolve(relative, true)?;
        let identity = dunce::canonicalize(&path).unwrap_or_else(|_| path.clone());
        ensure!(
            seen.insert(path_key(&identity.to_string_lossy())),
            "撤销列表包含重复文件。"
        );
        check_current(&path, after, &change.path)?;
        plan.push((change.path.as_str(), before, after));
    }

    for (index, (relative, before, after)) in plan.iter().copied().enumerate() {
        let attempt = apply_checked(relative, after, before, &resolve);
        if let Err(error) = attempt {
            for (path, previous, original) in plan[..index].iter().copied().rev() {
                apply_checked(path, previous, original, &resolve)
                    .with_context(|| format!("撤销失败，且无法恢复已处理文件 {path}：{error}"))?;
            }
            return Err(error);
        }
    }
    Ok(())
}

fn apply_checked(
    relative: &str,
    expected: Option<&str>,
    value: Option<&str>,
    resolve: &impl Fn(&Path, bool) -> Result<PathBuf>,
) -> Result<()> {
    let path = resolve(Path::new(relative), true)?;
    check_current(&path, expected, relative)?;
    write_snapshot(&path, value).with_context(|| format!("无法撤销文件 {relative}。"))
}

fn check_current(path: &Path, expected: Option<&str>, relative: &str) -> Result<()> {
    let matches = match (Snapshot::read(path)?, expected) {
        (Snapshot::Missing, None) => true,
        (Snapshot::Text(actual), Some(expected)) => actual == expected,
        _ => false,
    };
    ensure!(matches, "文件 {relative} 已变化，无法安全撤销。");
    Ok(())
}

pub(crate) fn write_snapshot(path: &Path, value: Option<&str>) -> Result<()> {
    match value {
        Some(text) => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() && !parent.exists() {
                    fs::create_dir_all(parent)?;
                }
            }
            atomic_bytes(path, text.as_bytes())
        }
        None => Ok(fs::remove_file(path)?),
    }
}

fn path_key(path: &str) -> String {
    if cfg!(windows) {
        path.to_uppercase()
    } else {
        path.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_uses_three_context_lines_and_keeps_separate_hunks() -> Result<()> {
        let before = (1..=24)
            .map(|line| format!("line {line}\n"))
            .collect::<String>();
        let after = before
            .replace("line 5\n", "changed 5\n")
            .replace("line 18\n", "changed 18\n");
        let (added, removed, diff) = line_diff(&before, &after)?;
        assert_eq!((added, removed), (2, 2));
        assert!(diff.contains("@@ -2,7 +2,7 @@\n"));
        assert!(diff.contains("@@ -15,7 +15,7 @@\n"));
        assert!(diff.contains(" line 4\n-line 5\n+changed 5\n line 6\n"));
        assert!(!diff.contains(" line 9\n"));
        assert_eq!(diff.matches("@@ -").count(), 2);
        Ok(())
    }

    #[test]
    fn diff_marks_missing_newlines_and_counts_empty_creation() -> Result<()> {
        assert_eq!(line_diff("", "")?, (0, 0, String::new()));
        let (added, removed, diff) = line_diff("", "inserted")?;
        assert_eq!((added, removed), (1, 0));
        assert_eq!(
            diff,
            "@@ -0,0 +1,1 @@\n+inserted\n\\ No newline at end of file\n"
        );
        Ok(())
    }

    #[test]
    fn diff_bounds_work_by_the_changed_range_in_a_long_file() -> Result<()> {
        let before = format!(
            "{}old\n{}",
            "prefix\n".repeat(3_000),
            "suffix\n".repeat(3_000)
        );
        let after = before.replace("old\n", "new\n");
        let (added, removed, diff) = line_diff(&before, &after)?;
        assert_eq!((added, removed), (1, 1));
        assert!(diff.contains("@@ -2998,7 +2998,7 @@\n"));
        assert!(diff.contains("-old\n+new\n"));
        Ok(())
    }
}
