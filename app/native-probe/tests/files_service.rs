#[path = "support/terminal_fixture.rs"]
mod support;
use anyhow::Result;
use portcanvas_core::{
    files::{Confirmation, Side},
    services::{Paths, Services},
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
async fn until(label: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timeout: {label}"));
}
async fn fixture() -> Result<(support::Fixture, Arc<Services>, PathBuf)> {
    let root = PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap())
        .join(format!("files-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("remote"))?;
    std::fs::create_dir_all(root.join("local"))?;
    let f = support::Fixture::with_files(root.join("remote")).await?;
    let s = Services::new(
        Paths {
            plugins: None,
            data: root.join("data"),
            documents: root.clone(),
            local_files: root.join("local"),
            portable: true,
        },
        Arc::new(|_, _| {}),
        Some("files-tests".into()),
    )?;
    connect(&s, &f).await?;
    Ok((f, s, root))
}
async fn connect(s: &Arc<Services>, f: &support::Fixture) -> Result<()> {
    let fingerprint = f.fingerprint.clone();
    s.connect(
        f.profile.clone(),
        zeroize::Zeroizing::new("synthetic-only".into()),
        Arc::new(move |identity, _| {
            let accepted = identity.fingerprint == fingerprint;
            Box::pin(async move { Ok(accepted) })
        }),
    )
    .await?;
    Ok(())
}
fn confirm(yes: bool) -> Confirmation {
    Arc::new(move |_| Box::pin(async move { Ok(yes) }))
}
fn options(s: &Services, root: &Path, direction: &str, names: Vec<&str>, rate: u64) -> Value {
    json!({"generation":s.devices.generation(),"direction":direction,"localPath":root.join("local"),"remotePath":"/","names":names,"rateLimit":rate})
}
fn temps(root: &Path) -> usize {
    std::fs::read_dir(root)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".wcs-transfer-")
        })
        .count()
}
#[tokio::test]
async fn assistant_sftp_reads_redacted_text_in_the_selected_device_folder() -> Result<()> {
    use portcanvas_core::ai::{Permission, RemoteFolder, ToolRequest};
    use tokio_util::sync::CancellationToken;

    let (fixture, services, root) = fixture().await?;
    let selected = root.join("remote/diagnostics");
    std::fs::create_dir(&selected)?;
    let original = "status=ready\npassword=synthetic-private\n";
    std::fs::write(selected.join("status.log"), original)?;
    let scope = RemoteFolder::new(services.devices.generation(), "/diagnostics").unwrap();
    let cancel = CancellationToken::new();
    let list = ToolRequest::parse("list_remote_files", json!({}))?;
    assert!(scope.execute(&services.devices, &list, Permission::AskAll, false, &cancel).await.is_err());
    assert_eq!(scope.execute(&services.devices, &list, Permission::AskAll, true, &cancel).await?, "status.log");
    let read = ToolRequest::parse("read_remote_file", json!({"path":"status.log","start_line":1,"lines":2}))?;
    let output = scope.execute(&services.devices, &read, Permission::Smart, false, &cancel).await?;
    assert!(output.contains("status=ready") && output.contains("[REDACTED]"));
    assert!(!output.contains("synthetic-private"));
    assert_eq!(std::fs::read_to_string(selected.join("status.log"))?, original);
    assert_eq!(fixture.counts.files.removed.load(Ordering::SeqCst), 0);
    services.devices.disconnect().await;
    assert!(scope.execute(&services.devices, &read, Permission::Full, false, &cancel).await.is_err());
    services.shutdown().await;
    until("assistant SFTP channels closed", || fixture.counts.files.active.load(Ordering::SeqCst) == 0).await;
    Ok(())
}

