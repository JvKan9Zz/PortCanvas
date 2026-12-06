#[path = "support/terminal_fixture.rs"]
mod support;
use anyhow::Result;
use portcanvas_core::{
    services::{Paths, Services},
    terminal::TerminalService,
};
use portcanvas_native_probe::terminal::Terminal;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

async fn ready(service: &TerminalService, buffer: Arc<Mutex<Terminal>>) -> Result<u64> {
    let ack = service.clone();
    let state = service
        .start(
            80,
            24,
            Arc::new(move |frame| {
                let id = u64::from_le_bytes(frame[..8].try_into()?);
                let seq = u64::from_le_bytes(frame[8..16].try_into()?);
                buffer.lock().unwrap().feed(&frame[16..]);
                ack.ack(id, seq);
                Ok(())
            }),
        )
        .await?;
    Ok(state["id"].as_u64().unwrap())
}
async fn until(label: &str, mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out: {label}"));
}

#[tokio::test]
async fn native_vt_over_shared_ssh_preserves_tabs_modes_resize_and_reconnect() -> Result<()> {
    let fixture = support::Fixture::new().await?;
    fixture.counts.delay_initial_frame.store(true,std::sync::atomic::Ordering::SeqCst);
    let root = PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap())
        .join(format!("terminal-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root)?;
    let services = Services::new(
        Paths {
            plugins: None,
            data: root.join("data"),
            documents: root.clone(),
            local_files: root.clone(),
            portable: true,
        },
        Arc::new(|_, _| {}),
        Some("native-terminal-tests".into()),
    )?;
    let fingerprint = fixture.fingerprint.clone();
    services
        .connect(
            fixture.profile.clone(),
            zeroize::Zeroizing::new("synthetic-only".into()),
            Arc::new(move |identity, _| {
                let matches = identity.fingerprint == fingerprint;
                Box::pin(async move { Ok(matches) })
            }),
        )
        .await?;
    let device = services.terminal.list()?["deviceKey"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(services
        .logs
        .set_project_for_device("main", "wrong device".into(), Some("replaced-device"))
        .await
        .is_err());
    assert_eq!(services.logs.terminal_snapshot("main")["project"], "");
    services
        .logs
        .set_project_for_device("main", "设置".into(), Some(&device))
        .await?;
    let one = services.terminal.get("main", Some(&device))?;
    let key = services.terminal.create(Some(&device))?["key"]
        .as_str()
        .unwrap()
        .to_string();
    let renamed = services.terminal.rename(&key, "雷达调试", Some(&device))?;
    assert!(renamed["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tab| tab["key"] == key && tab["name"] == "雷达调试" && tab["title"] == "雷达调试" && tab["closable"] == true));
    let _ai = services.terminal.ensure_ai(Some(&device))?;
    let with_ai = services.terminal.list()?;
    assert!(with_ai["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tab| tab["key"] == "ai" && tab["number"] == 0 && tab["closable"] == false));
    assert!(services
        .terminal
        .remove("ai", Some(&device))
        .await
        .is_err());
    let cleared = services.terminal.rename(&key, "   ", Some(&device))?;
    assert!(cleared["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tab| tab["key"] == key && tab["name"] == "" && tab["title"] == "终端 2"));
    let two = services.terminal.get(&key, Some(&device))?;
    let a = Arc::new(Mutex::new(Terminal::new(80, 24)));
    let b = Arc::new(Mutex::new(Terminal::new(80, 24)));
    let id = tokio::time::timeout(Duration::from_secs(10), ready(&one, a.clone())).await??;
    assert!(a.lock().unwrap().text().contains("Native SSH PTY"),"SSH exec success alone cannot declare an attached terminal ready");
    let id2 = ready(&two, b.clone()).await?;
    assert_eq!(services.logs.terminal_snapshot("main")["phase"], "ready");
    assert_eq!(services.logs.terminal_snapshot(&key)["phase"], "ready");
    until("initial CJK", || {
        a.lock().unwrap().text().contains("中文宽字符")
    })
    .await;
    let completion = one.complete(id, "py".into(), true, false).await?;
    assert_eq!(completion["items"][0]["value"], "python");
    let completion = one.complete(id, "中".into(), false, true).await?;
    assert_eq!(completion["items"][0]["kind"], "directory");
    assert!(
        fixture.counts.input.lock().unwrap().is_empty(),
        "completion must not write to a PTY"
    );
    assert_eq!(
        fixture.counts.completions.lock().unwrap()[1]["prefix"],
        "中"
    );
    one.write(id, "FIRST-中\r".into()).await?;
    two.write(id2, "SECOND-🙂\r".into()).await?;
    until("isolated input echo", || {
        a.lock().unwrap().text().contains("FIRST-中")
            && b.lock().unwrap().text().contains("SECOND-🙂")
    })
    .await;
    assert!(!a.lock().unwrap().text().contains("SECOND"));
    assert!(!b.lock().unwrap().text().contains("FIRST"));
    one.resize(id, 110, 32).await?;
    until("PTY resize", || {
        fixture.counts.sizes.lock().unwrap().contains(&(110, 32))
    })
    .await;
    one.write(id, "fixture-modes\r".into()).await?;
    until("application cursor mode", || {
        a.lock().unwrap().arrow('A') == b"\x1bOA"
    })
    .await;
    assert_eq!(
        a.lock().unwrap().paste("粘贴"),
        "\x1b[200~粘贴\x1b[201~".as_bytes()
    );
    one.write(id, "fixture-lines\r".into()).await?;
    until("long output", || {
        a.lock().unwrap().text().contains("line-1399")
    })
    .await;
    let before = fixture
        .counts
        .input
        .lock()
        .unwrap()
        .values()
        .map(Vec::len)
        .sum::<usize>();
    a.lock().unwrap().scroll(10);
    assert!(!a.lock().unwrap().text().contains("line-1399"));
    assert_eq!(
        fixture
            .counts
            .input
            .lock()
            .unwrap()
            .values()
            .map(Vec::len)
            .sum::<usize>(),
        before
    );
    let pending = {
        let service = one.clone();
        tokio::spawn(async move { service.complete(id, "slow".into(), false, false).await })
    };
    until("delayed completion request", || {
        fixture.counts.completions.lock().unwrap().len() == 3
    })
    .await;
    one.stop();
    assert!(
        pending.await?.is_err(),
        "a completion from an old PTY must be rejected"
    );
    assert!(one.write(id, "stale".into()).await.is_err());
    assert_eq!(two.snapshot()["phase"], "connected");
    until("stopped PTY EOF", || {
        fixture
            .counts
            .terminal_eof
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 1
    })
    .await;
    let id3 = ready(&one, a.clone()).await?;
    assert_ne!(id, id3);
    assert!(fixture
        .counts
        .sessions
        .lock()
        .unwrap()
        .values()
        .all(|v| *v == 1));
    services.terminal.remove(&key, Some(&device)).await?;
    let after_remove = services.terminal.list()?;
    let remaining_tabs = after_remove["tabs"].as_array().unwrap();
    assert_eq!(remaining_tabs.len(), 2);
    assert!(remaining_tabs.iter().any(|tab| tab["key"] == "main"));
    assert!(remaining_tabs.iter().any(|tab| tab["key"] == "ai"));
    // Creating a new terminal now reuses slot 2 rather than jumping to 3.
    let recreated = services.terminal.create(Some(&device))?;
    let recreated_key = recreated["key"].as_str().unwrap().to_string();
    assert!(recreated["catalog"]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tab| tab["key"] == recreated_key && tab["number"] == 2 && tab["title"] == "终端 2"));
    services.terminal.remove(&recreated_key, Some(&device)).await?;
    assert_eq!(one.snapshot()["phase"], "connected");
    assert_eq!(services.logs.terminal_snapshot("main")["phase"], "ready");
    one.reset(false).await?;
    ready(&one, a.clone()).await?;
    assert!(fixture
        .counts
        .sessions
        .lock()
        .unwrap()
        .values()
        .any(|v| *v == 2));
    services.disconnect().await;
    assert!(one.write(id3, "late".into()).await.is_err());
    services.shutdown().await;
    until("all owned PTYs released", || {
        fixture
            .counts
            .active
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0
    })
    .await;
    std::fs::write(
        root.join("result.json"),
        serde_json::to_vec_pretty(&fixture.report())?,
    )?;
    Ok(())
}

#[tokio::test]
async fn separate_clients_on_same_device_isolate_tmux_sessions_and_send_interrupt() -> Result<()> {
    let fixture = support::Fixture::new().await?;
    let root = PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap())
        .join(format!("terminal-isolation-{}", uuid::Uuid::new_v4()));
    let client_a_root = root.join("client-a");
    let client_b_root = root.join("client-b");
    std::fs::create_dir_all(&client_a_root)?;
    std::fs::create_dir_all(&client_b_root)?;
    let services_a = Services::new(
        Paths {
            plugins: None,
            data: client_a_root.join("data"),
            documents: client_a_root.clone(),
            local_files: client_a_root.clone(),
            portable: true,
        },
        Arc::new(|_, _| {}),
        None,
    )?;
    let services_b = Services::new(
        Paths {
            plugins: None,
            data: client_b_root.join("data"),
            documents: client_b_root.clone(),
            local_files: client_b_root.clone(),
            portable: true,
        },
        Arc::new(|_, _| {}),
        None,
    )?;
    for services in [&services_a, &services_b] {
        let fingerprint = fixture.fingerprint.clone();
        services
            .connect(
                fixture.profile.clone(),
                zeroize::Zeroizing::new("synthetic-only".into()),
                Arc::new(move |identity, _| {
                    let matches = identity.fingerprint == fingerprint;
                    Box::pin(async move { Ok(matches) })
                }),
            )
            .await?;
    }
    let dev_a = services_a.terminal.list()?["deviceKey"]
        .as_str()
        .unwrap()
        .to_string();
    let dev_b = services_b.terminal.list()?["deviceKey"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(dev_a, dev_b, "both clients target the exact same device profile");

    let term_a = services_a.terminal.get("main", Some(&dev_a))?;
    let term_b = services_b.terminal.get("main", Some(&dev_b))?;
    let session_a = term_a.name(&fixture.profile);
    let session_b = term_b.name(&fixture.profile);
    assert_ne!(
        session_a, session_b,
        "different computers/installs on the same LAN must not share a tmux session"
    );

    let grid_a = Arc::new(Mutex::new(Terminal::new(80, 24)));
    let grid_b = Arc::new(Mutex::new(Terminal::new(80, 24)));
    let id_a = ready(&term_a, grid_a.clone()).await?;
    let id_b = ready(&term_b, grid_b.clone()).await?;

    term_a.write(id_a, "CLIENT-A-ONLY\r".into()).await?;
    term_b.write(id_b, "CLIENT-B-ONLY\r".into()).await?;
    until("isolated client echoes", || {
        grid_a.lock().unwrap().text().contains("CLIENT-A-ONLY")
            && grid_b.lock().unwrap().text().contains("CLIENT-B-ONLY")
    })
    .await;
    assert!(!grid_a.lock().unwrap().text().contains("CLIENT-B-ONLY"));
    assert!(!grid_b.lock().unwrap().text().contains("CLIENT-A-ONLY"));

    // Instant Ctrl+C (\x03) interrupt reaches only client A's remote session.
    term_a.write(id_a, "\u{3}".into()).await?;
    until("ctrl-c delivered to client A", || {
        fixture
            .counts
            .input
            .lock()
            .unwrap()
            .values()
            .any(|bytes| bytes.contains(&0x03))
    })
    .await;
    let inputs = fixture.counts.input.lock().unwrap();
    let ctrl_c_sessions = inputs
        .iter()
        .filter(|(_, bytes)| bytes.contains(&0x03))
        .count();
    assert_eq!(ctrl_c_sessions, 1);
    drop(inputs);

    services_a.shutdown().await;
    services_b.shutdown().await;
    until("all isolated PTYs released", || {
        fixture
            .counts
            .active
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0
    })
    .await;
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
