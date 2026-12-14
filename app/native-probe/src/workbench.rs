use crate::workbench_ui::{DeviceRow, Workbench};
use anyhow::{Context, Result};
use portcanvas_core::{
    application::HostConfirmation,
    preferences::{Appearance, EnvironmentSource, Language, Theme},
    profiles::{AuthMethod, Profile},
    services::{Paths, Services},
};
use portcanvas_native_probe::debug_log;
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

type PendingHost = Arc<Mutex<Option<(u64, oneshot::Sender<bool>)>>>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingDisconnect {
    generation: u64,
    device_id: String,
    device_name: String,
    reason: String,
}

#[derive(Default)]
struct DisconnectNotices {
    queued: Option<PendingDisconnect>,
    active: Option<PendingDisconnect>,
}

impl DisconnectNotices {
    fn queue(&mut self, notice: PendingDisconnect) {
        if self
            .queued
            .as_ref()
            .is_some_and(|existing| existing.generation > notice.generation)
        {
            return;
        }
        self.queued = Some(notice);
    }

    fn take_ready(&mut self, current_dialog: i32, latest_generation: u64) -> Option<PendingDisconnect> {
        let ready = self.queued.as_ref()?;
        if ready.generation < latest_generation {
            self.queued = None;
            return None;
        }
        if current_dialog == 0 || matches!(current_dialog, 4 | 5 | 16) {
            let notice = self.queued.take();
            self.active = notice.clone();
            return notice;
        }
        None
    }

    fn take_active(&mut self) -> Option<PendingDisconnect> {
        self.active.take()
    }

    fn clear_all(&mut self) {
        self.queued = None;
        self.active = None;
    }
}

fn present_disconnect_dialog(ui: &Workbench, notice: &PendingDisconnect) {
    let english = ui.get_english();
    let reason_text = if notice.reason.trim().is_empty() {
        text("设备连接意外中断，请检查网络或设备供电状态。", english)
    } else {
        text(&notice.reason, english)
    };
    let body = if notice.device_name.trim().is_empty() {
        format!("{}{}", text("断联原因：", english), reason_text)
    } else {
        format!(
            "{}{}\n{}{}",
            text("设备：", english),
            notice.device_name,
            text("断联原因：", english),
            reason_text
        )
    };
    ui.set_dialog_title(text("设备连接已断开", english).into());
    ui.set_dialog_message(body.into());
    ui.set_dialog_kind(22);
}

fn try_present_disconnect(
    ui: &Workbench,
    notices: &Arc<Mutex<DisconnectNotices>>,
    latest: &Arc<AtomicU64>,
) {
    let notice = notices
        .lock()
        .unwrap()
        .take_ready(ui.get_dialog_kind(), latest.load(Ordering::SeqCst));
    if let Some(notice) = notice {
        present_disconnect_dialog(ui, &notice);
    }
}

fn resolve_saved_profile(devices: &[Profile], target_id: Option<&str>) -> std::result::Result<Profile, &'static str> {
    let id = target_id.filter(|s| !s.is_empty()).ok_or("找不到指定 ID 的已保存设备。")?;
    devices
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or("找不到指定 ID 的已保存设备。")
}

fn profile_needs_password_input(profile: &Profile) -> bool {
    profile.auth_method == AuthMethod::Password
        && (!profile.remember_password || profile.encrypted_secret.is_none())
}

fn reveal_device_error(ui: &Workbench, message: &str) {
    ui.set_settings_open(false);
    ui.set_ai_config_open(false);
    ui.set_page(0);
    ui.set_error(message.into());
}

fn step_user_turn(kinds: &[i32], current: i32, dir: i32) -> i32 {
    if kinds.is_empty() {
        return -1;
    }
    if dir == 0 {
        if current == -2 {
            return kinds.iter().position(|&k| k == 0).map(|i| i as i32).unwrap_or(-1);
        }
        return kinds.iter().rposition(|&k| k == 0).map(|i| i as i32).unwrap_or(-1);
    }
    if dir > 0 {
        let start = if current < 0 { 0 } else { (current as usize).saturating_add(1) };
        if let Some(rel) = kinds.get(start..).and_then(|s| s.iter().position(|&k| k == 0)) {
            return (start + rel) as i32;
        }
        if current >= 0 && (current as usize) < kinds.len() && kinds[current as usize] == 0 {
            return current;
        }
        return kinds.iter().rposition(|&k| k == 0).map(|i| i as i32).unwrap_or(-1);
    }
    let end = if current < 0 {
        kinds.len()
    } else {
        (current as usize).min(kinds.len())
    };
    if let Some(idx) = kinds[..end].iter().rposition(|&k| k == 0) {
        return idx as i32;
    }
    if current >= 0 && (current as usize) < kinds.len() && kinds[current as usize] == 0 {
        return current;
    }
    kinds.iter().position(|&k| k == 0).map(|i| i as i32).unwrap_or(-1)
}

#[allow(clippy::too_many_arguments)]
fn start_connect(
    ui: &Workbench,
    weak: &slint::Weak<Workbench>,
    services: &Arc<Services>,
    runtime: &Arc<tokio::runtime::Runtime>,
    pending: &PendingHost,
    ids: &Arc<AtomicU64>,
    jobs: &Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    operation: &Arc<AtomicU64>,
    disconnect_notices: &Arc<Mutex<DisconnectNotices>>,
    profile: Profile,
    secret: Zeroizing<String>,
    reveal_error_on_devices: bool,
) {
    disconnect_notices.lock().unwrap().clear_all();
    if ui.get_dialog_kind() == 22 {
        ui.set_dialog_kind(0);
    }
    ui.set_busy(true);
    let serial = operation.fetch_add(1, Ordering::SeqCst) + 1;
    let prompt_ui = weak.clone();
    let host_pending = pending.clone();
    let ids = ids.clone();
    let confirm: HostConfirmation = Arc::new(move |identity, cancel| {
        let id = ids.fetch_add(1, Ordering::Relaxed);
        let (send, receive) = oneshot::channel();
        *host_pending.lock().unwrap() = Some((id, send));
        let pending = host_pending.clone();
        let show_pending = pending.clone();
        let show_cancel = cancel.clone();
        let _ = prompt_ui.upgrade_in_event_loop(move |ui| {
            if !show_cancel.is_cancelled()
                && show_pending
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|(current, _)| *current == id)
            {
                ui.set_dialog_title("首次连接设备".into());
                ui.set_dialog_message(
                    format!(
                        "{}\n{}\n{}",
                        text("请核对目标设备的SSH身份", ui.get_english()),
                        identity.address,
                        identity.fingerprint
                    )
                    .into(),
                );
                ui.set_dialog_kind(2);
            }
        });
        Box::pin(async move {
            let accepted = tokio::select! {
                biased;
                _ = cancel.cancelled() => false,
                result = receive => result.unwrap_or(false)
            };
            let mut slot = pending.lock().unwrap();
            if slot.as_ref().is_some_and(|(current, _)| *current == id) {
                slot.take();
            }
            Ok(accepted)
        })
    });
    let service = services.clone();
    let weak = weak.clone();
    let operation = operation.clone();
    let pending = pending.clone();
    jobs.lock().unwrap().push(runtime.spawn(async move {
        let result = service.connect(profile, secret, confirm).await;
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if operation.load(Ordering::SeqCst) == serial {
                if let Err(e) = result {
                    if reveal_error_on_devices {
                        reveal_device_error(&ui, &e.to_string());
                    } else {
                        ui.set_error(e.to_string().into());
                    }
                }
                device_state(&ui, &service.devices.snapshot(), &pending);
            }
        });
    }));
}
pub(super) fn choose_sandbox(ui: &Workbench) -> Option<std::path::PathBuf> {
    ui.window().with_winit_window(|window| {
        rfd::FileDialog::new().set_parent(window)
            .add_filter("PortCanvasSandbox.exe", &["exe"]).pick_file()
    }).flatten()
}

