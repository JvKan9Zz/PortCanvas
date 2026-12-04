use self::FrameSource::*;
use super::{redact, Permission, RemoteFolder, ToolRequest, WorkbenchObservation};
use crate::services::Services;
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{future::Future, path::PathBuf, pin::Pin, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum FrameSource {
    #[serde(skip_deserializing)]
    Desktop,
    Vision,
    Arena,
    SharedCamera,
    VideoCapture,
}

impl FrameSource {
    pub fn label(self) -> &'static str {
        match self {
            Desktop => "remote desktop",
            Vision => "vision studio",
            Arena => "arena camera",
            SharedCamera => "shared camera preview",
            VideoCapture => "video capture",
        }
    }
}

#[derive(Clone)]
pub struct WorkbenchFrame {
    source: FrameSource,
    mime: &'static str,
    bytes: Arc<[u8]>,
    width: u32,
    height: u32,
    saved_path: Option<PathBuf>,
}

impl WorkbenchFrame {
    pub fn new(
        source: FrameSource,
        bytes: Arc<[u8]>,
        width: u32,
        height: u32,
        saved_path: Option<PathBuf>,
    ) -> Result<Self> {
        ensure!(
            bytes.len() <= 2 * 1024 * 1024,
            "抓帧超过 2 MiB，请缩小图像。"
        );
        ensure!(
            width > 0 && height > 0 && width <= 4096 && height <= 4096,
            "抓帧尺寸无效。"
        );
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            "image/jpeg"
        } else {
            bail!("抓帧须为 PNG 或 JPEG。");
        };
        Ok(Self {
            source,
            mime,
            bytes,
            width,
            height,
            saved_path,
        })
    }

    pub fn source(&self) -> FrameSource {
        self.source
    }
    pub fn mime(&self) -> &'static str {
        self.mime
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    pub fn saved_path(&self) -> Option<&std::path::Path> {
        self.saved_path.as_deref()
    }

    pub(crate) fn description(&self) -> String {
        let mut description = format!(
            "{} frame, {} × {} ({})",
            self.source.label(),
            self.width,
            self.height,
            self.mime
        );
        if let Some(path) = &self.saved_path {
            description.push_str(&format!(
                ". Saved locally: {}",
                redact(&path.display().to_string())
            ));
        }
        description
    }
}

pub struct WorkbenchOutput {
    output: String,
    frame: Option<WorkbenchFrame>,
}

impl WorkbenchOutput {
    pub fn text(text: impl AsRef<str>) -> Self {
        Self {
            output: redact(text.as_ref()).chars().take(64 * 1024).collect(),
            frame: None,
        }
    }

    fn structured(mut value: Value) -> Self {
        fn clean(value: &mut Value) {
            match value {
                Value::String(text) => *text = redact(text),
                Value::Array(items) => items.iter_mut().for_each(clean),
                Value::Object(fields) => fields.iter_mut().for_each(|(key, value)| {
                    if super::diagnostics::credential_field(key) {
                        *value = json!("[REDACTED]");
                    } else {
                        clean(value);
                    }
                }),
                _ => {}
            }
        }
        clean(&mut value);
        let output = value.to_string();
        let output = if output.len() <= 512 * 1024 {
            output
        } else {
            "工作台结果过大，请缩小查询范围。".into()
        };
        Self {
            output,
            frame: None,
        }
    }

    pub fn image(frame: WorkbenchFrame) -> Self {
        Self {
            output: frame.description(),
            frame: Some(frame),
        }
    }

    pub fn output(&self) -> &str {
        &self.output
    }
    pub fn frame(&self) -> Option<&WorkbenchFrame> {
        self.frame.as_ref()
    }
    pub fn into_parts(self) -> (String, Option<WorkbenchFrame>) {
        (self.output, self.frame)
    }
}

pub trait WorkbenchBridge: Send + Sync {
    fn observe<'a>(
        &'a self,
        observation: WorkbenchObservation<'a>,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<WorkbenchOutput>> + Send + 'a>>;
}

/// Host-owned previews. Return the latest displayed snapshot for this connection
/// generation. These methods must not open a session or activate a device.
pub trait WorkbenchSnapshots: Send + Sync {
    fn terminal_output(&self, generation: u64, tab: &str, terminal_id: u64) -> Result<String>;
    fn frame(&self, generation: u64, source: FrameSource) -> Result<WorkbenchFrame>;
}

pub struct ServicesWorkbench {
    services: Arc<Services>,
    remote_folder: Option<RemoteFolder>,
    snapshots: Option<Arc<dyn WorkbenchSnapshots>>,
}

impl ServicesWorkbench {
    pub fn new(services: Arc<Services>) -> Self {
        Self {
            services,
            remote_folder: None,
            snapshots: None,
        }
    }

    pub fn with_remote_folder(mut self, folder: RemoteFolder) -> Self {
        self.remote_folder = Some(folder);
        self
    }

    pub fn with_snapshots(mut self, snapshots: Arc<dyn WorkbenchSnapshots>) -> Self {
        self.snapshots = Some(snapshots);
        self
    }

    fn snapshots(&self) -> Result<&dyn WorkbenchSnapshots> {
        self.snapshots.as_deref().context("工作台预览尚未接入。")
    }

