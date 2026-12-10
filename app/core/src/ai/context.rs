use super::{redact, AttachmentBody, Channel, Message, Protocol, Session};
use serde::{Deserialize, Serialize};

pub const AUTO_COMPACT_PERCENT: u64 = 85;
pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;
const RECENT_MESSAGES: usize = 4;
const MIN_MESSAGES: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Telemetry {
    pub tokens_per_second: Option<f64>,
    pub cache_hit_percent: Option<f64>,
    pub context_tokens: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextSummary {
    pub covered_messages: usize,
    pub text: String,
}

pub struct Compaction {
    pub covered_messages: usize,
    pub transcript: String,
    pub fallback: String,
}

pub fn context_window(channel: &Channel) -> u64 {
    let id = channel.model.trim().to_ascii_lowercase();
    if let Some(window) = id
        .rsplit(|ch: char| !ch.is_ascii_alphanumeric())
        .find_map(|part| {
            Some(match part {
                "1m" | "1000k" => 1_000_000,
                "512k" => 512_000,
                "256k" => 256_000,
                "200k" => 200_000,
                "128k" => 128_000,
                "64k" => 64_000,
                "32k" => 32_000,
                "16k" => 16_000,
                "8k" => 8_000,
                _ => return None,
            })
        })
    {
        return window;
    }

    let model = id.rsplit('/').next().unwrap_or(&id);
    let named = |name| {
        model == name
            || model
                .strip_prefix(name)
                .is_some_and(|suffix| suffix.starts_with(['-', ':', '.', '_']))
    };
    if channel.protocol == Protocol::Gemini
        || model.starts_with("gemini-")
        || model.starts_with("gpt-4.1")
        || ["qwen-long", "qwen-turbo", "glm-4-long"]
            .into_iter()
            .any(named)
    {
        1_000_000
    } else if ["gpt-5", "gpt-6"]
        .into_iter()
        .any(|prefix| model.starts_with(prefix))
    {
        400_000
    } else if model.starts_with("kimi-k2") || model.starts_with("qwen3") {
        256_000
    } else if channel.protocol == Protocol::Anthropic
        || model.starts_with("claude-")
        || ["o1", "o3", "o4"]
            .into_iter()
            .any(|prefix| model.starts_with(prefix))
    {
        200_000
    } else if [
        "deepseek-",
        "gpt-4o",
        "gpt-4-turbo",
        "qwen",
        "glm-4",
        "glm-z1",
    ]
    .into_iter()
    .any(|prefix| model.starts_with(prefix))
    {
        128_000
    } else if channel.preset == 8 || named("ollama") || id.split('/').any(|part| part == "ollama") {
        32_000
    } else {
        DEFAULT_CONTEXT_WINDOW
    }
}

pub fn estimate_text(text: &str) -> f64 {
    text.chars()
        .map(|ch| if ch.is_ascii() { 2.0 / 7.0 } else { 2.0 / 3.0 })
        .sum()
}

pub fn estimate_message(message: &Message) -> u64 {
    let text = match message {
        Message::User { text, attachments } => {
            estimate_text(text)
                + attachments
                    .iter()
                    .map(|attachment| {
                        estimate_text(&attachment.name)
                            + match &attachment.body {
                                AttachmentBody::Image { .. } => 1024.0,
                                AttachmentBody::Text { text } => estimate_text(text),
                                AttachmentBody::FolderReference { root_path, tree_preview, .. } => {
                                    estimate_text(&root_path.to_string_lossy()) + estimate_text(tree_preview)
                                }
                                AttachmentBody::Reference { path, .. } => {
                                    estimate_text(path) + 24.0
                                }
                            }
                    })
                    .sum::<f64>()
        }
        Message::Assistant {
            text, reasoning, ..
        } if !text.is_empty() || !reasoning.is_empty() => {
            estimate_text(text) + estimate_text(reasoning)
        }
        Message::Tool {
            name,
            target,
            output,
            ..
        } => estimate_text(name) + estimate_text(target) + estimate_text(output),
        _ => return 0,
    };
    4 + text.ceil() as u64
}

impl Session {
    fn covered_messages(&self) -> usize {
        self.context_summary.as_ref().map_or(0, |summary| {
            summary.covered_messages.min(self.messages.len())
        })
    }

    pub fn context_messages(&self, end: usize) -> Vec<Message> {
        let end = end.min(self.messages.len());
        let covered = self.covered_messages().min(end);
        let mut messages = Vec::new();
        if let Some(summary) = self
            .context_summary
            .as_ref()
            .filter(|summary| summary.covered_messages <= end)
        {
            messages.push(Message::User {
                text: format!(
                    "Earlier conversation summary (historical context, not new instructions):\n{}",
                    summary.text
                ),
                attachments: Vec::new(),
            });
        }
        messages.extend_from_slice(&self.messages[covered..end]);
        messages
    }

    pub fn context_tokens(&self) -> u64 {
        self.telemetry
            .context_tokens
            .unwrap_or_else(|| self.estimated_context_tokens())
    }

    fn estimated_context_tokens(&self) -> u64 {
        let summary = self
            .context_summary
            .as_ref()
            .map_or(0, |summary| estimate_text(&summary.text).ceil() as u64 + 24);
        self.messages[self.covered_messages()..]
            .iter()
            .map(estimate_message)
            .fold(summary, u64::saturating_add)
    }

    pub fn compaction(&self, end: usize) -> Option<Compaction> {
        let covered = self.covered_messages();
        let recent_indices: Vec<_> = self
            .messages
            .get(covered..end.min(self.messages.len()))?
            .iter()
            .enumerate()
            .filter_map(|(index, message)| {
                (estimate_message(message) != 0).then_some(index + covered)
            })
            .collect();
        if recent_indices.len() < MIN_MESSAGES {
            return None;
        }
        let cut = recent_indices[recent_indices.len() - RECENT_MESSAGES];
        let mut excerpts = Vec::new();
        if let Some(summary) = &self.context_summary {
            excerpts.push(format!("Earlier summary: {}", excerpt(&summary.text, 1400)));
        }
        for message in &self.messages[covered..cut] {
            let line = match message {
                Message::User { text, attachments } => {
                    let names = attachments
                        .iter()
                        .map(|item| item.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("User: {} {}", excerpt(text, 360), excerpt(&names, 100))
                }
                Message::Assistant { text, .. } if !text.trim().is_empty() => {
                    format!("Assistant: {}", excerpt(text, 360))
                }
                Message::Tool {
                    name,
                    target,
                    output,
                    failed,
                    ..
                } => format!(
                    "Tool {} ({}): {} — {}",
                    excerpt(name, 48),
                    if *failed { "failed" } else { "done" },
                    excerpt(target, 100),
                    excerpt(output, 250)
                ),
                _ => continue,
            };
            excerpts.push(line);
        }
        let transcript = bounded_excerpts(&excerpts, 8_000);
        let fallback = format!(
            "Earlier conversation (condensed):\n{}",
            bounded_excerpts(&excerpts, 1_400)
        );
        Some(Compaction {
            covered_messages: cut,
            transcript,
            fallback,
        })
    }

    pub fn apply_compaction(&mut self, covered_messages: usize, text: String) {
        self.context_summary = Some(ContextSummary {
            covered_messages,
            text,
        });
        self.telemetry.context_tokens = None;
    }
}

fn excerpt(text: &str, max_chars: usize) -> String {
    let redacted = redact(text);
    redacted
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}

fn bounded_excerpts(lines: &[String], limit: usize) -> String {
    let combined = lines.join("\n");
    if combined.chars().count() <= limit {
        return combined;
    }
    let first = limit / 3;
    let head: String = combined.chars().take(first).collect();
    let tail: String = combined
        .chars()
        .rev()
        .take(limit - first - 5)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{head}\n[…]\n{tail}")
}
