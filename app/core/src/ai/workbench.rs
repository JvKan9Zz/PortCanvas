use self::FrameSource::*;
use super::{
    redact, remote::execute_remote_control, RemoteFolder, ToolContext, ToolRequest,
    TurnFileTracker, WorkbenchObservation,
};
use crate::{
    application::{HostConfirmation, HostIdentity},
    plugin_runtime::UiSpec,
    services::Services,
    terminal_pool::AI_TAB_KEY,
};
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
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

/// Optional host hooks for active workbench control (background AI terminal,
/// interactive host identity confirmation, and live declarative plugin control).
pub trait WorkbenchControls: Send + Sync {
    fn ensure_ai_terminal<'a>(
        &'a self,
        _generation: u64,
    ) -> Pin<Box<dyn Future<Output = Result<Option<u64>>> + Send + 'a>> {
        Box::pin(async { Ok(None) })
    }

    fn confirm_host_identity<'a>(
        &'a self,
        _identity: HostIdentity,
        _cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<bool>> + Send + 'a>> {
        Box::pin(async { Ok(false) })
    }

    fn plugin_state(&self, _plugin_id: &str) -> Option<Map<String, Value>> {
        None
    }

    fn invoke_plugin_action(
        &self,
        _plugin_id: &str,
        _action: &str,
        _item_id: &str,
        _payload: Option<Value>,
        _state: Option<Map<String, Value>>,
    ) -> Result<Value> {
        bail!("插件控制桥接尚未接入。")
    }
}

pub struct ServicesWorkbench {
    services: Arc<Services>,
    remote_folder: Option<RemoteFolder>,
    snapshots: Option<Arc<dyn WorkbenchSnapshots>>,
    controls: Option<Arc<dyn WorkbenchControls>>,
    tracker: Option<Arc<Mutex<TurnFileTracker>>>,
    workspace: Option<ToolContext>,
}