#[tokio::test]
async fn assistant_previews_remote_text_edits_without_mutating_sftp() -> Result<()> {
    use portcanvas_core::ai::{Permission, RemoteFolder, ServicesWorkbench, ToolRequest};
    use tokio_util::sync::CancellationToken;

    let (fixture, services, root) = fixture().await?;
    let selected = root.join("remote/project");
    std::fs::create_dir(&selected)?;
    let settings = selected.join("settings.txt");
    let original = b"enabled=true\r\ninterval=30\r\ncolor=blue\r\n";
    std::fs::write(&settings, original)?;
    std::fs::write(selected.join("secret.txt"), "password=synthetic-secret\ninterval=30\n")?;
    std::fs::write(selected.join("duplicate.txt"), "interval=30\ninterval=30\n")?;
    std::fs::write(root.join("remote/neighbor.txt"), "interval=30\n")?;
    let scope = RemoteFolder::new(services.devices.generation(), "/project").unwrap();
    let bridge = ServicesWorkbench::new(Arc::clone(&services)).with_remote_folder(scope);
    let cancel = CancellationToken::new();
    let request = |path, replacement| {
        ToolRequest::parse("preview_remote_edit", json!({"path":path,"old":"interval=30","new":replacement}))
    };

    let change = request("settings.txt", "interval=60")?;
    assert!(change.execute_workbench(&bridge, Permission::AskAll, false, &cancel).await.is_err());
    let response = change.execute_workbench(&bridge, Permission::Smart, false, &cancel).await?;
    let diff = response.output();
    assert!(diff.starts_with("远端改动预览，文件未修改。\n--- a/settings.txt\n+++ b/settings.txt\n"));
    assert!(diff.contains("@@ -1,3 +1,3 @@"));
    assert!(diff.contains("-interval=30\r\n+interval=60\r\n"));
    assert_eq!(std::fs::read(&settings)?, original);

    for (path, replacement) in [
        ("../neighbor.txt", "interval=60"),
        ("duplicate.txt", "interval=60"),
        ("secret.txt", "interval=60"),
        ("settings.txt", "password=synthetic-key"),
    ] {
        assert!(request(path, replacement)?.execute_workbench(&bridge, Permission::Full, false, &cancel).await.is_err());
    }
    assert_eq!(fixture.counts.files.writes.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.counts.files.renames.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.counts.files.removed.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read(settings)?, original);
    services.shutdown().await;
    Ok(())
}
#[tokio::test]
async fn remote_delete_permission_failures_preserve_data_and_report_account_and_path() -> Result<()> {
    let (f,s,root)=fixture().await?;
    let directory=root.join("remote/locked dir");
    std::fs::create_dir(&directory)?;
    let file=directory.join("传感器.txt");
    std::fs::write(&file,b"keep on denied deletion")?;
    let removal=json!({"generation":s.devices.generation(),"parent":"/","names":["locked dir"]});
    f.counts.files.deny_listings.store(true,Ordering::SeqCst);
    let no_confirm:Confirmation=Arc::new(|_|Box::pin(async{anyhow::bail!("must inspect before confirming")}));
    let state=s.files.remove_remote(serde_json::from_value(removal.clone())?,no_confirm).await?;
    assert_eq!(state["phase"],"failed");
    assert!(state["message"].as_str().unwrap().contains("/locked dir"));
    assert!(state["message"].as_str().unwrap().contains(&f.profile.username));
    assert_eq!(std::fs::read(&file)?,b"keep on denied deletion");
    f.counts.files.deny_listings.store(false,Ordering::SeqCst);
    f.counts.files.deny_removals.store(true,Ordering::SeqCst);
    let state=s.files.remove_remote(serde_json::from_value(removal.clone())?,confirm(true)).await?;
    assert_eq!(state["phase"],"failed");assert_eq!(state["busy"],false);
    assert_eq!(state["currentFile"],"/locked dir/传感器.txt");
    assert!(state["message"].as_str().unwrap().contains("/locked dir/传感器.txt"));
    assert!(state["message"].as_str().unwrap().contains(&f.profile.username));
    assert_eq!(std::fs::read(&file)?,b"keep on denied deletion");
    assert_eq!(f.counts.files.removed.load(Ordering::SeqCst),0);
    f.counts.files.deny_removals.store(false,Ordering::SeqCst);
    let state=s.files.remove_remote(serde_json::from_value(removal)?,confirm(true)).await?;
    assert_eq!(state["phase"],"completed");assert!(!directory.exists());
    s.shutdown().await;
    until("permission sample SFTP sessions closed",||f.counts.files.active.load(Ordering::SeqCst)==0).await;
    Ok(())
}
#[tokio::test]
async fn native_files_use_shared_sftp_for_unicode_recursive_transfer_overwrite_and_delete(
) -> Result<()> {
    let (f, s, root) = fixture().await?;
    std::fs::create_dir(root.join("local/中文 目录"))?;
    std::fs::write(root.join("local/中文 目录/设置.txt"), "原始中文🙂")?;
    let listing = s.files.list(Side::Local, String::new()).await?;
    assert_eq!(listing["entries"][0]["name"], "中文 目录");
    let state = s
        .files
        .transfer(
            serde_json::from_value(options(&s, &root, "upload", vec!["中文 目录"], 0))?,
            confirm(true),
        )
        .await?;
    assert_eq!(state["phase"], "completed");
    assert_eq!(
        std::fs::read(root.join("remote/中文 目录/设置.txt"))?,
        "原始中文🙂".as_bytes()
    );
    let remote = s.files.list(Side::Remote, "/中文 目录".into()).await?;
    assert_eq!(remote["entries"][0]["name"], "设置.txt");
    s.files
        .mkdir_for_generation(
            Side::Remote,
            "/".into(),
            "空目录".into(),
            Some(s.devices.generation()),
        )
        .await?;
    let mut upload = options(&s, &root, "upload", vec!["设置.txt"], 0);
    upload["localPath"] = json!(root.join("local/中文 目录"));
    upload["remotePath"] = json!("/中文 目录");
    std::fs::write(root.join("local/中文 目录/设置.txt"), "更新内容")?;
    let state = s
        .files
        .transfer(serde_json::from_value(upload.clone())?, confirm(false))
        .await?;
    assert_eq!(state["phase"], "canceled");
    assert_eq!(
        std::fs::read(root.join("remote/中文 目录/设置.txt"))?,
        "原始中文🙂".as_bytes()
    );
    let state = s
        .files
        .transfer(serde_json::from_value(upload)?, confirm(true))
        .await?;
    assert_eq!(state["phase"], "completed");
    assert_eq!(
        std::fs::read(root.join("remote/中文 目录/设置.txt"))?,
        "更新内容".as_bytes()
    );
    std::fs::create_dir(root.join("downloads"))?;
    let mut download = options(&s, &root, "download", vec!["中文 目录", "空目录"], 0);
    download["localPath"] = json!(root.join("downloads"));
    let state = s
        .files
        .transfer(serde_json::from_value(download)?, confirm(true))
        .await?;
    assert_eq!(state["phase"], "completed");
    assert_eq!(
        std::fs::read(root.join("downloads/中文 目录/设置.txt"))?,
        "更新内容".as_bytes()
    );
    assert!(root.join("downloads/空目录").is_dir());
    let removal =
        json!({"generation":s.devices.generation(),"parent":"/","names":["中文 目录","空目录"]});
    let state = s
        .files
        .remove_remote(serde_json::from_value(removal.clone())?, confirm(false))
        .await?;
    assert_eq!(state["phase"], "canceled");
    assert!(root.join("remote/中文 目录").exists());
    let state = s
        .files
        .remove_remote(serde_json::from_value(removal)?, confirm(true))
        .await?;
    assert_eq!(state["phase"], "completed");
    assert!(std::fs::read_dir(root.join("remote"))?.next().is_none());
    assert_eq!(s.devices.snapshot()["ssh"], "connected");
    s.shutdown().await;
    until("SFTP released", || {
        f.counts.files.active.load(Ordering::SeqCst) == 0
    })
    .await;
    std::fs::write(
        root.join("result.json"),
        serde_json::to_vec_pretty(&f.report())?,
    )?;
    Ok(())
}
#[tokio::test]
async fn stale_device_operations_cancel_and_disconnect_preserve_targets_and_remove_temporaries(
) -> Result<()> {
    let (f, s, root) = fixture().await?;
    std::fs::write(root.join("local/large.bin"), vec![42; 8 * 1024 * 1024])?;
    let old_generation = s.devices.generation();
    s.disconnect().await;
    connect(&s, &f).await?;
    let mut stale = options(&s, &root, "upload", vec!["large.bin"], 0);
    stale["generation"] = json!(old_generation);
    assert!(s
        .files
        .transfer(serde_json::from_value(stale)?, confirm(true))
        .await
        .is_err());
    assert!(s
        .files
        .mkdir_for_generation(
            Side::Remote,
            "/".into(),
            "stale".into(),
            Some(old_generation)
        )
        .await
        .is_err());
    assert!(!root.join("remote/stale").exists());
    for disconnect in [false, true] {
        let service = s.clone();
        let op = options(&s, &root, "upload", vec!["large.bin"], 1048576);
        let job = tokio::spawn(async move {
            service
                .files
                .transfer(serde_json::from_value(op)?, confirm(true))
                .await
        });
        until("bounded transfer progress", || {
            let state = s.files.snapshot();
            state["busy"] == true
                && state["phase"] == "transferring"
                && state["bytes"].as_u64().unwrap_or(0) > 0
        })
        .await;
        if disconnect {
            s.disconnect().await;
        } else {
            s.files.cancel();
        }
        let state = tokio::time::timeout(Duration::from_secs(15), job).await???;
        assert_eq!(
            state["phase"],
            if disconnect { "failed" } else { "canceled" }
        );
        assert!(!root.join("remote/large.bin").exists());
        if disconnect {
            connect(&s, &f).await?;
            s.files.list(Side::Remote, "/".into()).await?;
        }
        assert_eq!(temps(&root.join("remote")), 0);
    }
    s.shutdown().await;
    until("all SFTP sessions closed", || {
        f.counts.files.active.load(Ordering::SeqCst) == 0
    })
    .await;
    std::fs::write(
        root.join("result.json"),
        serde_json::to_vec_pretty(&f.report())?,
    )?;
    Ok(())
}

