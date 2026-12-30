use super::Attachment;
use crate::{
    credentials,
    profiles::{atomic_json, atomic_json_compact},
};
use anyhow::{ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    borrow::Cow,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    OpenAi,
    Anthropic,
    Gemini,
}

pub struct Preset {
    pub name: &'static str,
    pub base_url: &'static str,
    pub protocol: Protocol,
}

pub const PRESETS: [Preset; 10] = [
    Preset {
        name: "DeepSeek",
        base_url: "https://api.deepseek.com/v1",
        protocol: Protocol::OpenAi,
    },
    Preset {
        name: "OpenAI",
        base_url: "https://api.openai.com/v1",
        protocol: Protocol::OpenAi,
    },
    Preset {
        name: "Anthropic (Claude)",
        base_url: "https://api.anthropic.com",
        protocol: Protocol::Anthropic,
    },
    Preset {
        name: "Google Gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        protocol: Protocol::Gemini,
    },
    Preset {
        name: "通义千问 (DashScope)",
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        protocol: Protocol::OpenAi,
    },
    Preset {
        name: "智谱 GLM",
        base_url: "https://open.bigmodel.cn/api/paas/v4",
        protocol: Protocol::OpenAi,
    },
    Preset {
        name: "硅基流动 (SiliconFlow)",
        base_url: "https://api.siliconflow.cn/v1",
        protocol: Protocol::OpenAi,
    },
    Preset {
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        protocol: Protocol::OpenAi,
    },
    Preset {
        name: "Ollama",
        base_url: "http://127.0.0.1:11434/v1",
        protocol: Protocol::OpenAi,
    },
    Preset {
        name: "自定义 (Custom)",
        base_url: "",
        protocol: Protocol::OpenAi,
    },
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: Uuid,
    pub preset: usize,
    pub protocol: Protocol,
    pub name: String,
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    api_key_sealed: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key_hint: String,
}

impl Channel {
    pub fn new(preset: usize) -> Self {
        let preset = preset.min(PRESETS.len() - 1);
        let defaults = &PRESETS[preset];
        Self {
            id: Uuid::new_v4(),
            preset,
            protocol: defaults.protocol,
            name: defaults.name.into(),
            base_url: defaults.base_url.into(),
            model: String::new(),
            models: Vec::new(),
            enabled_models: Vec::new(),
            api_key_sealed: None,
            key_hint: String::new(),
        }
    }

    fn credential_context(&self) -> String {
        format!("portcanvas-ai-api-key-v1:{}", self.id)
    }

    pub fn has_key(&self) -> bool {
        self.api_key_sealed.is_some()
    }

    pub fn set_key(&mut self, value: &str) -> Result<()> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(());
        }
        let sealed = credentials::seal(value, self.credential_context().as_bytes())?;
        let tail = if value.chars().count() > 8 {
            let mut tail: Vec<_> = value.chars().rev().take(4).collect();
            tail.reverse();
            tail.into_iter().collect::<String>()
        } else {
            String::new()
        };
        self.key_hint = format!(
            "{}····{tail}",
            if value.starts_with("sk-") { "sk-" } else { "" }
        );
        self.api_key_sealed = Some(sealed);
        Ok(())
    }

    pub fn clear_key(&mut self) {
        self.api_key_sealed = None;
        self.key_hint.clear();
    }

    pub fn open_key(&self) -> Result<Option<Zeroizing<String>>> {
        self.api_key_sealed
            .as_deref()
            .map(|key| credentials::open(key, self.credential_context().as_bytes()))
            .transpose()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub channels: Vec<Channel>,
    pub default_channel: Option<Uuid>,
    pub default_workspace: Option<PathBuf>,
    pub default_permission: Permission,
    pub ai_auto_review: bool,
    #[serde(default, alias = "local_kernel_sandbox")]
    pub local_kernel_sandbox: bool,
    pub skills: super::SkillSettings,
    #[serde(default)]
    pub reasoning_effort: ReasoningEffort,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            channels: Vec::new(),
            default_channel: None,
            default_workspace: None,
            default_permission: Permission::default(),
            ai_auto_review: false,
            local_kernel_sandbox: false,
            skills: super::SkillSettings::default(),
            reasoning_effort: ReasoningEffort::default(),
        }
    }
}

impl Config {
    pub fn default_channel(&self) -> Option<&Channel> {
        self.default_channel
            .and_then(|id| self.channels.iter().find(|c| c.id == id))
            .or_else(|| self.channels.first())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    ReadOnly,
    AskAll,
    #[default]
    Smart,
    Full,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Low,
    #[default]
    Medium,
    High,
    XHigh,
}

impl ReasoningEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    User {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
    },
    Assistant {
        text: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        reasoning: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        file_changes: Vec<super::FileChange>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_change_workspace: Option<PathBuf>,
    },
    Tool {
        name: String,
        target: String,
        output: String,
        failed: bool,
        high_risk: bool,
    },
    Notice {
        text: String,
    },
}

