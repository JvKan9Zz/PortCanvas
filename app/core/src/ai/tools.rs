use super::{
    diagnostics::{ensure_editable_path, list, read_lines, scoped_path, search, strip_root, within},
    diff::{replace_unique, revert_with, write_snapshot},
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
    Denied,
    Automatic,
    Required,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum SessionGrant {
    Directory(PathBuf),
    CommandPrefix { cwd: PathBuf, prefix: String, directory: PathBuf },
}

impl SessionGrant {
    pub fn covers(&self, candidate: &Self) -> bool {
        let simplified = dunce::simplified;
        let within_path = |path: &Path, root: &Path| within(simplified(path), simplified(root));
        match (self, candidate) {
            (Self::Directory(root), Self::Directory(dir)) => within_path(dir, root),
            (Self::CommandPrefix { cwd, prefix, directory },
                Self::CommandPrefix { cwd: next_cwd, prefix: next_prefix, directory: next_directory }) =>
                prefix == next_prefix && within_path(cwd, next_cwd) && within_path(next_cwd, cwd)
                    && within_path(next_directory, directory),
            _ => false,
        }
    }
}

pub struct WorkbenchObservation<'a> {
    request: &'a ToolRequest,
    permission: Permission,
    approved: bool,
}

impl WorkbenchObservation<'_> {
    pub fn request(&self) -> &ToolRequest {
        self.request
    }

    pub fn permission(&self) -> Permission {
        self.permission
    }

    pub fn approved(&self) -> bool {
        self.approved
    }

    pub fn authorized(&self) -> bool {
        self.approved || self.permission == Permission::Full
    }
}