impl ServicesWorkbench {
    pub fn new(services: Arc<Services>) -> Self {
        Self {
            services,
            remote_folder: None,
            snapshots: None,
            controls: None,
            tracker: None,
            workspace: None,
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

    pub fn with_controls(mut self, controls: Arc<dyn WorkbenchControls>) -> Self {
        self.controls = Some(controls);
        self
    }

    pub fn with_file_tracker(mut self, tracker: Arc<Mutex<TurnFileTracker>>) -> Self {
        self.tracker = Some(tracker);
        self
    }

    pub fn with_workspace(mut self, workspace: ToolContext) -> Self {
        self.workspace = Some(workspace);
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
                ToolRequest::ConnectDevice {
                    device_id,
                    device_name,
                } => {
                    let id_query = device_id.trim();
                    let name_query = device_name.trim();
                    ensure!(
                        !id_query.is_empty() || !name_query.is_empty(),
                        "请提供要连接的已保存设备 ID 或名称。"
                    );
                    let saved = services.profiles.lock().unwrap().read()?.devices;
                    let profile = if !id_query.is_empty() {
                        saved
                            .into_iter()
                            .find(|item| item.id == id_query)
                            .context("找不到指定 ID 的已保存设备。")?
                    } else {
                        let mut matches: Vec<_> = saved
                            .into_iter()
                            .filter(|item| item.name == name_query)
                            .collect();
                        ensure!(!matches.is_empty(), "找不到指定名称的已保存设备。");
                        if matches.len() > 1 {
                            let ids = matches
                                .iter()
                                .map(|item| item.id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ");
                            bail!("存在多个同名设备，请使用 device_id 指定：{ids}");
                        }
                        matches.remove(0)
                    };
                    if let Ok(active) = services.devices.connection() {
                        if active.profile.id == profile.id {
                            return Ok(WorkbenchOutput::structured(json!({
                                "ssh": "connected",
                                "alreadyConnected": true,
                                "deviceId": profile.id,
                                "deviceName": profile.name,
                                "message": "设备已连接。",
                            })));
                        }
                    }
                    let controls = self.controls.clone();
                    let confirm: HostConfirmation = Arc::new(move |identity, host_cancel| {
                        let controls = controls.clone();
                        Box::pin(async move {
                            if let Some(controls) = controls {
                                controls.confirm_host_identity(identity, host_cancel).await
                            } else {
                                bail!("设备主机指纹尚未信任，请在设备页手动首次连接并核对指纹。");
                            }
                        })
                    });
                    let connect_future = services.connect(
                        profile.clone(),
                        zeroize::Zeroizing::new(String::new()),
                        confirm,
                    );
                    let result = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            services.disconnect().await;
                            bail!("连接已取消。");
                        }
                        result = connect_future => result,
                    };
                    result.map_err(|err| anyhow::anyhow!("{}", redact(&err.to_string())))?;
                    json!({
                        "ssh": "connected",
                        "alreadyConnected": false,
                        "deviceId": profile.id,
                        "deviceName": profile.name,
                        "message": "设备连接成功。",
                    })
                }
                ToolRequest::DisconnectDevice => {
                    services.disconnect().await;
                    json!({"ssh": "disconnected", "message": "设备已断开"})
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
                    let other_active = if let Ok(connection) = services.devices.connection() {
                        let own = services.terminal.own_sessions(&connection.profile);
                        crate::terminal_guard::check_active_execution(&connection, None, &own, true)
                            .await
                            .unwrap_or_default()
                            .into_iter()
                            .map(|item| {
                                json!({
                                    "source": item.source,
                                    "sourceLabel": item.source.label(false),
                                    "session": item.session,
                                    "pid": item.pid,
                                    "command": item.command,
                                })
                            })
                            .collect::<Vec<_>>()
                    } else {
                        Vec::new()
                    };
                    json!({
                        "isolation": "per_computer",
                        "tabs": tabs,
                        "otherActiveExecutions": other_active,
                    })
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
                ToolRequest::RunTerminalCommand {
                    command,
                    cwd,
                    timeout_seconds,
                } => {
                    ensure!(
                        observation.authorized(),
                        "终端命令必须经用户明确确认后方可执行。"
                    );
                    let command_trimmed = command.trim();
                    ensure!(
                        !command_trimmed.is_empty()
                            && command_trimmed.len() <= 4096
                            && !command_trimmed.contains('\0'),
                        "请输入 1–4096 字节的有效命令。"
                    );
                    let cwd_trimmed = cwd.trim();
                    ensure!(
                        !cwd_trimmed.contains('\0')
                            && !cwd_trimmed.contains('\r')
                            && !cwd_trimmed.contains('\n'),
                        "工作目录包含无效字符。"
                    );
                    let (generation, connection) = services.devices.connection_with_generation()?;
                    let device_key = connection.profile.terminal_name();
                    if crate::terminal_guard::is_code_execution_command(command_trimmed) {
                        let ai_session = services
                            .terminal
                            .session_name_for_key(&connection.profile, AI_TAB_KEY);
                        let own_sessions = services.terminal.own_sessions(&connection.profile);
                        let conflicts = crate::terminal_guard::check_active_execution(
                            &connection,
                            Some(&ai_session),
                            &own_sessions,
                            true,
                        )
                        .await?;
                        if !conflicts.is_empty() {
                            bail!("{}", crate::terminal_guard::format_ai_conflict_error(&conflicts));
                        }
                    }
                    let (terminal, terminal_id) = if let Some(controls) = &self.controls {
                        if let Some(id) = controls.ensure_ai_terminal(generation).await? {
                            let service = services.terminal.get(AI_TAB_KEY, Some(&device_key))?;
                            (service, id)
                        } else {
                            let service = services.terminal.ensure_ai(Some(&device_key))?;
                            let id = start_headless_ai_terminal(&service).await?;
                            (service, id)
                        }
                    } else {
                        let service = services.terminal.ensure_ai(Some(&device_key))?;
                        let id = start_headless_ai_terminal(&service).await?;
                        (service, id)
                    };
                    let mut rx = terminal.subscribe_output();
                    let token = uuid::Uuid::new_v4().simple().to_string();
                    let tag = &token[..12];
                    let marker_prefix = format!("__PC_AI_DONE_{tag}__:");
                    let normalized = command_trimmed.replace("\r\n", "\n").replace('\r', "\n");
                    let run_body = if cwd_trimmed.is_empty() {
                        normalized
                    } else {
                        format!(
                            "cd {} && {{ {}; }}",
                            shell_quote(cwd_trimmed),
                            normalized.trim_end().trim_end_matches(';')
                        )
                    };
                    let wire = if run_body.contains('\n') {
                        format!(
                            "(\n{run_body}\n); __pc_rc=$?; printf '\\n__PC_AI_%s__:%d\\n' 'DONE_{tag}' \"$__pc_rc\"\r"
                        )
                    } else {
                        let body = run_body.trim_end().trim_end_matches(';');
                        format!(
                            "{{ {body}; }}; __pc_rc=$?; printf '\\n__PC_AI_%s__:%d\\n' 'DONE_{tag}' \"$__pc_rc\"\r"
                        )
                    };
                    terminal.write(terminal_id, wire).await?;

                    let timeout = Duration::from_secs(timeout_seconds.unwrap_or(30).clamp(1, 600));
                    let deadline = tokio::time::Instant::now() + timeout;
                    let mut raw_output: Vec<u8> = Vec::new();
                    let mut completed = false;
                    let mut exit_code: Option<i32> = None;

                    loop {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => {
                                let _ = terminal.write(terminal_id, "\x03".into()).await;
                                bail!("命令执行已停止，已向 AI 终端发送 Ctrl+C。");
                            }
                            _ = tokio::time::sleep_until(deadline) => {
                                break;
                            }
                            chunk = rx.recv() => {
                                let Some(chunk) = chunk else {
                                    break;
                                };
                                if raw_output.len() < 256 * 1024 {
                                    let room = (256usize * 1024).saturating_sub(raw_output.len());
                                    raw_output.extend_from_slice(&chunk[..chunk.len().min(room)]);
                                }
                                let plain = strip_ansi(&raw_output);
                                if let Some((code, _)) = parse_done_marker(&plain, &marker_prefix) {
                                    completed = true;
                                    exit_code = Some(code);
                                    break;
                                }
                            }
                        }
                    }

                    ensure!(
                        services.devices.generation() == generation,
                        "设备连接已变化。"
                    );
                    let plain = strip_ansi(&raw_output);
                    let cleaned = clean_terminal_capture(&plain, &marker_prefix, tag);
                    json!({
                        "device": connection.profile.name,
                        "terminalTab": AI_TAB_KEY,
                        "terminalTitle": "AI 终端",
                        "cwd": cwd_trimmed,
                        "command": command_trimmed,
                        "completed": completed,
                        "stillRunning": !completed,
                        "exitCode": exit_code,
                        "output": cleaned,
                    })
                }
                ToolRequest::StopTerminalCommand => {
                    let (generation, connection) = services.devices.connection_with_generation()?;
                    let device_key = connection.profile.terminal_name();
                    let terminal = match services.terminal.get(AI_TAB_KEY, Some(&device_key)) {
                        Ok(service) => service,
                        Err(_) => {
                            return Ok(WorkbenchOutput::structured(json!({
                                "terminalTab": AI_TAB_KEY,
                                "terminalTitle": "AI 终端",
                                "stopped": false,
                                "message": "AI 终端尚未启动。",
                            })));
                        }
                    };
                    let snap = terminal.snapshot();
                    let Some(terminal_id) = snap["id"]
                        .as_u64()
                        .filter(|_| snap["phase"] == "connected")
                    else {
                        return Ok(WorkbenchOutput::structured(json!({
                            "terminalTab": AI_TAB_KEY,
                            "terminalTitle": "AI 终端",
                            "stopped": false,
                            "message": "AI 终端当前未连接。",
                        })));
                    };
                    let mut rx = terminal.subscribe_output();
                    terminal.write(terminal_id, "\x03".into()).await?;
                    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
                    let mut raw = Vec::new();
                    loop {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => bail!("请求已停止。"),
                            _ = tokio::time::sleep_until(deadline) => break,
                            chunk = rx.recv() => {
                                let Some(chunk) = chunk else { break; };
                                if raw.len() < 16 * 1024 {
                                    raw.extend_from_slice(&chunk);
                                }
                            }
                        }
                    }
                    ensure!(
                        services.devices.generation() == generation,
                        "设备连接已变化。"
                    );
                    json!({
                        "terminalTab": AI_TAB_KEY,
                        "terminalTitle": "AI 终端",
                        "signal": "SIGINT (Ctrl+C)",
                        "stopped": true,
                        "output": strip_ansi(&raw).trim(),
                    })
                }
                ToolRequest::ListRemoteFiles { .. }
                | ToolRequest::ReadRemoteFile { .. }
                | ToolRequest::SearchRemoteFile { .. }
                | ToolRequest::PreviewRemoteEdit { .. } => {
                    let text = super::remote::execute_remote_read(
                        &services.devices,
                        self.remote_folder.as_ref(),
                        request,
                        observation.permission(),
                        observation.approved(),
                        cancel,
                    )
                    .await?;
                    return Ok(WorkbenchOutput::text(text));
                }
                ToolRequest::WriteRemoteFile { .. }
                | ToolRequest::EditRemoteFile { .. }
                | ToolRequest::UploadRemoteFile { .. }
                | ToolRequest::DownloadRemoteFile { .. }
                | ToolRequest::DeleteRemoteFile { .. } => {
                    let text = execute_remote_control(
                        &services.devices,
                        self.remote_folder.as_ref(),
                        self.workspace.as_ref(),
                        request,
                        observation.authorized(),
                        self.tracker.as_ref(),
                        cancel,
                    )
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
                ToolRequest::ListPluginActions { plugin_id } => {
                    let filter = plugin_id.trim();
                    let installed = services.plugins.installed()?;
                    let targets: Vec<_> = if !filter.is_empty() {
                        let plugin = installed
                            .into_iter()
                            .find(|item| item.manifest.id == filter)
                            .with_context(|| format!("找不到插件：{filter}"))?;
                        ensure!(plugin.enabled, "插件 {filter} 未启用。");
                        ensure!(
                            plugin.manifest.is_declarative(),
                            "插件 {filter} 不支持声明式动作调用。"
                        );
                        vec![plugin]
                    } else {
                        installed
                            .into_iter()
                            .filter(|item| item.enabled && item.manifest.is_declarative())
                            .collect()
                    };
                    let mut summaries = Vec::new();
                    for plugin in targets {
                        let id = &plugin.manifest.id;
                        let spec = UiSpec::parse(&services.plugins.ui_spec_text(id)?)?;
                        let live_state = self
                            .controls
                            .as_ref()
                            .and_then(|controls| controls.plugin_state(id));
                        let running = live_state.is_some();
                        let state = live_state.unwrap_or_else(|| {
                            spec.initial_state
                                .iter()
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect()
                        });
                        let mut task_actions = Vec::new();
                        if let Some(tasks) = state.get("tasks").and_then(Value::as_array) {
                            for task in tasks.iter().take(20) {
                                if let Some(tid) = task.get("id").and_then(Value::as_str) {
                                    let actions: Vec<String> = task
                                        .get("actions")
                                        .and_then(Value::as_array)
                                        .into_iter()
                                        .flatten()
                                        .filter_map(|item| {
                                            item.get("action")
                                                .and_then(Value::as_str)
                                                .map(str::to_owned)
                                        })
                                        .collect();
                                    if !actions.is_empty() {
                                        task_actions.push(json!({"itemId": tid, "actions": actions}));
                                    }
                                }
                            }
                        }
                        summaries.push(json!({
                            "id": id,
                            "name": plugin.manifest.name,
                            "version": plugin.manifest.version.to_string(),
                            "requiresDevice": plugin.manifest.requires_device(),
                            "running": running,
                            "actions": spec.declared_actions(),
                            "stateKeys": spec.declared_state_keys(),
                            "supportsSetState": !spec.declared_state_keys().is_empty(),
                            "taskActions": task_actions,
                            "state": state,
                        }));
                    }
                    json!(summaries)
                }
                ToolRequest::InvokePluginAction {
                    plugin_id,
                    action,
                    item_id,
                    payload,
                    state,
                } => {
                    let pid = plugin_id.trim();
                    let action_name = action.trim();
                    ensure!(!pid.is_empty(), "请提供插件 ID。");
                    ensure!(!action_name.is_empty(), "请提供要调用的插件动作名称。");
                    ensure!(
                        !matches!(action_name, "open_dir" | "set_save_dir"),
                        "出于安全边界限制，助手不允许调用该系统文件动作。"
                    );
                    let installed = services.plugins.installed()?;
                    let plugin = installed
                        .into_iter()
                        .find(|item| item.manifest.id == pid)
                        .with_context(|| format!("找不到插件：{pid}"))?;
                    ensure!(plugin.enabled, "插件 {pid} 未启用，无法调用其动作。");
                    ensure!(
                        plugin.manifest.is_declarative(),
                        "插件 {pid} 不支持声明式动作调用。"
                    );
                    let manifest = services.plugins.active_manifest(pid)?;
                    if manifest.requires_device() {
                        ensure!(
                            services.devices.connection().is_ok(),
                            "该插件需要连接设备后才能调用。"
                        );
                    }
                    let spec = UiSpec::parse(&services.plugins.ui_spec_text(pid)?)?;
                    if let Some(patch) = state {
                        spec.validate_state_patch(patch)?;
                    }
                    let is_set_state = action_name == "set_state";
                    let is_declared = spec
                        .declared_actions()
                        .iter()
                        .any(|item| item.action == action_name);
                    let is_task_action = !item_id.trim().is_empty()
                        && matches!(
                            action_name,
                            "pause" | "resume" | "cancel" | "retry" | "remove" | "stop"
                        );
                    if is_set_state {
                        ensure!(
                            state.as_ref().is_some_and(|map| !map.is_empty()),
                            "调用 set_state 时必须提供非空的 state 参数。"
                        );
                    } else {
                        ensure!(
                            is_declared || is_task_action,
                            "插件 {pid} 未暴露动作：{action_name}"
                        );
                    }
                    let controls = self
                        .controls
                        .as_ref()
                        .context("插件控制桥接尚未接入。")?;
                    controls.invoke_plugin_action(
                        pid,
                        action_name,
                        item_id.trim(),
                        payload.clone(),
                        state.clone(),
                    )?
                }
                ToolRequest::GetPoseTelemetry => services.pose.snapshot(),
                ToolRequest::CaptureCameraFrame { source } => return self.frame(*source),
                _ => bail!("该工具不属于工作台接口。"),
            };
            Ok(WorkbenchOutput::structured(value))
        })
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

