#![cfg(feature = "downloads")]

use anyhow::Result;
use portcanvas_core::ai::{
    Approval, Attachment, AttachmentBody, Channel, ChatEvent, Client, Config, Diagnostics,
    Exchange, FileChangeKind, Message, Permission, Protocol, ReasoningEffort, Session, Store,
    ToolContext, ToolRequest, ToolResult, ToolSpec, TurnFileTracker,
    FrameSource, ServicesWorkbench, ToolFrame, WorkbenchBridge, WorkbenchFrame,
    WorkbenchObservation, WorkbenchOutput,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{fs, future::Future, path::Path, pin::Pin, sync::{atomic::{AtomicUsize, Ordering}, Arc}};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;

#[path = "support/ai_http.rs"]
mod ai_http;
use ai_http::serve;

fn test_dir() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::var_os("WCS_TEST_ROOT").expect("isolated test root")).unwrap()
}

#[tokio::test]
async fn sandbox_defaults_and_missing_component_fail_closed() -> Result<()> {
    use portcanvas_core::ai::{sandbox, Skills};
    let mut old = serde_json::to_value(Config::default())?;
    assert_eq!(old.as_object_mut().unwrap().remove("localKernelSandbox"), Some(json!(false)));
    assert!(!serde_json::from_value::<Config>(old)?.local_kernel_sandbox);
    let dir = test_dir();
    let root = dir.path();
    let context = ToolContext {
        diagnostics: Diagnostics::new(root.join("install"), root.join("data"), root.join("plugins"), root.join("logs")),
        workspace: Some(root.to_owned()), devices: None, references: vec![],
    };
    let policy = sandbox::Policy::new(Permission::Full, Some(root), std::iter::empty());
    let req = ToolRequest::RunLocalCommand { command: "echo forbidden > marker".into(), cwd: None, timeout_seconds: None };
    let result = req.execute_local_with_sandbox(&context, &Skills::default(), Permission::Full, true,
        &std::sync::Mutex::new(TurnFileTracker::default()), &CancellationToken::new(), Some(&policy)).await;
    assert!(result.is_err() && !root.join("marker").exists());
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn sandbox_import_execute_remove() -> Result<()> {
    use portcanvas_core::ai::{sandbox, Skills};
    let Some(exe) = std::env::var_os("WCS_TEST_SANDBOX") else { return Ok(()) };
    let dir = test_dir();
    let root = dir.path();
    let workspace = root.join("workspace");
    fs::create_dir(&workspace)?;
    // Python-created temporary parents can grant OWNER RIGHTS without a normal user ACE.
    let user = std::env::var("USERNAME")?;
    assert!(std::process::Command::new("icacls.exe").arg(&workspace)
        .args(["/grant", &format!("{user}:(OI)(CI)F")]).output()?.status.success());
    let context = ToolContext {
        diagnostics: Diagnostics::new(root.join("install"), root.join("data"), root.join("plugins"), root.join("logs")),
        workspace: Some(workspace.clone()), devices: None, references: vec![],
    };
    let d = &context.diagnostics;
    sandbox::import(d, Path::new(&exe)).await?;
    let bad = root.join("PortCanvasSandbox.exe");
    fs::write(&bad, "invalid")?;
    assert!(sandbox::import(d, &bad).await.is_err());
    assert!(sandbox::imported(d));
    let policy = sandbox::Policy::new(Permission::Full, Some(&workspace), std::iter::empty());
    fs::write(root.join("keep"), "keep")?;
    for (command, allowed) in [
        ("Set-Content inside yes -ErrorAction Stop", true),
        ("Set-Content ../outside no -ErrorAction Stop", false),
        ("Remove-Item ../keep -ErrorAction Stop", false),
        ("del ../keep", false),
    ] {
        let req = ToolRequest::RunLocalCommand {command: command.into(), cwd: None, timeout_seconds: None};
        let result = req.execute_local_with_sandbox(&context, &Skills::default(), Permission::Full, true,
            &std::sync::Mutex::new(TurnFileTracker::default()), &CancellationToken::new(), Some(&policy)).await;
        assert_eq!(result.is_ok(), allowed, "{command}: {result:?}");
    }
    assert!(workspace.join("inside").exists() && root.join("keep").exists() && !root.join("outside").exists());
    // A rejected root must expose the helper's diagnostic without a raw JSON envelope.
    let denied = sandbox::Policy::new(Permission::Full, Some(&std::env::temp_dir()), std::iter::empty());
    let req = ToolRequest::RunLocalCommand { command: "echo forbidden > marker".into(), cwd: None, timeout_seconds: None };
    let error = req.execute_local_with_sandbox(&context, &Skills::default(), Permission::Full, true,
        &std::sync::Mutex::new(TurnFileTracker::default()), &CancellationToken::new(), Some(&denied)).await.unwrap_err().to_string();
    assert!(error.contains("内核沙箱执行失败") && !error.contains("sandboxError"), "{error}");
    assert!(!workspace.join("marker").exists());
    sandbox::remove(d)?;
    assert!(!sandbox::imported(d) && sandbox::find(d).is_err());
    Ok(())
}

#[test]
fn sessions_inherit_defaults_and_preserve_overrides() -> Result<()> {
    let dir = test_dir();
    let store = Store::new(dir.path());
    let mut channel = Channel::new(8);
    channel.model = "example-model".into();
    let config = Config {
        channels: vec![channel.clone()],
        default_channel: Some(channel.id),
        default_workspace: Some(dir.path().into()),
        ..Config::default()
    };
    store.save_config(&config)?;
    let config = store.config()?;
    let mut session = Session::new(&config);
    assert_eq!(session.channel_id, Some(channel.id));
    assert_eq!(session.model, "example-model");
    assert_eq!(session.workspace, config.default_workspace);
    assert_eq!(session.permission, Permission::Smart);
    session.workspace = Some(dir.path().join("other"));
    session.model = "independent-model".into();
    session.messages.push(Message::User {
        text: "你好".into(),
        attachments: vec![],
    });
    store.save_session(&session)?;
    let reopened = Store::new(dir.path()).sessions()?.pop().unwrap();
    assert_eq!(reopened.id, session.id);
    assert_eq!(reopened.workspace, session.workspace);
    assert_eq!(reopened.model, session.model);
    match &reopened.messages[0] {
        Message::User { text, .. } => assert_eq!(text, "你好"),
        _ => panic!("expected user message"),
    }
    store.delete_session(session.id)?;
    assert!(store.sessions()?.is_empty());
    Ok(())
}

#[test]
fn session_storage_sorts_pinned_first_with_stable_ties_and_defaults_legacy_sessions() -> Result<()>
{
    let dir = test_dir();
    let store = Store::new(dir.path());
    let mut newest = Session::new(&Config::default());
    let mut oldest = newest.clone();
    let mut tied = newest.clone();
    newest.id = uuid::Uuid::from_u128(3);
    tied.id = uuid::Uuid::from_u128(2);
    oldest.id = uuid::Uuid::from_u128(1);
    oldest.pinned = true;
    oldest.updated_at -= chrono::Duration::days(1);
    let mut legacy = serde_json::to_value(&tied)?;
    legacy.as_object_mut().unwrap().remove("pinned");
    tied = serde_json::from_value(legacy)?;
    assert!(!tied.pinned);
    for session in [&newest, &oldest, &tied] {
        store.save_session(session)?;
    }
    let read = store.sessions()?;
    assert_eq!(
        read.iter().map(|session| session.id).collect::<Vec<_>>(),
        [oldest.id, tied.id, newest.id]
    );
    assert!(read[0].pinned);
    Ok(())
}

#[cfg(windows)]
#[test]
fn stored_key_is_encrypted_and_bound_to_its_channel() -> Result<()> {
    let dir = test_dir();
    let store = Store::new(dir.path());
    let mut channel = Channel::new(0);
    let key = "sk-example-synthetic-ff9a";
    channel.set_key(key)?;
    assert_eq!(channel.key_hint, "sk-····ff9a");
    store.save_config(&Config {
        channels: vec![channel],
        ..Config::default()
    })?;
    let saved = fs::read_to_string(dir.path().join("ai/channels.json"))?;
    assert!(!saved.contains(key));
    assert!(saved.contains("dpapi-v1:"));
    let exported = dir.path().join("sample.portcanvas");
    portcanvas_core::migration::bundle::export(dir.path(), &exported, &dir.path().join("logs"))?;
    let archive = fs::read(exported)?;
    let names = tar::Archive::new(archive.as_slice())
        .entries()?
        .map(|entry| Ok(entry?.path()?.into_owned()))
        .collect::<Result<Vec<_>>>()?;
    assert!(names.iter().all(|name| !name.starts_with("ai")));
    assert!(!archive
        .windows(key.len())
        .any(|bytes| bytes == key.as_bytes()));
    assert!(!archive
        .windows(b"dpapi-v1:".len())
        .any(|bytes| bytes == b"dpapi-v1:"));
    let mut channel = store.config()?.channels.pop().unwrap();
    assert_eq!(channel.open_key()?.unwrap().as_str(), key);
    channel.id = uuid::Uuid::new_v4();
    assert!(channel.open_key().is_err());
    channel.clear_key();
    assert!(channel.open_key()?.is_none());
    Ok(())
}

#[test]
fn tool_approval_and_read_only_diagnostics() -> Result<()> {
    let dir = test_dir();
    let install = dir.path().join("install");
    let logs = install.join("debuglogs");
    let data = dir.path().join("data");
    let plugins = dir.path().join("plugins");
    for folder in [&install, &logs, &data, &plugins] {
        fs::create_dir_all(folder)?;
    }
    let diagnostic = "{\"password\": \"synthetic-password\", \"apiKeySealed\": \"dpapi-v1:c2VjcmV0\"}\nerror keychain-v1:c2VjcmV0 sk-fake_secret AIzaTestSynthetic\npassword:\n synthetic-split\n";
    fs::write(logs.join("run.log"), diagnostic)?;
    let latest =
        "ordinary log line\n".repeat(601) + "newest error OPENAI_API_KEY=synthetic-env-key\n";
    fs::write(logs.join("latest.log"), latest)?;
    let diagnostics = Diagnostics::new(install.clone(), data.clone(), plugins, logs.clone());
    let context = ToolContext {
        diagnostics: diagnostics.clone(),
        workspace: Some(dir.path().into()),
        devices: None,
        references: Vec::new(),
    };
    let read = ToolRequest::parse(
        "read_app_file",
        json!({"root":"install_debuglogs","path":"run.log"}),
    )?;
    assert_eq!(read.approval(Permission::AskAll), Approval::Required);
    assert!(context.execute(&read, Permission::AskAll, false).is_err());
    assert_eq!(read.approval(Permission::Smart), Approval::Automatic);
    let output = context.execute(&read, Permission::AskAll, true)?;
    assert!(output.contains("error") && output.contains("[REDACTED]"));
    for value in [
        "synthetic-password",
        "dpapi-v1:",
        "keychain-v1:",
        "sk-fake_secret",
        "AIzaTestSynthetic",
        "synthetic-split",
    ] {
        assert!(!output.contains(value));
    }
    let sliced = ToolRequest::parse(
        "read_app_file",
        json!({"root":"install_debuglogs","path":"run.log","start_line":4,"lines":1}),
    )?;
    assert!(!context
        .execute(&sliced, Permission::Full, false)?
        .contains("synthetic-split"));
    let search = ToolRequest::parse("search_app_logs", json!({"query":"error"}))?;
    let search_output = context.execute(&search, Permission::Smart, false)?;
    assert!(search_output.contains("run.log:2: error"));
    assert!(search_output.contains("latest.log:602: newest error"));
    assert!(!search_output.contains("synthetic-env-key"));
    for path in [
        "install/debuglogs/run.log",
        "data/assistant.txt",
        "plugins/assistant.txt",
        "../outside.txt",
        "data/new/subdirectory/file.txt",
    ] {
        let write = ToolRequest::parse(
            "write_workspace_file",
            json!({"path":path,"content":"blocked"}),
        )?;
        assert!(context.execute(&write, Permission::Full, true).is_err());
    }
    assert_eq!(fs::read_to_string(logs.join("run.log"))?, diagnostic);
    let write = ToolRequest::parse(
        "write_workspace_file",
        json!({"path":"notes.txt","content":"hello"}),
    )?;
    assert_eq!(write.approval(Permission::Smart), Approval::Automatic);
    context.execute(&write, Permission::Smart, false)?;
    let nested = ToolRequest::parse(
        "write_workspace_file",
        json!({"path":"src/main.py","content":"pass"}),
    )?;
    context.execute(&nested, Permission::Smart, false)?;
    assert_eq!(fs::read_to_string(dir.path().join("src/main.py"))?, "pass");
    assert!(!data.join("new").exists());
    #[cfg(windows)]
    {
        let absolute = dir
            .path()
            .join("src/main.py")
            .to_string_lossy()
            .to_uppercase();
        let read = ToolRequest::parse("read_workspace_file", json!({"path":absolute}))?;
        assert_eq!(context.execute(&read, Permission::Smart, false)?, "pass");
    }
    let delete = ToolRequest::parse("delete_workspace_file", json!({"path":"notes.txt"}))?;
    assert_eq!(delete.approval(Permission::Smart), Approval::Required);
    assert_eq!(delete.approval(Permission::Full), Approval::Automatic);
    assert!(context.execute(&delete, Permission::Smart, false).is_err());
    context.execute(&delete, Permission::Full, false)?;
    assert!(!dir.path().join("notes.txt").exists());
    let write = ToolRequest::parse(
        "write_workspace_file",
        json!({"path":"project/match_program/main.py","content":"pass"}),
    )?;
    for permission in [Permission::AskAll, Permission::Smart] {
        assert_eq!(write.approval(permission), Approval::Required);
        assert!(context.execute(&write, permission, false).is_err());
        assert!(!dir.path().join("project").exists());
    }
    assert_eq!(write.approval(Permission::Full), Approval::Automatic);
    context.execute(&write, Permission::Smart, true)?;
    assert_eq!(fs::read_to_string(dir.path().join("project/match_program/main.py"))?, "pass");
    let edit = ToolRequest::parse(
        "edit_workspace_file",
        json!({"path":"project/match_program/main.py","old":"pass","new":"# saved"}),
    )?;
    assert_eq!(edit.approval(Permission::Smart), Approval::Required);
    assert!(context.execute(&edit, Permission::Smart, false).is_err());
    assert_eq!(edit.approval(Permission::Full), Approval::Automatic);
    context.execute(&edit, Permission::Full, false)?;
    assert_eq!(fs::read_to_string(dir.path().join("project/match_program/main.py"))?, "# saved");
    Ok(())
}

#[test]
fn text_image_and_large_attachments() -> Result<()> {
    let dir = test_dir();
    let install = dir.path().join("install");
    let data = dir.path().join("data");
    let diagnostics = Diagnostics::new(
        install.clone(),
        data,
        install.join("plugins"),
        install.join("logs"),
    );
    let png = dir.path().join("one.png");
    fs::write(&png, b"\x89PNG\r\n\x1a\n")?;
    assert!(
        matches!(Attachment::from_file(&png, &diagnostics)?.body, AttachmentBody::Image { mime, .. } if mime == "image/png")
    );
    let log = dir.path().join("small.log");
    fs::write(&log, "apiKey=synthetic-test-value\nvisible")?;
    assert!(
        matches!(Attachment::from_file(&log, &diagnostics)?.body, AttachmentBody::Text {text} if text.contains("visible") && !text.contains("synthetic-test-value"))
    );
    let large = dir.path().join("large.txt");
    let sample = "ordinary text sample\n".repeat(30_000) + "selected line\n";
    fs::write(&large, &sample)?;
    let attachment = Attachment::from_file(&large, &diagnostics)?;
    assert!(
        matches!(&attachment.body, AttachmentBody::Reference {path, bytes}
        if *bytes as usize == sample.len() && Path::new(path) == dunce::canonicalize(large)?)
    );
    let read = ToolRequest::parse(
        "read_attachment",
        json!({"attachment_id": attachment.id, "start_line": 30_001, "lines": 1}),
    )?;
    let context = ToolContext {
        diagnostics,
        workspace: None,
        devices: None,
        references: vec![attachment],
    };
    assert!(context.execute(&read, Permission::AskAll, false).is_err());
    assert_eq!(
        context.execute(&read, Permission::Smart, false)?,
        "selected line\n"
    );
    let unknown = ToolRequest::parse(
        "read_attachment",
        json!({"attachment_id": uuid::Uuid::new_v4()}),
    )?;
    assert!(context.execute(&unknown, Permission::Full, false).is_err());
    Ok(())
}

type Recorded = (String, Value);

async fn mock(
    status: &'static str,
    parts: Vec<Vec<u8>>,
) -> Result<(String, JoinHandle<Result<Recorded>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move { serve(&listener, status, parts).await });
    Ok((url, task))
}

