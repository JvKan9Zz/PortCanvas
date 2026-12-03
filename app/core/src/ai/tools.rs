use super::{
    diagnostics::{list, read_lines, scoped_path, search, strip_root, within},
    diff::{revert_with, write_snapshot},
    redact, Attachment, Diagnostics, Permission, TurnFileTracker,
};
use super::{FrameSource, WorkbenchBridge, WorkbenchOutput};
use crate::session::DeviceManager;
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Approval {
    Automatic,
    Required,
}

pub struct WorkbenchObservation<'a>(&'a ToolRequest);

impl WorkbenchObservation<'_> {
    pub fn request(&self) -> &ToolRequest {
        self.0
    }
}

fn is_match_program(path: &Path) -> bool {
    path.to_string_lossy().split(['/', '\\']).any(|part| {
        part.trim_end_matches([' ', '.']).eq_ignore_ascii_case("match_program")
    })
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolRequest {
    ListAppFiles {
        #[serde(default = "install_root")]
        root: String,
        #[serde(default)]
        path: PathBuf,
    },
    ReadAppFile {
        #[serde(default = "install_root")]
        root: String,
        path: PathBuf,
        #[serde(default)]
        start_line: Option<usize>,
        #[serde(default)]
        lines: Option<usize>,
    },
    SearchAppLogs {
        query: String,
    },
    SearchAppFiles {
        query: String,
        #[serde(default = "install_root")]
        root: String,
        #[serde(default)]
        path: PathBuf,
    },
    ListWorkspaceFiles {
        #[serde(default)]
        path: PathBuf,
    },
    ReadWorkspaceFile {
        path: PathBuf,
        #[serde(default)]
        start_line: Option<usize>,
        #[serde(default)]
        lines: Option<usize>,
        #[serde(default)]
        line_numbers: bool,
    },
    SearchWorkspace {
        query: String,
        #[serde(default)]
        path: PathBuf,
    },
    WriteWorkspaceFile {
        path: PathBuf,
        content: String,
    },
    EditWorkspaceFile {
        path: PathBuf,
        old: String,
        new: String,
    },
    DeleteWorkspaceFile {
        path: PathBuf,
    },
    GetRemoteDeviceStatus,
    ListRemoteFiles {
        #[serde(default)]
        path: String,
    },
    ReadRemoteFile {
        path: String,
        #[serde(default)]
        start_line: Option<usize>,
        #[serde(default)]
        lines: Option<usize>,
    },
    SearchRemoteFile {
        path: String,
        query: String,
    },
    ListSavedDevices,
    GetDiscoverySnapshot,
    ListTerminalTabs,
    ReadTerminalOutput {
        terminal_tab: String,
    },
    ListRunLogs {
        #[serde(default)]
        device: String,
        #[serde(default)]
        project: String,
        #[serde(default)]
        limit: Option<usize>,
    },
    ReadRunLog {
        id: uuid::Uuid,
        #[serde(default)]
        query: String,
    },
    GetDeviceMetrics,
    GetDesktopStatus,
    CaptureDesktopFrame,
    ListInstalledPlugins,
    GetPoseTelemetry,
    CaptureCameraFrame {
        source: FrameSource,
    },
    ReadAttachment {
        attachment_id: uuid::Uuid,
        #[serde(default)]
        start_line: Option<usize>,
        #[serde(default)]
        lines: Option<usize>,
    },
    WebSearch {
        query: String,
        #[serde(default)]
        max_results: Option<usize>,
    },
    FetchWebpage {
        url: String,
    },
}

fn install_root() -> String { "install".into() }

impl ToolRequest {
    pub fn parse(name: &str, args: Value) -> Result<Self> {
        let mut args = args.as_object().context("工具参数须为对象。")?.clone();
        args.insert("kind".into(), name.into());
        // serde's diagnostic can echo an invalid, potentially sensitive value.
        serde_json::from_value(Value::Object(args))
            .map_err(|_| anyhow::anyhow!("助手工具参数无效。"))
    }

    pub fn high_risk(&self) -> bool {
        matches!(
            self,
            Self::DeleteWorkspaceFile { .. }
                | Self::CaptureDesktopFrame
                | Self::CaptureCameraFrame { .. }
                | Self::ReadTerminalOutput { .. }
        ) || match self {
            Self::WriteWorkspaceFile { path, .. } | Self::EditWorkspaceFile { path, .. } => is_match_program(path),
            _ => false,
        }
    }

    pub fn is_web(&self) -> bool {
        matches!(self, Self::WebSearch { .. } | Self::FetchWebpage { .. })
    }

    pub async fn execute_web(&self, permission: Permission, approved: bool) -> Result<String> {
        ensure!(
            self.approval(permission) == Approval::Automatic || approved,
            "此工具须经批准后执行。"
        );
        match self {
            Self::WebSearch { query, max_results } => super::web::search(query, *max_results).await,
            Self::FetchWebpage { url } => super::web::fetch(url).await,
            _ => bail!("该工具不用于访问公开网页。"),
        }
    }

    pub fn approval(&self, permission: Permission) -> Approval {
        if permission == Permission::AskAll || self.high_risk() {
            Approval::Required
        } else {
            Approval::Automatic
        }
    }

    pub async fn execute_workbench(
        &self,
        bridge: &dyn WorkbenchBridge,
        permission: Permission,
        approved: bool,
        cancel: &CancellationToken,
    ) -> Result<WorkbenchOutput> {
        ensure!(self.is_workbench(), "该工具不属于工作台只读接口。");
        ensure!(
            approved || self.approval(permission) == Approval::Automatic,
            "此工具须经批准后执行。"
        );
        let observation = WorkbenchObservation(self);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => bail!("请求已停止。"),
            result = bridge.observe(observation, cancel) => result,
        }
        .map_err(|err| anyhow::anyhow!("{}", redact(&err.to_string())))
    }

    pub fn is_workbench(&self) -> bool {
        matches!(self, Self::ListSavedDevices | Self::GetDiscoverySnapshot
            | Self::ListTerminalTabs | Self::ReadTerminalOutput { .. }
            | Self::ListRemoteFiles { .. } | Self::ReadRemoteFile { .. } | Self::SearchRemoteFile { .. }
            | Self::ListRunLogs { .. } | Self::ReadRunLog { .. } | Self::GetDeviceMetrics
            | Self::GetDesktopStatus | Self::CaptureDesktopFrame
            | Self::ListInstalledPlugins | Self::GetPoseTelemetry | Self::CaptureCameraFrame { .. })
    }

    pub fn target(&self) -> String {
        let value = match self {
            Self::ListAppFiles { root, path } | Self::ReadAppFile { root, path, .. } | Self::SearchAppFiles { root, path, .. } => {
                format!("{root}/{}", path.display())
            }
            Self::SearchAppLogs { query } | Self::WebSearch { query, .. } => query.clone(),
            Self::FetchWebpage { url } => url.clone(),
            Self::ListWorkspaceFiles { path }
            | Self::ReadWorkspaceFile { path, .. }
            | Self::SearchWorkspace { path, .. }
            | Self::WriteWorkspaceFile { path, .. }
            | Self::EditWorkspaceFile { path, .. }
            | Self::DeleteWorkspaceFile { path } => path.display().to_string(),
            Self::ListRemoteFiles { path } | Self::ReadRemoteFile { path, .. } | Self::SearchRemoteFile { path, .. } => path.clone(),
            Self::ReadTerminalOutput { terminal_tab } => terminal_tab.clone(),
            Self::ReadRunLog { id, .. } => id.to_string(),
            Self::CaptureDesktopFrame => FrameSource::Desktop.label().into(),
            Self::CaptureCameraFrame { source } => source.label().into(),
            Self::GetRemoteDeviceStatus | Self::ListSavedDevices | Self::GetDiscoverySnapshot
            | Self::ListTerminalTabs | Self::ListRunLogs { .. } | Self::GetDeviceMetrics
            | Self::GetDesktopStatus | Self::ListInstalledPlugins | Self::GetPoseTelemetry => String::new(),
            Self::ReadAttachment { attachment_id, .. } => attachment_id.to_string(),
        };
        redact(&value)
    }
}