async fn start_headless_ai_terminal(service: &crate::terminal::TerminalService) -> Result<u64> {
    let snap = service.snapshot();
    if snap["phase"] == "connected" {
        if let Some(id) = snap["id"].as_u64() {
            return Ok(id);
        }
    }
    let ack = service.clone();
    let sink: crate::terminal::OutputSink = Arc::new(move |frame: Vec<u8>| {
        if frame.len() >= 16 {
            let id = u64::from_le_bytes(frame[..8].try_into()?);
            let seq = u64::from_le_bytes(frame[8..16].try_into()?);
            ack.ack(id, seq);
        }
        Ok(())
    });
    let state = service.start(100, 30, sink).await?;
    state["id"].as_u64().context("无法取得 AI 终端会话标识。")
}

fn strip_ansi(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if ch == '\r' {
            if chars.peek() != Some(&'\n') {
                out.push('\n');
            }
            continue;
        }
        if !ch.is_control() || ch == '\n' || ch == '\t' {
            out.push(ch);
        }
    }
    out
}

fn parse_done_marker(text: &str, prefix: &str) -> Option<(i32, usize)> {
    let start = text.find(prefix)?;
    let rest = &text[start + prefix.len()..];
    let line_end = rest.find('\n')?;
    let code = rest[..line_end].trim().parse::<i32>().ok()?;
    Some((code, start))
}

fn clean_terminal_capture(text: &str, marker_prefix: &str, tag: &str) -> String {
    let truncated = if let Some((_, start)) = parse_done_marker(text, marker_prefix) {
        &text[..start]
    } else {
        text
    };
    let lines: Vec<&str> = truncated
        .lines()
        .filter(|line| {
            !line.contains(&format!("DONE_{tag}"))
                && !line.contains("__pc_rc=$?; printf")
                && !line.contains(marker_prefix)
        })
        .collect();
    let joined = lines.join("\n");
    let trimmed = joined.trim();
    if trimmed.chars().count() > 16_000 {
        let kept: String = trimmed
            .chars()
            .rev()
            .take(16_000)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        format!("…\n{kept}")
    } else {
        trimmed.to_owned()
    }
}
