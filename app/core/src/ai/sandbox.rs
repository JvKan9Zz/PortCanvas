//! Optional component protocol. No Windows security primitives in the host.
use super::{diagnostics::is_link, Diagnostics, Permission, SessionGrant};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};

const NAME: &str = "PortCanvasSandbox.exe";
fn slot(d: &Diagnostics, label: &str) -> Result<PathBuf> {
    let mut p = d.root(label)?.to_owned();
    for part in ["components", "sandbox"] {
        p.push(part);
        match p.symlink_metadata() {
            Ok(m) => ensure!(m.is_dir() && !is_link(&m), "沙箱组件目录无效。"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(p.join(NAME))
}
fn regular(p: &Path) -> Result<()> {
    let m = p.symlink_metadata()?;
    ensure!(
        p.is_absolute() && m.is_file() && !is_link(&m),
        "沙箱组件必须是普通文件。"
    );
    Ok(())
}
pub fn imported(d: &Diagnostics) -> bool {
    slot(d, "data").is_ok_and(|p| p.symlink_metadata().is_ok())
}
pub fn find(d: &Diagnostics) -> Result<PathBuf> {
    ensure!(cfg!(windows), "当前平台暂不支持");
    for label in ["data", "install"] {
        let p = slot(d, label)?;
        match p.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => {
                regular(&p)?;
                return Ok(p);
            }
        }
    }
    #[cfg(any(test, debug_assertions))]
    if let Some(path) = std::env::var_os("WCS_SANDBOX_HELPER") {
        let p = PathBuf::from(path);
        regular(&p)?;
        return Ok(p);
    }
    bail!("未安装组件")
}
fn command(p: &Path) -> Command {
    let mut c = Command::new(p);
    #[cfg(windows)]
    c.creation_flags(0x08000000);
    c.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    c
}
pub async fn probe(path: &Path) -> Result<()> {
    ensure!(cfg!(windows), "当前平台暂不支持");
    regular(path)?;
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut child = command(path)
            .arg("--probe")
            .spawn()
            .context("无法启动沙箱组件。")?;
        let mut buf = Vec::new();
        child
            .stdout
            .take()
            .unwrap()
            .take(8193)
            .read_to_end(&mut buf)
            .await?;
        ensure!(
            buf.len() <= 8192 && child.wait().await?.success(),
            "沙箱组件自检失败。"
        );
        let v: Value = serde_json::from_slice(&buf).context("沙箱组件响应无效。")?;
        ensure!(
            v["protocol"] == 1
                && v["platform"] == "windows"
                && v["enforcement"] == "partial"
                && v["supported"] != false
                && v["version"]
                    .as_str()
                    .is_some_and(|s| semver::Version::parse(s).is_ok())
                && v["capabilities"]
                    .as_array()
                    .is_some_and(|a| ["read-only", "workspace-write"]
                        .iter()
                        .all(|m| a.iter().any(|v| v == m))),
            "沙箱组件协议不兼容。"
        );
        Ok(())
    })
    .await
    .context("沙箱组件自检超时。")?
}
pub async fn import(d: &Diagnostics, source: &Path) -> Result<()> {
    regular(source)?;
    ensure!(
        source
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(NAME)),
        "请选择 PortCanvasSandbox.exe。"
    );
    let dest = slot(d, "data")?;
    let dir = dest.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut file = tempfile::Builder::new().suffix(".exe").tempfile_in(dir)?;
    std::io::copy(&mut fs::File::open(source)?, &mut file)?;
    let stage = file.into_temp_path();
    probe(&stage).await?;
    stage.persist(dest)?;
    Ok(())
}
pub fn remove(d: &Diagnostics) -> Result<()> {
    let dest = slot(d, "data")?;
    regular(&dest)?;
    fs::remove_file(dest)?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Policy {
    roots: Vec<PathBuf>,
}
impl Policy {
    pub fn new<'a>(
        permission: Permission,
        workspace: Option<&Path>,
        grants: impl Iterator<Item = &'a SessionGrant>,
    ) -> Self {
        let mut roots = Vec::new();
        if permission != Permission::ReadOnly {
            roots.extend(workspace.map(Path::to_owned));
            for grant in grants {
                if let SessionGrant::Directory(p) = grant {
                    if !roots.contains(p) {
                        roots.push(p.clone())
                    }
                }
            }
        }
        Self { roots }
    }
    fn mode(&self) -> &'static str {
        if self.roots.is_empty() {
            "read-only"
        } else {
            "workspace-write"
        }
    }
    pub(super) fn summary(&self) -> Value {
        json!({"mode":self.mode(),"writableRoots":self.roots,"scope":"Local AI commands only. Writes outside these roots may return Access Denied."})
    }
    pub(super) fn wrap(
        &self,
        path: &Path,
        process: &Command,
        cwd: &Path,
        timeout: u64,
    ) -> Result<(Command, Vec<u8>)> {
        let cmd = process.as_std();
        let args = cmd
            .get_args()
            .map(|a| a.to_str().context("无效的命令参数。"))
            .collect::<Result<Vec<_>>>()?;
        let request = json!({"protocol":1,"mode":self.mode(),"cwd":cwd,"writableRoots":self.roots,"program":cmd.get_program().to_str().context("无效的程序路径。")?,"args":args,"timeoutSeconds":timeout});
        let mut helper = command(&path);
        helper.arg("--run");
        for (k, v) in cmd.get_envs() {
            if let Some(v) = v {
                helper.env(k, v);
            } else {
                helper.env_remove(k);
            }
        }
        Ok((helper, serde_json::to_vec(&request)?))
    }
}