#[tokio::test]
async fn assistant_remote_sftp_write_edit_upload_download_delete_diff_conflict_and_undo() -> Result<()> {
    use portcanvas_core::ai::{
        revert_remote_changes, Diagnostics, Permission, RemoteFolder, ServicesWorkbench,
        ToolContext, ToolRequest, TurnFileTracker,
    };
    use std::sync::Mutex;
    use tokio_util::sync::CancellationToken;

    let (fixture, services, root) = fixture().await?;
    let selected = root.join("remote/project");
    let match_dir = root.join("remote/match_program");
    let etc_dir = root.join("remote/etc");
    std::fs::create_dir_all(&selected)?;
    std::fs::create_dir_all(&match_dir)?;
    std::fs::create_dir_all(&etc_dir)?;
    std::fs::write(etc_dir.join("hosts"), "127.0.0.1 localhost\n")?;
    std::fs::write(match_dir.join("fight.py"), "speed = 10\n")?;

    let original = b"enabled=true\ninterval=30\ncolor=blue\n";
    let settings = selected.join("settings.txt");
    std::fs::write(&settings, original)?;

    let local_ws = root.join("local");
    std::fs::write(local_ws.join("upload.txt"), "uploaded-payload\n")?;
    std::fs::write(
        local_ws.join("bad-key.txt"),
        "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\n",
    )?;

    let tracker = Arc::new(Mutex::new(TurnFileTracker::default()));
    let scope = RemoteFolder::new(services.devices.generation(), "/project").unwrap();
    let ws_ctx = ToolContext {
        diagnostics: Diagnostics::new(
            root.join("install"),
            root.join("data"),
            root.join("plugins"),
            root.join("logs"),
        ),
        workspace: Some(local_ws.clone()),
        devices: Some(services.devices.clone()),
        references: Vec::new(),
    };
    let bridge = ServicesWorkbench::new(Arc::clone(&services))
        .with_remote_folder(scope)
        .with_file_tracker(Arc::clone(&tracker))
        .with_workspace(ws_ctx);
    let cancel = CancellationToken::new();

    // 1. Linux system directories are hard-rejected even with approved=true.
    let write_etc = ToolRequest::parse(
        "write_remote_file",
        json!({"path": "/etc/hosts", "content": "hijack\n"}),
    )?;
    assert!(write_etc
        .execute_workbench(&bridge, Permission::Full, true, &cancel)
        .await
        .is_err());
    let del_etc = ToolRequest::parse("delete_remote_file", json!({"path": "/etc/hosts"}))?;
    assert!(del_etc
        .execute_workbench(&bridge, Permission::Full, true, &cancel)
        .await
        .is_err());
    assert_eq!(std::fs::read_to_string(etc_dir.join("hosts"))?, "127.0.0.1 localhost\n");

    // 2. match_program requires approval in Smart mode, auto-runs in Full mode.
    let edit_match = ToolRequest::parse(
        "edit_remote_file",
        json!({"path": "/match_program/fight.py", "old": "speed = 10", "new": "speed = 99"}),
    )?;
    assert!(edit_match
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await
        .is_err());
    assert_eq!(std::fs::read_to_string(match_dir.join("fight.py"))?, "speed = 10\n");

    // 2b. Remote read tools work directly with absolute paths & benign dotfiles without opening Files page.
    let no_folder_bridge = ServicesWorkbench::new(Arc::clone(&services));
    std::fs::write(selected.join(".bashrc"), "export PATH=$PATH:/opt/bin\n")?;
    let list_abs = ToolRequest::parse("list_remote_files", json!({"path": "/project"}))?;
    let listing = list_abs
        .execute_workbench(&no_folder_bridge, Permission::Smart, false, &cancel)
        .await?;
    assert!(listing.output().contains(".bashrc") && listing.output().contains("settings.txt"));
    let read_dot = ToolRequest::parse("read_remote_file", json!({"path": "/project/.bashrc"}))?;
    let dot_out = read_dot
        .execute_workbench(&no_folder_bridge, Permission::Smart, false, &cancel)
        .await?;
    assert!(dot_out.output().contains("export PATH"));
    std::fs::write(selected.join(".env"), "API_KEY=secret\n")?;
    let read_env = ToolRequest::parse("read_remote_file", json!({"path": "/project/.env"}))?;
    assert!(read_env
        .execute_workbench(&no_folder_bridge, Permission::Full, true, &cancel)
        .await
        .is_err());

    // 3. Normal remote edit & write succeed in Smart mode and populate TurnFileTracker.
    let edit_normal = ToolRequest::parse(
        "edit_remote_file",
        json!({"path": "settings.txt", "old": "interval=30", "new": "interval=60"}),
    )?;
    let out = edit_normal
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    assert_eq!(out.output(), "远端文件已更新。");
    assert_eq!(
        std::fs::read_to_string(&settings)?,
        "enabled=true\ninterval=60\ncolor=blue\n"
    );

    let write_new = ToolRequest::parse(
        "write_remote_file",
        json!({"path": "created.txt", "content": "hello remote\n"}),
    )?;
    write_new
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    assert_eq!(std::fs::read_to_string(selected.join("created.txt"))?, "hello remote\n");

    let changes = tracker.lock().unwrap().changes();
    assert_eq!(changes.len(), 2);
    assert!(changes.iter().all(|c| c.remote && c.after_sha256.is_some()));
    let edited_change = changes
        .iter()
        .find(|c| c.path == "remote:/project/settings.txt")
        .unwrap();
    assert!(edited_change.diff.contains("-interval=30\n+interval=60\n"));

    // 4. Conflict detection: external edit prevents unsafe undo.
    std::fs::write(&settings, "externally-modified\n")?;
    assert!(revert_remote_changes(&services.devices, &changes, &cancel)
        .await
        .is_err());
    assert_eq!(std::fs::read_to_string(&settings)?, "externally-modified\n");

    // 5. Restore expected post-edit bytes -> undo succeeds byte-for-byte & removes created file.
    std::fs::write(&settings, "enabled=true\ninterval=60\ncolor=blue\n")?;
    revert_remote_changes(&services.devices, &changes, &cancel).await?;
    assert_eq!(std::fs::read(&settings)?, original);
    assert!(!selected.join("created.txt").exists());

    // 6. Upload & download round-trip; PRIVATE KEY upload blocked.
    let bad_upload = ToolRequest::parse(
        "upload_remote_file",
        json!({"local_path": "bad-key.txt", "remote_path": "bad.txt"}),
    )?;
    assert!(bad_upload
        .execute_workbench(&bridge, Permission::Full, true, &cancel)
        .await
        .is_err());

    let upload = ToolRequest::parse(
        "upload_remote_file",
        json!({"local_path": "upload.txt", "remote_path": "uploaded.txt"}),
    )?;
    upload
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    assert_eq!(
        std::fs::read_to_string(selected.join("uploaded.txt"))?,
        "uploaded-payload\n"
    );

    let download = ToolRequest::parse(
        "download_remote_file",
        json!({"remote_path": "uploaded.txt", "local_path": "downloaded.txt"}),
    )?;
    download
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    assert_eq!(
        std::fs::read_to_string(local_ws.join("downloaded.txt"))?,
        "uploaded-payload\n"
    );

    // 7. Delete remote file requires explicit approval in Smart mode, auto-runs in Full mode.
    let delete_req = ToolRequest::parse("delete_remote_file", json!({"path": "uploaded.txt"}))?;
    assert!(delete_req
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await
        .is_err());
    assert!(selected.join("uploaded.txt").exists());
    delete_req
        .execute_workbench(&bridge, Permission::Full, false, &cancel)
        .await?;
    assert!(!selected.join("uploaded.txt").exists());

    services.shutdown().await;
    until("SFTP closed", || fixture.counts.files.active.load(Ordering::SeqCst) == 0).await;
    Ok(())
}