    fn frame(&self, source: FrameSource) -> Result<WorkbenchOutput> {
        let generation = self.services.devices.generation();
        if source != VideoCapture {
            self.services.devices.connection()?;
        }
        // The host can share the most recent displayed preview after leaving its page.
        let desktop = self.services.desktop.id();
        let frame = self.snapshots()?.frame(generation, source)?;
        ensure!(frame.source() == source, "抓帧来源已变化。");
        ensure!(
            self.services.devices.generation() == generation,
            "设备连接已变化。"
        );
        ensure!(
            source != Desktop || self.services.desktop.id() == desktop,
            "远程桌面连接已变化。"
        );
        Ok(WorkbenchOutput::image(frame))
    }
}

impl WorkbenchBridge for ServicesWorkbench {
    fn observe<'a>(
        &'a self,
        observation: WorkbenchObservation<'a>,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<WorkbenchOutput>> + Send + 'a>> {
        Box::pin(async move {
            let services = &self.services;
            let request = observation.request();
            let value = match request {
                ToolRequest::ListSavedDevices => {
                    let saved = services.profiles.lock().unwrap().read()?.devices;
                    let active = services
                        .devices
                        .connection()
                        .ok()
                        .map(|connection| connection.profile.id.clone());
                    let devices = saved
                        .iter()
                        .map(|profile| {
                            json!({"id": profile.id, "name": profile.name,
                            "connected": active.as_ref() == Some(&profile.id)})
                        })
                        .collect::<Vec<_>>();
                    json!({"devices": devices, "ssh": services.devices.snapshot()["ssh"], "activeDevice": active})
                }
                ToolRequest::GetDiscoverySnapshot => {
                    let snapshot = services.discovery.snapshot();
                    let hosts = snapshot["devices"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(256)
                        .map(|host| json!({"host": host["host"], "port": host["port"]}))
                        .collect::<Vec<_>>();
                    json!({"status": snapshot["status"], "checked": snapshot["checked"],
                        "total": snapshot["total"], "limited": snapshot["limited"],
                        "devices": hosts, "truncated": hosts.len() < snapshot["devices"].as_array().map_or(0, Vec::len)})
                }
                ToolRequest::ListTerminalTabs => {
                    let tabs = services.terminal.list()?;
                    let tabs = tabs["tabs"].as_array().into_iter().flatten().map(|tab| {
                        json!({"key": tab["key"], "title": tab["title"], "phase": tab["state"]["phase"]})
                    }).collect::<Vec<_>>();
                    json!(tabs)
                }
                ToolRequest::ReadTerminalOutput { terminal_tab } => {
                    let (generation, connection) = services.devices.connection_with_generation()?;
                    crate::terminal_pool::validate_key(terminal_tab)?;
                    let terminal = services
                        .terminal
                        .get(terminal_tab, Some(&connection.profile.terminal_name()))?;
                    let state = terminal.snapshot();
                    let terminal_id = state["id"]
                        .as_u64()
                        .filter(|_| state["phase"] == "connected")
                        .context("终端尚未连接。")?;
                    let text =
                        self.snapshots()?
                            .terminal_output(generation, terminal_tab, terminal_id)?;
                    let current = terminal.snapshot();
                    ensure!(
                        services.devices.generation() == generation
                            && current["id"] == terminal_id
                            && current["phase"] == "connected",
                        "设备或终端连接已变化。"
                    );
                    return Ok(WorkbenchOutput::text(text));
                }
                ToolRequest::ListRemoteFiles { .. }
                | ToolRequest::ReadRemoteFile { .. }
                | ToolRequest::SearchRemoteFile { .. }
                | ToolRequest::PreviewRemoteEdit { .. } => {
                    let folder = self
                        .remote_folder
                        .as_ref()
                        .context("请先在文件页打开已连接设备的文件夹。")?;
                    let text = folder
                        .execute(&services.devices, request, Permission::AskAll, true, cancel)
                        .await?;
                    return Ok(WorkbenchOutput::text(text));
                }
                ToolRequest::ListRunLogs {
                    device,
                    project,
                    limit,
                } => {
                    services
                        .logs
                        .ai_recent(
                            device.clone(),
                            project.clone(),
                            limit.unwrap_or(20).clamp(1, 100),
                        )
                        .await?
                }
                ToolRequest::ReadRunLog { id, query } => {
                    services.logs.ai_read(id.to_string(), query.clone()).await?
                }
                ToolRequest::GetDeviceMetrics => {
                    services
                        .arena
                        .metrics_for_generation(services.devices.generation(), cancel)
                        .await?
                }
                ToolRequest::GetDesktopStatus => {
                    let state = services.devices.snapshot();
                    json!({"desktop": state["desktop"], "session": services.desktop.id()})
                }
                ToolRequest::CaptureDesktopFrame => return self.frame(Desktop),
                ToolRequest::ListInstalledPlugins => {
                    let plugins = services.plugins.installed()?.into_iter().map(|plugin| {
                        json!({"id": plugin.manifest.id, "name": plugin.manifest.name,
                            "version": plugin.manifest.version.to_string(), "enabled": plugin.enabled,
                            "declarative": plugin.manifest.is_declarative()})
                    }).collect::<Vec<_>>();
                    json!(plugins)
                }
                ToolRequest::GetPoseTelemetry => services.pose.snapshot(),
                ToolRequest::CaptureCameraFrame { source } => return self.frame(*source),
                _ => bail!("该工具不属于工作台只读接口。"),
            };
            Ok(WorkbenchOutput::structured(value))
        })
    }
}