pub(super) fn text(source: &str, english: bool) -> String {
    if source.is_empty() {
        return String::new();
    }
    portcanvas_core::i18n::text(
        source,
        if english {
            Language::English
        } else {
            Language::Chinese
        },
    )
}
// The quick sheet edits a temporary form; cancel restores exact raw text,
// including an invalid port or an unsent password, without serializing it.
struct DeviceDraft {
    strings:[slint::SharedString;10],password:Zeroizing<String>,auth:i32,remember:bool,advanced:bool,stage:i32,details:bool,
}
impl DeviceDraft {
    fn capture(ui:&Workbench)->Self{Self{strings:[ui.get_selected_id(),ui.get_device_name(),ui.get_host(),ui.get_port(),ui.get_username(),ui.get_key_path(),ui.get_display(),ui.get_xauthority(),ui.get_error(),ui.get_connection_detail()],password:Zeroizing::new(ui.get_password().to_string()),auth:ui.get_auth(),remember:ui.get_remember(),advanced:ui.get_advanced(),stage:ui.get_connection_stage(),details:ui.get_connection_details_open()}}
    fn restore(self,ui:&Workbench){let [id,name,host,port,user,key,display,authority,error,detail]=self.strings;ui.set_selected_id(id);ui.set_device_name(name);ui.set_host(host);ui.set_port(port);ui.set_username(user);ui.set_key_path(key);ui.set_display(display);ui.set_xauthority(authority);ui.set_password(self.password.as_str().into());ui.set_auth(self.auth);ui.set_remember(self.remember);ui.set_advanced(self.advanced);ui.set_error(error);ui.set_connection_detail(detail);ui.set_connection_stage(self.stage);ui.set_connection_details_open(self.details);}
}
fn form(ui: &Workbench) -> Result<Profile> {
    Ok(Profile {
        id: ui.get_selected_id().into(),
        name: ui.get_device_name().into(),
        host: ui.get_host().into(),
        port: ui
            .get_port()
            .trim()
            .parse()
            .context("SSH 端口应为 1–65535。")?,
        username: ui.get_username().into(),
        display: ui.get_display().into(),
        xauthority: ui.get_xauthority().into(),
        auth_method: if ui.get_auth() == 1 {
            AuthMethod::Key
        } else {
            AuthMethod::Password
        },
        private_key_path: ui.get_key_path().into(),
        remember_password: ui.get_remember(),
        encrypted_secret: None,
    })
}
pub(super) fn fill(ui: &Workbench, profile: Option<&Profile>) {
    ui.set_connection_details_open(false);ui.set_connection_stage(-1);
    ui.set_password("".into());
    ui.set_error("".into());
    if let Some(p) = profile {
        ui.set_selected_id(p.id.as_str().into());
        ui.set_device_name(p.name.as_str().into());
        ui.set_host(p.host.as_str().into());
        ui.set_port(p.port.to_string().into());
        ui.set_username(p.username.as_str().into());
        ui.set_auth(i32::from(p.auth_method == AuthMethod::Key));
        ui.set_key_path(p.private_key_path.as_str().into());
        ui.set_remember(p.remember_password);
        ui.set_display(p.display.as_str().into());
        ui.set_xauthority(p.xauthority.as_str().into());
    } else {
        ui.set_selected_id("".into());
        ui.set_device_name("".into());
        ui.set_host("".into());
        ui.set_port("22".into());
        ui.set_username("".into());
        ui.set_auth(0);
        ui.set_key_path("".into());
        ui.set_remember(false);
        ui.set_display(":0".into());
        ui.set_xauthority("".into());
    }
}
pub(super) fn profiles(ui: &Workbench, services: &Services) -> Result<()> {
    let data = services.profiles.lock().unwrap().read()?;
    ui.set_devices(ModelRc::new(VecModel::from(
        data.devices
            .into_iter()
            .map(|p| DeviceRow {
                id: p.id.as_str().into(),
                name: p.name.as_str().into(),
                address: format!("{}@{}", p.username, p.address()).into(),
            })
            .collect::<Vec<_>>(),
    )));
    Ok(())
}
pub(super) fn preferences(ui: &Workbench, services: &Services) -> Result<()> {
    let p = services.preferences.lock().unwrap().read()?;
    ui.set_english(p.language == Language::English);
    ui.set_theme(match p.theme {
        Theme::Blue => 0,
        Theme::Green => 1,
        Theme::Graphite => 2,
    });
    ui.set_appearance(match p.appearance {
        Appearance::Light => 0,
        Appearance::Dark => 1,
        Appearance::System => 2,
    });
    ui.set_environment_source(i32::from(p.environment_source == EnvironmentSource::Board));
    ui.set_desktop_mode(match p.desktop_mode {
        portcanvas_core::desktop_settings::DesktopMode::Smooth => 0,
        portcanvas_core::desktop_settings::DesktopMode::Clear => 1,
        portcanvas_core::desktop_settings::DesktopMode::Economy => 2,
    });
    ui.set_log_limit(
        services
            .logs
            .settings()
            .max_bytes
            .map(|n| (n / 1024 / 1024).to_string())
            .unwrap_or_default()
            .into(),
    );
    Ok(())
}
fn device_state(ui: &Workbench, value: &serde_json::Value, pending: &PendingHost) {
    let state = value["ssh"].as_str().unwrap_or("disconnected");
    ui.set_busy(state == "connecting");
    ui.set_connected(state == "connected");
    ui.set_connected_device_name(
        if state == "connected" {
            value["device"].as_str().unwrap_or("")
        } else {
            ""
        }
        .into(),
    );
    if state == "connected" { ui.set_password("".into()); }
    if state=="error"&&ui.get_quick_candidate(){ui.set_quick_open(true);}
    ui.set_connection_status(
        match state {
            "connected" => "已连接",
            "connecting" => "正在连接",
            "error" => "连接失败",
            _ => "尚未连接设备",
        }
        .into(),
    );
    let stage = value["connectionStage"].as_str().unwrap_or("");
    ui.set_connection_stage(match stage {"prepare"=>0,"resolve"=>1,"tcp"=>2,"handshake"=>3,"identity"=>4,"secure"=>5,"authenticate"=>6,"ready"=>7,_=>-1});
    ui.set_connection_detail(
        text(value["message"].as_str().unwrap_or(""), ui.get_english()).into(),
    );
    if state != "connecting" && ui.get_dialog_kind() == 2 {
        pending.lock().unwrap().take();
        ui.set_dialog_kind(0);
    }
}
fn data_paths() -> Result<Paths> {
    let paths = portcanvas_native_probe::platform_paths::current()?;
    std::fs::create_dir_all(&paths.data)
        .with_context(|| format!("无法创建资料目录：{}", paths.data.display()))?;
    Ok(paths)
}
pub fn run() -> Result<()> {
    let backend=slint::BackendSelector::new();
    #[cfg(target_os="macos")]
    let backend=backend.with_winit_window_attributes_hook(|attributes|{
        use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
        attributes
            .with_transparent(true)
            .with_titlebar_transparent(true)
            .with_fullsize_content_view(true)
            .with_title_hidden(true)
    });
    backend.backend_name("winit".into())
        .renderer_name("femtovg".into())
        .select()?;
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?,
    );
    let macos_font = i_slint_renderer_femtovg::register_macos_system_cjk_fonts();
    let windows_font = i_slint_renderer_femtovg::register_windows_system_ui_font();
    let ui = Workbench::new()?;
    #[cfg(windows)]
    crate::windows_chrome::install(&ui)?;
    if let Some(family) = macos_font {
        ui.set_macos_font_family(family.into());
    }
    if let Some(family) = windows_font {
        ui.set_windows_font_family(family.into());
    }
    ui.set_native_macos(cfg!(target_os="macos"));
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    ui.on_tr(|source, english| text(&source, english).into());
    ui.global::<crate::workbench_ui::ActivityPattern>().on_choose(||std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d|((d.subsec_nanos()/100)%4) as i32).unwrap_or(0));
    let toast_timer=std::rc::Rc::new(slint::Timer::default());
    ui.on_notify({let weak=ui.as_weak();let timer=toast_timer.clone();move|message|{
        if let Some(ui)=weak.upgrade(){ui.set_toast_message(text(&message,ui.get_english()).into());ui.set_toast_open(true);let weak=ui.as_weak();timer.start(slint::TimerMode::SingleShot,std::time::Duration::from_secs(3),move||{if let Some(ui)=weak.upgrade(){ui.set_toast_open(false);}});}
    }});
    let pending: PendingHost = Arc::new(Mutex::new(None));
    let last_connected: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));
    let disconnect_notices: Arc<Mutex<DisconnectNotices>> = Arc::new(Mutex::new(DisconnectNotices::default()));
    let request_id = Arc::new(AtomicU64::new(1));
    let generation = Arc::new(AtomicU64::new(0));
    let weak = ui.as_weak();
    let host_pending = pending.clone();
    let event_last_connected = last_connected.clone();
    let event_disconnect_notices = disconnect_notices.clone();
    let latest = generation.clone();
    let file_wake=Arc::new(std::sync::atomic::AtomicBool::new(false));
    let found_model = Rc::new(VecModel::<DeviceRow>::default());
    ui.set_found(ModelRc::from(found_model.clone()));
    let found_scan_id = Arc::new(AtomicU64::new(0));
    let discovery_scan_id = found_scan_id.clone();
    let events: portcanvas_core::session::EventSink = Arc::new(move |topic, value| {
        if topic == "device-state" {
            let number = value["generation"].as_u64().unwrap_or(0);
            let ssh = value["ssh"].as_str().unwrap_or("disconnected").to_owned();
            let stage = value["connectionStage"].as_str().unwrap_or("").to_owned();
            let message = value["message"].as_str().unwrap_or("").to_owned();
            let unexpected_disconnect = value["unexpectedDisconnect"].as_bool().unwrap_or(false);
            let disconnect_reason = value["disconnectReason"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(message.as_str())
                .to_owned();
            if ssh == "error" {
                debug_log::warn("ssh", &format!("state={ssh} stage={stage} msg={message}"));
            } else if unexpected_disconnect {
                debug_log::warn("ssh", &format!("state={ssh} unexpected=true reason={disconnect_reason}"));
            } else if matches!(ssh.as_str(), "connected" | "disconnected") {
                debug_log::info("ssh", &format!("state={ssh} stage={stage}"));
            }
            latest.fetch_max(number, Ordering::SeqCst);
            let latest = latest.clone();
            let pending = host_pending.clone();
            let last_connected = event_last_connected.clone();
            let notices = event_disconnect_notices.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if number >= latest.load(Ordering::SeqCst) {
                    let prev_connected = last_connected.lock().unwrap().clone();
                    device_state(&ui, &value, &pending);
                    if ssh == "connected" {
                        let dev_id = value["deviceId"].as_str().unwrap_or("").to_owned();
                        let dev_name = value["device"].as_str().unwrap_or("").to_owned();
                        *last_connected.lock().unwrap() = Some((dev_id, dev_name));
                        notices.lock().unwrap().clear_all();
                        if ui.get_dialog_kind() == 22 {
                            ui.set_dialog_kind(0);
                        }
                    } else if ssh == "connecting" {
                        notices.lock().unwrap().clear_all();
                        if ui.get_dialog_kind() == 22 {
                            ui.set_dialog_kind(0);
                        }
                    } else if ssh == "disconnected" {
                        if unexpected_disconnect {
                            let (fallback_id, fallback_name) = prev_connected.unwrap_or_default();
                            let dev_id = value["deviceId"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .unwrap_or(fallback_id);
                            let dev_name = value["device"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .filter(|s| !s.is_empty())
                                .or_else(|| (!fallback_name.is_empty()).then_some(fallback_name))
                                .unwrap_or_else(|| ui.get_device_name().to_string());
                            notices.lock().unwrap().queue(PendingDisconnect {
                                generation: number,
                                device_id: dev_id,
                                device_name: dev_name,
                                reason: disconnect_reason,
                            });
                            try_present_disconnect(&ui, &notices, &latest);
                        } else {
                            notices.lock().unwrap().clear_all();
                            if ui.get_dialog_kind() == 22 {
                                ui.set_dialog_kind(0);
                            }
                        }
                        *last_connected.lock().unwrap() = None;
                    }
                    ui.invoke_terminal_reload();
                    ui.invoke_desktop_view_changed();
                    ui.invoke_files_sync();
                    ui.invoke_monitor_sync();
                    ui.invoke_decl_sync();
                }
            });
        } else if topic == "arena-pose" {
            let _=weak.upgrade_in_event_loop(move|ui|ui.invoke_decl_core_event("arena-pose".into(), value.to_string().into()));
        } else if topic == "file-state" {
            if !file_wake.swap(true,Ordering::SeqCst){let pending=file_wake.clone();let _=weak.upgrade_in_event_loop(move|ui|{pending.store(false,Ordering::SeqCst);ui.invoke_files_state_changed();});}
        } else if topic == "terminal-state" {
            let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_terminal_reload());
        } else if topic == "logs-state" || topic == "logs-changed" {
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if ui.get_terminal_visible() {ui.invoke_terminal_reload();}
                if ui.get_page() == 3 && !ui.get_native_hidden() {
                    ui.invoke_refresh_logs();
                }
            });
        } else if topic == "environment-progress" {
            let _=weak.upgrade_in_event_loop(move|ui|{ui.invoke_desktop_environment(value.to_string().into());ui.invoke_decl_core_event("environment-progress".into(), value.to_string().into());});
        } else if topic == "discovery-state" {
            let status = value["status"].as_str().unwrap_or("");
            if matches!(status, "complete" | "canceled" | "error") {
                let count = value["devices"].as_array().map(|a| a.len()).unwrap_or(0);
                debug_log::info("discovery", &format!("status={status} devices={count} msg={}", value["message"].as_str().unwrap_or("")));
            }
            let scan_tracker = discovery_scan_id.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let searching = value["status"] == "searching";
                if ui.get_discovering() != searching {
                    ui.set_discovering(searching);
                }
                let progress: slint::SharedString = if searching {
                    format!("{} / {}", value["checked"], value["total"]).into()
                } else {
                    text(value["message"].as_str().unwrap_or(""), ui.get_english()).into()
                };
                if ui.get_discovery_progress() != progress {
                    ui.set_discovery_progress(progress);
                }
                let scan_id = value["scanId"].as_u64().unwrap_or(0);
                let rows = value["devices"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|d| {
                        let host = d["host"].as_str()?;
                        Some(DeviceRow {
                            id: host.into(),
                            name: host.into(),
                            address: format!("{host}:22").into(),
                        })
                    })
                    .collect::<Vec<_>>();
                // Keep one persistent VecModel during an active scan so clicking a
                // discovered device never destroys its repeater item mid-interaction.
                let model = ui.get_found();
                if let Some(vec_model) = model.as_any().downcast_ref::<VecModel<DeviceRow>>() {
                    if scan_tracker.swap(scan_id, Ordering::SeqCst) != scan_id {
                        vec_model.set_vec(rows);
                    } else {
                        for row in rows {
                            let exists = (0..vec_model.row_count())
                                .any(|i| vec_model.row_data(i).is_some_and(|r| r.id == row.id));
                            if !exists {
                                vec_model.push(row);
                            }
                        }
                    }
                } else {
                    scan_tracker.store(scan_id, Ordering::SeqCst);
                    ui.set_found(ModelRc::new(VecModel::from(rows)));
                }
            });
        }
    });
    let paths = data_paths()?;
    debug_log::init(Some(&paths.data));
    debug_log::info(
        "paths",
        &format!(
            "data={} plugins={:?}",
            paths.data.display(),
            paths.plugins.as_ref().map(|p| p.display().to_string())
        ),
    );
    let _instance=portcanvas_native_probe::instance::acquire(&paths.data)?;
    // Before UI input can start another update; never race a newly staged package.
    portcanvas_native_probe::legacy_cleanup::finish_update(&paths.data);
    let legacy_logs = paths.documents.join("Wheel Combat Studio/Logs");
    ui.set_data_directory(paths.data.to_string_lossy().as_ref().into());
    let log_root = if cfg!(windows) {
        std::env::current_exe()?
            .parent()
            .context("无法确定安装目录。")?
            .join("logs")
    } else {
        paths.data.join("logs")
    };
    let services = Services::with_v081_log_root(
        paths, events, std::env::var("WCS_TERMINAL_NAMESPACE").ok(), log_root,
    )?;
    let jobs = Arc::new(Mutex::new(Vec::new()));
    let assistant_jobs = Arc::new(Mutex::new(Vec::new()));
    let assistant = match crate::workbench_ai::Controller::install(&ui, services.clone(), runtime.clone(), assistant_jobs.clone()) {
        Ok(assistant) => Some(assistant),
        Err(error) => {
            ui.set_ai_config_error(portcanvas_core::ai::redact(&error.to_string()).into());
            None
        }
    };
    let terminal = crate::workbench_terminal::Controller::install(&ui, services.clone(), runtime.clone(), jobs.clone());
    let desktop = crate::workbench_desktop::Controller::install(&ui, services.clone(), runtime.clone(), jobs.clone())?;
    let files=crate::workbench_files::Controller::install(&ui,services.clone(),runtime.clone(),jobs.clone());
    let system=crate::workbench_system::Controller::install(&ui,services.clone(),runtime.clone(),jobs.clone());
    let updater=crate::workbench_update::Controller::install(&ui,runtime.clone(),jobs.clone())?;
    if !cfg!(any(debug_assertions, feature = "loopback-plugin-catalog")){ui.invoke_update_action("check".into());}
    let glass=crate::workbench_glass::Controller::install(&ui,services.clone());
    let material=crate::workbench_material::Controller::install(&ui,desktop.draw_signal())?;
    #[cfg(target_os="macos")]
    {
        let weak=ui.as_weak();let close_material=material.clone();let desktop=desktop.clone();
        ui.window().on_close_requested(move||{
            if let Some(ui)=weak.upgrade(){
                desktop.visibility(true);close_material.visibility(true);ui.set_native_hidden(true);close_material.hide_window();
            }
            slint::CloseRequestResponse::KeepWindowShown
        });
        let weak=ui.as_weak();let material=material.clone();
        ui.on_native_action(move|action|{if let Some(ui)=weak.upgrade(){
            if (action==1||action==2)&&(ui.get_native_hidden()||!ui.get_native_focused()){material.show_window();ui.set_native_hidden(false);}
            if action==1&&ui.get_dialog_kind()==0 {ui.set_settings_open(true);}
            if let Some(key)=match action{3=>Some("c"),4=>Some("v"),5=>Some("x"),6=>Some("a"),_=>None}{
                use slint::platform::WindowEvent;
                ui.window().dispatch_event(WindowEvent::KeyPressed{text:"\u{11}".into()});
                ui.window().dispatch_event(WindowEvent::KeyPressed{text:key.into()});
                ui.window().dispatch_event(WindowEvent::KeyReleased{text:key.into()});
                ui.window().dispatch_event(WindowEvent::KeyReleased{text:"\u{11}".into()});
                return;
            }
            if action==2 {
                if should_confirm_macos_quit(
                    ui.get_connected(),
                    ui.get_busy(),
                    ui.get_file_mutating(),
                    ui.get_update_phase().as_str(),
                    ui.get_bg_busy(),
                    ui.get_migration_busy(),
                ) {
                    if ui.get_dialog_kind()!=0 {return;}
                    ui.set_dialog_title(text("退出 PortCanvas",ui.get_english()).into());
                    ui.set_dialog_message(text("退出将断开本机连接并取消正在进行的操作；远端持久终端会保留。",ui.get_english()).into());
                    ui.set_dialog_kind(17);
                }else{let _=slint::quit_event_loop();}
            }
        }});
    }
    let background=crate::workbench_background::Controller::install(&ui,services.clone(),runtime.clone(),jobs.clone(),material.clone());
    {
        let bg = Rc::downgrade(&background);
        material.set_window_resize_hook(move |w, h| {
            if let Some(bg) = bg.upgrade() {
                bg.sync_window_size(w, h);
            }
        });
    }
    let monitor=crate::workbench_monitor::Controller::install(&ui,services.clone(),runtime.clone(),jobs.clone());
    let plugins=crate::workbench_plugins::Controller::install(&ui,services.plugins.clone(),runtime.clone(),jobs.clone());
    let declarative=crate::workbench_declarative::Controller::install(&ui,services.clone(),runtime.clone(),jobs.clone());
    {
        let terminal_bg = Rc::downgrade(&terminal);
        let terminal = Rc::downgrade(&terminal);
        ui.on_ai_terminal_preview(move |generation, tab, id| {
            terminal.upgrade()
                .zip(generation.parse().ok().zip(id.parse().ok()))
                .map(|(terminal, (generation, id))| terminal.assistant_preview(generation, &tab, id).into())
                .unwrap_or_default()
        });
        let assistant_term = assistant.clone();
        ui.on_ai_ensure_terminal(move |generation, ticket| {
            let Some(waiter) = assistant_term
                .as_ref()
                .and_then(|c| c.take_terminal_waiter(&ticket))
            else {
                return;
            };
            let Ok(generation) = generation.parse() else {
                let _ = waiter.send(Err(anyhow::anyhow!("设备连接代次无效。")));
                return;
            };
            if let Some(terminal) = terminal_bg.upgrade() {
                terminal.assistant_ensure_ai_started(generation, waiter);
            } else {
                let _ = waiter.send(Err(anyhow::anyhow!("终端控制器已关闭。")));
            }
        });
        let declarative_state = Rc::downgrade(&declarative);
        ui.on_ai_plugin_state(move |plugin_id| {
            declarative_state
                .upgrade()
                .and_then(|d| d.assistant_plugin_state(&plugin_id))
                .map(|map| serde_json::Value::Object(map).to_string().into())
                .unwrap_or_default()
        });
        let declarative_invoke = Rc::downgrade(&declarative);
        ui.on_ai_invoke_plugin(move |plugin_id, action, item_id, payload, state| {
            let result = match declarative_invoke.upgrade() {
                Some(d) => {
                    let payload_val = if payload.is_empty() {
                        None
                    } else {
                        serde_json::from_str::<serde_json::Value>(&payload).ok()
                    };
                    let state_map = if state.is_empty() {
                        None
                    } else {
                        serde_json::from_str::<serde_json::Value>(&state)
                            .ok()
                            .and_then(|v| v.as_object().cloned())
                    };
                    d.assistant_invoke_action(&plugin_id, &action, &item_id, payload_val, state_map)
                }
                None => Err(anyhow::anyhow!("插件控制器已关闭。")),
            };
            match result {
                Ok(val) => val.to_string().into(),
                Err(err) => serde_json::json!({"error": err.to_string()}).to_string().into(),
            }
        });
        if let Some(assistant) = &assistant {
            let prompt_ui = ui.as_weak();
            let host_pending = pending.clone();
            let ids = request_id.clone();
            let confirm: HostConfirmation = Arc::new(move |identity, cancel| {
                let id = ids.fetch_add(1, Ordering::Relaxed);
                let (send, receive) = oneshot::channel();
                *host_pending.lock().unwrap() = Some((id, send));
                let pending = host_pending.clone();
                let show_pending = pending.clone();
                let show_cancel = cancel.clone();
                let _ = prompt_ui.upgrade_in_event_loop(move |ui| {
                    if !show_cancel.is_cancelled()
                        && show_pending
                            .lock()
                            .unwrap()
                            .as_ref()
                            .is_some_and(|(current, _)| *current == id)
                    {
                        ui.set_dialog_title("首次连接设备".into());
                        ui.set_dialog_message(
                            format!(
                                "{}\n{}\n{}",
                                text("请核对目标设备的SSH身份", ui.get_english()),
                                identity.address,
                                identity.fingerprint
                            )
                            .into(),
                        );
                        ui.set_dialog_kind(2);
                    }
                });
                Box::pin(async move {
                    let accepted = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => false,
                        result = receive => result.unwrap_or(false)
                    };
                    let mut slot = pending.lock().unwrap();
                    if slot.as_ref().is_some_and(|(current, _)| *current == id) {
                        slot.take();
                    }
                    Ok(accepted)
                })
            });
            assistant.set_host_confirmation(confirm);
        }
        let desktop = Rc::downgrade(&desktop);
        let declarative = Rc::downgrade(&declarative);
        ui.on_ai_frame_preview(move |generation, source| {
            let Ok(generation) = generation.parse() else { return slint::Image::default(); };
            if source == "desktop" {
                desktop.upgrade().map(|desktop| desktop.assistant_preview(generation)).unwrap_or_default()
            } else {
                declarative.upgrade().map(|plugin| plugin.assistant_preview(generation, &source)).unwrap_or_default()
            }
        });
    }
    {
        let p = plugins.clone();
        let d = declarative.clone();
        declarative.set_badge_listener(std::rc::Rc::new(move || {
            p.update_background_badges(d.background_badges());
        }));
    }
    {
        let d = declarative.clone();
        plugins.set_stop_hook(std::rc::Rc::new(move |id| {
            d.stop_plugin(id);
        }));
    }
    ui.on_decl_core_event({
        let d = declarative.clone();
        move |topic, payload| {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&payload) {
                d.forward_core_event(&topic, &val);
            }
        }
    });
    let logs = crate::workbench_logs::Controller::install(
        &ui,
        services.clone(),
        runtime.clone(),
        jobs.clone(),
    );
    let migration = crate::workbench_migration::Controller::install(&ui,services.clone(),runtime.clone(),jobs.clone(),logs.clone(),legacy_logs,glass.clone(),background.clone());
    if let Err(e) = profiles(&ui, &services).and_then(|_| preferences(&ui, &services)) {
        ui.set_error(e.to_string().into());
    }
    device_state(&ui, &services.devices.snapshot(), &pending);
    ui.on_new_device({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                fill(&ui, None);
            }
        }
    });
    ui.on_select_device({
        let weak = ui.as_weak();
        let services = services.clone();
        move |id| {
            if let Some(ui) = weak.upgrade() {
                match services.profiles.lock().unwrap().read() {
                    Ok(data) => fill(&ui, data.devices.iter().find(|p| p.id == id.as_str())),
                    Err(e) => ui.set_error(e.to_string().into()),
                }
            }
        }
    });
    let quick_previous=std::rc::Rc::new(std::cell::RefCell::new(None::<DeviceDraft>));
    ui.on_select_found({
        let weak=ui.as_weak();let services=services.clone();let previous=quick_previous.clone();
        move|host|{if let Some(ui)=weak.upgrade(){
            if ui.get_busy()||ui.get_connected()||ui.get_quick_open(){return;}
            debug_log::info("discovery", &format!("select_found host={host} discovering={}", ui.get_discovering()));
            let data_result={services.profiles.lock().unwrap().read()};
            match data_result{
                Ok(data)=>{*previous.borrow_mut()=Some(DeviceDraft::capture(&ui));let saved=data.devices.iter().find(|p|p.host==host.as_str()&&p.port==22);let direct=saved.is_some_and(|p|p.encrypted_secret.is_some()||p.auth_method==AuthMethod::Key);fill(&ui,saved);if saved.is_none(){ui.set_host(host);}ui.set_quick_candidate(true);
                    if direct{ui.invoke_connect_device();if !ui.get_busy()&&!ui.get_error().is_empty(){ui.set_quick_open(true);}}else{ui.set_quick_open(true);}
                }
                Err(e)=>{debug_log::error("discovery", &format!("read profiles failed: {e:#}"));ui.set_error(e.to_string().into());}
            }
        }}
    });
    ui.on_quick_submit({let weak=ui.as_weak();move||{if let Some(ui)=weak.upgrade(){
        if ui.get_busy()||ui.get_dialog_kind()!=0{return;}
        if let Err(error)=form(&ui).and_then(|p|p.validate()){ui.set_error(error.to_string().into());return;}
        let secret=ui.get_password();ui.invoke_connect_device();if ui.get_quick_open(){ui.set_password(secret);}
    }}});
    ui.on_quick_cancel({let weak=ui.as_weak();let previous=quick_previous.clone();move||{if let Some(ui)=weak.upgrade(){
        if ui.get_busy(){ui.invoke_disconnect_device();}ui.set_quick_candidate(false);ui.set_quick_open(false);if let Some(draft)=previous.borrow_mut().take(){draft.restore(&ui);}
    }}});
    ui.on_quick_finished({let weak=ui.as_weak();let previous=quick_previous.clone();move||{if let Some(ui)=weak.upgrade(){ui.set_quick_candidate(false);ui.set_quick_open(false);ui.set_password("".into());previous.borrow_mut().take();}}});
    ui.on_choose_key({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let result = ui
                    .window()
                    .with_winit_window(|window| {
                        rfd::FileDialog::new().set_parent(window).pick_file()
                    })
                    .flatten();
                if let Some(path) = result {
                    ui.set_key_path(path.to_string_lossy().as_ref().into());
                }
            }
        }
    });
    ui.on_save_device({
        let weak = ui.as_weak();
        let services = services.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                let secret = Zeroizing::new(ui.get_password().to_string());
                match form(&ui).and_then(|p| services.save_profile(p, &secret)) {
                    Ok(saved) => {
                        fill(&ui, Some(&saved));
                        ui.invoke_notify("设备配置已保存".into());
                        let _ = profiles(&ui, &services);
                    }
                    Err(e) => ui.set_error(e.to_string().into()),
                }
            }
        }
    });
    let operation = Arc::new(AtomicU64::new(0));
    ui.on_connect_device({
        let weak = ui.as_weak();
        let services = services.clone();
        let runtime = runtime.clone();
        let pending = pending.clone();
        let ids = request_id.clone();
        let jobs = jobs.clone();
        let operation = operation.clone();
        let disconnect_notices = disconnect_notices.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let secret = Zeroizing::new(ui.get_password().to_string());
            let profile = match form(&ui).and_then(|p| services.save_profile(p, &secret)) {
                Ok(p) => p,
                Err(e) => {
                    ui.set_error(e.to_string().into());
                    return;
                }
            };
            fill(&ui, Some(&profile));
            // A failed attempt may be retried without retyping a non-persisted
            // secret. It stays in this form only, and is cleared on success.
            ui.set_password(secret.as_str().into());
            let _ = profiles(&ui, &services);
            start_connect(
                &ui,
                &weak,
                &services,
                &runtime,
                &pending,
                &ids,
                &jobs,
                &operation,
                &disconnect_notices,
                profile,
                secret,
                false,
            );
        }
    });
    ui.on_disconnect_device({
        let weak = ui.as_weak();
        let services = services.clone();
        let runtime = runtime.clone();
        let jobs = jobs.clone();
        let pending = pending.clone();
        let operation = operation.clone();
        let disconnect_notices = disconnect_notices.clone();
        move || {
            operation.fetch_add(1, Ordering::SeqCst);
            pending.lock().unwrap().take();
            disconnect_notices.lock().unwrap().clear_all();
            if let Some(ui) = weak.upgrade() {
                if ui.get_dialog_kind() == 22 {
                    ui.set_dialog_kind(0);
                }
            }
            let service = services.clone();
            jobs.lock().unwrap().push(runtime.spawn(async move {
                service.disconnect().await;
            }));
        }
    });
    ui.on_dialog_closed({
        let weak = ui.as_weak();
        let notices = disconnect_notices.clone();
        let latest = generation.clone();
        move || {
            let notices = notices.clone();
            let latest = latest.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                try_present_disconnect(&ui, &notices, &latest);
            });
        }
    });
    ui.on_ai_step_turn({
        let weak = ui.as_weak();
        move |cur, dir| {
            let Some(ui) = weak.upgrade() else { return -1 };
            let feed = ui.get_ai_feed();
            let kinds: Vec<i32> = (0..feed.row_count())
                .filter_map(|i| feed.row_data(i).map(|item| item.kind))
                .collect();
            step_user_turn(&kinds, cur, dir)
        }
    });
    let remove = Arc::new(Mutex::new(None::<String>));
    ui.on_remove_device({
        let weak = ui.as_weak();
        let remove = remove.clone();
        let services = services.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                let profile = match services.profiles.lock().unwrap().read() {
                    Ok(data) => data
                        .devices
                        .into_iter()
                        .find(|p| p.id == ui.get_selected_id().as_str()),
                    Err(e) => {
                        ui.set_error(e.to_string().into());
                        return;
                    }
                };
                let Some(profile) = profile else { return };
                *remove.lock().unwrap() = Some(profile.id.clone());
                ui.set_dialog_title("移除设备配置".into());
                ui.set_dialog_message(
                    format!(
                        "{}\n{}\n{}",
                        text("仅移除本机连接配置，是否继续？", ui.get_english()),
                        profile.name,
                        profile.address()
                    )
                    .into(),
                );
                ui.set_dialog_kind(1);
            }
        }
    });
    ui.on_respond({
        let weak = ui.as_weak();
        let pending = pending.clone();
        let remove = remove.clone();
        let services = services.clone();
        let runtime = runtime.clone();
        let jobs = jobs.clone();
        let logs = logs.clone();
        let terminal = terminal.clone();
        let files=files.clone();
        let background=background.clone();
        let system=system.clone();
        let migration=migration.clone();
        let updater=updater.clone();
        let plugins=plugins.clone();
        let disconnect_notices = disconnect_notices.clone();
        let ids = request_id.clone();
        let operation = operation.clone();
        move |accepted| {
            if let Some(ui) = weak.upgrade() {
                let kind = ui.get_dialog_kind();
                if kind == 23 {
                    ui.set_dialog_kind(0);
                    ui.invoke_ai_respond_permission_mode(accepted);
                    return;
                }
                if kind == 22 {
                    ui.set_dialog_kind(0);
                    let notice = disconnect_notices.lock().unwrap().take_active();
                    if accepted {
                        let resolved = match services.profiles.lock().unwrap().read() {
                            Ok(data) => resolve_saved_profile(
                                &data.devices,
                                notice.as_ref().map(|n| n.device_id.as_str()),
                            )
                            .map_err(str::to_owned),
                            Err(e) => Err(e.to_string()),
                        };
                        match resolved {
                            Ok(profile) => {
                                fill(&ui, Some(&profile));
                                if profile_needs_password_input(&profile) {
                                    reveal_device_error(
                                        &ui,
                                        "请输入设备登录密码，或勾选使用已保存的密码。",
                                    );
                                } else {
                                    start_connect(
                                        &ui,
                                        &weak,
                                        &services,
                                        &runtime,
                                        &pending,
                                        &ids,
                                        &jobs,
                                        &operation,
                                        &disconnect_notices,
                                        profile,
                                        Zeroizing::new(String::new()),
                                        true,
                                    );
                                }
                            }
                            Err(err) => {
                                reveal_device_error(&ui, &err);
                            }
                        }
                    }
                    return;
                }
                if kind==21{ui.set_dialog_kind(0);return;}
                if kind==20{plugins.respond_import(accepted);return;}
                if kind==19{ui.set_dialog_kind(0);return;}
                if kind==18{plugins.respond(accepted);return;}
                if kind==17{ui.set_dialog_kind(0);if accepted{let _=slint::quit_event_loop();}return;}
                if kind==16{ui.invoke_terminal_program_response(accepted);return;}
                if kind==15{files.respond_folder(accepted);return;}
                if kind==13{updater.respond(accepted);return;}
                if kind==12{ui.invoke_material_response(accepted);return;}
                if kind==10||kind==11{migration.respond(accepted);return;}
                if kind==8{background.respond(accepted);return;}
                if kind==9{system.respond(accepted);return;}
                ui.set_dialog_kind(0);
                if kind==6||kind==7{files.respond(accepted);}
                else if kind == 4 || kind == 5 {
                    terminal.respond(accepted);
                } else if kind == 3 {
                    logs.respond(accepted);
                } else if kind == 2 {
                    if let Some((_, sender)) = pending.lock().unwrap().take() {
                        let _ = sender.send(accepted);
                    }
                } else if kind == 1 {
                    if let Some(id) = remove.lock().unwrap().take() {
                        if accepted {
                            let service = services.clone();
                            let weak = weak.clone();
                            jobs.lock().unwrap().push(runtime.spawn(async move {
                                let result = service.remove_profile(&id).await;
                                let _ = weak.upgrade_in_event_loop(move |ui| match result {
                                    Ok(()) => {
                                        fill(&ui, None);
                                        let _ = profiles(&ui, &service);
                                    }
                                    Err(e) => ui.set_error(e.to_string().into()),
                                });
                            }));
                        }
                    }
                }
            }
        }
    });
    ui.on_discover({
        let services = services.clone();
        let runtime = runtime.clone();
        move || {
            debug_log::info("discovery", "start LAN scan");
            let _entered = runtime.enter();
            services.discovery.start();
        }
    });
    ui.on_cancel_discovery({
        let services = services.clone();
        move || {
            debug_log::info("discovery", "cancel LAN scan");
            services.discovery.cancel()
        }
    });
    ui.on_set_language({
        let weak = ui.as_weak();
        let services = services.clone();
        let pending = pending.clone();
        let logs = logs.clone();
        move |index| {
            if let Some(ui) = weak.upgrade() {
                ui.set_settings_error("".into());
                match services
                    .preferences
                    .lock()
                    .unwrap()
                    .save_language(if index == 1 {
                        Language::English
                    } else {
                        Language::Chinese
                    }) {
                    Ok(_) => {
                        ui.set_english(index == 1);
                        device_state(&ui, &services.devices.snapshot(), &pending);
                        logs.render(&ui);
                        ui.invoke_terminal_reload();
                    }
                    Err(e) => ui.set_settings_error(e.to_string().into()),
                }
            }
        }
    });
    ui.on_set_theme({
        let weak = ui.as_weak();
        let services = services.clone();
        move |index| {
            if let Some(ui) = weak.upgrade() {
                ui.set_settings_error("".into());
                match services
                    .preferences
                    .lock()
                    .unwrap()
                    .save_theme(match index {
                        1 => Theme::Green,
                        2 => Theme::Graphite,
                        _ => Theme::Blue,
                    }) {
                    Ok(_) => ui.set_theme(index),
                    Err(e) => ui.set_settings_error(e.to_string().into()),
                }
            }
        }
    });
    ui.on_decl_toggle_fullscreen({
        let weak = ui.as_weak();
        move |enter| {
            if let Some(ui) = weak.upgrade() {
                ui.set_decl_video_fullscreen(enter);
            }
        }
    });
    ui.on_fullscreen({
        let weak = ui.as_weak();
        let desktop = desktop.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_dialog_kind() == 0 && !ui.get_migration_busy() {
                    if ui.get_decl_video_fullscreen() {
                        ui.invoke_decl_toggle_fullscreen(false);
                        return;
                    }
                    if ui.get_desktop_expanded() { desktop.expand(false); return; }
                    let full = !ui.window().is_fullscreen();
                    ui.window().set_fullscreen(full);
                    ui.set_window_is_fullscreen(full);
                }
            }
        }
    });
    ui.window().on_winit_window_event({
        use slint::winit_030::{
            winit::{
                event::{ElementState, WindowEvent},
                keyboard::{Key, NamedKey},
            },
            EventResult,
        };
        let weak = ui.as_weak();
        let logs = logs.clone();
        let desktop = desktop.clone();
        let files = files.clone();
        let material = material.clone();
        let occluded = std::cell::Cell::new(false);
        let local_keys = std::cell::RefCell::new(std::collections::HashSet::new());
        move |window, event| {
            if let Some(ui) = weak.upgrade() {
                if let WindowEvent::Focused(focused)=event{ui.set_native_focused(*focused);}
                if matches!(event,WindowEvent::Focused(true)|WindowEvent::ThemeChanged(_)){ui.invoke_material_refresh();}
                if matches!(event, WindowEvent::Focused(false)) { local_keys.borrow_mut().clear(); }
                if let WindowEvent::KeyboardInput { event, .. } = event {
                    if local_keys.borrow().contains(&event.physical_key) {
                        if event.state==ElementState::Released { local_keys.borrow_mut().remove(&event.physical_key); }
                        return EventResult::PreventDefault;
                    }
                    if event.state == ElementState::Pressed
                        && !event.repeat
                        && !ui.get_secondary_overlay_open()
                    {
                        if matches!(&event.logical_key, Key::Named(NamedKey::F11))
                            || (matches!(&event.logical_key, Key::Named(NamedKey::Escape))
                                && (ui.get_desktop_expanded()||ui.get_decl_video_fullscreen()||window.is_fullscreen())
                                && !ui.get_terminal_completion_active()
                                && !ui.get_desktop_tools_open()
                                && !ui.get_terminal_actions_open()
                                && !ui.get_ai_session_menu_open()
                                && !ui.get_context_menu_open()
                                && !ui.get_select_popup_open())
                        {
                            local_keys.borrow_mut().insert(event.physical_key);
                            ui.invoke_fullscreen();
                            return EventResult::PreventDefault;
                        }
                    }
                }
                desktop.window_event(event);
                files.window_event(window, event);
                if let WindowEvent::Resized(size) = event { desktop.record_layout("resize",size.width,size.height); }
                if let WindowEvent::Occluded(hidden) = event {
                    occluded.set(*hidden);
                }
                if matches!(event, WindowEvent::Occluded(_) | WindowEvent::Resized(_)) {
                    let hidden = occluded.get()
                        || window
                            .with_winit_window(|w| w.is_minimized() == Some(true))
                            .unwrap_or(false);
                    if hidden != ui.get_native_hidden() {
                        ui.set_native_hidden(hidden);
                        logs.visibility(hidden);
                        desktop.visibility(hidden);
                        material.visibility(hidden);
                    }
                    ui.set_window_is_fullscreen(window.is_fullscreen());
                    #[cfg(windows)]
                    crate::windows_chrome::sync_maximized(&ui);
                }
            }
            EventResult::Propagate
        }
    });
    ui.on_set_appearance({
        let weak = ui.as_weak();
        let services = services.clone();
        move |index| {
            if let Some(ui) = weak.upgrade() {
                ui.set_settings_error("".into());
                match services
                    .preferences
                    .lock()
                    .unwrap()
                    .save_appearance(match index {
                        1 => Appearance::Dark,
                        2 => Appearance::System,
                        _ => Appearance::Light,
                    }) {
                    Ok(_) => ui.set_appearance(index),
                    Err(e) => ui.set_settings_error(e.to_string().into()),
                }
            }
        }
    });
    ui.on_set_environment({
        let weak = ui.as_weak();
        let services = services.clone();
        move |index| {
            if let Some(ui) = weak.upgrade() {
                ui.set_settings_error("".into());
                let source = if index == 1 {
                    EnvironmentSource::Board
                } else {
                    EnvironmentSource::Computer
                };
                match services
                    .preferences
                    .lock()
                    .unwrap()
                    .save_environment_source(source)
                {
                    Ok(_) => {
                        services.devices.set_environment_source(source);
                        ui.set_environment_source(index)
                    }
                    Err(e) => ui.set_settings_error(e.to_string().into()),
                }
            }
        }
    });
    ui.on_set_desktop_mode({
        let weak = ui.as_weak();
        let services = services.clone();
        move |index| {
            if let Some(ui) = weak.upgrade() {
                ui.set_settings_error("".into());
                let mode = match index {
                    1 => portcanvas_core::desktop_settings::DesktopMode::Clear,
                    2 => portcanvas_core::desktop_settings::DesktopMode::Economy,
                    _ => portcanvas_core::desktop_settings::DesktopMode::Smooth,
                };
                match services.preferences.lock().unwrap().save_desktop_mode(mode) {
                    Ok(_) => ui.set_desktop_mode(index),
                    Err(e) => {
                        ui.set_settings_error(e.to_string().into());
                        if ui.get_page() == 5 { ui.set_desktop_error(text(&e.to_string(),ui.get_english()).into()); }
                    }
                }
            }
        }
    });
    ui.on_save_log_limit({
        let weak = ui.as_weak();
        let services = services.clone();
        let runtime = runtime.clone();
        let jobs = jobs.clone();
        move |value| {
            let value = if value.trim().is_empty() {
                Ok(None)
            } else {
                value
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .and_then(|n| n.checked_mul(1024 * 1024))
                    .map(Some)
                    .ok_or_else(|| {
                        anyhow::anyhow!("日志上限应为 16–1048576 MiB，留空表示不设上限。")
                    })
            };
            match value {
                Err(e) => {
                    let _ =
                        weak.upgrade_in_event_loop(move |ui| ui.set_settings_error(e.to_string().into()));
                }
                Ok(bytes) => {
                    let service = services.clone();
                    let weak = weak.clone();
                    jobs.lock().unwrap().push(runtime.spawn(async move {
                        let result = service.logs.set_max_bytes(bytes).await;
                        let _ = weak.upgrade_in_event_loop(move |ui| match result {
                            Ok(_) => {ui.set_settings_error("".into());ui.invoke_notify("日志上限已保存".into());}
                            Err(e) => ui.set_settings_error(e.to_string().into()),
                        });
                    }));
                }
            }
        }
    });
    if ui.get_selected_id().is_empty() {
        if let Ok(data)=services.profiles.lock().unwrap().read(){if let Some(first)=data.devices.first(){fill(&ui,Some(first));}}
    }
    #[cfg(windows)] let result = ui.run();
    #[cfg(target_os="macos")] let result = {ui.show()?;slint::run_event_loop_until_quit()};
    services.quitting.store(true,Ordering::SeqCst);
    if let Some(assistant) = assistant {
        assistant.shutdown();
    }
    migration.shutdown();
    pending.lock().unwrap().take();
    let desktop_done=desktop.shutdown();
    terminal.shutdown();
    files.shutdown();
    monitor.shutdown();
    plugins.shutdown();
    declarative.shutdown();
    system.shutdown();
    updater.shutdown();
    glass.shutdown();
    background.shutdown();
    material.shutdown();
    if let Some(done)=desktop_done {let _=runtime.block_on(async {tokio::time::timeout(std::time::Duration::from_secs(8),done.cancelled()).await});}
    runtime.block_on(services.shutdown());
    jobs.lock().unwrap().append(&mut assistant_jobs.lock().unwrap());
    for job in jobs.lock().unwrap().drain(..) {
        runtime.block_on(job)?;
    }
    desktop.finish_shutdown();
    if let Some(path) = std::env::var_os("PORTCANVAS_WORKBENCH_REPORT") {
        std::fs::write(
            path,
            serde_json::to_vec_pretty(
                &serde_json::json!({"profiles":services.profiles.lock().unwrap().read()?.devices.len(),"language":ui.get_english(),"appearance":ui.get_appearance(),"theme":ui.get_theme(),"logs":logs.report(),"files":files.report(),"desktop":desktop.report(),"declarative":declarative.report(),"monitor":monitor.report(),"plugins":plugins.report(),"background":background.report(),"glass":glass.report(),"material":material.report(),"terminalVisible":ui.get_terminal_visible(),"system":system.report(),"migration":migration.report(),"ssh":services.devices.snapshot()["ssh"]}),
            )?,
        )?;
    }
    result?;
    Ok(())
}