#[tokio::test]
async fn runtime_context_is_current_and_present_for_every_protocol() -> Result<()> {
    use portcanvas_core::ai::{RuntimeContext, RuntimeDevice};
    let client = Client::new()?;
    for protocol in [Protocol::OpenAi, Protocol::Anthropic, Protocol::Gemini] {
        let (base, server) = mock("200 OK", completed_sse(protocol)).await?;
        let mut channel = Channel::new(8);
        channel.base_url = base;
        channel.protocol = protocol;
        channel.name = "test channel".into();
        channel.model = "test-model".into();
        let client = client.clone().with_runtime(RuntimeContext {
            sandbox: Some(portcanvas_core::ai::sandbox::Policy::new(
                Permission::Smart, Some(Path::new("/workspace")), std::iter::empty())),

            workspace: Some(std::path::PathBuf::from("/workspace")),
            permission: Permission::Smart,
            skills: Vec::new(),
            turn_instruction: None,
            project_rules: None,
            device: Some(RuntimeDevice {
                name: "controller".into(),
                address: "device.example:22".into(),
                directory: Some("/home/robot".into()),
            }),
        });
        client.stream_with_effort(&channel, &[], &[], &[], ReasoningEffort::Low,
            &CancellationToken::new(), |_| {}).await?;
        let (_, body) = server.await??;
        let request = body.to_string();
        for value in ["<runtime_context>", "local_kernel_sandbox", "workspace-write", "writableRoots", "test channel", "test-model", "reasoning_effort",
                      "local_time", "Smart approval", "/workspace", "/home/robot", "device.example:22"] {
            assert!(request.contains(value), "{protocol:?} missing {value}");
        }
        assert!(!request.contains("direct the user to the Files page"));
    }
    Ok(())
}

#[tokio::test]
async fn usage_events_measure_tokens_and_cache_for_each_protocol() -> Result<()> {
    use portcanvas_core::ai::Usage;
    let client = Client::new()?;
    for (protocol, sse, expected) in [
        (Protocol::OpenAi,
            concat!("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":200,\"completion_tokens\":10,\"prompt_cache_hit_tokens\":197}}\n\n", "data: {\"choices\":[{\"delta\":{\"content\":\"fixture\"}}]}\n\ndata: [DONE]\n\n"),
            (200, 10, 197)),
        (Protocol::OpenAi,
            concat!("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":200,\"completion_tokens\":10,\"prompt_tokens_details\":{\"cached_tokens\":0}}}\n\n", "data: {\"choices\":[{\"delta\":{\"content\":\"fixture\"}}]}\n\ndata: [DONE]\n\n"),
            (200, 10, 0)),
        (Protocol::Anthropic,
            concat!("data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":180,\"cache_creation_input_tokens\":10,\"output_tokens\":1}}}\n\n",
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"fixture\"}}\n\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":17}}\n\n",
                    "data: {\"type\":\"message_stop\"}\n\n"),
            (200, 17, 180)),
        (Protocol::Gemini,
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"fixture\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":200,\"candidatesTokenCount\":15,\"cachedContentTokenCount\":180}}\n\n",
            (200, 15, 180)),
    ] {
        let (base, task) = mock("200 OK", vec![sse.as_bytes().to_vec()]).await?;
        let mut channel = Channel::new(8);
        channel.base_url = base;
        channel.model = "sample".into();
        channel.protocol = protocol;
        let mut events = Vec::new();
        let response = client.stream(&channel, &[], &[], &[], &CancellationToken::new(), |event| events.push(event)).await?;
        let expected = Usage { prompt_tokens: Some(expected.0), completion_tokens: Some(expected.1), cached_tokens: Some(expected.2) };
        assert_eq!(response.usage, expected);
        assert_eq!(events.iter().rfind(|event| matches!(event, ChatEvent::Usage(_))), Some(&ChatEvent::Usage(expected)));
        let (_, request) = task.await??;
        if protocol == Protocol::OpenAi {
            assert_eq!(request["stream_options"]["include_usage"], true);
        }
    }
    Ok(())
}