impl Message {
    pub fn assistant(text: impl Into<String>, reasoning: impl Into<String>) -> Self {
        Self::Assistant {
            text: text.into(),
            reasoning: reasoning.into(),
            duration_ms: None,
            file_changes: Vec::new(),
            file_change_workspace: None,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: Uuid,
    pub title: String,
    pub channel_id: Option<Uuid>,
    pub model: String,
    pub workspace: Option<PathBuf>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub permission: Permission,
    #[serde(default)]
    pub reasoning_effort: ReasoningEffort,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub telemetry: super::Telemetry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_summary: Option<super::ContextSummary>,
}

impl Session {
    pub fn new(config: &Config) -> Self {
        let channel = config.default_channel();
        Self {
            id: Uuid::new_v4(),
            title: String::new(),
            channel_id: channel.map(|c| c.id),
            model: channel.map(|c| c.model.clone()).unwrap_or_default(),
            workspace: config.default_workspace.clone(),
            updated_at: chrono::Utc::now(),
            pinned: false,
            permission: config.default_permission,
            reasoning_effort: config.reasoning_effort,
            messages: Vec::new(),
            telemetry: super::Telemetry::default(),
            context_summary: None,
        }
    }

    pub fn list_order(&self, other: &Self) -> std::cmp::Ordering {
        other
            .pinned
            .cmp(&self.pinned)
            .then_with(|| other.updated_at.cmp(&self.updated_at))
            .then_with(|| self.id.cmp(&other.id))
    }

    pub fn prune_revert_snapshots(&mut self) -> bool {
        const MAX_REVERT_SNAPSHOT_TURNS: usize = 30;
        let mut kept_turns = 0usize;
        let mut changed = false;
        for message in self.messages.iter_mut().rev() {
            if let Message::Assistant { file_changes, .. } = message {
                if file_changes.is_empty() {
                    continue;
                }
                let keep_turn = kept_turns < MAX_REVERT_SNAPSHOT_TURNS;
                kept_turns += 1;
                for change in file_changes.iter_mut() {
                    if (change.reverted || !keep_turn)
                        && (change.before.is_some() || change.after.is_some())
                    {
                        change.before = None;
                        change.after = None;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    fn needs_snapshot_pruning(&self) -> bool {
        const MAX_REVERT_SNAPSHOT_TURNS: usize = 30;
        let mut kept_turns = 0usize;
        for message in self.messages.iter().rev() {
            if let Message::Assistant { file_changes, .. } = message {
                if file_changes.is_empty() {
                    continue;
                }
                let keep_turn = kept_turns < MAX_REVERT_SNAPSHOT_TURNS;
                kept_turns += 1;
                if file_changes.iter().any(|change| {
                    (change.reverted || !keep_turn)
                        && (change.before.is_some() || change.after.is_some())
                }) {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Clone)]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalAudit<'a> {
    pub at: chrono::DateTime<chrono::Utc>,
    pub request_id: Uuid,
    pub tool: &'a str,
    pub permission: Permission,
    pub decision: &'a str,
}

pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(data: &Path) -> Self {
        Self {
            root: data.join("ai"),
        }
    }

    pub fn config(&self) -> Result<Config> {
        Ok(read_optional(&self.root.join("channels.json"))?.unwrap_or_default())
    }

    pub fn save_config(&self, config: &Config) -> Result<()> {
        atomic_json(&self.root.join("channels.json"), config)
    }

    pub fn sessions(&self) -> Result<Vec<Session>> {
        let entries = match fs::read_dir(self.root.join("sessions")) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut sessions: Vec<Session> = Vec::new();
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_file() || path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            if let Some(session) = read_optional::<Session>(&path)? {
                ensure!(session.id == id, "助手会话标识与文件名不一致。");
                sessions.push(session);
            }
        }
        sessions.sort_by(Session::list_order);
        Ok(sessions)
    }

    pub fn save_session(&self, session: &Session) -> Result<()> {
        let to_save = if session.needs_snapshot_pruning() {
            let mut pruned = session.clone();
            pruned.prune_revert_snapshots();
            Cow::Owned(pruned)
        } else {
            Cow::Borrowed(session)
        };
        atomic_json_compact(&self.session_path(session.id), to_save.as_ref())
    }

    pub fn record_approval(&self, session: Uuid, entry: &ApprovalAudit<'_>) -> Result<()> {
        use std::io::Write;
        let directory = self.root.join("approval-audit");
        fs::create_dir_all(&directory)?;
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(directory.join(format!("{session}.jsonl")))?
            .write_all(&line)?;
        Ok(())
    }

    pub fn delete_session(&self, id: Uuid) -> Result<()> {
        match fs::remove_file(self.session_path(id)) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        }
    }

    fn session_path(&self, id: Uuid) -> PathBuf {
        self.root.join("sessions").join(format!("{id}.json"))
    }
}

fn read_optional<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(&bytes).context("无法读取助手数据。")?,
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