#[cfg(test)]
mod round13_tests {
    use super::*;
    use portcanvas_native_probe::{
        glass_model::Rect,
        liquid_physics::{
            sample_overlay_luma_color, sample_overlay_luma_rgba, sample_surface_luma_color,
            sample_surface_luma_rgba, AdaptiveInkState,
        },
    };

    fn sample_profile(id: &str, name: &str) -> Profile {
        Profile {
            id: id.into(),
            name: name.into(),
            host: "192.168.1.10".into(),
            port: 22,
            username: "bcsh".into(),
            display: ":0".into(),
            xauthority: String::new(),
            auth_method: AuthMethod::Password,
            private_key_path: String::new(),
            remember_password: false,
            encrypted_secret: None,
        }
    }

    #[test]
    fn resolve_saved_profile_requires_exact_disconnected_id() {
        let devices = vec![sample_profile("dev-a", "A"), sample_profile("dev-b", "B")];
        assert!(resolve_saved_profile(&devices, None).is_err());
        assert!(resolve_saved_profile(&devices, Some("")).is_err());
        assert!(resolve_saved_profile(&devices, Some("missing")).is_err());
        let found = resolve_saved_profile(&devices, Some("dev-a")).expect("must match dev-a");
        assert_eq!(found.id, "dev-a");
        assert_eq!(found.name, "A");
    }