#[tokio::test]
async fn incompatible_endpoint_retries_once_without_stream_options() -> Result<()> {
    let listen = TcpListener::bind("127.0.0.1:0").await?;
    let mut channel = Channel::new(8);
    channel.base_url = format!("http://{}", listen.local_addr()?);
    channel.model = "sample".into();
    let task = tokio::spawn(async move {
        let (_, first) = serve(
            &listen,
            "400 Bad Request",
            vec![br#"{"error":"unknown field stream_options"}"#.to_vec()],
        )
        .await?;
        let (_, second) = serve(&listen, "200 OK", vec![b"data: {\"choices\":[{\"delta\":{\"content\":\"fixture\"}}]}\n\ndata: [DONE]\n\n".to_vec()]).await?;
        Ok::<_, anyhow::Error>((first, second))
    });
    let client = Client::new()?;
    let response = client
        .stream(&channel, &[], &[], &[], &CancellationToken::new(), |_| {})
        .await?;
    assert_eq!(response.usage, Default::default());
    let (mut first, second) = task.await??;
    assert_eq!(
        first.as_object_mut().unwrap().remove("stream_options"),
        Some(json!({"include_usage":true}))
    );
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn context_checkpoint_preserves_transcript_and_restores_recent_history() -> Result<()> {
    let dir = test_dir();
    let store = Store::new(dir.path());
    let mut session = Session::new(&Config::default());
    for message in 0..8 {
        session.messages.push(Message::User {
            text: format!("message {message} {}", "项目范围 ".repeat(160)),
            attachments: Vec::new(),
        });
    }
    let previous = session.context_tokens();
    let plan = session.compaction(8).unwrap();
    assert_eq!(plan.covered_messages, 4);
    assert!(plan.transcript.contains("message 0"));
    assert!(!plan.transcript.contains("message 4"));
    session.apply_compaction(plan.covered_messages, plan.fallback);
    assert_eq!(session.messages.len(), 8);
    assert!(session.context_tokens() < previous);
    assert!(session.compaction(8).is_none());
    session.telemetry.tokens_per_second = Some(93.5);
    session.telemetry.cache_hit_percent = Some(98.5);
    store.save_session(&session)?;
    let restored = store.sessions()?.pop().unwrap();
    assert_eq!(restored.telemetry.tokens_per_second, Some(93.5));
    assert_eq!(restored.telemetry.cache_hit_percent, Some(98.5));
    let context = restored.context_messages(restored.messages.len());
    assert_eq!(context.len(), 5);
    assert!(matches!(&context[1], Message::User { text, .. } if text.starts_with("message 4")));
    let mut legacy = serde_json::to_value(&restored)?;
    legacy.as_object_mut().unwrap().remove("telemetry");
    legacy.as_object_mut().unwrap().remove("contextSummary");
    let legacy: Session = serde_json::from_value(legacy)?;
    assert!(legacy.context_summary.is_none() && legacy.telemetry.tokens_per_second.is_none());
    Ok(())
}

#[test]
fn context_window_prefers_explicit_bounded_model_markers() {
    use portcanvas_core::ai::context_window;
    let mut channel = Channel::new(9);
    channel.protocol = Protocol::Gemini;
    for (model, expected) in [
        ("gemini-pro-1M", 1_000_000),
        ("gemini-pro:1000k", 1_000_000),
        ("gemini-pro_512K-instruct", 512_000),
        ("gemini-pro-256k", 256_000),
        ("gemini-pro-200k", 200_000),
        ("gemini-pro-128k", 128_000),
        ("gemini-pro-64k", 64_000),
        ("gemini-pro-32k", 32_000),
        ("gemini-pro-16k", 16_000),
        ("gemini-pro-8k", 8_000),
        ("gemini-pro-128k-512k", 512_000),
        ("gemini-pro-2025128k", 1_000_000),
        ("gemini-pro-16kb", 1_000_000),
        ("gemini-pro-v32k", 1_000_000),
        ("gemini-pro-18k", 1_000_000),
    ] {
        channel.model = model.into();
        assert_eq!(context_window(&channel), expected, "{model}");
    }
}

#[test]
fn context_window_recognizes_model_families_then_provider_defaults() {
    use portcanvas_core::ai::context_window;
    for (model, preset, protocol, expected) in [
        ("models/gemini-2.5-pro", 9, Protocol::OpenAi, 1_000_000),
        ("provider-custom", 9, Protocol::Gemini, 1_000_000),
        ("gpt-4.1-mini", 9, Protocol::OpenAi, 1_000_000),
        ("qwen-long", 9, Protocol::OpenAi, 1_000_000),
        ("qwen-turbo-2025", 9, Protocol::OpenAi, 1_000_000),
        ("glm-4-long", 9, Protocol::OpenAi, 1_000_000),
        ("gpt-5-mini", 9, Protocol::OpenAi, 400_000),
        ("gpt-6", 9, Protocol::OpenAi, 400_000),
        ("moonshotai/kimi-k2-thinking", 9, Protocol::OpenAi, 256_000),
        ("qwen3-coder", 8, Protocol::OpenAi, 256_000),
        ("claude-sonnet-4", 9, Protocol::OpenAi, 200_000),
        ("provider-custom", 9, Protocol::Anthropic, 200_000),
        ("o1-mini", 9, Protocol::OpenAi, 200_000),
        ("o3", 9, Protocol::OpenAi, 200_000),
        ("o4-mini", 9, Protocol::OpenAi, 200_000),
        ("deepseek-chat", 9, Protocol::OpenAi, 128_000),
        ("gpt-4o-mini", 9, Protocol::OpenAi, 128_000),
        ("gpt-4-turbo", 9, Protocol::OpenAi, 128_000),
        ("qwen2.5-coder", 9, Protocol::OpenAi, 128_000),
        ("glm-4-flash", 9, Protocol::OpenAi, 128_000),
        ("glm-z1-flash", 9, Protocol::OpenAi, 128_000),
        ("llama3:latest", 8, Protocol::OpenAi, 32_000),
        ("ollama/llama3", 9, Protocol::OpenAi, 32_000),
        ("ollama", 9, Protocol::OpenAi, 32_000),
        ("unknown-202512", 9, Protocol::OpenAi, 128_000),
    ] {
        let mut channel = Channel::new(preset);
        channel.protocol = protocol;
        channel.model = model.into();
        assert_eq!(context_window(&channel), expected, "{model}");
    }
}

#[test]
fn web_tools_ignore_legacy_off_toggle_and_require_approval_in_ask_all() -> Result<()> {
    let dir = test_dir();
    let store = Store::new(dir.path());
    let legacy: Config = serde_json::from_value(json!({"webSearchEnabled": false}))?;
    store.save_config(&legacy)?;
    assert_eq!(store.config()?.default_permission, Permission::Smart);
    let enabled = ToolSpec::available(false, false, false, false);
    for name in ["web_search", "fetch_webpage"] {
        assert!(enabled.iter().any(|spec| spec.name == name));
    }
    for (name, arguments) in [
        (
            "web_search",
            json!({"query":"public documentation","max_results":99}),
        ),
        ("fetch_webpage", json!({"url":"https://example.org/"})),
    ] {
        assert!(enabled.iter().any(|spec| spec.name == name));
        let request = ToolRequest::parse(name, arguments)?;
        assert!(request.is_web());
        assert!(!request.high_risk());
        assert_eq!(request.approval(Permission::AskAll), Approval::Required);
        assert_eq!(request.approval(Permission::Smart), Approval::Automatic);
        assert_eq!(request.approval(Permission::Full), Approval::Automatic);
    }
    Ok(())
}

#[tokio::test]
async fn web_tools_cannot_read_private_targets_or_execute_unapproved_requests() -> Result<()> {
    let blocked = ToolRequest::parse("fetch_webpage", json!({"url":"http://127.0.0.1/"}))?;
    let error = blocked
        .execute_web(Permission::AskAll, false)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("须经批准"));
    let error = blocked
        .execute_web(Permission::AskAll, true)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("公开网络地址"));
    Ok(())
}

#[tokio::test]
async fn web_instructions_follow_the_toolset_in_each_request() -> Result<()> {
    let client = Client::new()?;
    for enabled in [false, true] {
        let (base, task) = mock("200 OK", vec![b"data: {\"choices\":[{\"delta\":{\"content\":\"fixture\"}}]}\n\ndata: [DONE]\n\n".to_vec()]).await?;
        let mut channel = Channel::new(8);
        channel.base_url = base;
        channel.model = "sample".into();
        let specs = if enabled { ToolSpec::available(false, false, false, false) } else { Vec::new() };
        client
            .stream(
                &channel,
                &[],
                &[],
                &specs,
                &CancellationToken::new(),
                |_| {},
            )
            .await?;
        let (_, request) = task.await??;
        let system = request["messages"][0]["content"].as_str().unwrap();
        assert_eq!(system.contains("cite the source URLs"), enabled);
        for name in ["web_search", "fetch_webpage"] {
            assert_eq!(
                request["tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|tool| tool["function"]["name"] == name),
                enabled
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn model_list_handles_three_protocols_and_anthropic_fallback() -> Result<()> {
    let client = Client::new()?;
    for (protocol, status, body, path) in [
        (
            Protocol::OpenAi,
            "200 OK",
            r#"{"data":[{"id":"model-z"},{"id":"model-a"},{"id":"model-a"}]}"#,
            "/v1/models",
        ),
        (
            Protocol::Anthropic,
            "200 OK",
            r#"{"data":[{"id":"model-a"}],"has_more":false}"#,
            "/v1/models",
        ),
        (
            Protocol::Gemini,
            "200 OK",
            r#"{"models":[{"name":"models/model-a","supportedGenerationMethods":["generateContent"]},{"name":"models/embed","supportedGenerationMethods":["embedContent"]}]}"#,
            "/v1/models",
        ),
        (Protocol::Anthropic, "404 Not Found", "{}", "/v1/models"),
    ] {
        let (base, request) = mock(status, vec![body.as_bytes().to_vec()]).await?;
        let mut channel = Channel::new(8);
        channel.base_url = if protocol == Protocol::Anthropic {
            base
        } else {
            format!("{base}/v1/")
        };
        channel.protocol = protocol;
        let models = client.models(&channel, None).await?;
        assert!(request
            .await??
            .0
            .starts_with(&format!("GET {path} HTTP/1.1")));
        assert_eq!(
            models[0],
            if status.starts_with("404") {
                "claude-sonnet-4-6"
            } else {
                "model-a"
            }
        );
    }
    Ok(())
}

#[tokio::test]
async fn streamed_text_reasoning_and_tool_calls_across_protocols() -> Result<()> {
    let client = Client::new()?;
    let fixtures: &[(Protocol, &str, &[&str])] = &[
        (
            Protocol::OpenAi,
            "/v1/chat/completions",
            &[
                r#"{"choices":[{"delta":{"reasoning_content":"think ","content":"你好","tool_calls":[{"index":0,"id":"call-1","function":{"name":"read_app_file","arguments":"{\"root\":"}}]}}]}"#,
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"data\",\"path\":\"run.log\"}"}}]},"finish_reason":"tool_calls"}]}"#,
                "[DONE]",
            ],
        ),
        (
            Protocol::Anthropic,
            "/v1/messages",
            &[
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"think "}}"#,
                r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"你好"}}"#,
                r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"read_app_file","input":{}}}"#,
                r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"root\":\"data\",\"path\":\"run.log\"}"}}"#,
                r#"{"type":"message_stop"}"#,
            ],
        ),
        (
            Protocol::Gemini,
            "/v1/models/sample:streamGenerateContent?alt=sse",
            &[
                r#"{"candidates":[{"content":{"parts":[{"text":"think ","thought":true},{"text":"你好"}]}}]}"#,
                r#"{"candidates":[{"content":{"parts":[{"functionCall":{"name":"read_app_file","args":{"root":"data","path":"run.log"}},"thoughtSignature":"synthetic"}]},"finishReason":"STOP"}]}"#,
            ],
        ),
    ];
    for (protocol, endpoint, fixture) in fixtures {
        let sse = fixture
            .iter()
            .map(|entry| format!("data: {entry}\r\n\r\n"))
            .collect::<String>();
        let parts = sse
            .as_bytes()
            .chunks(13)
            .map(|part| part.to_vec())
            .collect();
        let (base, request) = mock("200 OK", parts).await?;
        let mut channel = Channel::new(8);
        channel.protocol = *protocol;
        channel.base_url = format!("{base}/v1");
        channel.model = "sample".into();
        let history = [Message::User {
            text: "inspect the logs".into(),
            attachments: vec![Attachment {
                id: uuid::Uuid::new_v4(),
                name: "image.png".into(),
                body: AttachmentBody::Image {
                    mime: "image/png".into(),
                    data: "cG5n".into(),
                },
            }],
        }];
        let mut events = Vec::new();
        let result = client
            .stream(
                &channel,
                &history,
                &[],
                &ToolSpec::available(false, false, false, false),
                &CancellationToken::new(),
                |event| events.push(event),
            )
            .await?;
        assert_eq!(result.text, "你好");
        assert_eq!(result.reasoning, "think ");
        assert_eq!(result.tool_calls[0].name, "read_app_file");
        assert_eq!(result.tool_calls[0].arguments["root"], "data");
        assert_eq!(
            events,
            vec![
                ChatEvent::Reasoning("think ".into()),
                ChatEvent::Text("你好".into())
            ]
        );
        let (headers, payload) = request.await??;
        assert!(
            headers.starts_with(&format!("POST {endpoint} HTTP/1.1")),
            "{headers}"
        );
        assert!(payload["tools"].is_array());
        assert!(payload.to_string().contains("cG5n"));
    }
    Ok(())
}

#[tokio::test]
async fn cancelled_and_truncated_streams_are_errors() -> Result<()> {
    let client = Client::new()?;
    let (base, request) = mock(
        "200 OK",
        vec![b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".to_vec()],
    )
    .await?;
    let mut channel = Channel::new(8);
    channel.base_url = base;
    channel.model = "sample".into();
    let cancel = CancellationToken::new();
    let error = client
        .stream(&channel, &[], &[], &[], &cancel, |_| {})
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("模型回复尚未完成"));
    request.await??;
    cancel.cancel();
    let error = client
        .stream(&channel, &[], &[], &[], &cancel, |_| {})
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("请求已停止"));
    Ok(())
}

#[tokio::test]
async fn compatible_text_turns_and_empty_tool_arguments_round_trip() -> Result<()> {
    let client = Client::new()?;
    let tool = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-status","function":{"name":"get_remote_device_status","arguments":""}}]},"finish_reason":"tool_calls"}]}"#;
    let (base, first) = mock(
        "200 OK",
        vec![format!("data: {tool}\n\ndata: [DONE]\n\n").into_bytes()],
    )
    .await?;
    let mut channel = Channel::new(8);
    channel.base_url = base;
    channel.model = "sample".into();
    let history = [
        Message::User {
            text: "Explain this file.".into(),
            attachments: vec![Attachment {
                id: uuid::Uuid::new_v4(),
                name: "one.txt".into(),
                body: AttachmentBody::Text {
                    text: "file contents".into(),
                },
            }],
        },
        Message::assistant("Previous answer", ""),
        Message::User {
            text: "Check device status.".into(),
            attachments: Vec::new(),
        },
    ];
    let cancel = CancellationToken::new();
    let specs = ToolSpec::available(false, true, false, false);
    let response = client
        .stream(&channel, &history, &[], &specs, &cancel, |_| {})
        .await?;
    let (_, payload) = first.await??;
    assert!(payload["messages"][1]["content"]
        .as_str()
        .unwrap()
        .contains("file contents"));
    assert_eq!(payload["messages"][2]["content"], "Previous answer");
    assert_eq!(payload["messages"][3]["content"], "Check device status.");
    assert_eq!(response.tool_calls[0].arguments, json!({}));
    let results = vec![ToolResult {
        call: response.tool_calls[0].clone(),
        output: "connected".into(),
        failed: false,
    }];
    let exchange = [Exchange { response, results }];
    let (base, second) = mock("200 OK", vec![b"data: {\"choices\":[{\"delta\":{\"content\":\"fixture\"}}]}\n\ndata: [DONE]\n\n".to_vec()]).await?;
    channel.base_url = base;
    client
        .stream(&channel, &history, &exchange, &specs, &cancel, |_| {})
        .await?;
    let (_, payload) = second.await??;
    let messages = payload["messages"].as_array().unwrap();
    assert_eq!(messages[4]["tool_calls"][0]["function"]["arguments"], "{}");
    assert_eq!(messages[5]["tool_call_id"], "call-status");
    Ok(())
}