pub(crate) fn is_match_program_path(path: &Path) -> bool {
    is_match_program(path)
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
    RunLocalCommand { command: String, cwd: Option<PathBuf>, timeout_seconds: Option<u64> },
    ListLocalFiles { #[serde(default)] path: PathBuf },
    ReadLocalFile { path: PathBuf, start_line: Option<usize>, lines: Option<usize> },
    SearchLocalFiles { #[serde(default)] path: PathBuf, query: String },
    CopyLocalPath { source: PathBuf, destination: PathBuf },
    WriteLocalFile { path: PathBuf, content: String },
    EditLocalFile { path: PathBuf, old: String, new: String },
    DeleteLocalFile { path: PathBuf },
    ReadSkill { name: String, reference: Option<PathBuf> },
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
    PreviewRemoteEdit {
        path: String,
        old: String,
        new: String,
    },
    WriteRemoteFile {
        path: String,
        content: String,
    },
    EditRemoteFile {
        path: String,
        old: String,
        new: String,
    },
    UploadRemoteFile {
        local_path: PathBuf,
        remote_path: String,
    },
    DownloadRemoteFile {
        remote_path: String,
        local_path: PathBuf,
    },
    DeleteRemoteFile {
        path: String,
    },
    ListSavedDevices,
    ConnectDevice {
        #[serde(default)]
        device_id: String,
        #[serde(default)]
        device_name: String,
    },
    DisconnectDevice,
    GetDiscoverySnapshot,
    ListTerminalTabs,
    ReadTerminalOutput {
        terminal_tab: String,
    },
    RunTerminalCommand {
        command: String,
        #[serde(default)]
        cwd: String,
        #[serde(default)]
        timeout_seconds: Option<u64>,
    },
    StopTerminalCommand,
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
    ListPluginActions {
        #[serde(default)]
        plugin_id: String,
    },
    InvokePluginAction {
        plugin_id: String,
        action: String,
        #[serde(default)]
        item_id: String,
        #[serde(default)]
        payload: Option<Value>,
        #[serde(default)]
        state: Option<serde_json::Map<String, Value>>,
    },
    GetPoseTelemetry,
    CaptureCameraFrame {
        source: FrameSource,
    },
    ReadAttachment {
        attachment_id: uuid::Uuid,
        path: Option<PathBuf>,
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
        if Self::supports_justification(name) {
            let justification = args.remove("justification");
            ensure!(justification.as_ref().is_none_or(|value| value.is_null() || value.is_string()),
                "工具审批理由必须为文本。");
        }
        args.insert("kind".into(), name.into());
        // serde's diagnostic can echo an invalid, potentially sensitive value.
        serde_json::from_value(Value::Object(args))
            .map_err(|_| anyhow::anyhow!("助手工具参数无效。"))
    }

    fn supports_justification(name: &str) -> bool {
        matches!(name, "run_local_command" | "run_terminal_command"
            | "write_local_file" | "edit_local_file" | "delete_local_file" | "copy_local_path"
            | "write_workspace_file" | "edit_workspace_file" | "delete_workspace_file"
            | "write_remote_file" | "edit_remote_file" | "delete_remote_file"
            | "upload_remote_file" | "download_remote_file")
    }

    pub fn is_read_only(&self) -> bool {
        match self {
            Self::RunLocalCommand { command, .. } => super::local_exec::readonly(command),
            Self::ListAppFiles { .. } | Self::ReadAppFile { .. } | Self::SearchAppLogs { .. }
            | Self::SearchAppFiles { .. } | Self::ListWorkspaceFiles { .. }
            | Self::ReadWorkspaceFile { .. } | Self::SearchWorkspace { .. }
            | Self::ListLocalFiles { .. } | Self::ReadLocalFile { .. }
            | Self::SearchLocalFiles { .. } | Self::ReadSkill { .. }
            | Self::GetRemoteDeviceStatus | Self::ListSavedDevices | Self::GetDiscoverySnapshot
            | Self::ListTerminalTabs | Self::ReadTerminalOutput { .. }
            | Self::ListRemoteFiles { .. } | Self::ReadRemoteFile { .. }
            | Self::SearchRemoteFile { .. } | Self::PreviewRemoteEdit { .. }
            | Self::ListRunLogs { .. } | Self::ReadRunLog { .. }
            | Self::GetDeviceMetrics | Self::GetDesktopStatus | Self::CaptureDesktopFrame
            | Self::ListInstalledPlugins | Self::ListPluginActions { .. }
            | Self::GetPoseTelemetry | Self::CaptureCameraFrame { .. }
            | Self::ReadAttachment { .. } | Self::WebSearch { .. } | Self::FetchWebpage { .. } => true,
            _ => false,
        }
    }

    pub fn requires_single_approval(&self, remote: Option<&super::RemoteFolder>) -> bool {
        match self {
            Self::DeleteWorkspaceFile { .. } | Self::DeleteLocalFile { .. } | Self::DeleteRemoteFile { .. } => true,
            Self::WriteLocalFile { path, .. } | Self::EditLocalFile { path, .. }
            | Self::CopyLocalPath { destination: path, .. } => is_match_program(path),
            // A general shell may launch code that writes or deletes under any root.
            Self::RunTerminalCommand { .. } => true,
            Self::RunLocalCommand { command, .. } => !super::local_exec::readonly(command)
                && super::local_exec::brokered_copy(command).is_none(),
            _ => self.high_risk_with_remote(remote),
        }
    }

    pub fn approval_scope(&self, context: &ToolContext) -> Result<Option<SessionGrant>> {
        use super::local_exec::{brokered_copy, file_path};
        let base = context.workspace.as_deref();
        let resolve = |input: &Path, cwd, missing| file_path(&context.diagnostics, input, cwd, missing);
        let (target, command) = match self {
            Self::WriteLocalFile { path, .. } | Self::EditLocalFile { path, .. } => (resolve(path, base, true)?, None),
            Self::CopyLocalPath { source, destination } => {
                resolve(source, base, false)?;
                (resolve(destination, base, true)?, None)
            }
            Self::RunLocalCommand { command, cwd, .. } => {
                let Some((prefix, source, destination)) = brokered_copy(command) else { return Ok(None) };
                let cwd = resolve(cwd.as_deref().unwrap_or_else(|| Path::new("")), base, false)?;
                ensure!(cwd.is_dir(), "本机命令需要有效目录。");
                resolve(&source, Some(&cwd), false)?;
                (resolve(&destination, Some(&cwd), true)?, Some((cwd, prefix)))
            }
            _ => return Ok(None),
        };
        if is_match_program(&target) {
            return Ok(None);
        }
        let directory = target.parent().context("请选择有效的目标目录。")?.to_path_buf();
        Ok(Some(match command {
            Some((cwd, prefix)) => SessionGrant::CommandPrefix { cwd, prefix, directory },
            None => SessionGrant::Directory(directory),
        }))
    }

    pub fn auto_review_candidate(&self, context: &ToolContext, remote: Option<&super::RemoteFolder>) -> bool {
        match self {
            Self::WriteLocalFile { .. } | Self::EditLocalFile { .. } | Self::CopyLocalPath { .. } => {
                !self.requires_single_approval_with_context(context, remote)
                    && self.approval_scope(context).is_ok_and(|scope| scope.is_some())
            }
            Self::RunLocalCommand { command, .. } => {
                !self.is_read_only() && !is_destructive_local_command(command)
            }
            _ => false,
        }
    }

    pub fn requires_single_approval_with_context(
        &self, context: &ToolContext, remote: Option<&super::RemoteFolder>
    ) -> bool {
        if self.requires_single_approval(remote) {
            return true;
        }
        match self {
            Self::WriteWorkspaceFile { path, .. } | Self::EditWorkspaceFile { path, .. }
            | Self::DownloadRemoteFile { local_path: path, .. } =>
                context.writable(path, true).is_ok_and(|path| is_match_program(&path)),
            Self::WriteLocalFile { .. } | Self::EditLocalFile { .. } | Self::CopyLocalPath { .. } =>
                self.approval_scope(context).is_ok_and(|scope| scope.is_none()),
            Self::RunLocalCommand { command, .. } if !self.is_read_only() =>
                super::local_exec::brokered_copy(command).is_some()
                    && self.approval_scope(context).is_ok_and(|scope| scope.is_none()),
            _ => false,
        }
    }

    pub fn high_risk(&self) -> bool {
        self.high_risk_with_remote(None)
    }

    pub fn high_risk_with_remote(&self, remote: Option<&super::RemoteFolder>) -> bool {
        let remote_matches_match_program = |path: &str| {
            if super::remote::is_remote_match_program(path) {
                return true;
            }
            if !path.starts_with('/') {
                if let Some(folder) = remote {
                    return super::remote::is_remote_match_program(&format!(
                        "{}/{path}",
                        folder.root()
                    ));
                }
            }
            false
        };
        match self {
            Self::RunLocalCommand { command, .. } => !super::local_exec::readonly(command),
            Self::CopyLocalPath { .. } | Self::WriteLocalFile { .. } | Self::EditLocalFile { .. }
            | Self::DeleteLocalFile { .. } => true,
            Self::RunTerminalCommand { .. }
            | Self::DeleteWorkspaceFile { .. }
            | Self::DeleteRemoteFile { .. } => true,
            Self::WriteWorkspaceFile { path, .. }
            | Self::EditWorkspaceFile { path, .. }
            | Self::DownloadRemoteFile {
                local_path: path, ..
            } => is_match_program(path),
            Self::WriteRemoteFile { path, .. }
            | Self::EditRemoteFile { path, .. }
            | Self::UploadRemoteFile {
                remote_path: path, ..
            } => remote_matches_match_program(path),
            _ => false,
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::RunLocalCommand { .. } | Self::ListLocalFiles { .. } |
            Self::ReadLocalFile { .. } | Self::SearchLocalFiles { .. } | Self::CopyLocalPath { .. } |
            Self::WriteLocalFile { .. } | Self::EditLocalFile { .. } | Self::DeleteLocalFile { .. } |
            Self::ReadSkill { .. })
    }

    pub fn local_edit_preview(&self, context: &ToolContext) -> Result<Option<String>> {
        use super::local_exec::{self, FileAction};
        let action = match self {
            Self::CopyLocalPath { source, destination } => FileAction::Copy(source, destination),
            Self::WriteLocalFile { path, content } => FileAction::Write(path, content),
            Self::EditLocalFile { path, old, new } => FileAction::Edit(path, old, new),
            Self::DeleteLocalFile { path } => FileAction::Delete(path),
            _ => return Ok(None),
        };
        local_exec::edit_preview(&context.diagnostics, context.workspace.as_deref(), action).map(Some)
    }

    pub async fn execute_local(
        &self,
        context: &ToolContext,
        skills: &super::Skills,
        permission: Permission,
        approved: bool,
        tracker: &std::sync::Mutex<TurnFileTracker>,
        cancel: &CancellationToken,
    ) -> Result<String> {
        self.execute_local_with_sandbox(context, skills, permission, approved, tracker, cancel, None).await
    }

    pub async fn execute_local_with_sandbox(
        &self,
        context: &ToolContext,
        skills: &super::Skills,
        permission: Permission,
        approved: bool,
        tracker: &std::sync::Mutex<TurnFileTracker>,
        cancel: &CancellationToken,
        sandbox: Option<&super::sandbox::Policy>,
    ) -> Result<String> {
        use super::local_exec::{self, FileAction};
        self.authorize(permission, approved, None)?;
        ensure!(
            approved || permission == Permission::Full || !self.requires_single_approval_with_context(context, None),
            "此工具仅可单次批准。"
        );
        ensure!(!cancel.is_cancelled(), "请求已停止。");
        let base = context.workspace.as_deref();
        let action = match self {
            Self::RunLocalCommand { command, cwd, timeout_seconds } => {
                return local_exec::run(&context.diagnostics, base, command, cwd.as_deref(),
                    *timeout_seconds, cancel, tracker, sandbox).await;
            }
            Self::ReadSkill { name, reference } => return skills.read(name, reference.as_deref()),
            Self::ListLocalFiles { path } => FileAction::List(path),
            Self::ReadLocalFile { path, start_line, lines } => FileAction::Read(path, *start_line, *lines),
            Self::SearchLocalFiles { path, query } => FileAction::Search(path, query),
            Self::CopyLocalPath { source, destination } => FileAction::Copy(source, destination),
            Self::WriteLocalFile { path, content } => FileAction::Write(path, content),
            Self::EditLocalFile { path, old, new } => FileAction::Edit(path, old, new),
            Self::DeleteLocalFile { path } => FileAction::Delete(path),
            _ => bail!("该工具不属于本机工具集。"),
        };
        local_exec::file_action(&context.diagnostics, base, action, Some(&mut tracker.lock().unwrap()))
    }

    pub fn is_web(&self) -> bool {
        matches!(self, Self::WebSearch { .. } | Self::FetchWebpage { .. })
    }

    pub async fn execute_web(&self, permission: Permission, approved: bool) -> Result<String> {
        self.authorize(permission, approved, None)?;
        match self {
            Self::WebSearch { query, max_results } => super::web::search(query, *max_results).await,
            Self::FetchWebpage { url } => super::web::fetch(url, permission.into()).await,
            _ => bail!("该工具不用于访问公开网页。"),
        }
    }

    pub fn approval(&self, permission: Permission) -> Approval {
        self.approval_with_remote(permission, None)
    }

    pub fn approval_with_remote(
        &self,
        permission: Permission,
        remote: Option<&super::RemoteFolder>,
    ) -> Approval {
        match permission {
            Permission::ReadOnly => {
                if self.is_read_only() { Approval::Automatic } else { Approval::Denied }
            }
            Permission::AskAll => Approval::Required,
            Permission::Smart => {
                if self.requires_single_approval(remote) || self.high_risk_with_remote(remote) {
                    Approval::Required
                } else {
                    Approval::Automatic
                }
            }
            Permission::Full => Approval::Automatic,
        }
    }

    pub(crate) fn authorize(&self, permission: Permission, approved: bool,
        remote: Option<&super::RemoteFolder>) -> Result<()> {
        let approval = self.approval_with_remote(permission, remote);
        ensure!(approval != Approval::Denied, "只读分析模式禁止此操作。");
        ensure!(approved || approval == Approval::Automatic, "此工具须经批准后执行。");
        Ok(())
    }

    pub async fn execute_workbench(
        &self,
        bridge: &dyn WorkbenchBridge,
        permission: Permission,
        approved: bool,
        cancel: &CancellationToken,
    ) -> Result<WorkbenchOutput> {
        ensure!(self.is_workbench(), "该工具不属于工作台接口。");
        self.authorize(permission, approved, None)?;
        let observation = WorkbenchObservation {
            request: self,
            permission,
            approved,
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => bail!("请求已停止。"),
            result = bridge.observe(observation, cancel) => result,
        }
        .map_err(|err| anyhow::anyhow!("{}", redact(&err.to_string())))
    }

    pub fn is_workbench(&self) -> bool {
        matches!(
            self,
            Self::ListSavedDevices
                | Self::ConnectDevice { .. }
                | Self::DisconnectDevice
                | Self::GetDiscoverySnapshot
                | Self::ListTerminalTabs
                | Self::ReadTerminalOutput { .. }
                | Self::RunTerminalCommand { .. }
                | Self::StopTerminalCommand
                | Self::ListRemoteFiles { .. }
                | Self::ReadRemoteFile { .. }
                | Self::SearchRemoteFile { .. }
                | Self::PreviewRemoteEdit { .. }
                | Self::WriteRemoteFile { .. }
                | Self::EditRemoteFile { .. }
                | Self::UploadRemoteFile { .. }
                | Self::DownloadRemoteFile { .. }
                | Self::DeleteRemoteFile { .. }
                | Self::ListRunLogs { .. }
                | Self::ReadRunLog { .. }
                | Self::GetDeviceMetrics
                | Self::GetDesktopStatus
                | Self::CaptureDesktopFrame
                | Self::ListInstalledPlugins
                | Self::ListPluginActions { .. }
                | Self::InvokePluginAction { .. }
                | Self::GetPoseTelemetry
                | Self::CaptureCameraFrame { .. }
        )
    }

    pub fn target(&self) -> String {
        let value = match self {
            Self::RunLocalCommand { command, cwd, .. } => format!("{}\n{}", redact(command), cwd.as_deref().map_or_else(
                || "Current local workspace".to_string(), |path| redact(&path.display().to_string()))),
            Self::ListLocalFiles { path } | Self::ReadLocalFile { path, .. } |
            Self::SearchLocalFiles { path, .. } | Self::WriteLocalFile { path, .. } |
            Self::EditLocalFile { path, .. } | Self::DeleteLocalFile { path } => redact(&path.display().to_string()),
            Self::CopyLocalPath { source, destination } => redact(&format!("{} → {}",source.display(),destination.display())),
            Self::ReadSkill { name, .. } => redact(name),
            Self::ListAppFiles { root, path }
            | Self::ReadAppFile { root, path, .. }
            | Self::SearchAppFiles { root, path, .. } => {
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
            Self::ListRemoteFiles { path }
            | Self::ReadRemoteFile { path, .. }
            | Self::SearchRemoteFile { path, .. }
            | Self::PreviewRemoteEdit { path, .. }
            | Self::WriteRemoteFile { path, .. }
            | Self::EditRemoteFile { path, .. }
            | Self::DeleteRemoteFile { path } => path.clone(),
            Self::UploadRemoteFile {
                local_path,
                remote_path,
            } => format!("{} -> {remote_path}", local_path.display()),
            Self::DownloadRemoteFile {
                remote_path,
                local_path,
            } => format!("{remote_path} -> {}", local_path.display()),
            Self::ConnectDevice {
                device_id,
                device_name,
            } => {
                if !device_name.is_empty() {
                    device_name.clone()
                } else {
                    device_id.clone()
                }
            }
            Self::DisconnectDevice => String::new(),
            Self::ReadTerminalOutput { terminal_tab } => terminal_tab.clone(),
            Self::RunTerminalCommand { command, cwd, .. } => {
                if cwd.is_empty() {
                    command.clone()
                } else {
                    format!("[{cwd}] {command}")
                }
            }
            Self::StopTerminalCommand => "AI 终端 (Ctrl+C)".into(),
            Self::ReadRunLog { id, .. } => id.to_string(),
            Self::CaptureDesktopFrame => FrameSource::Desktop.label().into(),
            Self::CaptureCameraFrame { source } => source.label().into(),
            Self::ListPluginActions { plugin_id } => plugin_id.clone(),
            Self::InvokePluginAction {
                plugin_id,
                action,
                item_id,
                ..
            } => {
                if item_id.is_empty() {
                    format!("{plugin_id}:{action}")
                } else {
                    format!("{plugin_id}:{action} ({item_id})")
                }
            }
            Self::GetRemoteDeviceStatus
            | Self::ListSavedDevices
            | Self::GetDiscoverySnapshot
            | Self::ListTerminalTabs
            | Self::ListRunLogs { .. }
            | Self::GetDeviceMetrics
            | Self::GetDesktopStatus
            | Self::ListInstalledPlugins
            | Self::GetPoseTelemetry => String::new(),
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

    pub(crate) fn readable_local_file(&self, path: &Path) -> Result<PathBuf> {
        self.workspace_path(path, false)
    }

    pub(crate) fn writable_local_file(&self, path: &Path, create: bool) -> Result<PathBuf> {
        self.writable(path, create)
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
        ensure_editable_path(&path)?;
        // Canonicalize an existing file to account for aliases such as Windows short names.
        match dunce::canonicalize(&path) {
            Ok(resolved) => {
                ensure!(
                    within(&resolved, &root) && !self.diagnostics.is_protected(&resolved),
                    "应用目录仅允许读取。"
                );
                ensure_editable_path(&resolved)?;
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
                            let resolved = resolved.join(path.strip_prefix(parent)?);
                            ensure_editable_path(&resolved)?;
                            return Ok(resolved);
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
            if let Some(local) = path.to_str().and_then(|s| s.strip_prefix("local:")) {
                let path = Path::new(local);
                ensure!(path.is_absolute(), "撤销需要本机绝对路径。");
                let absolute = super::local_exec::resolve(path, None, allow_missing)?;
                ensure_editable_path(&absolute)?;
                ensure!(!self.diagnostics.is_protected(&absolute), "不能修改应用保护目录。");
                Ok(absolute)
            } else {
                self.writable(path, allow_missing)
            }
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
        request.authorize(permission, approved, None)?;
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
                ensure!(content.len() <= 16 * 1024 * 1024, "工具单次最多可写入 16 MiB。");
                let path = self.writable(path, true)?;
                ensure!(
                    approved || permission == Permission::Full || !is_match_program(&path),
                    "比赛程序目录中的改动须经批准。"
                );
                self.apply_workspace_edit(&path, Some(content), tracker)?;
                "文件已保存。".into()
            }
            ToolRequest::EditWorkspaceFile { path, old, new } => {
                let path = self.writable(path, false)?;
                ensure!(
                    approved || permission == Permission::Full || !is_match_program(&path),
                    "比赛程序目录中的改动须经批准。"
                );
                ensure!(!old.is_empty(), "请提供要替换的原文。");
                ensure!(
                    fs::metadata(&path)?.len() <= 16 * 1024 * 1024 && new.len() <= 16 * 1024 * 1024,
                    "工具单次最多可编辑 16 MiB。"
                );
                let revised = replace_unique(fs::read_to_string(&path)?, old, new)?;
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
                path,
                start_line,
                lines,
            } => self
                .references
                .iter()
                .find(|attachment| attachment.id == *attachment_id)
                .context("此会话中找不到该附件。")?
                .read_reference(path.as_deref(), start_line.unwrap_or(1), lines.unwrap_or(200))?,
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
            _ => bail!("请通过工作台接口执行该工具。"),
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
        snapshots: bool,
    ) -> Vec<Self> {
        let mut specs = Self::available(workspace, connected, remote_files, references);
        let string = |key| (key, "string", false);
        specs.extend([
            spec("list_saved_devices", "List saved device names and IDs and the active SSH connection status.", &[]),
            spec("connect_device", "Connect to a saved device by device_id or device_name using its saved credentials and trusted host key.", &[string("device_id"), string("device_name")]),
            spec("disconnect_device", "Disconnect the currently connected SSH device.", &[]),
            spec("get_discovery_snapshot", "Read results of the user's last LAN discovery.", &[]),
            spec("list_terminal_tabs", "List this computer's isolated terminal tabs along with read-only board-wide otherActiveExecutions when a device is connected.", &[]),
            spec("list_run_logs", "List recent program logs, optionally filtered by device and project keys.", &[string("device"), string("project"), ("limit", "integer", false)]),
            spec("read_run_log", "Read the redacted tail of a program log by ID. Set query to return matching lines only.", &[("id", "string", true), string("query")]),
            spec("get_desktop_status", "Get the current remote desktop status.", &[]),
            spec("list_installed_plugins", "List installed plugins and whether they are enabled.", &[]),
            spec("list_plugin_actions", "List available actions, writable state keys, and current state summary for enabled declarative plugins. Optional plugin_id filters one plugin.", &[string("plugin_id")]),
            {
                let mut invoke = spec(
                    "invoke_plugin_action",
                    "Invoke a declared action or update declared state keys (use action=\"set_state\") on an enabled declarative plugin.",
                    &[("plugin_id", "string", true), ("action", "string", true), string("item_id")],
                );
                invoke.input["properties"]["payload"] = json!({"description": "Optional action payload value."});
                invoke.input["properties"]["state"] = json!({"type": "object", "description": "Optional map of declared stateKey updates to apply before/as the action."});
                invoke
            },
            spec("get_pose_telemetry", "Read the latest pose telemetry if already available.", &[]),
        ]);
        if connected {
            specs.extend([
                spec("get_device_metrics", "Read one device performance sample over the current SSH connection.", &[]),
                spec(
                    "run_terminal_command",
                    "Run a command or launch a program in this computer's isolated background 'AI Terminal' tmux tab. Default timeout 30s, max 600s. Code-launching commands are automatically blocked (without popping up a dialog) if another computer or terminal is already running code on the device—report the conflict directly to the user. Requires explicit confirmation in Smart/AskAll modes; auto-runs in Full mode.",
                    &[("command", "string", true), string("cwd"), ("timeout_seconds", "integer", false)],
                ),
                spec(
                    "stop_terminal_command",
                    "Send Ctrl+C (SIGINT) ONLY to interrupt the currently running command in this computer's dedicated 'AI Terminal' tab (never affects other computers' terminals).",
                    &[],
                ),
                spec(
                    "search_remote_file",
                    "Search one UTF-8 file on the connected device for a literal string. Accepts a remote absolute path or a relative path inside the opened remote folder.",
                    &[("path", "string", true), ("query", "string", true)],
                ),
                spec(
                    "preview_remote_edit",
                    "Show a unified diff for one exact text replacement in an existing file on the connected device without writing. Accepts a remote absolute path or a relative path inside the opened remote folder.",
                    &[("path", "string", true), ("old", "string", true), ("new", "string", true)],
                ),
                spec(
                    "write_remote_file",
                    "Create or replace a UTF-8 text file on the connected Linux device over SFTP. Tracked in turn Diff & one-click undo. System directories (/etc, /usr, /bin, /sbin, /lib, /boot, /sys, /proc, /dev) are forbidden.",
                    &[("path", "string", true), ("content", "string", true)],
                ),
                spec(
                    "edit_remote_file",
                    "Replace one exact unique occurrence of text in an existing UTF-8 file on the connected Linux device over SFTP. Tracked in turn Diff & one-click undo.",
                    &[("path", "string", true), ("old", "string", true), ("new", "string", true)],
                ),
                spec(
                    "delete_remote_file",
                    "Delete one regular file on the connected Linux device over SFTP. System directories are forbidden.",
                    &[("path", "string", true)],
                ),
            ]);
            if workspace {
                specs.extend([
                    spec(
                        "upload_remote_file",
                        "Upload a regular file from the local workspace to the connected Linux device over SFTP.",
                        &[("local_path", "string", true), ("remote_path", "string", true)],
                    ),
                    spec(
                        "download_remote_file",
                        "Download a regular file from the connected Linux device over SFTP into the local workspace.",
                        &[("remote_path", "string", true), ("local_path", "string", true)],
                    ),
                ]);
            }
            if snapshots {
                specs.extend([
                    spec("read_terminal_output", "Read redacted text from the visible screen of the selected terminal.", &[("terminal_tab", "string", true)]),
                    spec("capture_desktop_frame", "Share the latest displayed remote desktop preview.", &[]),
                ]);
            }
        }
        if snapshots {
            let mut camera = spec("capture_camera_frame", "Share the latest displayed camera preview.", &[("source", "string", true)]);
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
            spec("run_local_command", "Run a command in the local PC shell (PowerShell 7/CMD on Windows, zsh/sh on macOS/Linux). Default timeout 30s, max 1800s, with process-tree cleanup on timeout or cancel. Strict read-only commands auto-run in Smart mode; mutating or general shell commands require explicit confirmation in Smart/AskAll modes and auto-run in Full mode. Prefer local/workspace file tools for tracked Diff & one-click undo edits.", &[("command", "string", true), ("cwd", "string", false), ("timeout_seconds", "integer", false)]),
            spec("list_local_files", "List a local directory. Absolute paths can address another workspace.", &[optional_path]),
            spec("read_local_file", "Read redacted UTF-8 lines in a local file (streaming line read, no whole-file size cap).", &[path, start, lines]),
            spec("search_local_files", "Search ordinary local text files for a literal query.", &[query, optional_path]),
            spec("copy_local_path", "Copy a regular file up to 128 MiB (supports binary files; tracks Diff/undo for UTF-8 text up to 16 MiB and auto-creates missing parent directories).", &[("source", "string", true), ("destination", "string", true)]),
            spec("write_local_file", "Write a UTF-8 text file up to 16 MiB (auto-creates missing parent directories).", &[path, ("content", "string", true)]),
            spec("edit_local_file", "Replace a unique exact string in a UTF-8 file up to 16 MiB.", &[path, ("old", "string", true), ("new", "string", true)]),
            spec("delete_local_file", "Delete a single ordinary UTF-8 file, retaining an undo snapshot.", &[path]),
            spec("read_skill", "Read the enabled skill named in the runtime manifest (SKILL.md or any file inside its skill directory, such as references/* or scripts/*).", &[("name", "string", true), ("reference", "string", false)]),
            spec("web_search", "Search public webpages and documentation. Returns titles, links and snippets. Default 5 results, maximum 8.", &[query, ("max_results", "integer", false)]),
            spec("fetch_webpage", "Read text from an HTTP or HTTPS webpage within the active permission mode. Returns the source URL and visible text.", &[("url", "string", true)]),
        ];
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
                    "Create or replace a UTF-8 text file up to 16 MiB in the selected workspace (auto-creates missing parent directories).",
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
            specs.extend([
                spec(
                    "get_remote_device_status",
                    "Summarize the connected device's SSH and environment status.",
                    &[],
                ),
                spec(
                    "list_remote_files",
                    "List files in a remote directory on the connected device. Accepts a remote absolute path, a relative path inside the opened remote folder, or empty for the remote home/opened folder.",
                    &[optional_path],
                ),
                spec(
                    "read_remote_file",
                    "Read redacted UTF-8 text from a file on the connected device. Accepts a remote absolute path or a relative path inside the opened remote folder.",
                    &[path, start, lines],
                ),
            ]);
        }
        let _ = remote_files;
        if references {
            specs.push(spec(
                "read_attachment",
                "Read redacted UTF-8 text from an attached file by ID. For a folder reference, supply a path relative to its root.",
                &[("attachment_id", "string", true), optional_path, start, lines],
            ));
        }
        specs
    }
}

fn spec(name: &'static str, description: &'static str, fields: &[(&str, &str, bool)]) -> ToolSpec {
    let mut properties: serde_json::Map<_, _> = fields
        .iter()
        .map(|(key, kind, _)| ((*key).into(), json!({ "type": kind })))
        .collect();
    if ToolRequest::supports_justification(name) {
        properties.insert("justification".into(), json!({
            "type": "string",
            "description": "Briefly explain why this operation is needed for the user's request."
        }));
    }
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

fn is_destructive_local_command(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    let markers = [
        "match_program", "rm ", "rm\t", "rmdir", "remove-item", "del ", "del\t",
        "erase ", "format ", "diskpart", "bcdedit", "reg delete", "shutdown",
        "restart-computer", "stop-computer", "clear-content", "git reset --hard",
        "git clean", "git push --force", "git push -f",
    ];
    markers.iter().any(|marker| lower.contains(marker))
}

#[derive(Default)]
pub struct RepeatToolGuard {
    last: Option<(String, serde_json::Value)>,
    count: u8,
}

impl RepeatToolGuard {
    pub fn observe(&mut self, call: &super::ToolCall) -> bool {
        let mut args = call.arguments.clone();
        if let Some(object) = args.as_object_mut() {
            object.remove("justification");
        }
        let key = (call.name.clone(), args);
        if self.last.as_ref() == Some(&key) {
            self.count = self.count.saturating_add(1);
        } else {
            self.last = Some(key);
            self.count = 1;
        }
        self.count == 3
    }
}

#[cfg(test)]
mod repeat_tests {
    use super::{super::ToolCall, RepeatToolGuard};

    #[test]
    fn repeat_guard_warns_once_and_restarts_after_a_different_call_or_turn() {
        let mut guard = RepeatToolGuard::default();
        let mut call = ToolCall { id: "one".into(), name: "read_local_file".into(),
            arguments: serde_json::json!({"path":"a","lines":5}) };
        assert!(!guard.observe(&call));
        call.arguments = serde_json::from_str(r#"{"lines":5,"path":"a"}"#).unwrap();
        assert!(!guard.observe(&call));
        assert!(guard.observe(&call));
        assert!(!guard.observe(&call));
        call.arguments["path"] = "b".into();
        assert!(!guard.observe(&call));
        call.arguments["path"] = "a".into();
        assert!(!guard.observe(&call));
        let mut next_turn = RepeatToolGuard::default();
        assert!(!next_turn.observe(&call));
    }

}