    #[test]
    fn disconnect_notice_queues_behind_blocking_modal_and_clears_on_stale_or_new_connect() {
        let mut notices = DisconnectNotices::default();
        let n1 = PendingDisconnect {
            generation: 5,
            device_id: "dev-a".into(),
            device_name: "Robot A".into(),
            reason: "SSH 保活超时，设备未响应。".into(),
        };
        notices.queue(n1.clone());
        // ColorPicker (14) and folder dialog (15) defer presentation without dropping the notice.
        assert!(notices.take_ready(14, 5).is_none());
        assert!(notices.take_ready(15, 5).is_none());
        // Once the modal closes (dialog_kind == 0), the cached disconnect notice is shown.
        let shown = notices.take_ready(0, 5).expect("queued notice must surface when modal closes");
        assert_eq!(shown, n1);
        assert_eq!(notices.take_active(), Some(n1));

        // Stale disconnect from an older generation is discarded after a newer connection state.
        notices.queue(PendingDisconnect {
            generation: 6,
            device_id: "dev-a".into(),
            device_name: "Robot A".into(),
            reason: "SSH 连接被重置。".into(),
        });
        assert!(notices.take_ready(0, 7).is_none());
        assert!(notices.take_ready(0, 6).is_none());

        // Starting a new connection or manual disconnect clears queued and active notices.
        notices.queue(PendingDisconnect {
            generation: 8,
            device_id: "dev-a".into(),
            device_name: "Robot A".into(),
            reason: "SSH 连接被重置。".into(),
        });
        notices.clear_all();
        assert!(notices.take_ready(0, 8).is_none());
        assert!(notices.take_active().is_none());
    }

