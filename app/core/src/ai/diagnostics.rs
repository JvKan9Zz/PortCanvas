use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, Metadata},
    io::{BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};
use uuid::Uuid;

const TEXT_LIMIT: usize = 512 * 1024;
const IMAGE_LIMIT: usize = 10 * 1024 * 1024;
const READ_LIMIT: usize = 512 * 1024;
const FIELD: &str = r"password|passphrase|(?:[a-z0-9]+[_-])*api[_-]?key(?:[_-]?sealed)?|encrypted[_-]?secret|access[_-]?token|authorization|client[_-]?secret|private[_-]?key";
static CREDENTIAL_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("(?i)^(?:{FIELD})$")).expect("valid credential key pattern"));
static CREDENTIAL_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)(\b(?:{FIELD})["']?\s*[:=]\s*)(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\r\n,}}\]]+)"#
    ))
    .expect("valid credential field pattern")
});
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:dpapi-v1:|keychain-v1:)[a-z0-9+/_=-]*|\b(?:sk-|AIza)[a-z0-9_-]{4,}|-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)")
        .expect("valid credential token pattern")
});
static PRIVATE_KEY_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)-----END [A-Z0-9 ]*PRIVATE KEY-----").expect("valid private key footer")
});

pub fn redact(text: &str) -> String {
    let fields = CREDENTIAL_FIELD.replace_all(text, "${1}\"[REDACTED]\"");
    SECRET.replace_all(&fields, "[REDACTED]").into_owned()
}

pub(crate) fn credential_field(key: &str) -> bool {
    CREDENTIAL_KEY.is_match(key)
}