#[test]
fn channel_preserves_enabled_models_separately_from_the_catalog() -> Result<()> {
    let dir = test_dir();
    let store = Store::new(dir.path());
    let mut channel = Channel::new(8);
    channel.models = vec!["local-a".into(), "local-b".into()];
    assert!(channel.enabled_models.is_empty());
    let legacy = serde_json::to_value(&channel)?;
    assert!(legacy.get("enabledModels").is_none());
    let legacy: Channel = serde_json::from_value(legacy)?;
    assert_eq!(legacy.models, ["local-a", "local-b"]);
    assert!(legacy.enabled_models.is_empty());

    channel.enabled_models.push("local-b".into());
    let config = Config {
        channels: vec![channel],
        ..Config::default()
    };
    assert_eq!(
        serde_json::to_value(&config)?["channels"][0]["enabledModels"],
        json!(["local-b"])
    );
    store.save_config(&config)?;
    let restored = store.config()?;
    assert_eq!(restored.channels[0].models, ["local-a", "local-b"]);
    assert_eq!(restored.channels[0].enabled_models, ["local-b"]);
    Ok(())
}

#[tokio::test]
async fn system_prompt_uses_terminal_languages_for_windows_and_linux() -> Result<()> {
    let (base, request) = mock("200 OK", completed_sse(Protocol::OpenAi)).await?;
    let mut channel = Channel::new(8);
    channel.model = "fixture-model".into();
    channel.base_url = base;
    Client::new()?
        .stream(&channel, &[], &[], &[], &CancellationToken::new(), |_| {})
        .await?;
    let (_, body) = request.await??;
    let system = body["messages"][0]["content"].as_str().unwrap();
    for text in [
        "local Windows machine",
        "PowerShell (```powershell)",
        "CMD (```cmd)",
        "Create a .bat script only if the user explicitly requests one.",
        "never ```bat",
        "connected Linux controller or device, use Bash (```bash)",
        "manually in the shared terminal",
    ] {
        assert!(system.contains(text), "Missing instruction: {text}");
    }
    Ok(())
}

#[test]
fn effort_and_assistant_metadata_default_for_old_json_and_persist() -> Result<()> {
    let old_config: Config = serde_json::from_value(json!({"channels": []}))?;
    assert_eq!(old_config.reasoning_effort, ReasoningEffort::Medium);
    let mut config = old_config;
    config.reasoning_effort = ReasoningEffort::High;
    let mut session = Session::new(&config);
    assert_eq!(session.reasoning_effort, ReasoningEffort::High);
    let mut old_session = serde_json::to_value(&session)?;
    old_session
        .as_object_mut()
        .unwrap()
        .remove("reasoningEffort");
    old_session["messages"] = json!([{"role":"assistant","text":"legacy","reasoning":""}]);
    let old_session: Session = serde_json::from_value(old_session)?;
    assert_eq!(old_session.reasoning_effort, ReasoningEffort::Medium);
    assert!(
        matches!(&old_session.messages[0], Message::Assistant {duration_ms:None,file_changes,..} if file_changes.is_empty())
    );

    session.reasoning_effort = ReasoningEffort::XHigh;
    session.messages.push(Message::Assistant {
        text: "completed".into(),
        reasoning: String::new(),
        duration_ms: Some(275),
        file_change_workspace: None,
        file_changes: vec![portcanvas_core::ai::FileChange {
            path: "demo.rs".into(),
            remote: false,
            remote_path: None,
            remote_device: None,
            after_sha256: None,
            kind: FileChangeKind::Created,
            added: 1,
            removed: 0,
            before: None,
            after: Some("fn main() {}\n".into()),
            diff: "--- /dev/null\n+++ b/demo.rs\n@@ -0,0 +1,1 @@\n+fn main() {}\n".into(),
            reverted: false,
        }],
    });
    let dir = test_dir();
    let store = Store::new(dir.path());
    store.save_config(&config)?;
    store.save_session(&session)?;
    assert_eq!(store.config()?.reasoning_effort, ReasoningEffort::High);
    let restored = store.sessions()?.pop().unwrap();
    assert_eq!(restored.reasoning_effort, ReasoningEffort::XHigh);
    assert!(
        matches!(&restored.messages[0], Message::Assistant {duration_ms:Some(275),file_changes,..} if file_changes[0].path == "demo.rs" && !file_changes[0].reverted)
    );
    Ok(())
}

fn completed_sse(protocol: Protocol) -> Vec<Vec<u8>> {
    vec![match protocol {
        Protocol::OpenAi => b"data: {\"choices\":[{\"delta\":{\"content\":\"fixture\"}}]}\n\ndata: [DONE]\n\n".to_vec(),
        Protocol::Anthropic => b"data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"fixture\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n".to_vec(),
        Protocol::Gemini => b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"fixture\"}]},\"finishReason\":\"STOP\"}]}\n\n".to_vec(),
    }]
}