    #[test]
    fn step_user_turn_navigates_only_user_messages() {
        // User turns at indices 0, 3, 6; assistant/tool items in between.
        let kinds = [0, 1, 2, 0, 3, 1, 0, 1];
        assert_eq!(step_user_turn(&kinds, -1, 0), 6); // End / initial focus -> last user turn
        assert_eq!(step_user_turn(&kinds, -2, 0), 0); // Home -> first user turn
        assert_eq!(step_user_turn(&kinds, 6, -1), 3);
        assert_eq!(step_user_turn(&kinds, 3, -1), 0);
        assert_eq!(step_user_turn(&kinds, 0, -1), 0); // Clamped at first user turn
        assert_eq!(step_user_turn(&kinds, 0, 1), 3);
        assert_eq!(step_user_turn(&kinds, 3, 1), 6);
        assert_eq!(step_user_turn(&kinds, 6, 1), 6); // Clamped at last user turn
        assert_eq!(step_user_turn(&[1, 2, 3], -1, 0), -1); // No user turns
    }

    #[test]
    fn fixed_50_percent_float_polarity_diverges_from_zero_percent_work_on_mid_gray_dark_theme() {
        let now = std::time::Instant::now();
        let mid_gray = [153u8, 153, 153]; // #999999
        let dark_tint = [28u8, 32, 38];
        let (work_m, work_bf) = sample_surface_luma_color(mid_gray, dark_tint, 0.0);
        let (float_m, float_bf) =
            sample_overlay_luma_color(mid_gray, dark_tint, 0.0, [0, 0, 0], 0.0, false);
        let work_on_dark = AdaptiveInkState::new(false).update(work_m, work_bf, true, now);
        let float_on_dark = AdaptiveInkState::new(false).update(float_m, float_bf, true, now);
        assert!(!work_on_dark, "0% main glass over #999999 uses dark ink");
        assert!(
            float_on_dark,
            "50% dark-tinted Slot 2 floater over #999999 must switch to light ink"
        );
    }