#[derive(Clone)]
pub struct ToolContext {
    pub diagnostics: Diagnostics,
    pub workspace: Option<PathBuf>,
    pub devices: Option<DeviceManager>,
    pub references: Vec<Attachment>,
}

impl ToolContext {
    fn workspace(&self) -> Result<&Path> {
        self.workspace.as_deref().context("请先选择工作区。")
    }

    fn workspace_path(&self, path: &Path, create: bool) -> Result<PathBuf> {
        let root = self.workspace()?;
        let relative = if path.is_absolute() {
            strip_root(path, root).unwrap_or(path)
        } else {
            path
        };
        scoped_path(root, relative, create)
    }

    fn read_workspace_path(&self, path: &Path) -> Result<PathBuf> {
        self.diagnostics.readable_path(path).unwrap_or_else(|| self.workspace_path(path, false))
    }

    fn app_path(&self, root: &str, path: &Path) -> Result<PathBuf> {
        self.diagnostics.readable_path(path)
            .unwrap_or_else(|| scoped_path(self.diagnostics.root(root)?, path, false))
    }

    fn writable(&self, path: &Path, create: bool) -> Result<PathBuf> {
        let path = self.workspace_path(path, create)?;
        let root = dunce::canonicalize(self.workspace()?)?;
        ensure!(
            path != root && within(&path, &root),
            "请选择工作区内的文件。"
        );
        ensure!(
            !self.diagnostics.is_protected(&path),
            "应用目录仅允许读取。"
        );
        // Canonicalize an existing file to account for aliases such as Windows short names.
        match dunce::canonicalize(&path) {
            Ok(resolved) => {
                ensure!(
                    within(&resolved, &root) && !self.diagnostics.is_protected(&resolved),
                    "应用目录仅允许读取。"
                );
                ensure!(fs::metadata(&resolved)?.is_file(), "请选择普通文件。");
                return Ok(resolved);
            }
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => {
                for parent in path.ancestors().skip(1) {
                    match dunce::canonicalize(parent) {
                        Ok(resolved) => {
                            ensure!(
                                within(&resolved, &root)
                                    && !self.diagnostics.is_protected(&resolved),
                                "应用目录仅允许读取。"
                            );
                            ensure!(resolved.is_dir(), "请选择普通文件。");
                            return Ok(resolved.join(path.strip_prefix(parent)?));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            Err(e) => return Err(e.into()),
        }
        Ok(path)
    }

    pub fn execute(
        &self,
        request: &ToolRequest,
        permission: Permission,
        approved: bool,
    ) -> Result<String> {
        self.execute_inner(request, permission, approved, None)
    }

    pub fn execute_tracked(
        &self,
        request: &ToolRequest,
        permission: Permission,
        approved: bool,
        tracker: &mut TurnFileTracker,
    ) -> Result<String> {
        self.execute_inner(request, permission, approved, Some(tracker))
    }

    pub fn revert_file_changes(&self, changes: &[super::FileChange]) -> Result<()> {
        revert_with(changes, |path, allow_missing| {
            self.writable(path, allow_missing)
        })
    }

    fn apply_workspace_edit(
        &self,
        path: &Path,
        value: Option<&str>,
        tracker: Option<&mut TurnFileTracker>,
    ) -> Result<()> {
        match tracker {
            Some(tracker) => tracker.apply(self.workspace()?, path, value),
            None => write_snapshot(path, value),
        }
    }

    fn execute_inner(
        &self,
        request: &ToolRequest,
        permission: Permission,
        approved: bool,
        tracker: Option<&mut TurnFileTracker>,
    ) -> Result<String> {
        ensure!(
            approved || request.approval(permission) == Approval::Automatic,
            "此工具须经批准后执行。"
        );
        let result = match request {
            ToolRequest::ListAppFiles { root, path } => {
                list(&self.app_path(root, path)?)?
            }
            ToolRequest::ReadAppFile {
                root,
                path,
                start_line,
                lines,
            } => read_lines(
                &self.app_path(root, path)?,
                start_line.unwrap_or(1),
                lines.unwrap_or(200),
            )?,
            ToolRequest::SearchAppFiles { root, path, query } => search(&self.app_path(root, path)?, query)?,
            ToolRequest::SearchAppLogs { query } => {
                let mut hits = Vec::new();
                for (label, root) in self.diagnostics.roots().filter(|(label, _)| {
                    matches!(
                        *label,
                        "debuglogs"
                            | "install_debuglogs"
                            | "install_logs"
                            | "fallback_debuglogs"
                            | "logs"
                            | "data_logs"
                            | "default_logs"
                    )
                }) {
                    if root.is_dir() {
                        let path = dunce::canonicalize(root)?;
                        if hits.iter().any(|(seen, _)| seen == &path) {
                            continue;
                        }
                        hits.push((path.clone(), format!("{label}:\n{}", search(&path, query)?)));
                    }
                }
                hits.into_iter()
                    .map(|(_, result)| result)
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            ToolRequest::ListWorkspaceFiles { path } => list(&self.read_workspace_path(path)?)?,
            ToolRequest::ReadWorkspaceFile {
                path,
                start_line,
                lines,
                line_numbers,
            } => {
                let start = start_line.unwrap_or(1).max(1);
                let text = read_lines(
                    &self.read_workspace_path(path)?,
                    start,
                    lines.unwrap_or(200),
                )?;
                if *line_numbers {
                    text.lines()
                        .enumerate()
                        .map(|(index, line)| format!("{} | {line}", index + start))
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    text
                }
            }
            ToolRequest::SearchWorkspace { path, query } => {
                search(&self.read_workspace_path(path)?, query)?
            }
            ToolRequest::WriteWorkspaceFile { path, content } => {
                ensure!(content.len() <= 1024 * 1024, "工具单次最多可写入 1 MiB。");
                let path = self.writable(path, true)?;
                ensure!(approved || !is_match_program(&path), "比赛程序目录中的改动须经批准。");
                self.apply_workspace_edit(&path, Some(content), tracker)?;
                "文件已保存。".into()
            }
            ToolRequest::EditWorkspaceFile { path, old, new } => {
                let path = self.writable(path, false)?;
                ensure!(approved || !is_match_program(&path), "比赛程序目录中的改动须经批准。");
                ensure!(!old.is_empty(), "请提供要替换的原文。");
                ensure!(
                    fs::metadata(&path)?.len() <= 1024 * 1024 && new.len() <= 1024 * 1024,
                    "工具单次最多可编辑 1 MiB。"
                );
                let contents = fs::read_to_string(&path)?;
                let matches: Vec<_> = contents
                    .match_indices(old)
                    .map(|(offset, _)| offset)
                    .take(9)
                    .collect();
                ensure!(
                    !matches.is_empty(),
                    "没有找到要替换的原文。请读取目标行并提供完全一致的文本。"
                );
                if matches.len() > 1 {
                    let lines = matches
                        .iter()
                        .take(8)
                        .map(|&offset| {
                            (1 + contents.as_bytes()[..offset]
                                .iter()
                                .filter(|&&byte| byte == b'\n')
                                .count())
                            .to_string()
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    let more = if matches.len() > 8 { ", …" } else { "" };
                    bail!("要替换的原文在多处匹配（行 {lines}{more}）。请扩大上下文，确保只匹配一次。");
                }
                let mut revised = contents;
                let start = matches[0];
                revised.replace_range(start..start + old.len(), new);
                self.apply_workspace_edit(&path, Some(&revised), tracker)?;
                "文件已更新。".into()
            }
            ToolRequest::DeleteWorkspaceFile { path } => {
                self.apply_workspace_edit(&self.writable(path, false)?, None, tracker)?;
                "文件已删除。".into()
            }
            ToolRequest::ListRemoteFiles { .. } | ToolRequest::ReadRemoteFile { .. } => {
                bail!("请先在文件页打开已连接设备的文件夹。");
            }
            ToolRequest::ReadAttachment {
                attachment_id,
                start_line,
                lines,
            } => self
                .references
                .iter()
                .find(|attachment| attachment.id == *attachment_id)
                .context("此会话中找不到该附件。")?
                .read_reference(start_line.unwrap_or(1), lines.unwrap_or(200))?,
            ToolRequest::GetRemoteDeviceStatus => {
                let state = self
                    .devices
                    .as_ref()
                    .context("设备服务不可用。")?
                    .snapshot();
                if state["ssh"] != "connected" {
                    bail!("当前没有通过 SSH 连接的设备。");
                }
                // Device state can include user profile and connection details.
                json!({ "ssh": state["ssh"], "desktop": state["desktop"], "stage": state["connectionStage"] }).to_string()
            }
            ToolRequest::WebSearch { .. } | ToolRequest::FetchWebpage { .. } => {
                bail!("联网工具必须通过专用执行入口。");
            }
            _ => bail!("请通过工作台只读接口执行该工具。"),
        };
        Ok(redact(&result))
    }
}

pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub input: Value,
}

impl ToolSpec {
    pub fn with_workbench(
        workspace: bool,
        connected: bool,
        remote_files: bool,
        references: bool,
        web_search_enabled: bool,
        snapshots: bool,
    ) -> Vec<Self> {
        let mut specs = Self::available(workspace, connected, remote_files, references, web_search_enabled);
        let string = |key| (key, "string", false);
        specs.extend([
            spec("list_saved_devices", "List saved device names and IDs and the active SSH connection status.", &[]),
            spec("get_discovery_snapshot", "Read results of the user's last LAN discovery.", &[]),
            spec("list_terminal_tabs", "List the current workbench terminal tabs.", &[]),
            spec("list_run_logs", "List recent program logs, optionally filtered by device and project keys.", &[string("device"), string("project"), ("limit", "integer", false)]),
            spec("read_run_log", "Read the redacted tail of a program log by ID. Set query to return matching lines only.", &[("id", "string", true), string("query")]),
            spec("get_desktop_status", "Get the current remote desktop status.", &[]),
            spec("list_installed_plugins", "List installed plugins and whether they are enabled.", &[]),
            spec("get_pose_telemetry", "Read the latest pose telemetry if already available.", &[]),
        ]);
        if connected {
            specs.push(spec("get_device_metrics", "Read one device performance sample over the current SSH connection.", &[]));
            if remote_files {
                specs.push(spec("search_remote_file", "Search one UTF-8 file in the selected remote folder for a literal string. Use a relative path.", &[("path", "string", true), ("query", "string", true)]));
            }
            if snapshots {
                specs.extend([
                    spec("read_terminal_output", "Read recent visible terminal output after user confirmation.", &[("terminal_tab", "string", true)]),
                    spec("capture_desktop_frame", "Share the latest displayed remote desktop preview after user confirmation.", &[]),
                ]);
            }
        }
        if snapshots {
            let mut camera = spec("capture_camera_frame", "Share the latest displayed camera preview after user confirmation.", &[("source", "string", true)]);
            camera.input["properties"]["source"]["enum"] = json!(["vision", "arena", "shared_camera", "video_capture"]);
            specs.push(camera);
        }
        specs
    }

    pub fn available(
        workspace: bool,
        connected: bool,
        remote_files: bool,
        references: bool,
        web_search_enabled: bool,
    ) -> Vec<Self> {
        let path = ("path", "string", true);
        let optional_path = ("path", "string", false);
        let start = ("start_line", "integer", false);
        let lines = ("lines", "integer", false);
        let root = ("root", "string", false);
        let query = ("query", "string", true);
        let mut specs = vec![
            spec("list_app_files", "List files in a read-only application folder: install, data, debuglogs, logs or plugins.", &[root, optional_path]),
            spec("read_app_file", "Read redacted UTF-8 lines in a read-only application folder: install, data, debuglogs, logs or plugins.", &[root, path, start, lines]),
            spec("search_app_files", "Search text under a read-only application folder or an absolute application path. Defaults to the install directory.", &[root, optional_path, query]),
            spec("search_app_logs", "Search redacted application logs for a literal string.", &[query]),
        ];
        if web_search_enabled {
            specs.extend([
                spec("web_search", "Search public webpages and documentation. Returns titles, links and snippets. Default 5 results, maximum 8.", &[query, ("max_results", "integer", false)]),
                spec("fetch_webpage", "Read text from a public HTTP or HTTPS webpage. Returns the source URL and visible text.", &[("url", "string", true)]),
            ]);
        }
        if workspace {
            specs.extend([
                spec(
                    "list_workspace_files",
                    "List files in the selected workspace.",
                    &[optional_path],
                ),
                spec(
                    "read_workspace_file",
                    "Read UTF-8 lines in the selected workspace, starting at line 1 by default. Enable line_numbers for precise code edits.",
                    &[path, start, lines, ("line_numbers", "boolean", false)],
                ),
                spec(
                    "search_workspace",
                    "Search files in the selected workspace for a literal string.",
                    &[query, optional_path],
                ),
                spec(
                    "write_workspace_file",
                    "Create or replace a text file under an existing workspace directory.",
                    &[path, ("content", "string", true)],
                ),
                spec(
                    "edit_workspace_file",
                    "Replace one exact occurrence of text in a workspace file.",
                    &[path, ("old", "string", true), ("new", "string", true)],
                ),
                spec(
                    "delete_workspace_file",
                    "Remove one regular workspace file.",
                    &[path],
                ),
            ]);
        }
        if connected {
            specs.push(spec(
                "get_remote_device_status",
                "Summarize the connected device's SSH and environment status.",
                &[],
            ));
        }
        if connected && remote_files {
            specs.extend([
                spec("list_remote_files", "List files in the currently selected device folder in Files. Use a relative path.", &[optional_path]),
                spec("read_remote_file", "Read redacted UTF-8 text in the selected device folder. Use a relative path.", &[path, start, lines]),
            ]);
        }
        if references {
            specs.push(spec(
                "read_attachment",
                "Read redacted UTF-8 text from an attached file by its attachment ID.",
                &[("attachment_id", "string", true), start, lines],
            ));
        }
        specs
    }
}

fn spec(name: &'static str, description: &'static str, fields: &[(&str, &str, bool)]) -> ToolSpec {
    let properties: serde_json::Map<_, _> = fields
        .iter()
        .map(|(key, kind, _)| ((*key).into(), json!({ "type": kind })))
        .collect();
    let required: Vec<_> = fields
        .iter()
        .filter_map(|(key, _, required)| required.then_some(*key))
        .collect();
    ToolSpec {
        name,
        description,
        input: json!({ "type": "object", "properties": properties, "required": required }),
    }
}