pub(crate) fn redact_log_tail(text: &str, truncated: bool) -> String {
    if !truncated {
        return redact(text);
    }
    let lines = text.split_once('\n').map(|(_, tail)| tail).unwrap_or_default();
    let output = redact(lines);
    // A tail can start inside a key. Complete keys have already been redacted.
    if let Some(end) = PRIVATE_KEY_END.find_iter(&output).last() {
        return output[end.end()..].trim_start_matches(['\r', '\n']).into();
    }
    output
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: Uuid,
    pub name: String,
    pub body: AttachmentBody,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttachmentBody {
    Image { mime: String, data: String },
    Text { text: String },
    Reference { path: String, bytes: u64 },
    FolderReference { root_path: PathBuf, total_files: usize, tree_preview: String },
}

impl Attachment {
    pub fn from_file(path: &Path, diagnostics: &Diagnostics) -> Result<Self> {
        ensure_readable(path)?;
        let path = dunce::canonicalize(path)?;
        ensure_readable(&path)?;
        let file = File::open(&path)?;
        let metadata = file.metadata()?;
        ensure!(metadata.is_file(), "请选择普通文件。");
        let name = redact(
            &path
                .file_name()
                .context("附件缺少文件名。")?
                .to_string_lossy(),
        );
        let reference = || AttachmentBody::Reference {
            path: path.to_string_lossy().into_owned(),
            bytes: metadata.len(),
        };
        let protected = diagnostics.is_protected(&path);
        let is_image = matches!(
            path.extension()
                .and_then(|ext| ext.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("png" | "jpg" | "jpeg" | "webp")
        );
        let body = if is_image && !protected && metadata.len() <= IMAGE_LIMIT as u64 {
            let mut bytes = Vec::new();
            file.take(IMAGE_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
            let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                "image/png"
            } else if bytes.starts_with(b"\xff\xd8\xff") {
                "image/jpeg"
            } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
                "image/webp"
            } else {
                bail!("附件不是可识别的 PNG、JPEG 或 WebP 图片。");
            };
            ensure!(bytes.len() <= IMAGE_LIMIT, "图片超过 10 MiB。");
            AttachmentBody::Image {
                mime: mime.into(),
                data: STANDARD.encode(bytes),
            }
        } else if metadata.len() <= TEXT_LIMIT as u64 {
            let mut bytes = Vec::new();
            file.take(TEXT_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
            if let Ok(text) = std::str::from_utf8(&bytes) {
                if bytes.len() <= TEXT_LIMIT && !text.contains('\0') {
                    AttachmentBody::Text { text: redact(text) }
                } else {
                    reference()
                }
            } else {
                reference()
            }
        } else {
            reference()
        };
        Ok(Self {
            id: Uuid::new_v4(),
            name,
            body,
        })
    }

    pub fn from_folder(path: &Path) -> Result<Self> {
        let root = super::local_exec::resolve(path, None, false)?;
        ensure!(root.is_dir(), "请选择附件文件夹。");
        let name = redact(&root.file_name().context("附件缺少文件夹名。")?.to_string_lossy());
        let mut folders = vec![root.clone()];
        let mut files = Vec::new();
        let mut preview_bytes = 0usize;
        let mut count = 0usize;
        let mut scanned = 0usize;
        const SCAN_LIMIT: usize = 30_000;
        while let Some(folder) = folders.pop() {
            let Ok(children) = fs::read_dir(folder) else { continue };
            for child in children.flatten() {
                if scanned >= SCAN_LIMIT { break; }
                scanned += 1;
                let path = child.path();
                let Ok(relative) = path.strip_prefix(&root) else { continue };
                if !folder_entry_allowed(relative) || super::local_exec::check_path(&path).is_err() { continue; }
                let Ok(meta) = path.symlink_metadata() else { continue };
                if is_link(&meta) { continue; }
                if meta.is_dir() {
                    folders.push(path);
                } else if meta.is_file() && meta.len() <= 16 * 1024 * 1024 {
                    count += 1;
                    if files.len() < 200 {
                        let display: String = redact(&relative.to_string_lossy()
                            .replace('\\', "/").replace(['\r', '\n'], " "))
                            .chars().take(256).collect();
                        if preview_bytes + display.len() + 1 <= 8 * 1024 {
                            preview_bytes += display.len() + 1;
                            files.push(display);
                        }
                    }
                }
            }
            if scanned >= SCAN_LIMIT { break; }
        }
        files.sort();
        let mut tree_preview = files.join("\n");
        if count > files.len() {
            tree_preview.push_str(&format!("\n... (+{} more)", count - files.len()));
        }
        if scanned >= SCAN_LIMIT {
            tree_preview.push_str("\n... (scan limit reached)");
        }
        Ok(Self {
            id: Uuid::new_v4(),
            name,
            body: AttachmentBody::FolderReference { root_path: root, total_files: count, tree_preview },
        })
    }

    pub(crate) fn read_reference(&self, relative: Option<&Path>, start_line: usize, lines: usize) -> Result<String> {
        let path = match &self.body {
            AttachmentBody::Reference { path, .. } if relative.is_none() => path,
            AttachmentBody::FolderReference { root_path, .. } => {
                let relative = relative.context("请选择附件文件夹内的相对文件路径。")?;
                ensure!(folder_entry_allowed(relative), "该路径不属于附件文件夹范围。");
                let target = super::local_exec::resolve(&root_path.join(relative), None, false)?;
                ensure!(within(&target, root_path) && target.is_file(), "该路径不属于附件文件夹范围。");
                return read_lines(&target, start_line, lines);
            }
            _ => bail!("此附件不支持按指定路径读取。"),
        };
        let target = Path::new(path);
        ensure!(target.is_absolute(), "附件路径无效。");
        let canonical = dunce::canonicalize(target)?;
        ensure!(
            within(target, &canonical) && within(&canonical, target),
            "附件路径已变化，请重新添加附件。"
        );
        read_lines(&canonical, start_line, lines)
    }
}

fn folder_entry_allowed(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.components().all(|part| {
        let Component::Normal(name) = part else { return false };
        !matches!(name.to_string_lossy().to_ascii_lowercase().as_str(),
            ".git" | "node_modules" | "target" | "dist" | "build" | "__pycache__" | ".venv")
    }) && !matches!(
        path.extension().and_then(|ext| ext.to_str()).map(str::to_ascii_lowercase).as_deref(),
        Some("exe" | "dll" | "mp4" | "bag" | "pt" | "onnx" | "zip" | "7z" | "tar" | "gz" | "so" | "dylib" | "bin"),
    )
}

#[derive(Clone)]
pub struct Diagnostics {
    roots: Vec<(&'static str, PathBuf)>,
}

impl Diagnostics {
    pub fn new(install: PathBuf, data: PathBuf, plugins: PathBuf, logs: PathBuf) -> Self {
        let debuglogs = data.join("debuglogs");
        let data_logs = data.join("logs");
        let install_debuglogs = install.join("debuglogs");
        let install_logs = install.join("logs");
        let fallback_logs = std::env::temp_dir().join("PortCanvas/debuglogs");
        let roots = [
            ("install", install),
            ("data", data),
            ("debuglogs", debuglogs),
            ("logs", logs),
            ("plugins", plugins),
            ("data_logs", data_logs),
            ("install_debuglogs", install_debuglogs),
            ("install_logs", install_logs),
            ("fallback_debuglogs", fallback_logs),
        ]
        .into_iter()
        .collect();
        Self { roots }
    }

    pub(crate) fn with_default_logs(mut self, path: PathBuf) -> Self {
        self.roots.push(("default_logs", path));
        self
    }

    pub fn roots(&self) -> impl Iterator<Item = (&'static str, &Path)> {
        self.roots
            .iter()
            .map(|(label, path)| (*label, path.as_path()))
    }

    pub(crate) fn root(&self, label: &str) -> Result<&Path> {
        self.roots()
            .find_map(|(name, path)| (label == name).then_some(path))
            .context("未知的应用文件夹。")
    }

    pub(crate) fn readable_path(&self, path: &Path) -> Option<Result<PathBuf>> {
        if !path.is_absolute() {
            return None;
        }
        self.roots().find_map(|(_, root)| {
            let canonical = dunce::canonicalize(root).ok();
            let relative = strip_root(path, root)
                .or_else(|| canonical.as_deref().and_then(|root| strip_root(path, root)))?;
            Some(scoped_path(root, relative, false))
        })
    }

    pub(crate) fn is_protected(&self, path: &Path) -> bool {
        self.roots().any(|(_, root)| {
            within(path, root) || dunce::canonicalize(root).is_ok_and(|root| within(path, &root))
        })
    }
}

pub(crate) fn within(path: &Path, root: &Path) -> bool {
    strip_root(path, root).is_some()
}

pub(crate) fn strip_root<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    #[cfg(windows)]
    {
        let mut relative = path.components();
        for expected in root.components() {
            let actual = relative.next()?;
            if actual.as_os_str().to_string_lossy().to_uppercase()
                != expected.as_os_str().to_string_lossy().to_uppercase()
            {
                return None;
            }
        }
        Some(relative.as_path())
    }
    #[cfg(not(windows))]
    return path.strip_prefix(root).ok();
}

pub(crate) fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions, mount points and other reparse points can redirect traversal.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub(crate) fn scoped_path(root: &Path, path: &Path, allow_missing: bool) -> Result<PathBuf> {
    let root = dunce::canonicalize(root).context("所选文件夹不存在。")?;
    let path = if path.is_absolute() {
        strip_root(path, &root).context("路径超出所选文件夹。")?
    } else {
        path
    };
    let mut result = root;
    for component in path.components() {
        if component == Component::CurDir {
            continue;
        }
        let Component::Normal(name) = component else {
            bail!("路径超出所选文件夹。");
        };
        #[cfg(windows)]
        {
            let name = name.to_string_lossy();
            ensure!(
                !name.contains(':') && !name.ends_with(['.', ' ']),
                "路径包含无效的组成部分。"
            );
        }
        result.push(name);
        match fs::symlink_metadata(&result) {
            Ok(metadata) => ensure!(!is_link(&metadata), "无法操作链接路径。"),
            Err(e) if allow_missing && e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(result)
}

fn sensitive(path: &Path) -> bool {
    path.components().any(|part| {
        let item = part.as_os_str().to_string_lossy().trim_end_matches([' ', '.']).to_ascii_lowercase();
        matches!(item.as_str(), ".ssh" | ".gnupg" | "credentials" | "secrets" | "private" |
            "devices.json" | "channels.json" | "id_rsa" | "id_dsa" | "id_ecdsa" | "id_ed25519" |
            "password.txt" | "passphrase.txt" | ".env" | "keyring") ||
            item.starts_with(".env.") || item.starts_with("id_ed25519_") ||
            [".key", ".pem", ".ppk", ".pfx", ".p12", ".kdbx"].iter().any(|ext| item.ends_with(ext))
    })
}

pub(crate) fn ensure_readable(path: &Path) -> Result<()> {
    ensure!(!sensitive(path), "不能读取敏感凭据文件。");
    Ok(())
}

pub(crate) fn ensure_editable_path(path: &Path) -> Result<()> {
    ensure_readable(path)?;
    let mut components = path.components().peekable();
    while let Some(part) = components.next() {
        let name = part.as_os_str().to_string_lossy();
        if name.trim_end_matches([' ', '.']).eq_ignore_ascii_case(".git") {
            if let Some(next) = components.peek() {
                let next = next.as_os_str().to_string_lossy();
                let next = next.trim_end_matches([' ', '.']);
                ensure!(!next.eq_ignore_ascii_case("config") && !next.eq_ignore_ascii_case("hooks"),
                    "禁止修改 Git 配置或钩子。");
            }
        }
    }
    Ok(())
}

pub(crate) fn list(path: &Path) -> Result<String> {
    ensure_readable(path)?;
    let mut names = Vec::new();
    for entry in fs::read_dir(path)?.take(1001) {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if !is_link(&meta) && !sensitive(&entry.path()) {
            names.push(format!(
                "{}{}",
                entry.file_name().to_string_lossy(),
                if meta.is_dir() { "/" } else { "" }
            ));
        }
    }
    names.sort_unstable();
    if names.len() > 1000 {
        names.truncate(1000);
        names.push("[目录列表已截断]".into());
    }
    Ok(redact(&names.join("\n")))
}

fn file_reader(path: &Path) -> Result<BufReader<File>> {
    ensure_readable(path)?;
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && !is_link(&metadata),
        "请选择普通文件。"
    );
    Ok(BufReader::new(File::open(path)?))
}

pub(crate) fn read_lines(path: &Path, start_line: usize, lines: usize) -> Result<String> {
    let mut file = file_reader(path)?;
    let start = start_line.max(1);
    ensure!(start <= 2_000_000, "起始行号过大。");
    let mut result = String::new();
    // Include the preceding line for fields whose value is on a separate line.
    let preceding = start.saturating_sub(1).max(1);
    let mut private_key = false;
    for line_no in 1..start + lines.clamp(1, 2000) {
        let mut raw = Vec::new();
        let read = (&mut file)
            .take(READ_LIMIT as u64 + 1)
            .read_until(b'\n', &mut raw)?;
        if read == 0 {
            break;
        }
        let mut line_truncated = false;
        if read > READ_LIMIT && !raw.ends_with(b"\n") {
            line_truncated = true;
            raw.truncate(READ_LIMIT);
            // Drain the remainder of this overly long line so subsequent lines align cleanly.
            let mut drain = Vec::new();
            loop {
                drain.clear();
                let skipped = (&mut file).take(8192).read_until(b'\n', &mut drain)?;
                if skipped == 0 || drain.ends_with(b"\n") {
                    break;
                }
            }
        }
        let boundary = raw.windows(11).any(|part| part.eq_ignore_ascii_case(b"PRIVATE KEY"));
        if boundary && raw.starts_with(b"-----BEGIN ") {
            private_key = true;
        }
        if private_key {
            if line_no >= preceding {
                result.push_str("[REDACTED]\n");
            }
            if boundary && raw.starts_with(b"-----END ") {
                private_key = false;
            }
            continue;
        }
        if line_no >= preceding {
            ensure!(!raw.contains(&0), "请选择文本文件。");
            let line = if line_truncated {
                let mut valid = String::from_utf8_lossy(&raw).into_owned();
                valid.push_str("...[line truncated]\n");
                valid
            } else {
                std::str::from_utf8(&raw)
                    .context("请选择 UTF-8 编码的文本文件。")?
                    .to_owned()
            };
            if !result.is_empty() && result.len() + line.len() > READ_LIMIT {
                break;
            }
            result.push_str(&line);
            if result.len() >= READ_LIMIT {
                break;
            }
        }
    }
    let result = redact(&result);
    Ok(if preceding < start {
        // Keep the marker if a credential value on the selected first line was replaced.
        result
            .split_once('\n')
            .map(|(_, tail)| tail)
            .unwrap_or("")
            .to_owned()
    } else {
        result
    })
}

pub(crate) fn search(root: &Path, needle: &str) -> Result<String> {
    ensure!(!needle.is_empty(), "请输入搜索词。");
    const MAX_SEARCH_BYTES: usize = 16 * 1024 * 1024;
    const MAX_TOTAL_SEARCH_BYTES: usize = 64 * 1024 * 1024;
    ensure_readable(root)?;
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    let mut visited = 0;
    while let Some(path) = pending.pop() {
        visited += 1;
        if visited > 512 {
            break;
        }
        let meta = fs::symlink_metadata(&path)?;
        if is_link(&meta) || sensitive(&path) {
            continue;
        }
        if meta.is_dir() {
            for entry in fs::read_dir(path)?.take(512 - pending.len().min(512)) {
                pending.push(entry?.path());
            }
        } else if meta.is_file() {
            if meta.len() <= MAX_SEARCH_BYTES as u64 {
                files.push((meta.modified().ok(), path));
            }
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut results = Vec::new();
    let mut remaining = MAX_TOTAL_SEARCH_BYTES;
    for (_, path) in files {
        let mut bytes = Vec::new();
        let limit = remaining.min(MAX_SEARCH_BYTES);
        if limit == 0 {
            break;
        }
        if file_reader(&path)
            .and_then(|file| {
                file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
                Ok(())
            })
            .is_err()
        {
            continue;
        }
        remaining = remaining.saturating_sub(bytes.len());
        if bytes.len() > limit || bytes.contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let safe_text = redact(text);
        let count = safe_text.lines().count();
        let relative = path.strip_prefix(root).unwrap_or(&path).display();
        for (offset, content) in safe_text.lines().rev().enumerate() {
            if content.contains(needle) {
                let sample: String = content.chars().take(240).collect();
                results.push(format!("{relative}:{}: {sample}", count - offset));
                if results.len() == 50 {
                    return Ok(redact(&results.join("\n")));
                }
            }
        }
    }
    Ok(redact(&results.join("\n")))
}

#[cfg(test)]
mod folder_tests {
    use super::*;

    #[test]
    fn folder_attachment_filters_and_reads_only_relative_text() -> Result<()> {
        let test = tempfile::tempdir_in(std::env::var_os("WCS_TEST_ROOT").context("isolated test root")?)?;
        let folder = test.path().join("demo");
        fs::create_dir_all(folder.join("target"))?;
        fs::create_dir_all(folder.join("src"))?;
        fs::write(folder.join("target/skip.txt"), "skip")?;
        fs::write(folder.join("src/main.rs"), "public example\n")?;
        fs::write(folder.join("model.onnx"), "skip")?;
        fs::write(folder.join(".env"), "test fixture")?;
        fs::write(test.path().join("outside.txt"), "outside")?;
        let attachment = Attachment::from_folder(&folder)?;
        let AttachmentBody::FolderReference { total_files, tree_preview, .. } = &attachment.body else {
            bail!("expected folder reference");
        };
        assert_eq!(*total_files, 1);
        assert_eq!(tree_preview, "src/main.rs");
        assert!(attachment.read_reference(Some(Path::new("src/main.rs")), 1, 20)?.contains("public example"));
        for path in ["../outside.txt", "target/skip.txt", ".env", "model.onnx"] {
            assert!(attachment.read_reference(Some(Path::new(path)), 1, 20).is_err(), "{path}");
        }
        Ok(())
    }
}