    #[test]
    fn profile_needs_password_input_flags_unremembered_password_profiles_only() {
        let mut p = sample_profile("dev-a", "A");
        assert!(profile_needs_password_input(&p));

        p.remember_password = true;
        assert!(profile_needs_password_input(&p));

        p.encrypted_secret = Some("sealed".into());
        assert!(!profile_needs_password_input(&p));

        p.auth_method = AuthMethod::Key;
        p.remember_password = false;
        p.encrypted_secret = None;
        assert!(!profile_needs_password_input(&p));
    }

    #[test]
    fn simultaneous_top_dark_preview_and_bottom_light_scroll_btn_get_opposite_polarities() {
        let now = std::time::Instant::now();
        let (w, h) = (120u32, 80u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            let rgb = if y < h / 2 { [6u8, 8, 12] } else { [248u8, 250, 254] };
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        let light_tint = [248u8, 251, 255];
        let dark_tint = [27u8, 30, 36];
        let win = (1200.0_f32, 800.0_f32);
        let crop = [0.0, 0.0, 1.0, 1.0];
        let top_preview = Rect { x: 860.0, y: 120.0, width: 300.0, height: 84.0 };
        let bottom_btn = Rect { x: 1158.0, y: 690.0, width: 34.0, height: 34.0 };

        // 1) Independent per-region sampling on clear 0% glass over top-black / bottom-white split
        //    must produce opposite polarities (top -> light ink, bottom -> charcoal ink).
        let (top_surf_m, top_surf_bf) = sample_surface_luma_rgba(
            &rgba,
            (w, h),
            crop,
            win,
            top_preview,
            light_tint,
            0.0,
            0.0,
        );
        let (bot_surf_m, bot_surf_bf) = sample_surface_luma_rgba(
            &rgba,
            (w, h),
            crop,
            win,
            bottom_btn,
            light_tint,
            0.0,
            0.0,
        );
        assert!(
            AdaptiveInkState::new(false).update(top_surf_m, top_surf_bf, true, now),
            "top region over black half must use light ink"
        );
        assert!(
            !AdaptiveInkState::new(false).update(bot_surf_m, bot_surf_bf, true, now),
            "bottom region over white half must use dark ink"
        );

        // 2) v2.3.0 fixed 50% card overlays (`0.5849` dark #252931): both rects still sample
        //    strictly independent region luminances (`bot_m > top_m * 4`), while the raised dark
        //    card tint keeps dark-theme floating surfaces authentically smoked obsidian (white ink).
        let (top_m, top_bf) = sample_overlay_luma_rgba(
            &rgba,
            (w, h),
            crop,
            win,
            top_preview,
            dark_tint,
            0.0,
            [0, 0, 0],
            0.0,
            false,
        );
        let (bot_m, bot_bf) = sample_overlay_luma_rgba(
            &rgba,
            (w, h),
            crop,
            win,
            bottom_btn,
            dark_tint,
            0.0,
            [0, 0, 0],
            0.0,
            false,
        );
        assert!(
            bot_m > top_m * 4.0,
            "independent floating rects must sample distinct backdrop regions (top={top_m:.3}, bot={bot_m:.3})"
        );
        assert!(
            AdaptiveInkState::new(false).update(top_m, top_bf, true, now),
            "top dark card-50% preview over black half must use light ink"
        );
        assert!(
            AdaptiveInkState::new(false).update(bot_m, bot_bf, true, now),
            "bottom dark card-50% scroll button stays smoked obsidian with light ink"
        );
    }

    #[test]
    fn macos_quit_confirm_ignores_passive_update_check_but_guards_active_download() {
        assert!(!super::should_confirm_macos_quit(false, false, false, "", false, false));
        assert!(!super::should_confirm_macos_quit(false, false, false, "checking", false, false));
        assert!(!super::should_confirm_macos_quit(false, false, false, "available", false, false));
        assert!(super::should_confirm_macos_quit(false, false, false, "downloading", false, false));
        assert!(super::should_confirm_macos_quit(true, false, false, "checking", false, false));
        assert!(super::should_confirm_macos_quit(false, true, false, "", false, false));
        assert!(super::should_confirm_macos_quit(false, false, true, "", false, false));
        assert!(super::should_confirm_macos_quit(false, false, false, "", true, false));
        assert!(super::should_confirm_macos_quit(false, false, false, "", false, true));
    }
}

#[cfg(any(target_os = "macos", test))]
fn should_confirm_macos_quit(
    connected: bool,
    busy: bool,
    file_mutating: bool,
    update_phase: &str,
    bg_busy: bool,
    migration_busy: bool,
) -> bool {
    connected
        || busy
        || file_mutating
        || update_phase == "downloading"
        || bg_busy
        || migration_busy
}

#[cfg(all(test, windows))]
mod windows_font_tests {
    #[test]
    fn windows_system_ui_font_and_fallbacks_cover_mixed_ascii_and_fullwidth_cjk() {
        let os_font = i_slint_renderer_femtovg::register_windows_system_ui_font()
            .expect("Windows NONCLIENTMETRICSW.lfMessageFont must resolve");
        let sample = "输入 API Key（本机 Ollama 可留空）：设备连接与管理，测试。1024 MiB";
        i_slint_renderer_femtovg::verify_windows_ui_glyphs(&os_font, sample)
            .expect("OS default UI font must render mixed ASCII + fullwidth CJK without tofu");
        i_slint_renderer_femtovg::verify_windows_ui_glyphs("Segoe UI", sample)
            .expect("Segoe UI + registered fallbacks must cover fullwidth CJK punctuation");
        i_slint_renderer_femtovg::verify_windows_ui_glyphs("Consolas", sample)
            .expect("Consolas + registered fallbacks must cover fullwidth CJK punctuation");
    }
}

#[cfg(all(test, windows))]
mod phase2_control_tests {
    use slint::{
        platform::{PointerEventButton, WindowEvent},
        ComponentHandle, LogicalPosition, LogicalSize, ModelRc, SharedString, VecModel,
    };
    use std::{
        cell::Cell,
        rc::Rc,
    };