#[tokio::test]
async fn assistant_ai_terminal_executes_in_dedicated_tab_and_stops_with_ctrl_c() -> Result<()> {
    use portcanvas_core::ai::{Permission, ServicesWorkbench, ToolRequest};
    use tokio_util::sync::CancellationToken;

    let (fixture, services, _root) = fixture().await?;
    let bridge = ServicesWorkbench::new(Arc::clone(&services));
    let cancel = CancellationToken::new();

    let run_req = ToolRequest::parse(
        "run_terminal_command",
        json!({"command": "echo ai-terminal-ok", "cwd": "/tmp", "timeout_seconds": 1}),
    )?;
    assert!(run_req
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await
        .is_err());
    assert!(run_req
        .execute_workbench(&bridge, Permission::AskAll, false, &cancel)
        .await
        .is_err());

    let out = run_req
        .execute_workbench(&bridge, Permission::Full, false, &cancel)
        .await?;
    let payload: Value = serde_json::from_str(out.output())?;
    assert_eq!(payload["terminalTab"], "ai");
    assert_eq!(payload["terminalTitle"], "AI 终端");
    assert_eq!(payload["cwd"], "/tmp");
    assert_eq!(payload["command"], "echo ai-terminal-ok");

    let tabs = services.terminal.list()?;
    assert!(tabs["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tab| tab["key"] == "ai" && tab["title"] == "AI 终端"));

    let stop_req = ToolRequest::parse("stop_terminal_command", json!({}))?;
    let stop_out = stop_req
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    let stop_payload: Value = serde_json::from_str(stop_out.output())?;
    assert_eq!(stop_payload["stopped"], true);

    let received_ctrl_c = fixture
        .counts
        .input
        .lock()
        .unwrap()
        .values()
        .any(|bytes| bytes.contains(&3));
    assert!(received_ctrl_c, "Ctrl+C (0x03) must be sent to AI terminal PTY");

    services.shutdown().await;
    until("AI terminal PTY released", || {
        fixture.counts.active.load(Ordering::SeqCst) == 0
    })
    .await;
    Ok(())
}

#[tokio::test]
async fn assistant_connect_device_enforces_trusted_host_key_and_zero_secret_leak() -> Result<()> {
    use portcanvas_core::ai::{Permission, ServicesWorkbench, ToolRequest};
    use tokio_util::sync::CancellationToken;

    let root = PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap())
        .join(format!("files-connect-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("remote"))?;
    std::fs::create_dir_all(root.join("local"))?;
    let fixture = support::Fixture::with_files(root.join("remote")).await?;
    let services = Services::new(
        Paths {
            plugins: None,
            data: root.join("data"),
            documents: root.clone(),
            local_files: root.join("local"),
            portable: true,
        },
        Arc::new(|_, _| {}),
        Some("files-tests".into()),
    )?;
    // Save profile with remembered password, without trusting host key yet.
    let saved = services
        .save_profile(fixture.profile.clone(), "synthetic-only")?;
    let bridge = ServicesWorkbench::new(Arc::clone(&services));
    let cancel = CancellationToken::new();

    // Untrusted host key must NOT be silently bypassed.
    let connect_req = ToolRequest::parse(
        "connect_device",
        json!({"device_id": saved.id}),
    )?;
    let untrusted_err = connect_req
        .execute_workbench(&bridge, Permission::Full, false, &cancel)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(!untrusted_err.contains("synthetic-only"));
    assert_eq!(services.devices.snapshot()["ssh"], "error");

    // Once host key is trusted in profile store, assistant connect_device succeeds.
    services
        .profiles
        .lock()
        .unwrap()
        .trust(&saved.address(), &fixture.fingerprint)?;
    let by_name = ToolRequest::parse(
        "connect_device",
        json!({"device_name": saved.name}),
    )?;
    let out = by_name
        .execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    assert!(out.output().contains("\"ssh\":\"connected\""));
    assert!(!out.output().contains("synthetic-only"));
    assert_eq!(services.devices.snapshot()["ssh"], "connected");

    let disc = ToolRequest::parse("disconnect_device", json!({}))?;
    disc.execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    assert_eq!(services.devices.snapshot()["ssh"], "disconnected");

    services.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn assistant_remote_undo_rejects_missing_or_mismatched_device_and_succeeds_after_returning_to_origin() -> Result<()> {
    use portcanvas_core::ai::{
        revert_remote_changes, Permission, RemoteFolder, ServicesWorkbench, ToolRequest,
        TurnFileTracker,
    };
    use std::sync::Mutex;
    use tokio_util::sync::CancellationToken;

    let root = PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap())
        .join(format!("files-device-undo-{}", uuid::Uuid::new_v4()));
    let remote_a = root.join("remote-a");
    let remote_b = root.join("remote-b");
    std::fs::create_dir_all(remote_a.join("project"))?;
    std::fs::create_dir_all(remote_b.join("project"))?;
    std::fs::create_dir_all(root.join("local"))?;

    let original_a = b"enabled=true\ninterval=30\ncolor=blue\n";
    let edited_content = b"enabled=true\ninterval=60\ncolor=blue\n";
    let file_a = remote_a.join("project/settings.txt");
    let file_b = remote_b.join("project/settings.txt");
    std::fs::write(&file_a, original_a)?;
    // Device B intentionally has identical post-edit bytes so content hash alone could never distinguish devices.
    std::fs::write(&file_b, edited_content)?;

    let fixture_a = support::Fixture::with_files(remote_a.clone()).await?;
    let fixture_b = support::Fixture::with_files(remote_b.clone()).await?;
    assert_ne!(fixture_a.fingerprint, fixture_b.fingerprint);
    assert_ne!(fixture_a.profile.address(), fixture_b.profile.address());

    let services = Services::new(
        Paths {
            plugins: None,
            data: root.join("data"),
            documents: root.clone(),
            local_files: root.join("local"),
            portable: true,
        },
        Arc::new(|_, _| {}),
        Some("files-device-undo".into()),
    )?;

    // 1. Connect to Device A and edit /project/settings.txt
    connect(&services, &fixture_a).await?;
    let tracker = Arc::new(Mutex::new(TurnFileTracker::default()));
    let scope = RemoteFolder::new(services.devices.generation(), "/project").unwrap();
    let bridge = ServicesWorkbench::new(Arc::clone(&services))
        .with_remote_folder(scope)
        .with_file_tracker(Arc::clone(&tracker));
    let cancel = CancellationToken::new();

    let edit = ToolRequest::parse(
        "edit_remote_file",
        json!({"path": "/project/settings.txt", "old": "interval=30", "new": "interval=60"}),
    )?;
    edit.execute_workbench(&bridge, Permission::Smart, false, &cancel)
        .await?;
    assert_eq!(std::fs::read(&file_a)?, edited_content);

    let changes = tracker.lock().unwrap().changes();
    assert_eq!(changes.len(), 1);
    let recorded_device = changes[0]
        .remote_device
        .as_ref()
        .expect("remote change must record verified device identity");
    assert_eq!(recorded_device.address, fixture_a.profile.address());
    assert_eq!(recorded_device.username, fixture_a.profile.username);
    assert_eq!(recorded_device.host_fingerprint, fixture_a.fingerprint);

    let writes_a_after_edit = fixture_a.counts.files.writes.load(Ordering::SeqCst);

    // 2. Missing or incomplete device identity must be rejected without touching SFTP.
    let mut missing_identity = changes.clone();
    missing_identity[0].remote_device = None;
    assert!(revert_remote_changes(&services.devices, &missing_identity, &cancel)
        .await
        .is_err());
    let mut empty_fp = changes.clone();
    empty_fp[0].remote_device.as_mut().unwrap().host_fingerprint.clear();
    assert!(revert_remote_changes(&services.devices, &empty_fp, &cancel)
        .await
        .is_err());
    // Tampered fingerprint on same address/user must also be rejected.
    let mut wrong_fp = changes.clone();
    wrong_fp[0].remote_device.as_mut().unwrap().host_fingerprint = "SHA256:tampered-key".into();
    assert!(revert_remote_changes(&services.devices, &wrong_fp, &cancel)
        .await
        .is_err());
    assert_eq!(
        fixture_a.counts.files.writes.load(Ordering::SeqCst),
        writes_a_after_edit
    );
    assert_eq!(std::fs::read(&file_a)?, edited_content);

    // 3. Switch to Device B (same path + identical bytes) -> revert MUST reject with ZERO writes on Device B.
    services.disconnect().await;
    connect(&services, &fixture_b).await?;
    let err = revert_remote_changes(&services.devices, &changes, &cancel)
        .await
        .expect_err("revert must reject mismatched device even when file contents match")
        .to_string();
    assert!(err.contains("原设备"));
    assert_eq!(fixture_b.counts.files.writes.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read(&file_b)?, edited_content);
    assert_eq!(std::fs::read(&file_a)?, edited_content);

    // 4. Switch back to original Device A -> revert succeeds byte-for-byte.
    services.disconnect().await;
    connect(&services, &fixture_a).await?;
    revert_remote_changes(&services.devices, &changes, &cancel).await?;
    assert_eq!(std::fs::read(&file_a)?, original_a);
    assert_eq!(fixture_b.counts.files.writes.load(Ordering::SeqCst), 0);

    services.shutdown().await;
    until("SFTP A closed", || fixture_a.counts.files.active.load(Ordering::SeqCst) == 0).await;
    until("SFTP B closed", || fixture_b.counts.files.active.load(Ordering::SeqCst) == 0).await;
    Ok(())
}

#[tokio::test]
async fn remote_delete_detects_silent_ok_when_target_persists_and_discards_session() -> Result<()> {
    let (f, s, root) = fixture().await?;
    let file = root.join("remote/keep.py");
    std::fs::write(&file, b"print('still here')\n")?;
    let _ = s.files.list(Side::Remote, "/".into()).await?;
    let opened_before = f.counts.files.opened.load(Ordering::SeqCst);

    // Simulate a broken/cached SFTP peer returning StatusCode::Ok without deleting the entry.
    f.counts.files.fake_remove_ok.store(true, Ordering::SeqCst);
    let removal = json!({"generation": s.devices.generation(), "parent": "/", "names": ["keep.py"]});
    let state = s
        .files
        .remove_remote(serde_json::from_value(removal.clone())?, confirm(true))
        .await?;
    assert_eq!(state["phase"], "failed");
    assert_eq!(state["busy"], false);
    assert_eq!(state["completed"], 0);
    assert_eq!(state["currentFile"], "/keep.py");
    let msg = state["message"].as_str().unwrap();
    assert!(msg.contains("/keep.py") && msg.contains("仍然存在"), "unexpected message: {msg}");
    assert!(file.exists(), "file must still exist under fake_remove_ok");
    // Ensure English i18n translates the template cleanly.
    let en = portcanvas_core::i18n::text(msg, portcanvas_core::preferences::Language::English);
    assert!(en.contains("/keep.py") && en.contains("still exists"), "unexpected en: {en}");

    // Failed post-delete verification must discard the cached SFTP session so the next list opens a fresh one.
    f.counts.files.fake_remove_ok.store(false, Ordering::SeqCst);
    let listing = s.files.list(Side::Remote, "/".into()).await?;
    assert!(f.counts.files.opened.load(Ordering::SeqCst) > opened_before);
    assert_eq!(listing["entries"][0]["name"], "keep.py");

    // Now a genuine deletion completes cleanly and clears currentFile.
    let state = s
        .files
        .remove_remote(serde_json::from_value(removal)?, confirm(true))
        .await?;
    assert_eq!(state["phase"], "completed");
    assert_eq!(state["completed"], 1);
    assert_eq!(state["currentFile"], "");
    assert!(!file.exists());
    let after = s.files.list(Side::Remote, "/".into()).await?;
    assert!(after["entries"].as_array().unwrap().is_empty());

    s.shutdown().await;
    until("all SFTP sessions closed", || f.counts.files.active.load(Ordering::SeqCst) == 0).await;
    Ok(())
}