#[tokio::test]
async fn reasoning_effort_maps_to_each_supported_wire_format() -> Result<()> {
    use Protocol::{Anthropic, Gemini, OpenAi};
    use ReasoningEffort::{High, Low, Medium, XHigh};

    let client = Client::new()?;
    let cancel = CancellationToken::new();
    let levels = [Low, Medium, High, XHigh];
    let budgets = [1024, 4096, 10_240, 24_576].map(|value| json!(value));
    let openai_effort = "/reasoning_effort";
    let claude_effort = "/output_config/effort";
    let gemini_level = "/generationConfig/thinkingConfig/thinkingLevel";

    for (protocol, model, pointer, expected) in [
        (
            OpenAi,
            "gpt-5",
            openai_effort,
            ["low", "medium", "high", "xhigh"].map(|v| json!(v)),
        ),
        (
            OpenAi,
            "deepseek/deepseek-v4-pro",
            openai_effort,
            ["low", "medium", "high", "max"].map(|v| json!(v)),
        ),
        (
            OpenAi,
            "openai/GPT-4o-mini",
            openai_effort,
            std::array::from_fn(|_| Value::Null),
        ),
        (
            OpenAi,
            "gpt-4-turbo-preview",
            openai_effort,
            std::array::from_fn(|_| Value::Null),
        ),
        (
            OpenAi,
            "gpt-4-0125-preview",
            openai_effort,
            std::array::from_fn(|_| Value::Null),
        ),
        (
            OpenAi,
            "gpt-3.5-turbo",
            openai_effort,
            std::array::from_fn(|_| Value::Null),
        ),
        (
            Anthropic,
            "claude-opus-4-6",
            claude_effort,
            ["low", "medium", "high", "max"].map(|v| json!(v)),
        ),
        (
            Anthropic,
            "claude-opus-5",
            claude_effort,
            ["low", "medium", "high", "xhigh"].map(|v| json!(v)),
        ),
        (
            Anthropic,
            "claude-sonnet-4-20250514",
            "/thinking/budget_tokens",
            budgets.clone(),
        ),
        (
            Anthropic,
            "claude-3-7-sonnet-20250219",
            "/thinking/budget_tokens",
            budgets.clone(),
        ),
        (
            Anthropic,
            "claude-3-5-sonnet",
            "/thinking",
            std::array::from_fn(|_| Value::Null),
        ),
        (
            Gemini,
            "models/gemini-2.5-pro",
            "/generationConfig/thinkingConfig/thinkingBudget",
            budgets,
        ),
        (
            Gemini,
            "gemini-3-flash-preview",
            gemini_level,
            ["MINIMAL", "LOW", "MEDIUM", "HIGH"].map(|v| json!(v)),
        ),
        (
            Gemini,
            "gemini-3.1-flash-lite",
            gemini_level,
            ["MINIMAL", "LOW", "MEDIUM", "HIGH"].map(|v| json!(v)),
        ),
        (
            Gemini,
            "gemini-3-pro-preview",
            gemini_level,
            ["LOW", "LOW", "HIGH", "HIGH"].map(|v| json!(v)),
        ),
        (
            Gemini,
            "gemini-3.1-pro-preview",
            gemini_level,
            ["LOW", "MEDIUM", "HIGH", "HIGH"].map(|v| json!(v)),
        ),
        (
            Gemini,
            "gemini-4-neon",
            gemini_level,
            ["LOW", "MEDIUM", "HIGH", "XHIGH"].map(|v| json!(v)),
        ),
        (
            Gemini,
            "gemini-4-preview",
            gemini_level,
            ["LOW", "MEDIUM", "HIGH", "XHIGH"].map(|v| json!(v)),
        ),
        (
            Gemini,
            "gemini-2.0-flash",
            "/generationConfig",
            std::array::from_fn(|_| Value::Null),
        ),
    ] {
        for (index, (effort, value)) in levels.into_iter().zip(expected).enumerate() {
            let (base, request) = mock("200 OK", completed_sse(protocol)).await?;
            let mut channel = Channel::new(8);
            channel.protocol = protocol;
            channel.model = model.into();
            channel.base_url = base;
            client
                .stream_with_effort(&channel, &[], &[], &[], effort, &cancel, |_| {})
                .await?;
            let (_, payload) = request.await??;
            assert_eq!(
                payload.pointer(pointer),
                (!value.is_null()).then_some(&value),
                "{model} {effort:?}"
            );
            if protocol == Anthropic {
                let max_tokens = payload["max_tokens"].as_u64().unwrap();
                match pointer {
                    "/thinking/budget_tokens" => {
                        assert_eq!(payload["thinking"]["type"], "enabled");
                        assert_eq!(max_tokens, [16_384, 16_384, 18_432, 32_768][index]);
                        assert!(max_tokens > value.as_u64().unwrap());
                    }
                    "/output_config/effort" => {
                        assert_eq!(payload["thinking"], json!({"type":"adaptive"}));
                        assert_eq!(max_tokens, [16_384, 16_384, 32_768, 32_768][index]);
                    }
                    _ => assert_eq!(max_tokens, 8192),
                }
            } else if protocol == Gemini && !value.is_null() {
                assert_eq!(
                    payload["generationConfig"]["thinkingConfig"]["includeThoughts"],
                    true
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn unsupported_highest_efforts_are_lowered_before_fields_are_removed() -> Result<()> {
    let client = Client::new()?;
    let cancel = CancellationToken::new();
    for (protocol, model, message, pointer, levels, fields) in [
        (
            Protocol::OpenAi,
            "gateway-model",
            "unsupported reasoning_effort",
            "/reasoning_effort",
            &["xhigh", "high"][..],
            &["reasoning_effort"][..],
        ),
        (
            Protocol::OpenAi,
            "deepseek-v4-pro",
            "unsupported effort: MAX",
            "/reasoning_effort",
            &["max", "high"][..],
            &["reasoning_effort"][..],
        ),
        (
            Protocol::Anthropic,
            "claude-opus-5",
            "output_config.effort not supported",
            "/output_config/effort",
            &["xhigh", "max", "high"][..],
            &["thinking", "output_config"][..],
        ),
        (
            Protocol::Gemini,
            "gemini-4-neon",
            "Unknown field thinkingLevel",
            "/generationConfig/thinkingConfig/thinkingLevel",
            &["XHIGH", "HIGH"][..],
            &["generationConfig"][..],
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let mut channel = Channel::new(8);
        channel.protocol = protocol;
        channel.model = model.into();
        channel.base_url = format!("http://{}", listener.local_addr()?);
        let gateway = tokio::spawn(async move {
            let mut attempts = Vec::new();
            for _ in levels {
                let (_, body) = serve(
                    &listener,
                    "400 Bad Request",
                    vec![json!({"error":message}).to_string().into_bytes()],
                )
                .await?;
                attempts.push(body);
            }
            let (_, final_request) = serve(&listener, "200 OK", completed_sse(protocol)).await?;
            Ok::<_, anyhow::Error>((attempts, final_request))
        });

        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.stream_with_effort(
                &channel,
                &[],
                &[],
                &[],
                ReasoningEffort::XHigh,
                &cancel,
                |_| {},
            ),
        )
        .await??;
        let (attempts, final_request) = gateway.await??;
        let mut expected = attempts[0].clone();
        for (attempt, level) in attempts.into_iter().zip(levels) {
            assert_eq!(attempt.pointer(pointer), Some(&json!(level)), "{model}");
            *expected.pointer_mut(pointer).unwrap() = json!(level);
            assert_eq!(attempt, expected, "{model}");
        }
        for field in fields {
            assert!(expected.as_object_mut().unwrap().remove(*field).is_some());
        }
        assert_eq!(final_request, expected, "{model}");
    }
    Ok(())
}

fn tracked_workspace() -> Result<(tempfile::TempDir, ToolContext)> {
    let dir = test_dir();
    let root = dir.path();
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace)?;
    let context = ToolContext {
        diagnostics: Diagnostics::new(
            root.join("install"),
            root.join("data"),
            root.join("plugins"),
            root.join("logs"),
        ),
        workspace: Some(workspace),
        devices: None,
        references: Vec::new(),
    };
    Ok((dir, context))
}

#[tokio::test]
async fn mock_agent_repairs_two_real_workspace_files_and_undo_restores_them() -> Result<()> {
    let (_dir, context) = tracked_workspace()?;
    let workspace = context.workspace.as_ref().unwrap();
    let price_before = "pub fn price(subtotal: i32, fee: i32) -> i32 {\n    subtotal - fee\n}\n";
    let cart_before = "pub fn cart(subtotal: i32, tax: i32) -> i32 {\n    subtotal - tax\n}\n";
    fs::write(workspace.join("price.rs"), price_before)?;
    fs::write(workspace.join("cart.rs"), cart_before)?;
    let script = [
        (
            "search_workspace",
            json!({"query":"subtotal -"}),
            "subtotal -",
        ),
        (
            "read_workspace_file",
            json!({"path":"price.rs","start_line":2,"lines":1,"line_numbers":true}),
            "2 |     subtotal - fee",
        ),
        (
            "read_workspace_file",
            json!({"path":"cart.rs","start_line":2,"lines":1,"line_numbers":true}),
            "2 |     subtotal - tax",
        ),
        (
            "edit_workspace_file",
            json!({"path":"price.rs","old":"subtotal - fee","new":"subtotal + fee"}),
            "文件已更新",
        ),
        (
            "edit_workspace_file",
            json!({"path":"cart.rs","old":"subtotal - tax","new":"subtotal + tax"}),
            "文件已更新",
        ),
        (
            "edit_workspace_file",
            json!({"path":"price.rs","old":"    subtotal + fee","new":"    // Include the fee.\n    subtotal + fee"}),
            "文件已更新",
        ),
        (
            "read_workspace_file",
            json!({"path":"price.rs","start_line":3,"lines":1,"line_numbers":true}),
            "3 |     subtotal + fee",
        ),
        (
            "read_workspace_file",
            json!({"path":"cart.rs","start_line":2,"lines":1,"line_numbers":true}),
            "2 |     subtotal + tax",
        ),
    ];
    let steps = script.len();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut channel = Channel::new(8);
    channel.base_url = format!("http://{}", listener.local_addr()?);
    channel.model = "fixture".into();
    let gateway = tokio::spawn(async move {
        let mut last_expected = None;
        for (index, (name, arguments, expected)) in script.into_iter().enumerate() {
            let response = json!({"choices":[{"delta":{"tool_calls":[{
                "index":0, "id":format!("call-{index}"), "function":{"name":name,"arguments":arguments.to_string()}
            }]},"finish_reason":"tool_calls"}]});
            let sse = format!("data: {response}\n\ndata: [DONE]\n\n");
            let (_, request) = serve(&listener, "200 OK", vec![sse.into_bytes()]).await?;
            if let Some(expected) = last_expected {
                let latest = request["messages"].as_array().unwrap().last().unwrap();
                assert_eq!(latest["role"], "tool");
                assert!(latest["content"].as_str().unwrap().contains(expected));
            }
            last_expected = Some(expected);
        }
        let (_, final_request) =
            serve(&listener, "200 OK", completed_sse(Protocol::OpenAi)).await?;
        assert!(final_request["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("subtotal + tax"));
        Ok::<_, anyhow::Error>(())
    });
    let user = [Message::User {
        text: "Find and fix the missing fees and taxes.".into(),
        attachments: vec![],
    }];
    let client = Client::new()?;
    let cancel = CancellationToken::new();
    let specs = ToolSpec::available(true, false, false, false);
    let mut tracker = TurnFileTracker::default();
    let mut exchanges = Vec::new();
    for _ in 0..steps {
        let response = client
            .stream_with_effort(
                &channel,
                &user,
                &exchanges,
                &specs,
                ReasoningEffort::High,
                &cancel,
                |_| {},
            )
            .await?;
        assert_eq!(response.tool_calls.len(), 1);
        let call = response.tool_calls[0].clone();
        let request = ToolRequest::parse(&call.name, call.arguments.clone())?;
        let output = context.execute_tracked(&request, Permission::Smart, false, &mut tracker)?;
        exchanges.push(Exchange {
            response,
            results: vec![ToolResult {
                call,
                output,
                failed: false,
            }],
        });
    }
    let response = client
        .stream(&channel, &user, &exchanges, &specs, &cancel, |_| {})
        .await?;
    assert!(response.tool_calls.is_empty());
    gateway.await??;

    let changes = tracker.changes();
    assert_eq!(changes.len(), 2);
    let price = changes
        .iter()
        .find(|change| change.path == "price.rs")
        .unwrap();
    let cart = changes
        .iter()
        .find(|change| change.path == "cart.rs")
        .unwrap();
    assert_eq!(price.kind, FileChangeKind::Modified);
    assert_eq!((price.added, price.removed), (2, 1));
    assert_eq!((cart.added, cart.removed), (1, 1));
    assert_eq!(price.before.as_deref(), Some(price_before));
    assert!(price.diff.contains("@@ -1,3 +1,4 @@"));
    assert!(price
        .diff
        .contains("-    subtotal - fee\n+    // Include the fee.\n+    subtotal + fee\n"));
    assert_eq!(
        price.after.as_deref().unwrap(),
        fs::read_to_string(workspace.join("price.rs"))?
    );
    assert_eq!(
        cart.after.as_deref().unwrap(),
        fs::read_to_string(workspace.join("cart.rs"))?
    );

    // A newer edit must stop the whole undo before either file is restored.
    fs::write(workspace.join("price.rs"), "newer user edit\n")?;
    assert!(context
        .revert_file_changes(&changes)
        .unwrap_err()
        .to_string()
        .contains("已变化"));
    assert!(fs::read_to_string(workspace.join("cart.rs"))?.contains("subtotal + tax"));
    fs::write(workspace.join("price.rs"), price.after.as_deref().unwrap())?;
    context.revert_file_changes(&changes)?;
    assert_eq!(
        fs::read_to_string(workspace.join("price.rs"))?,
        price_before
    );
    assert_eq!(fs::read_to_string(workspace.join("cart.rs"))?, cart_before);
    Ok(())
}

#[test]
fn tracked_create_delete_and_deterministic_edit_errors() -> Result<()> {
    let (_dir, context) = tracked_workspace()?;
    let workspace = context.workspace.as_ref().unwrap();
    let contents = "line\nseparator\nline\n";
    fs::write(workspace.join("old.rs"), contents)?;
    let mut tracker = TurnFileTracker::default();
    let mut execute = |name, args| {
        context.execute_tracked(
            &ToolRequest::parse(name, args)?,
            Permission::Smart,
            true,
            &mut tracker,
        )
    };
    assert!(execute(
        "edit_workspace_file",
        json!({"path":"old.rs","old":"missing","new":"written"})
    )
    .unwrap_err()
    .to_string()
    .contains("没有找到"));
    assert!(execute(
        "edit_workspace_file",
        json!({"path":"old.rs","old":"line","new":"written"})
    )
    .unwrap_err()
    .to_string()
    .contains("行 1, 3"));
    execute(
        "write_workspace_file",
        json!({"path":"new.rs","content":"fn counter() {}\n"}),
    )?;
    execute("delete_workspace_file", json!({"path":"old.rs"}))?;
    let changes = tracker.changes();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].kind, FileChangeKind::Created);
    assert_eq!((changes[0].added, changes[0].removed), (1, 0));
    assert_eq!(changes[1].kind, FileChangeKind::Deleted);
    assert_eq!((changes[1].added, changes[1].removed), (0, 3));
    let mut bad = changes.clone();
    bad[1].path = "../old.rs".into();
    assert!(portcanvas_core::ai::revert_file_changes(workspace, &bad).is_err());
    assert!(workspace.join("new.rs").exists());
    portcanvas_core::ai::revert_file_changes(workspace, &changes)?;
    assert!(!workspace.join("new.rs").exists());
    assert_eq!(fs::read_to_string(workspace.join("old.rs"))?, contents);
    Ok(())
}

#[test]
fn missing_snapshot_and_protected_paths_block_undo() -> Result<()> {
    let (_dir, mut context) = tracked_workspace()?;
    let workspace = context.workspace.clone().unwrap();
    let install = workspace.join("app");
    fs::create_dir_all(&install)?;
    fs::write(install.join("data.txt"), "protected\n")?;
    context.diagnostics = Diagnostics::new(
        install.clone(),
        workspace.join("data"),
        workspace.join("plugins"),
        workspace.join("logs"),
    );
    let protected = portcanvas_core::ai::FileChange {
        path: "app/data.txt".into(),
        remote: false,
        remote_path: None,
        remote_device: None,
        after_sha256: None,
        kind: FileChangeKind::Created,
        added: 1,
        removed: 0,
        before: None,
        after: Some("protected\n".into()),
        diff: String::new(),
        reverted: false,
    };
    assert!(context
        .revert_file_changes(&[protected])
        .unwrap_err()
        .to_string()
        .contains("仅允许读取"));
    assert_eq!(fs::read_to_string(install.join("data.txt"))?, "protected\n");

    let large = "字".repeat(100_000);
    fs::write(workspace.join("large.txt"), large.as_bytes())?;
    let mut tracker = TurnFileTracker::default();
    let request = ToolRequest::parse(
        "write_workspace_file",
        json!({"path":"large.txt","content":"small\n"}),
    )?;
    context.execute_tracked(&request, Permission::Smart, false, &mut tracker)?;
    let changes = tracker.changes();
    assert!(changes[0].before.is_none());
    assert!(context
        .revert_file_changes(&changes)
        .unwrap_err()
        .to_string()
        .contains("完整快照不可用"));
    assert_eq!(fs::read_to_string(workspace.join("large.txt"))?, "small\n");
    Ok(())
}

#[test]
fn installation_diagnostics_cover_absolute_paths_and_exclude_credentials() -> Result<()> {
    let (dir, context) = tracked_workspace()?;
    let install = dir.path().join("install");
    let logs = install.join("logs/nested");
    fs::create_dir_all(&logs)?;
    fs::create_dir_all(install.join("debuglogs"))?;
    let log = logs.join("program.log");
    fs::write(&log, "initialized fixture
")?;
    fs::write(install.join("id_ed25519"), "sensitive_fixture_value")?;
    let pem = install.join("debuglogs/combined.log");
    fs::write(&pem, "-----BEGIN PRIVATE KEY-----
private_fixture_body
-----END PRIVATE KEY-----
clean
")?;
    let read = |name, args| context.execute(&ToolRequest::parse(name, args)?, Permission::Full, false);
    assert!(read("read_workspace_file", json!({"path":log}))?.contains("initialized"));
    assert!(read("list_app_files", json!({"path":logs}))?.contains("program.log"));
    assert!(read("search_app_files", json!({"query":"initialized"}))?.contains("program.log"));
    assert!(!read("list_app_files", json!({}))?.contains("id_ed25519"));
    assert!(read("read_app_file", json!({"path":install.join("id_ed25519")})).is_err());
    assert!(read("search_app_files", json!({"query":"sensitive_fixture_value"}))?.is_empty());
    assert!(!read("read_app_file", json!({"path":pem,"start_line":2,"lines":1}))?.contains("private_fixture_body"));
    assert!(read("write_workspace_file", json!({"path":log,"content":"overwrite"})).is_err());
    assert_eq!(fs::read_to_string(log)?, "initialized fixture
");
    Ok(())
}

fn fixture_frame(source: FrameSource) -> WorkbenchFrame {
    let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a9rkAAAAASUVORK5CYII=").unwrap();
    WorkbenchFrame::new(source, png.into(), 1, 1, Some("fixture-frame.png".into())).unwrap()
}

#[derive(Default)]
struct MockWorkbench(AtomicUsize);

impl WorkbenchBridge for MockWorkbench {
    fn observe<'a>(
        &'a self,
        observation: WorkbenchObservation<'a>,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<WorkbenchOutput>> + Send + 'a>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(match observation.request() {
                ToolRequest::ListSavedDevices => WorkbenchOutput::text("device"),
                ToolRequest::ListTerminalTabs => WorkbenchOutput::text("main"),
                ToolRequest::ReadTerminalOutput { .. } => WorkbenchOutput::text("ready\npassword=fixture-value"),
                ToolRequest::SearchRemoteFile { .. } => WorkbenchOutput::text("4 | constant"),
                ToolRequest::PreviewRemoteEdit { .. } => WorkbenchOutput::text("@@ -1 +1 @@\n-old\n+new"),
                ToolRequest::ReadRunLog { .. } => WorkbenchOutput::text("log entry"),
                ToolRequest::GetDeviceMetrics => WorkbenchOutput::text("CPU 8%"),
                ToolRequest::GetDesktopStatus => WorkbenchOutput::text("desktop connected"),
                ToolRequest::CaptureDesktopFrame => WorkbenchOutput::image(fixture_frame(FrameSource::Desktop)),
                ToolRequest::ListInstalledPlugins => WorkbenchOutput::text("vision-studio"),
                ToolRequest::CaptureCameraFrame { source } => WorkbenchOutput::image(fixture_frame(*source)),
                _ => anyhow::bail!("unexpected fixture request"),
            })
        })
    }
}

#[tokio::test]
async fn workbench_schemas_dispatch_all_seven_components_through_the_approval_gate() -> Result<()> {
    let all = ToolSpec::with_workbench(true, true, true, false, true);
    let connected_only = ToolSpec::with_workbench(false, true, false, false, false);
    let offline = ToolSpec::with_workbench(false, false, false, false, false);
    assert_eq!(all.iter().filter(|spec| spec.name == "list_remote_files").count(), 1);
    for name in ["list_remote_files", "read_remote_file", "search_remote_file", "preview_remote_edit"] {
        assert!(connected_only.iter().any(|spec| spec.name == name), "{name} should be available once connected");
    }
    for name in ["list_remote_files", "read_remote_file", "search_remote_file", "preview_remote_edit", "capture_desktop_frame", "read_terminal_output", "get_device_metrics"] {
        assert!(!offline.iter().any(|spec| spec.name == name));
    }
    for denied in ["start_remote_program", "start_discovery", "call_plugin_action"] {
        assert!(ToolRequest::parse(denied, json!({})).is_err());
        assert!(!all.iter().any(|spec| spec.name == denied));
    }
    for control in [
        "run_terminal_command",
        "stop_terminal_command",
        "write_remote_file",
        "edit_remote_file",
        "upload_remote_file",
        "download_remote_file",
        "delete_remote_file",
        "connect_device",
        "disconnect_device",
        "list_plugin_actions",
        "invoke_plugin_action",
    ] {
        assert!(all.iter().any(|spec| spec.name == control), "missing schema for {control}");
    }

    let bridge = MockWorkbench::default();
    let cancel = CancellationToken::new();
    for (name, args, expected) in [
        ("list_saved_devices", json!({}), "device"),
        ("list_terminal_tabs", json!({}), "main"),
        ("read_terminal_output", json!({"terminal_tab":"main"}), "ready"),
        ("search_remote_file", json!({"path":"main.rs","query":"constant"}), "4 | constant"),
        ("preview_remote_edit", json!({"path":"main.rs","old":"old","new":"new"}), "-old\n+new"),
        ("read_run_log", json!({"id":uuid::Uuid::nil()}), "log entry"),
        ("get_device_metrics", json!({}), "CPU 8%"),
        ("get_desktop_status", json!({}), "desktop connected"),
        ("capture_desktop_frame", json!({}), "remote desktop frame"),
        ("list_installed_plugins", json!({}), "vision-studio"),
        ("capture_camera_frame", json!({"source":"vision"}), "vision studio frame"),
    ] {
        assert!(all.iter().any(|spec| spec.name == name));
        let request = ToolRequest::parse(name, args)?;
        assert!(!request.high_risk());
        assert_eq!(request.approval(Permission::AskAll), Approval::Required);
        let before = bridge.0.load(Ordering::Relaxed);
        assert!(request.execute_workbench(&bridge, Permission::AskAll, false, &cancel).await.is_err());
        assert_eq!(bridge.0.load(Ordering::Relaxed), before);
        for permission in [Permission::Smart, Permission::Full] {
            assert_eq!(request.approval(permission), Approval::Automatic);
            let result = request.execute_workbench(&bridge, permission, false, &cancel).await?;
            assert!(result.output().contains(expected));
            assert!(!result.output().contains("fixture-value"));
            assert_eq!(result.frame().is_some(), name.starts_with("capture_"));
        }
        let result = request.execute_workbench(&bridge, Permission::AskAll, true, &cancel).await?;
        assert!(result.output().contains(expected));
        assert_eq!(bridge.0.load(Ordering::Relaxed), before + 3);
    }
    assert!(ToolRequest::parse("capture_camera_frame", json!({"source":"desktop"})).is_err());
    cancel.cancel();
    let before = bridge.0.load(Ordering::Relaxed);
    assert!(ToolRequest::ListSavedDevices.execute_workbench(&bridge, Permission::Full, true, &cancel).await.is_err());
    assert_eq!(bridge.0.load(Ordering::Relaxed), before);
    Ok(())
}

#[tokio::test]
async fn services_workbench_reads_saved_names_and_filters_logs_without_rewriting() -> Result<()> {
    use portcanvas_core::services::{Paths, Services};
    let dir = test_dir();
    let data = dir.path().join("data");
    let services = Services::new(Paths {
        data: data.clone(), plugins: None, documents: dir.path().join("docs"),
        local_files: dir.path().into(), portable: true,
    }, Arc::new(|_, _| {}), None)?;
    portcanvas_core::profiles::atomic_json(&data.join("devices.json"), &json!({
        "schemaVersion": 1, "devices": [{
            "id": "fixture-board", "name": "Fixture board", "host": "controller.invalid",
            "port": 22, "username": "test", "authMethod": "key",
            "privateKeyPath": data.join("fixture-private-key-file"), "encryptedSecret": "dpapi-v1:bmV2ZXItcmV0dXJu"
        }], "hostKeys": {}
    }))?;
    let id = uuid::Uuid::new_v4();
    let log = services.logs.settings().root.join("project-fixture/2026-12-03").join(id.to_string());
    fs::create_dir_all(&log)?;
    let meta = json!({"schema":"wcs.run/1", "id":id, "device":"device-one",
        "project":{"key":"project-one","name":"Fixture project"}, "startedAt":"2026-12-03T01:02:03Z",
        "status":"running", "ownerPid":0, "command":"never-expose-command"});
    let meta_path = log.join("run.json");
    let original = serde_json::to_vec(&meta)?;
    fs::write(&meta_path, &original)?;
    fs::write(log.join("output.log"), "startup\nERROR api_key=fixture-secret\nok\n")?;

    let bridge = ServicesWorkbench::new(services.clone());
    let cancel = CancellationToken::new();
    let observe = |request| async {
        let request: ToolRequest = request;
        let output = request.execute_workbench(&bridge, Permission::Smart, false, &cancel).await?;
        Ok::<Value, anyhow::Error>(serde_json::from_str(output.output())?)
    };
    let devices = observe(ToolRequest::ListSavedDevices).await?;
    assert_eq!(devices["devices"][0]["name"], "Fixture board");
    assert_eq!(devices["devices"][0]["connected"], false);
    assert!(!devices.to_string().contains("bmV2ZXItcmV0dXJu"));
    assert!(!devices.to_string().contains("fixture-private-key-file"));
    assert_eq!(observe(ToolRequest::GetDiscoverySnapshot).await?["status"], "idle");
    let tabs_info = observe(ToolRequest::ListTerminalTabs).await?;
    assert_eq!(tabs_info["isolation"], "per_computer");
    assert_eq!(tabs_info["tabs"][0]["key"], "main");
    assert_eq!(tabs_info["otherActiveExecutions"], json!([]));
    assert_eq!(observe(ToolRequest::GetDesktopStatus).await?["desktop"], "disconnected");

    let list = observe(ToolRequest::ListRunLogs {
        device:"device-one".into(), project:"project-one".into(), limit:Some(1)
    }).await?;
    assert_eq!(list[0]["id"], json!(id));
    assert!(!list.to_string().contains("never-expose-command"));
    let empty = observe(ToolRequest::ListRunLogs {
        device:"other-device".into(), project:"project-one".into(), limit:None
    }).await?;
    assert_eq!(empty, json!([]));
    let detail = observe(ToolRequest::ReadRunLog { id, query: "ERROR".into() }).await?;
    assert_eq!(detail["text"], "ERROR api_key=\"[REDACTED]\"");
    let clipped_key =
        format!("-----BEGIN PRIVATE KEY-----\n{}-----END PRIVATE KEY-----\nsafe\n",
            "key-fragment\n".repeat(22_000));
    fs::write(log.join("output.log"), clipped_key)?;
    let tail = observe(ToolRequest::ReadRunLog { id, query: String::new() }).await?;
    assert_eq!(tail["tailOnly"], true);
    assert_eq!(tail["text"], "safe");
    assert_eq!(fs::read(meta_path)?, original);
    Ok(())
}

#[tokio::test]
async fn automatic_tool_frame_round_trips_in_all_protocols_and_retries_as_text() -> Result<()> {
    let bridge = MockWorkbench::default();
    let client = Client::new()?;
    let cancel = CancellationToken::new();
    let specs = ToolSpec::with_workbench(false, true, false, false, true);
    for protocol in [Protocol::OpenAi, Protocol::Anthropic, Protocol::Gemini] {
        let name = "capture_desktop_frame";
        let tool = match protocol {
            Protocol::OpenAi => format!("{}\n\ndata: [DONE]", json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-frame","function":{"name":name,"arguments":"{}"}}]},"finish_reason":"tool_calls"}]})),
            Protocol::Anthropic => format!("{}\n\ndata: {}", json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_frame","name":name,"input":{}}}), json!({"type":"message_stop"})),
            Protocol::Gemini => json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":name,"args":{}},"thoughtSignature":"sample"}]},"finishReason":"STOP"}]}).to_string(),
        };
        let (base, first) = mock("200 OK", vec![format!("data: {tool}\n\n").into_bytes()]).await?;
        let mut channel = Channel::new(8);
        channel.base_url = base;
        channel.model = "fixture".into();
        channel.protocol = protocol;
        let response = client.stream(&channel, &[], &[], &specs, &cancel, |_| {}).await?;
        let (_, first_body) = first.await??;
        assert!(first_body.to_string().contains("enabled workbench tools"));
        let call = response.tool_calls[0].clone();
        let request = ToolRequest::parse(&call.name, call.arguments.clone())?;
        let (output, image) = request.execute_workbench(&bridge, Permission::Smart, false, &cancel).await?.into_parts();
        let frames = [ToolFrame { exchange_index: 0, result_index: 0, frame: image.unwrap() }];
        let exchanges = [Exchange { response, results: vec![ToolResult { call, output, failed: false }] }];
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        channel.base_url = format!("http://{}", listener.local_addr()?);
        let gateway = tokio::spawn(async move {
            let (_, first) = serve(&listener, "400 Bad Request", vec![b"Model does not support image input".to_vec()]).await?;
            let (_, retry) = serve(&listener, "200 OK", completed_sse(protocol)).await?;
            Ok::<_, anyhow::Error>((first, retry))
        });
        tokio::time::timeout(std::time::Duration::from_secs(5),
            client.stream_with_tool_frames(&channel, &[], &exchanges, &specs,
                ReasoningEffort::Medium, &frames, true, &cancel, |_| {})).await??;
        let (image, text) = gateway.await??;
        let encoded = STANDARD.encode(frames[0].frame.bytes());
        match protocol {
            Protocol::OpenAi => {
                assert_eq!(image["messages"][2]["role"], "tool");
                assert_eq!(image["messages"][3]["content"][1]["image_url"]["url"], format!("data:image/png;base64,{encoded}"));
            }
            Protocol::Anthropic => {
                assert_eq!(image["messages"][1]["content"][0]["type"], "tool_result");
                assert_eq!(image["messages"][1]["content"][0]["content"][1]["source"]["data"], encoded);
            }
            Protocol::Gemini => {
                assert_eq!(image["contents"][1]["parts"][0]["functionResponse"]["name"], "capture_desktop_frame");
                assert_eq!(image["contents"][2]["parts"][1]["inlineData"]["data"], encoded);
            }
        }
        let text = text.to_string();
        assert!(!text.contains(&encoded));
        assert!(text.contains("fixture-frame.png"));
        assert!(text.contains("using text-only input"));
    }
    Ok(())
}

#[tokio::test]
async fn run_terminal_command_requires_approval_in_smart_and_ask_all_and_auto_runs_in_full_mode() -> Result<()> {
    let bridge = MockWorkbench::default();
    let cancel = CancellationToken::new();
    let run_cmd = ToolRequest::parse(
        "run_terminal_command",
        json!({"command": "python3 main.py", "cwd": "/home/bcsh/debug_program"}),
    )?;
    assert!(run_cmd.high_risk());
    for permission in [Permission::Smart, Permission::AskAll] {
        assert_eq!(run_cmd.approval(permission), Approval::Required);
        let before = bridge.0.load(Ordering::Relaxed);
        assert!(run_cmd
            .execute_workbench(&bridge, permission, false, &cancel)
            .await
            .is_err());
        assert_eq!(bridge.0.load(Ordering::Relaxed), before);
    }
    assert_eq!(run_cmd.approval(Permission::Full), Approval::Automatic);

    let stop_cmd = ToolRequest::parse("stop_terminal_command", json!({}))?;
    assert!(!stop_cmd.high_risk());
    assert_eq!(stop_cmd.approval(Permission::Smart), Approval::Automatic);
    assert_eq!(stop_cmd.approval(Permission::Full), Approval::Automatic);
    assert_eq!(stop_cmd.approval(Permission::AskAll), Approval::Required);
    Ok(())
}

#[test]
fn remote_system_dirs_hard_rejected_and_match_program_and_delete_confirm_in_smart_mode() -> Result<()> {
    use portcanvas_core::ai::{is_forbidden_linux_system_path, resolve_remote_path, RemoteFolder};

    for sys_path in [
        "/",
        "/etc",
        "/etc/hosts",
        "/etc/passwd",
        "/usr/local/bin/app",
        "/bin/sh",
        "/sbin/reboot",
        "/lib/systemd/system/foo.service",
        "/boot/vmlinuz",
        "/sys/class/leds/led0",
        "/proc/1/status",
        "/dev/null",
        "/home/bcsh/../../etc/hosts",
    ] {
        assert!(is_forbidden_linux_system_path(sys_path), "{sys_path}");
        assert!(
            resolve_remote_path(None, sys_path, true).is_err(),
            "{sys_path} should be rejected"
        );
    }

    let match_folder = RemoteFolder::new(1, "/home/bcsh/match_program").unwrap();
    let normal_folder = RemoteFolder::new(1, "/home/bcsh/debug_program").unwrap();
    let rel_edit = ToolRequest::parse(
        "edit_remote_file",
        json!({"path": "main.py", "old": "a", "new": "b"}),
    )?;
    assert!(!rel_edit.high_risk_with_remote(Some(&normal_folder)));
    assert_eq!(
        rel_edit.approval_with_remote(Permission::Smart, Some(&normal_folder)),
        Approval::Automatic
    );
    assert!(rel_edit.high_risk_with_remote(Some(&match_folder)));
    assert_eq!(
        rel_edit.approval_with_remote(Permission::Smart, Some(&match_folder)),
        Approval::Required
    );
    assert_eq!(
        rel_edit.approval_with_remote(Permission::Full, Some(&match_folder)),
        Approval::Automatic
    );

    let abs_match_write = ToolRequest::parse(
        "write_remote_file",
        json!({"path": "/home/bcsh/match_program/fight.py", "content": "x = 1\n"}),
    )?;
    assert!(abs_match_write.high_risk());
    assert_eq!(abs_match_write.approval(Permission::Smart), Approval::Required);
    assert_eq!(abs_match_write.approval(Permission::Full), Approval::Automatic);

    let delete_remote = ToolRequest::parse(
        "delete_remote_file",
        json!({"path": "/home/bcsh/debug_program/tmp.txt"}),
    )?;
    assert!(delete_remote.high_risk());
    assert_eq!(delete_remote.approval(Permission::Smart), Approval::Required);
    assert_eq!(delete_remote.approval(Permission::Full), Approval::Automatic);
    Ok(())
}

#[test]
fn remote_file_change_tracks_diff_sha256_and_stays_compatible_with_old_session_json() -> Result<()> {
    use portcanvas_core::ai::{sha256_hex, FileChange, RemoteDeviceIdentity};

    let legacy_json = json!({
        "path": "src/main.rs",
        "kind": "modified",
        "added": 1,
        "removed": 1,
        "before": "old\n",
        "after": "new\n",
        "diff": "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,1 +1,1 @@\n-old\n+new\n",
        "reverted": false
    });
    let legacy: FileChange = serde_json::from_value(legacy_json)?;
    assert!(!legacy.remote);
    assert!(legacy.remote_path.is_none());
    assert!(legacy.remote_device.is_none());
    assert!(legacy.after_sha256.is_none());

    let device_a = RemoteDeviceIdentity {
        address: "192.168.1.50:22".into(),
        username: "bcsh".into(),
        host_fingerprint: "SHA256:device-a-fingerprint".into(),
    };
    let device_b = RemoteDeviceIdentity {
        address: "192.168.1.51:22".into(),
        username: "bcsh".into(),
        host_fingerprint: "SHA256:device-b-fingerprint".into(),
    };

    let mut tracker = TurnFileTracker::default();
    let before = "line1\nline2\nline3\nline4\nvalue=10\nline6\nline7\nline8\n";
    let mid = "line1\nline2\nline3\nline4\nvalue=20\nline6\nline7\nline8\n";
    let after = "line1\nline2\nline3\nline4\nvalue=30\nline6\nline7\nline8\n";
    tracker.record_remote(
        device_a.clone(),
        "/home/bcsh/debug_program/cfg.ini",
        Some(before),
        Some(mid),
    );
    tracker.record_remote(
        device_a.clone(),
        "/home/bcsh/debug_program/cfg.ini",
        Some(mid),
        Some(after),
    );
    let changes = tracker.changes();
    assert_eq!(changes.len(), 1);
    let change = &changes[0];
    assert!(change.remote);
    assert_eq!(change.path, "remote:/home/bcsh/debug_program/cfg.ini");
    assert_eq!(
        change.remote_path.as_deref(),
        Some("/home/bcsh/debug_program/cfg.ini")
    );
    assert_eq!(change.remote_device.as_ref(), Some(&device_a));
    assert_eq!(change.before.as_deref(), Some(before));
    assert_eq!(change.after.as_deref(), Some(after));
    assert_eq!(
        change.after_sha256.as_deref(),
        Some(sha256_hex(after.as_bytes()).as_str())
    );
    assert_eq!((change.added, change.removed), (1, 1));
    assert!(change.diff.contains("--- a/remote:/home/bcsh/debug_program/cfg.ini"));
    assert!(change.diff.contains("+++ b/remote:/home/bcsh/debug_program/cfg.ini"));
    assert!(change.diff.contains("-value=10\n+value=30\n"));

    let round_trip: FileChange = serde_json::from_value(serde_json::to_value(change)?)?;
    assert_eq!(round_trip.remote_device.as_ref(), Some(&device_a));

    // Edits to the same remote path on a different device stay separate instead of overwriting snapshots.
    tracker.record_remote(
        device_b.clone(),
        "/home/bcsh/debug_program/cfg.ini",
        Some("b=1\n"),
        Some("b=2\n"),
    );
    let two_devices = tracker.changes();
    assert_eq!(two_devices.len(), 2);
    assert!(two_devices
        .iter()
        .any(|item| item.remote_device.as_ref() == Some(&device_a)));
    assert!(two_devices
        .iter()
        .any(|item| item.remote_device.as_ref() == Some(&device_b)));
    Ok(())
}

#[tokio::test]
async fn connect_and_disconnect_device_enforce_approval_and_never_leak_credentials() -> Result<()> {
    use portcanvas_core::services::{Paths, Services};

    let dir = test_dir();
    let data = dir.path().join("data");
    let services = Services::new(
        Paths {
            data: data.clone(),
            plugins: None,
            documents: dir.path().join("docs"),
            local_files: dir.path().into(),
            portable: true,
        },
        Arc::new(|_, _| {}),
        None,
    )?;
    portcanvas_core::profiles::atomic_json(
        &data.join("devices.json"),
        &json!({
            "schemaVersion": 1,
            "devices": [{
                "id": "board-01",
                "name": "竞赛机器人",
                "host": "127.0.0.1",
                "port": 1,
                "username": "bcsh",
                "authMethod": "key",
                "privateKeyPath": data.join("super-secret-id-ed25519"),
                "encryptedSecret": "dpapi-v1:U0VDUkVUX1BBU1NXT1JE"
            }],
            "hostKeys": {}
        }),
    )?;

    // Unknown fields such as password must be rejected by strict schema parsing.
    assert!(ToolRequest::parse(
        "connect_device",
        json!({"device_id": "board-01", "password": "plain-password"})
    )
    .is_err());

    let bridge = ServicesWorkbench::new(services.clone());
    let cancel = CancellationToken::new();

    let missing = ToolRequest::parse("connect_device", json!({"device_id": "unknown-id"}))?;
    assert!(!missing.high_risk());
    assert_eq!(missing.approval(Permission::AskAll), Approval::Required);
    assert!(missing
        .execute_workbench(&bridge, Permission::AskAll, false, &cancel)
        .await
        .is_err());
    let err = missing
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(!err.contains("U0VDUkVUX1BBU1NXT1JE"));
    assert!(!err.contains("super-secret-id-ed25519"));

    let disconnect = ToolRequest::parse("disconnect_device", json!({}))?;
    assert!(!disconnect.high_risk());
    assert_eq!(disconnect.approval(Permission::Smart), Approval::Automatic);
    assert_eq!(disconnect.approval(Permission::AskAll), Approval::Required);
    let out = disconnect
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    assert!(out.output().contains("disconnected"));
    assert!(!out.output().contains("U0VDUkVUX1BBU1NXT1JE"));
    Ok(())
}

#[tokio::test]
async fn declarative_plugin_actions_dispatch_enabled_and_reject_disabled_or_undeclared() -> Result<()> {
    use portcanvas_core::{
        ai::WorkbenchControls,
        services::{Paths, Services},
    };
    use std::sync::Mutex;

    struct MockPluginControls {
        calls: Mutex<Vec<(String, String, Option<serde_json::Map<String, Value>>)>>,
    }
    impl WorkbenchControls for MockPluginControls {
        fn plugin_state(&self, plugin_id: &str) -> Option<serde_json::Map<String, Value>> {
            if plugin_id == "enabled-demo" {
                let mut m = serde_json::Map::new();
                m.insert("gain".into(), json!(42));
                Some(m)
            } else {
                None
            }
        }
        fn invoke_plugin_action(
            &self,
            plugin_id: &str,
            action: &str,
            _item_id: &str,
            _payload: Option<Value>,
            state: Option<serde_json::Map<String, Value>>,
        ) -> Result<Value> {
            self.calls
                .lock()
                .unwrap()
                .push((plugin_id.to_owned(), action.to_owned(), state.clone()));
            Ok(json!({"pluginId": plugin_id, "action": action, "ok": true, "state": state}))
        }
    }

    let dir = test_dir();
    let plugins_dir = dir.path().join("plugins");
    let make_manifest = |id: &str| {
        json!({
            "schema": "portcanvas.plugin/1",
            "id": id,
            "name": format!("Plugin {id}"),
            "version": "1.0.0",
            "summary": "Fixture plugin",
            "category": "tools",
            "author": "PortCanvas",
            "minAppVersion": "0.8.0",
            "hostSurface": "declarative-v1",
            "platform": "any",
            "requiresDevice": false,
            "ui": "ui.json",
            "runtime": {"kind": "local-worker", "entry": "worker.py", "args": [], "frameChannel": false},
            "permissions": ["local.exec"]
        })
    };
    let write_plugin = |id: &str| -> Result<()> {
        let root = plugins_dir.join(id);
        fs::create_dir_all(&root)?;
        fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&make_manifest(id))?,
        )?;
        fs::write(
            root.join("ui.json"),
            serde_json::to_vec(&json!({
                "layout": "stack",
                "initialState": {"gain": 10},
                "primary": [{
                    "type": "control-card",
                    "id": "card",
                    "title": "Controls",
                    "controls": [
                        {"type": "slider", "id": "s1", "label": "Gain", "stateKey": "gain", "min": 0, "max": 100, "step": 1},
                        {"type": "button", "id": "b1", "label": "Start", "action": "start_job"}
                    ]
                }]
            }))?,
        )?;
        Ok(())
    };
    write_plugin("enabled-demo")?;
    write_plugin("disabled-demo")?;
    fs::write(
        plugins_dir.join("installed.json"),
        serde_json::to_vec(&json!([
            {"manifest": make_manifest("enabled-demo"), "enabled": true, "fromCatalog": false},
            {"manifest": make_manifest("disabled-demo"), "enabled": false, "fromCatalog": false}
        ]))?,
    )?;

    let services = Services::new(
        Paths {
            data: dir.path().join("data"),
            plugins: Some(plugins_dir),
            documents: dir.path().join("docs"),
            local_files: dir.path().into(),
            portable: true,
        },
        Arc::new(|_, _| {}),
        None,
    )?;
    let controls = Arc::new(MockPluginControls {
        calls: Mutex::default(),
    });
    let bridge = ServicesWorkbench::new(services).with_controls(controls.clone());
    let cancel = CancellationToken::new();

    let list_req = ToolRequest::parse("list_plugin_actions", json!({}))?;
    let list_out = list_req
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    let list_json: Value = serde_json::from_str(list_out.output())?;
    let arr = list_json.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["id"], "enabled-demo");
    assert_eq!(arr[0]["state"]["gain"], 42);

    // Disabled plugin is rejected for both list and invoke.
    let disabled_list =
        ToolRequest::parse("list_plugin_actions", json!({"plugin_id": "disabled-demo"}))?;
    assert!(disabled_list
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await
        .is_err());

    let invoke_disabled = ToolRequest::parse(
        "invoke_plugin_action",
        json!({"plugin_id": "disabled-demo", "action": "start_job"}),
    )?;
    assert!(invoke_disabled
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await
        .is_err());

    // Undeclared action & out-of-range slider rejected.
    let undeclared = ToolRequest::parse(
        "invoke_plugin_action",
        json!({"plugin_id": "enabled-demo", "action": "evil_shell"}),
    )?;
    assert!(undeclared
        .execute_workbench(&bridge, Permission::Full, false, &cancel)
        .await
        .is_err());

    let oob_state = ToolRequest::parse(
        "invoke_plugin_action",
        json!({"plugin_id": "enabled-demo", "action": "set_state", "state": {"gain": 999}}),
    )?;
    assert!(oob_state
        .execute_workbench(&bridge, Permission::Full, false, &cancel)
        .await
        .is_err());

    // Valid invoke follows session approval mode.
    let valid = ToolRequest::parse(
        "invoke_plugin_action",
        json!({"plugin_id": "enabled-demo", "action": "start_job", "state": {"gain": 75}}),
    )?;
    assert_eq!(valid.approval(Permission::AskAll), Approval::Required);
    assert!(valid
        .execute_workbench(&bridge, Permission::AskAll, false, &cancel)
        .await
        .is_err());
    let res = valid
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    assert!(res.output().contains("\"ok\":true"));
    let recorded = controls.calls.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, "enabled-demo");
    assert_eq!(recorded[0].1, "start_job");
    assert_eq!(recorded[0].2.as_ref().unwrap()["gain"], json!(75));
    Ok(())
}

#[tokio::test]
async fn read_only_approval_scope_and_audit_do_not_expand_permissions() -> Result<()> {
    use portcanvas_core::ai::{ApprovalAudit, SessionGrant, Skills, TurnFileTracker};
    let fixture = test_dir();
    let root = fixture.path();
    let workspace = root.join("workspace");
    let external = root.join("external");
    fs::create_dir_all(workspace.join("match_program"))?;
    fs::create_dir_all(&external)?;
    let context = ToolContext {
        diagnostics: Diagnostics::new(root.join("install"), root.join("data"), root.join("plugins"), root.join("logs")),
        workspace: Some(workspace.clone()), devices: None, references: vec![],
    };
    fs::write(workspace.join("input.txt"), "fixture")?;
    let write = ToolRequest::parse("write_local_file", json!({
        "path": external.join("child/result.txt"), "content": "new",
        "justification": "User requested a result file"
    }))?;
    assert_eq!(write.approval(Permission::ReadOnly), Approval::Denied);
    let cancel = CancellationToken::new();
    let tracker = std::sync::Mutex::new(TurnFileTracker::default());
    assert!(write.execute_local(&context, &Skills::default(), Permission::ReadOnly, true, &tracker, &cancel).await.is_err());
    assert!(!external.join("child").exists());
    let scope = write.approval_scope(&context)?.unwrap();
    let base = SessionGrant::Directory(fs::canonicalize(&external)?);
    assert!(base.covers(&scope));
    assert!(!base.covers(&SessionGrant::Directory(root.join("external-sibling"))));
    let command = |command: &str| ToolRequest::RunLocalCommand {
        command: command.into(), cwd: None, timeout_seconds: None,
    };
    let trusted_command = command("cp input.txt result.txt").approval_scope(&context)?.unwrap();
    let next_command = command("cp input.txt output.txt").approval_scope(&context)?.unwrap();
    assert!(trusted_command.covers(&next_command));
    let different = command("copy input.txt other.txt").approval_scope(&context)?.unwrap();
    assert!(!trusted_command.covers(&different));
    assert!(command("cp input.txt output.txt; rm input.txt").approval_scope(&context)?.is_none());
    let local_delete = ToolRequest::DeleteLocalFile { path: "input.txt".into() };
    assert!(local_delete.requires_single_approval_with_context(&context, None));
    assert!(local_delete.approval_scope(&context)?.is_none());
    let hard = ToolRequest::WriteLocalFile { path: "match_program/program.py".into(), content: "x".into() };
    assert!(hard.requires_single_approval_with_context(&context, None));
    assert!(hard.approval_scope(&context)?.is_none());
    assert!(!hard.auto_review_candidate(&context, None));
    assert!(write.auto_review_candidate(&context, None));
    assert!(command("cargo test --quiet").auto_review_candidate(&context, None));
    assert!(!command("rm -rf build").auto_review_candidate(&context, None));
    assert!(!local_delete.auto_review_candidate(&context, None));
    let ordinary_read = ToolRequest::ReadWorkspaceFile { path: "input.txt".into(), start_line:None, lines:None, line_numbers:false };
    assert_eq!(context.execute(&ordinary_read, Permission::ReadOnly, false)?, "fixture");
    let remote_write = ToolRequest::WriteRemoteFile { path: "/home/demo/input.txt".into(), content: "new".into() };
    assert!(remote_write.execute_workbench(&MockWorkbench::default(), Permission::ReadOnly, true, &cancel).await.is_err());

    let store = Store::new(root);
    let session = Session::new(&Config::default());
    let ticket = uuid::Uuid::new_v4();
    for decision in ["asked", "allowed-once"] {
        store.record_approval(session.id, &ApprovalAudit { at: chrono::Utc::now(), request_id: ticket,
            tool: "write_local_file", permission: Permission::Smart, decision })?;
    }
    let audit = fs::read_to_string(root.join("ai/approval-audit").join(format!("{}.jsonl",session.id)))?;
    let events: Vec<Value> = audit.lines().map(serde_json::from_str).collect::<Result<_,_>>()?;
    assert_eq!(events[0]["requestId"], json!(ticket));
    assert_eq!(events[0]["decision"], "asked");
    assert_eq!(events[1]["decision"], "allowed-once");
    assert_eq!(serde_json::from_str::<Permission>("\"smart\"")?, Permission::Smart);
    assert_eq!(serde_json::from_str::<Permission>("\"ask_all\"")?, Permission::AskAll);
    assert_eq!(serde_json::from_str::<Permission>("\"full\"")?, Permission::Full);
    assert_eq!(serde_json::from_str::<Permission>("\"read_only\"")?, Permission::ReadOnly);
    Ok(())
}

#[tokio::test]
async fn file_tools_reject_git_configuration_hooks_and_escaped_paths() -> Result<()> {
    use portcanvas_core::ai::{Skills, TurnFileTracker};
    let dir = test_dir();
    let root = dir.path();
    let workspace = root.join("workspace");
    fs::create_dir_all(workspace.join(".git/hooks"))?;
    fs::write(workspace.join(".git/config"), "git metadata")?;
    let content = "change";
    let env = workspace.join(".env.testing-fixture");
    fs::write(&env, "PATH=ignored")?;
    let outside = root.join("outside.txt");
    fs::write(&outside, "keep")?;
    let context = ToolContext {
        diagnostics: Diagnostics::new(root.join("install"), root.join("data"), root.join("plugins"), root.join("logs")),
        workspace: Some(workspace.clone()), devices: None, references: vec![],
    };
    let tracker = std::sync::Mutex::new(TurnFileTracker::default());
    let cancel = CancellationToken::new();
    let skills = Skills::default();
    let mut paths: Vec<std::path::PathBuf> = vec![".git/config".into(), ".git/hooks/pre-commit".into(),
        ".GIT/HOOKS/new-hook".into(), ".env.testing-fixture".into(), "../outside.txt".into()];
    #[cfg(unix)]
    std::os::unix::fs::symlink(root, workspace.join("link-out"))?;
    #[cfg(windows)]
    let _ = std::os::windows::fs::symlink_dir(root, workspace.join("link-out"));
    if fs::symlink_metadata(workspace.join("link-out")).is_ok() {
        paths.push("link-out/outside.txt".into());
    }

    #[cfg(windows)]
    {
        use std::{ffi::OsString, path::PathBuf};
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<_> = env.as_os_str().encode_wide().chain([0]).collect();
        let mut short = [0u16; 32768];
        let len = unsafe { GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), short.len() as u32) } as usize;
        if len > 0 && len < short.len() {
            let alias = PathBuf::from(OsString::from_wide(&short[..len]));
            if alias.file_name() != env.file_name() {
                paths.push(PathBuf::from(alias.file_name().unwrap()));
            }
        }
    }

    for path in paths {
        let write = ToolRequest::WriteWorkspaceFile { path: path.clone(), content: content.into() };
        assert!(context.execute(&write, Permission::Full, true).is_err(), "workspace: {path:?}");
        let edit = ToolRequest::EditWorkspaceFile { path: path.clone(), old: "git metadata".into(), new: content.into() };
        assert!(context.execute(&edit, Permission::Full, true).is_err(), "workspace edit: {path:?}");
        let write = ToolRequest::WriteLocalFile { path: workspace.join(&path), content: content.into() };
        assert!(write.execute_local(&context, &skills, Permission::Full, true, &tracker, &cancel).await.is_err(), "local: {path:?}");
    }
    assert_eq!(fs::read_to_string(workspace.join(".git/config"))?, "git metadata");
    assert_eq!(fs::read_to_string(outside)?, "keep");
    Ok(())
}
