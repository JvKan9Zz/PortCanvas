mod client;
mod context;
mod diagnostics;
mod diff;
mod remote;
mod store;
mod tools;
mod web;

pub use client::{ChatEvent, Client, Exchange, StreamResult, ToolCall, ToolResult};
pub use context::{
    context_window, estimate_message, estimate_text, ContextSummary, Telemetry, Usage,
    AUTO_COMPACT_PERCENT, DEFAULT_CONTEXT_WINDOW,
};
pub use diagnostics::{redact, Attachment, AttachmentBody, Diagnostics};
pub use diff::{line_diff, revert_file_changes, FileChange, FileChangeKind, TurnFileTracker};
pub use remote::RemoteFolder;
pub use store::{
    Channel, Config, Message, Permission, Protocol, ReasoningEffort, Session, Store, PRESETS,
};
pub use tools::{Approval, ToolContext, ToolRequest, ToolSpec};