    slint::slint! {
        import {AppColors} from "action_button.slint";
        import {LiquidSlider} from "liquid_slider.slint";
        import {LiquidSwitch} from "liquid_switch.slint";
        import {SegmentedChoice} from "settings_controls.slint";
        import {SelectPopup, SelectPopupHost} from "select_popup.slint";

        export component CancelHarness inherits Window {
            width: 320px;
            height: 220px;
            in-out property <float> slider-value: 30;
            in-out property <int> seg-index: 0;
            in-out property <bool> switch-checked: false;
            in-out property <int> modal-mask: 1;
            in property <[string]> seg-model: ["A", "B", "C"];
            out property <bool> slider-holding: slider.is-holding;
            out property <bool> slider-dragging: slider.is-dragging;
            out property <float> slider-morph: slider.active-morph;
            out property <bool> seg-holding: seg.is-holding;
            out property <bool> seg-dragging: seg.is-dragging;
            out property <float> seg-morph: seg.active-morph;
            out property <bool> switch-holding: sw.is-holding;
            out property <bool> switch-dragging: sw.is-dragging;
            out property <float> switch-morph: sw.active-morph;
            out property <bool> popup-open: SelectPopup.opened;
            callback slider-released(float);
            callback seg-selected(int);
            callback switch-toggled();
            public function open-select-popup() {
                SelectPopup.model = ["Opt A", "Opt B"];
                SelectPopup.anchor-x = 16px;
                SelectPopup.anchor-y = 16px;
                SelectPopup.anchor-width = 140px;
                SelectPopup.anchor-height = 32px;
                SelectPopup.current = 0;
                SelectPopup.opened = true;
            }
            changed modal-mask => { SelectPopup.opened = false; }
            init => { AppColors.motion = false; }

            slider:= LiquidSlider {
                x: 0px; y: 10px; width: 320px; height: 38px;
                minimum: 0; maximum: 100; step: 1;
                value <=> root.slider-value;
                released(v) => { root.slider-released(v); }
            }
            seg:= SegmentedChoice {
                x: 0px; y: 64px; width: 320px; height: 38px;
                model: root.seg-model;
                current-index: root.seg-index;
                selected(i) => { root.seg-index = i; root.seg-selected(i); }
            }
            sw:= LiquidSwitch {
                x: 16px; y: 120px; width: 54px; height: 34px;
                checked <=> root.switch-checked;
                toggled => { root.switch-toggled(); }
            }
            SelectPopupHost {
                x: 0px; y: 0px; width: 320px; height: 220px;
            }
        }
    }

    #[test]
    fn slider_and_segmented_choice_roll_back_cleanly_on_other_cancel() {
        crate::run_on_slint_test_thread(|| {
            let harness = CancelHarness::new().expect("harness window");
            harness.set_seg_model(ModelRc::new(VecModel::from(vec![
                SharedString::from("A"),
                SharedString::from("B"),
                SharedString::from("C"),
            ])));
            let released = Rc::new(Cell::new(0usize));
            let selected = Rc::new(Cell::new(0usize));
            let toggled = Rc::new(Cell::new(0usize));
            {
                let released = released.clone();
                harness.on_slider_released(move |_| released.set(released.get() + 1));
            }
            {
                let selected = selected.clone();
                harness.on_seg_selected(move |_| selected.set(selected.get() + 1));
            }
            {
                let toggled = toggled.clone();
                harness.on_switch_toggled(move || toggled.set(toggled.get() + 1));
            }
            let win = harness.window();
            win.dispatch_event(WindowEvent::Resized {
                size: LogicalSize::new(320.0, 220.0),
            });

            // 1) LiquidSlider: left press -> drag move -> PointerExited (emits Other+Cancel in i-slint-core)
            assert_eq!(harness.get_slider_value(), 30.0);
            win.dispatch_event(WindowEvent::PointerPressed {
                position: LogicalPosition::new(110.0, 29.0),
                button: PointerEventButton::Left,
            });
            assert!(harness.get_slider_holding(), "slider must enter holding on left down");
            win.dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(240.0, 29.0),
            });
            assert!(harness.get_slider_dragging(), "slider must enter dragging on move");
            assert!(harness.get_slider_value() > 60.0, "slider value should preview during drag");
            win.dispatch_event(WindowEvent::PointerExited);
            assert_eq!(harness.get_slider_value(), 30.0, "Other+Cancel must restore pre-drag value");
            assert!(!harness.get_slider_holding(), "holding must clear on Other+Cancel");
            assert!(!harness.get_slider_dragging(), "dragging must clear on Other+Cancel");
            assert_eq!(harness.get_slider_morph(), 0.0, "lens must retract to static on Other+Cancel");
            assert_eq!(released.get(), 0, "Other+Cancel must not commit released callback");

            // 2) SegmentedChoice: left press -> drag across segments -> PointerExited (Other+Cancel)
            assert_eq!(harness.get_seg_index(), 0);
            win.dispatch_event(WindowEvent::PointerPressed {
                position: LogicalPosition::new(40.0, 83.0),
                button: PointerEventButton::Left,
            });
            assert!(harness.get_seg_holding(), "segmented choice must enter holding on left down");
            win.dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(260.0, 83.0),
            });
            assert!(harness.get_seg_dragging(), "segmented choice must enter dragging on move");
            win.dispatch_event(WindowEvent::PointerExited);
            assert_eq!(harness.get_seg_index(), 0, "Other+Cancel must preserve original segment index");
            assert!(!harness.get_seg_holding(), "holding must clear on Other+Cancel");
            assert!(!harness.get_seg_dragging(), "dragging must clear on Other+Cancel");
            assert_eq!(harness.get_seg_morph(), 0.0, "lens must retract to static on Other+Cancel");
            assert_eq!(selected.get(), 0, "Other+Cancel must not commit selected callback");

            // 3) LiquidSwitch: drag past midpoint -> PointerExited (Other+Cancel) rolls back, then clean click toggles
            assert!(!harness.get_switch_checked());
            win.dispatch_event(WindowEvent::PointerPressed {
                position: LogicalPosition::new(28.0, 137.0),
                button: PointerEventButton::Left,
            });
            assert!(harness.get_switch_holding(), "switch must enter holding on left down");
            win.dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(62.0, 137.0),
            });
            assert!(harness.get_switch_dragging(), "switch must enter dragging on move");
            win.dispatch_event(WindowEvent::PointerExited);
            assert!(!harness.get_switch_checked(), "Other+Cancel must restore pre-drag switch state");
            assert!(!harness.get_switch_holding(), "switch holding must clear on Other+Cancel");
            assert!(!harness.get_switch_dragging(), "switch dragging must clear on Other+Cancel");
            assert_eq!(harness.get_switch_morph(), 0.0, "switch lens must retract on Other+Cancel");
            assert_eq!(toggled.get(), 0, "Other+Cancel must not fire toggled callback");

            // Clean click toggles checked and fires toggled once
            win.dispatch_event(WindowEvent::PointerPressed {
                position: LogicalPosition::new(40.0, 137.0),
                button: PointerEventButton::Left,
            });
            win.dispatch_event(WindowEvent::PointerReleased {
                position: LogicalPosition::new(40.0, 137.0),
                button: PointerEventButton::Left,
            });
            assert!(harness.get_switch_checked(), "clean click must toggle LiquidSwitch on");
            assert_eq!(toggled.get(), 1, "clean click must emit toggled exactly once");

            // 4) Nested modal bitmask transition (non-zero -> different non-zero) dismisses stale SelectPopup
            harness.invoke_open_select_popup();
            assert!(harness.get_popup_open(), "SelectPopup should open");
            harness.set_modal_mask(1 | 2);
            slint::platform::update_timers_and_animations();
            assert!(!harness.get_popup_open(), "nested modal mask transition (1 -> 3) must close stale SelectPopup");
        });
    }
}
