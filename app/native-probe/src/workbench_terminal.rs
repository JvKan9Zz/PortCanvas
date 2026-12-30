use crate::{
    workbench::text,
    workbench_ui::{CompletionRow, TerminalCell, TerminalTab, Workbench},
};
use anyhow::Context;
use portcanvas_core::{services::Services, terminal::TerminalService, terminal_pool::AI_TAB_KEY};
use portcanvas_native_probe::{
    terminal_editor::Reply,
    terminal_sessions::{key_bytes, Sessions},
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, sync::mpsc, task::JoinHandle};

struct Packet {
    service: TerminalService,
    device: String,
    key: String,
    id: u64,
    sequence: u64,
    bytes: Vec<u8>,
}
enum Input {
    Text(TerminalService, u64, String, Option<String>),
    Resize(TerminalService, u64, u32, u32),
}
struct PendingGuard {
    serial: i32,
    key: String,
    device: String,
    pane_id: u64,
    payload: String,
    draft: Option<String>,
}
pub struct Controller {
    weak: slint::Weak<Workbench>,
    self_weak: RefCell<Weak<Self>>,
    services: Arc<Services>,
    runtime: Arc<Runtime>,
    jobs: Arc<Mutex<Vec<JoinHandle<()>>>>,
    state: RefCell<Sessions>,
    tabs_model: Rc<VecModel<TerminalTab>>,
    cells_model: Rc<VecModel<TerminalCell>>,
    input: mpsc::Sender<Input>,
    packets: Arc<Mutex<VecDeque<Packet>>>,
    wake: Arc<AtomicBool>,
    input_stop: tokio_util::sync::CancellationToken,
    resize_timer: slint::Timer,
    render_timer: slint::Timer,
    open_timer: slint::Timer,
    reveal_timer: slint::Timer,
    reveal_pending: Cell<bool>,
    grid_dirty: Cell<bool>,
    last_grid_render: Cell<Option<Instant>>,
    pending: RefCell<Option<(String, String, bool)>>,
    guard_serial: Cell<i32>,
    pending_guard: RefCell<Option<PendingGuard>>,
    editor_focused: Cell<bool>,
    edit_revision: Cell<i32>,
}
impl Controller {
    pub fn assistant_preview(&self, generation: u64, tab: &str, terminal_id: u64) -> String {
        if self.services.devices.generation() != generation {
            return String::new();
        }
        self.state.borrow().panes.get(tab)
            .filter(|pane| pane.id == terminal_id && pane.stream == terminal_id && pane.phase == "connected")
            .map(|pane| pane.terminal.text())
            .unwrap_or_default()
    }

    pub fn assistant_ensure_ai_started(
        &self,
        generation: u64,
        reply: tokio::sync::oneshot::Sender<anyhow::Result<u64>>,
    ) {
        if self.services.devices.generation() != generation {
            let _ = reply.send(Err(anyhow::anyhow!("设备连接已变化。")));
            return;
        }
        let device = match self.services.devices.connection() {
            Ok(conn) => conn.profile.terminal_name(),
            Err(err) => {
                let _ = reply.send(Err(err));
                return;
            }
        };
        let service = match self.services.terminal.ensure_ai(Some(&device)) {
            Ok(service) => service,
            Err(err) => {
                let _ = reply.send(Err(err));
                return;
            }
        };
        // Reload tab catalog in place without opening the right terminal drawer or changing active tab.
        self.reload();
        let snap = service.snapshot();
        if snap["phase"] == "connected" && snap["generation"] == generation {
            if let Some(id) = snap["id"].as_u64() {
                let _ = reply.send(Ok(id));
                return;
            }
        }
        let (cols, rows) = self.state.borrow().dimensions();
        let key = portcanvas_core::terminal_pool::AI_TAB_KEY.to_owned();
        let packets = self.packets.clone();
        let wake = self.wake.clone();
        let sink_ui = self.weak.clone();
        let ack = service.clone();
        let dev_for_sink = device.clone();
        let sink = Arc::new(move |frame: Vec<u8>| {
            anyhow::ensure!(frame.len() >= 16, "终端数据帧无效。");
            let id = u64::from_le_bytes(frame[..8].try_into()?);
            let sequence = u64::from_le_bytes(frame[8..16].try_into()?);
            packets.lock().unwrap().push_back(Packet {
                service: ack.clone(),
                device: dev_for_sink.clone(),
                key: key.clone(),
                id,
                sequence,
                bytes: frame[16..].to_vec(),
            });
            if !wake.swap(true, Ordering::SeqCst) {
                sink_ui
                    .upgrade_in_event_loop(|ui| ui.invoke_terminal_flush())
                    .map_err(|_| anyhow::anyhow!("原生终端窗口已关闭。"))?;
            }
            Ok(())
        });
        let weak = self.weak.clone();
        self.job(async move {
            let result = service.start(cols as u32, rows as u32, sink).await.and_then(|state| {
                state["id"]
                    .as_u64()
                    .context("无法取得 AI 终端会话标识。")
            });
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.invoke_terminal_reload();
            });
            let _ = reply.send(result);
        });
    }

    fn job(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.retain(|j| !j.is_finished());
        jobs.push(self.runtime.spawn(task));
    }
    pub fn install(
        ui: &Workbench,
        services: Arc<Services>,
        runtime: Arc<Runtime>,
        jobs: Arc<Mutex<Vec<JoinHandle<()>>>>,
    ) -> Rc<Self> {
        let (input, mut receiver) = mpsc::channel::<Input>(64);
        let input_stop = tokio_util::sync::CancellationToken::new();
        let stop = input_stop.clone();
        let weak = ui.as_weak();
        jobs.lock().unwrap().push(runtime.spawn(async move {
            while let Some(request) =
                tokio::select! {biased;_=stop.cancelled()=>None,request=receiver.recv()=>request}
            {
                let (key, id, result, draft) = match request {
                    Input::Text(service, id, text, draft) => (
                        service.key().to_string(),
                        id,
                        service.write(id, text).await,
                        draft,
                    ),
                    Input::Resize(service, id, cols, rows) => (
                        service.key().to_string(),
                        id,
                        service.resize(id, cols, rows).await,
                        None,
                    ),
                };
                if let Err(error) = result {
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.invoke_terminal_failure(
                            key.into(),
                            id.to_string().into(),
                            error.to_string().into(),
                        )
                    });
                } else if let Some(draft) = draft {
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.invoke_terminal_sent(key.into(), id.to_string().into(), draft.into())
                    });
                }
            }
        }));
        let tabs_model = Rc::new(VecModel::<TerminalTab>::default());
        ui.set_terminal_tabs(ModelRc::from(tabs_model.clone()));
        let cells_model = Rc::new(VecModel::<TerminalCell>::default());
        ui.set_terminal_cells(ModelRc::from(cells_model.clone()));
        let this = Rc::new(Self {
            weak: ui.as_weak(),
            self_weak: RefCell::new(Weak::new()),
            services,
            runtime,
            jobs,
            state: RefCell::new(Sessions {
                columns: 100,
                rows: 24,
                ..Default::default()
            }),
            tabs_model,
            cells_model,
            input,
            packets: Arc::new(Mutex::new(VecDeque::new())),
            wake: Arc::new(AtomicBool::new(false)),
            input_stop,
            resize_timer: slint::Timer::default(),
            render_timer: slint::Timer::default(),
            open_timer: slint::Timer::default(),
            reveal_timer: slint::Timer::default(),
            reveal_pending: Cell::new(false),
            grid_dirty: Cell::new(false),
            last_grid_render: Cell::new(None),
            pending: RefCell::new(None),
            guard_serial: Cell::new(0),
            pending_guard: RefCell::new(None),
            editor_focused: Cell::new(false),
            edit_revision: Cell::new(0),
        });
        *this.self_weak.borrow_mut() = Rc::downgrade(&this);
        ui.on_terminal_reload({
            let c = this.clone();
            move || c.reload()
        });
        ui.on_terminal_open_sync({
            let c = this.clone();
            move || c.open_sync()
        });
        ui.on_terminal_flush({
            let c = this.clone();
            move || c.flush()
        });
        ui.on_terminal_failure({
            let c = this.clone();
            move |key, id, message| {
                let mut s = c.state.borrow_mut();
                if let Some(p) = s.panes.get_mut(key.as_str()) {
                    if p.id.to_string() == id.as_str() {
                        p.sending = false;
                        c.error(message.as_str());
                    }
                }
                drop(s);
                c.render();
            }
        });
        ui.on_terminal_sent({
            let c = this.clone();
            move |key, id, draft| {
                if let Some(p) = c.state.borrow_mut().panes.get_mut(key.as_str()) {
                    if p.id.to_string() == id.as_str() {
                        p.sending = false;
                        p.editor.sent(draft.as_str());
                        if p.draft == draft.as_str() {
                            p.draft.clear();
                            p.editor.cursor = 0;
                        }
                    }
                }
                c.render();
                c.render_editor(true);
            }
        });
        ui.on_terminal_select({
            let c = this.clone();
            move |key| {
                if c.state.borrow().panes.contains_key(key.as_str()) {
                    c.cancel_completion();
                    c.state.borrow_mut().active = key.into();
                    c.render();
                    c.render_editor(true);
                }
            }
        });
        ui.on_terminal_close_tab({let c=this.clone();move|key|c.action_for("remove",Some(key.as_str()))});
        ui.on_terminal_rename_tab({
            let c = this.clone();
            move |key, name| c.rename_tab(key.as_str(), name.as_str())
        });
        ui.on_terminal_action({
            let c = this.clone();
            move |action| c.action(action.as_str())
        });
        ui.on_terminal_key({
            let c = this.clone();
            move |key, ctrl, alt, shift| {
                if c.viewing_ai() { return false; }
                if !ctrl && !alt && matches!(key.as_str(), "\r" | "\n") {
                    let prompt_cmd = c
                        .state
                        .borrow()
                        .current()
                        .and_then(|p| p.terminal.current_prompt_command());
                    if prompt_cmd
                        .as_deref()
                        .is_some_and(portcanvas_core::terminal_guard::is_code_execution_command)
                    {
                        c.begin_guard("\r".into(), None, false);
                        return true;
                    }
                }
                let bytes = c
                    .state
                    .borrow()
                    .current()
                    .and_then(|p| key_bytes(&p.terminal, &key, ctrl, alt, shift));
                if let Some(bytes) = bytes {
                    c.send(String::from_utf8(bytes).unwrap(), None);
                    true
                } else {
                    false
                }
            }
        });
        ui.on_terminal_committed({
            let c = this.clone();
            move |value| {
                if c.viewing_ai() { return; }
                let text = value.to_string();
                if text.contains('\r') || text.contains('\n') {
                    let candidate = c
                        .state
                        .borrow()
                        .current()
                        .and_then(|p| p.terminal.current_prompt_command())
                        .map(|prefix| format!("{prefix}{text}"))
                        .unwrap_or_else(|| text.clone());
                    if portcanvas_core::terminal_guard::is_code_execution_command(&candidate) {
                        c.begin_guard(text, None, false);
                        return;
                    }
                }
                c.send(text, None);
            }
        });
        ui.on_terminal_guard_result({
            let c = this.clone();
            move |serial, blocked, title, message, error| {
                c.finish_guard(
                    serial,
                    blocked,
                    title.as_str(),
                    message.as_str(),
                    error.as_str(),
                );
            }
        });
        ui.on_terminal_draft_edited({
            let c = this.clone();
            move |value, cursor| {
                if c.viewing_ai() { return; }
                if let Some(p) = c.state.borrow_mut().current_mut() {
                    p.draft = value.into();
                    p.editor.changed(&p.draft, cursor.max(0) as usize);
                }
                c.render_editor(false);
            }
        });
        ui.on_terminal_editor_focused({
            let c = this.clone();
            move |focused| {
                c.editor_focused.set(focused);
                if !focused {
                    c.cancel_completion();
                }
            }
        });
        ui.on_terminal_cancel_completion({
            let c = this.clone();
            move || c.cancel_completion()
        });
        ui.on_terminal_choose_completion({
            let c = this.clone();
            move |index| c.choose_completion(index.max(0) as usize)
        });
        ui.on_terminal_editor_key({
            let c = this.clone();
            move |key, ctrl, shift, alt, expanded| {
                c.editor_key(key.as_str(), ctrl, shift, alt, expanded)
            }
        });
        ui.on_terminal_completion_result({
            let c = this.clone();
            move |key, id, serial, result, error| {
                if c.state.borrow().active != key.as_str() {
                    return;
                }
                let Some(ui) = c.weak.upgrade() else { return };
                if !c.editor_focused.get() || !ui.get_terminal_visible() || ui.get_native_hidden() {
                    c.cancel_completion();
                    return;
                }
                let mut s = c.state.borrow_mut();
                let Some(p) = s.current_mut() else { return };
                if p.id.to_string() != id.as_str()
                    || p.editor
                        .pending
                        .as_ref()
                        .is_none_or(|r| r.serial.to_string() != serial.as_str())
                {
                    return;
                }
                let reply = if error.is_empty() {
                    serde_json::from_str::<Reply>(result.as_str()).map_err(|e| e.to_string())
                } else {
                    Err(error.to_string())
                };
                match reply {
                    Ok(reply) if reply.items.len() <= 64 => {
                        let serial = p.editor.pending.as_ref().unwrap().serial;
                        p.editor.complete(serial, &mut p.draft, reply);
                    }
                    Ok(_) => {
                        p.editor.cancel();
                        c.error("补全结果超过上限。");
                    }
                    Err(error) => {
                        p.editor.cancel();
                        c.error(&error);
                    }
                }
                drop(s);
                c.render_editor(true);
            }
        });
        ui.on_terminal_project_edited({
            let c = this.clone();
            move |value| {
                if c.viewing_ai() { return; }
                if let Some(p) = c.state.borrow_mut().current_mut() {
                    p.project = value.into();
                }
            }
        });
        ui.on_terminal_send_command({
            let c = this.clone();
            move || {
                if c.viewing_ai() { return; }
                if c.state.borrow().current().is_some_and(|p| p.sending) {
                    return;
                }
                let value = c.state.borrow().current().map(|p| {
                    (
                        String::from_utf8(p.terminal.command(&p.draft)).unwrap(),
                        p.draft.clone(),
                    )
                });
                if let Some((value, draft)) = value {
                    if portcanvas_core::terminal_guard::is_code_execution_command(&draft) {
                        c.begin_guard(value, Some(draft), false);
                    } else if c.send(value, Some(draft)) {
                        if let Some(p) = c.state.borrow_mut().current_mut() {
                            p.sending = true;
                        }
                        c.render();
                    }
                }
            }
        });
        ui.on_terminal_program_open({let c=this.clone();move||c.open_program()});
        ui.on_terminal_program_run({let c=this.clone();move||{
            if c.viewing_ai() { return; }
            let Some(ui)=c.weak.upgrade() else{return};
            let saved=c.services.preferences.lock().unwrap().read().map(|p|p.programs.get(ui.get_selected_id().as_str()).cloned());
            match saved {Ok(Some(program))=>c.run_program(program),Ok(None)=>c.open_program(),Err(error)=>c.error(&error.to_string())}
        }});
        ui.on_terminal_program_response({let c=this.clone();move|accepted|{
            let Some(ui)=c.weak.upgrade() else{return};
            if !accepted || c.viewing_ai() { ui.set_dialog_kind(0); return; }
            let program=portcanvas_core::program::ProgramLaunch{path:ui.get_program_path().trim().into(),directory:ui.get_program_directory().trim().into(),interpreter:ui.get_program_mode() as u8,sudo:ui.get_program_sudo()};
            let result=c.services.preferences.lock().unwrap().save_program(ui.get_selected_id().as_str(),program.clone());
            if let Err(error)=result{ui.set_program_error(error.to_string().into());return;}
            ui.set_dialog_kind(0);
            if ui.get_terminal_phase()=="connected"{c.run_program(program);}
        }});
        ui.on_terminal_scroll({
            let c = this.clone();
            move |lines| {
                if let Some(p) = c.state.borrow_mut().current_mut() {
                    p.terminal.scroll(lines);
                }
                c.render_grid();
            }
        });
        ui.on_terminal_selection({
            let c = this.clone();
            move |x, y, x2, y2| {
                if let Some(p) = c.state.borrow_mut().current_mut() {
                    p.terminal.select(
                        (x.max(0) as usize, y.max(0) as usize),
                        (x2.max(0) as usize, y2.max(0) as usize),
                    );
                }
                c.render_grid();
            }
        });
        ui.on_terminal_copy({
            let c = this.clone();
            move || {
                let value = c
                    .state
                    .borrow()
                    .current()
                    .and_then(|p| p.terminal.selected_text());
                if let Some(value) = value {
                    if let Err(e) =
                        arboard::Clipboard::new().and_then(|mut clip| clip.set_text(value))
                    {
                        c.error(&e.to_string());
                    }
                }
            }
        });
        ui.on_terminal_paste({
            let c = this.clone();
            move || {
                if c.viewing_ai() { return; }
                match arboard::Clipboard::new().and_then(|mut clip| clip.get_text()) {
                    Ok(raw_clip) => {
                        let (value, prompt_prefix) = {
                            let s = c.state.borrow();
                            let paste = s
                                .current()
                                .map(|p| String::from_utf8(p.terminal.paste(&raw_clip)).unwrap());
                            let prefix = s
                                .current()
                                .and_then(|p| p.terminal.current_prompt_command());
                            (paste, prefix)
                        };
                        if let Some(value) = value {
                            if raw_clip.contains('\r') || raw_clip.contains('\n') {
                                let candidate = prompt_prefix
                                    .map(|prefix| format!("{prefix}{raw_clip}"))
                                    .unwrap_or_else(|| raw_clip.clone());
                                if portcanvas_core::terminal_guard::is_code_execution_command(&candidate)
                                {
                                    c.begin_guard(value, None, false);
                                    return;
                                }
                            }
                            c.send(value, None);
                        }
                    }
                    Err(e) => c.error(&e.to_string()),
                }
            }
        });
        ui.on_terminal_resize({
            let c = this.clone();
            move |columns, rows| {
                if c.weak
                    .upgrade()
                    .is_none_or(|ui| !ui.get_terminal_visible() || ui.get_native_hidden())
                {
                    return;
                }
                let mut s = c.state.borrow_mut();
                let (cols, rows) = (columns.clamp(2, 1000) as usize, rows.clamp(1, 500) as usize);
                if (s.columns, s.rows) == (cols, rows) {
                    return;
                }
                s.columns = cols;
                s.rows = rows;
                for pane in s.panes.values_mut() {
                    pane.terminal.resize(cols, rows);
                }
                drop(s);
                c.render_grid();
                let target = Rc::downgrade(&c);
                c.resize_timer.start(
                    slint::TimerMode::SingleShot,
                    std::time::Duration::from_millis(80),
                    move || {
                        let Some(c) = target.upgrade() else { return };
                        let s = c.state.borrow();
                        let (cols, rows) = s.dimensions();
                        for (key, pane) in &s.panes {
                            if key != AI_TAB_KEY && pane.phase == "connected" {
                                if let Ok(service) = c.services.terminal.get(key, Some(&s.device)) {
                                    if c.input
                                        .try_send(Input::Resize(
                                            service,
                                            pane.id,
                                            cols as u32,
                                            rows as u32,
                                        ))
                                        .is_err()
                                    {
                                        c.error("终端尺寸队列繁忙，请调整窗口后重试。");
                                    }
                                }
                            }
                        }
                    },
                );
            }
        });
        this.reload();
        this
    }
    fn viewing_ai(&self) -> bool {
        self.state.borrow().active == AI_TAB_KEY
    }

    fn open_program(&self) {
        if self.viewing_ai() { return; }
        let Some(ui)=self.weak.upgrade() else{return};
        if ui.get_terminal_phase()!="connected"||ui.get_terminal_busy(){return;}
        let saved=self.services.preferences.lock().unwrap().read().map(|p|p.programs.get(ui.get_selected_id().as_str()).cloned().unwrap_or_default());
        let program=match saved{Ok(p)=>p,Err(error)=>{self.error(&error.to_string());return;}};
        ui.set_program_path(program.path.into());ui.set_program_directory(program.directory.into());
        ui.set_program_mode(program.interpreter.into());ui.set_program_sudo(program.sudo);ui.set_program_error("".into());
        ui.set_dialog_title("启动程序".into());ui.set_dialog_message("".into());ui.set_dialog_kind(16);
    }
    fn run_program(&self,program:portcanvas_core::program::ProgramLaunch) {
        if self.viewing_ai() { return; }
        let Some(ui)=self.weak.upgrade() else{return};
        if ui.get_terminal_phase()!="connected"||ui.get_terminal_busy()||ui.get_terminal_sending(){self.error(&text("请先连接终端。",ui.get_english()));return;}
        let command=match program.command(){Ok(command)=>command,Err(error)=>{self.error(&text(&error.to_string(),ui.get_english()));return;}};
        let value=self.state.borrow().current().map(|p|String::from_utf8(p.terminal.command(&command)).unwrap());
        if let Some(value)=value{
            self.begin_guard(value, Some(command), true);
        }
    }
    fn begin_guard(&self, payload: String, draft: Option<String>, include_self: bool) {
        if self.viewing_ai() { return; }
        if self.pending_guard.borrow().is_some() {
            return;
        }
        let (key, device, pane_id) = {
            let mut s = self.state.borrow_mut();
            let active = s.active.clone();
            let device = s.device.clone();
            let Some(p) = s.panes.get_mut(&active) else { return };
            if p.phase != "connected" {
                return;
            }
            if draft.is_some() {
                p.sending = true;
            }
            (active, device, p.id)
        };
        if draft.is_some() {
            self.render();
        }
        let serial = self.guard_serial.get().wrapping_add(1);
        self.guard_serial.set(serial);
        let english = self.weak.upgrade().is_some_and(|ui| ui.get_english());
        *self.pending_guard.borrow_mut() = Some(PendingGuard {
            serial,
            key: key.clone(),
            device: device.clone(),
            pane_id,
            payload,
            draft,
        });
        let services = self.services.clone();
        let weak = self.weak.clone();
        self.job(async move {
            let check = async {
                let (generation, connection) = services.devices.connection_with_generation()?;
                anyhow::ensure!(
                    connection.profile.terminal_name() == device,
                    "设备连接已变化。"
                );
                let current_session = services
                    .terminal
                    .session_name_for_key(&connection.profile, &key);
                let own_sessions = services.terminal.own_sessions(&connection.profile);
                let conflicts = portcanvas_core::terminal_guard::check_active_execution(
                    &connection,
                    Some(&current_session),
                    &own_sessions,
                    include_self,
                )
                .await?;
                anyhow::ensure!(
                    services.devices.generation() == generation,
                    "设备连接已变化。"
                );
                Ok::<_, anyhow::Error>(conflicts)
            }
            .await;
            let (blocked, title, message, error) = match check {
                Ok(conflicts) if !conflicts.is_empty() => {
                    let (title, message) =
                        portcanvas_core::terminal_guard::format_conflict_dialog(&conflicts, english);
                    (true, title, message, String::new())
                }
                Ok(_) => (false, String::new(), String::new(), String::new()),
                Err(err) => (false, String::new(), String::new(), err.to_string()),
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.invoke_terminal_guard_result(
                    serial,
                    blocked,
                    title.into(),
                    message.into(),
                    error.into(),
                );
            });
        });
    }
    fn finish_guard(&self, serial: i32, blocked: bool, title: &str, message: &str, error: &str) {
        let guard = {
            let mut slot = self.pending_guard.borrow_mut();
            if slot.as_ref().is_none_or(|g| g.serial != serial) {
                return;
            }
            slot.take().unwrap()
        };
        if !error.is_empty() {
            if guard.draft.is_some() {
                if let Some(p) = self.state.borrow_mut().panes.get_mut(&guard.key) {
                    if p.id == guard.pane_id {
                        p.sending = false;
                    }
                }
                self.render();
            }
            self.error(error);
            return;
        }
        if blocked {
            if guard.draft.is_some() {
                if let Some(p) = self.state.borrow_mut().panes.get_mut(&guard.key) {
                    if p.id == guard.pane_id {
                        p.sending = false;
                    }
                }
                self.render();
            }
            if let Some(ui) = self.weak.upgrade() {
                if ui.get_dialog_kind() == 0 {
                    ui.set_dialog_title(title.into());
                    ui.set_dialog_message(message.into());
                    ui.set_dialog_kind(21);
                } else {
                    self.error(message);
                }
            }
            return;
        }
        let has_draft = guard.draft.is_some();
        let sent = self.send_for(
            &guard.key,
            &guard.device,
            guard.pane_id,
            guard.payload,
            guard.draft,
        );
        if !sent && has_draft {
            if let Some(p) = self.state.borrow_mut().panes.get_mut(&guard.key) {
                if p.id == guard.pane_id {
                    p.sending = false;
                }
            }
            self.render();
        }
    }
    fn open_sync(&self) {
        self.open_timer.stop();
        self.reveal_timer.stop();
        let Some(ui) = self.weak.upgrade() else {
            self.reveal_pending.set(false);
            return;
        };
        if !ui.get_terminal_visible() {
            self.reveal_pending.set(false);
            if ui.get_terminal_loading() {
                ui.set_terminal_loading(false);
            }
            return;
        }
        let reveal_ms = if ui.get_material_solid() { 0 } else { 360 };
        self.reveal_pending.set(reveal_ms > 0);
        if reveal_ms == 0 {
            self.reload();
            return;
        }
        let reload_target = self.self_weak.borrow().clone();
        self.open_timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(16),
            move || {
                if let Some(c) = reload_target.upgrade() {
                    if c.weak.upgrade().is_some_and(|ui| ui.get_terminal_visible()) {
                        c.reload();
                    }
                }
            },
        );
        if reveal_ms > 0 {
            let reveal_target = self.self_weak.borrow().clone();
            self.reveal_timer.start(
                slint::TimerMode::SingleShot,
                Duration::from_millis(reveal_ms),
                move || {
                    if let Some(c) = reveal_target.upgrade() {
                        c.reveal_pending.set(false);
                        if !c.open_timer.running() {
                            if let Some(ui) = c.weak.upgrade() {
                                if ui.get_terminal_loading() {
                                    ui.set_terminal_loading(false);
                                    ui.window().request_redraw();
                                }
                            }
                        }
                    }
                },
            );
        }
    }
    pub fn reload(&self) {
        self.open_timer.stop();
        match self.services.terminal.list() {
            Ok(catalog) => {
                let mut catalog = catalog;
                let mut created_key = None;
                let device = catalog["deviceKey"].as_str().unwrap_or_default();
                if !device.is_empty()
                    && self.weak.upgrade().is_some_and(|ui| ui.get_terminal_visible())
                    && !catalog["tabs"].as_array().into_iter().flatten()
                        .any(|tab| tab["key"].as_str().is_some_and(|key| key != AI_TAB_KEY))
                {
                    match self.services.terminal.create(Some(device)) {
                        Ok(created) => {
                            created_key = created["key"].as_str().map(str::to_owned);
                            catalog = created["catalog"].clone();
                        }
                        Err(error) => self.error(&error.to_string()),
                    }
                }
                let mut s = self.state.borrow_mut();
                let connected = s.panes.iter()
                    .filter(|(_, p)| p.phase == "connected")
                    .map(|(key, p)| (key.clone(), p.id))
                    .collect::<Vec<_>>();
                s.sync(&catalog);
                if let Some(key) = created_key { s.active = key; }
                if self.pending_guard.borrow().as_ref().is_some_and(|g| {
                    g.device != s.device
                        || s.panes
                            .get(&g.key)
                            .is_none_or(|p| p.phase != "connected" || p.id != g.pane_id)
                }) {
                    *self.pending_guard.borrow_mut() = None;
                }
                let (cols, rows) = s.dimensions();
                // The grid can change while SSH/tmux is still attaching. Its
                // debounced resize cannot be sent until that stream is ready.
                for (key, pane) in &s.panes {
                    if key != AI_TAB_KEY && pane.phase == "connected" && !connected.contains(&(key.clone(), pane.id)) {
                        if let Ok(service) = self.services.terminal.get(key, Some(&s.device)) {
                            if self.input.try_send(Input::Resize(service, pane.id, cols as u32, rows as u32)).is_err() {
                                self.error("终端尺寸队列繁忙，请调整窗口后重试。");
                            }
                        }
                    }
                }
                for (key, p) in &mut s.panes {
                    if !p.project_loaded {
                        p.project = self.services.logs.terminal_snapshot(key)["project"]
                            .as_str()
                            .unwrap_or_default()
                            .into();
                        p.project_loaded = true;
                    }
                }
                drop(s);
                self.render();
            }
            Err(e) => {
                if !self.reveal_pending.get() {
                    if let Some(ui) = self.weak.upgrade() {
                        if ui.get_terminal_loading() {
                            ui.set_terminal_loading(false);
                        }
                    }
                }
                self.error(&e.to_string());
            }
        }
    }
    pub fn render(&self) {
        let Some(ui) = self.weak.upgrade() else {
            return;
        };
        let s = self.state.borrow();
        let mut tabs = s
            .panes
            .iter()
            .map(|(key, p)| (key, p.number))
            .collect::<Vec<_>>();
        tabs.sort_by_key(|(key, n)| (key.as_str() != portcanvas_core::terminal_pool::AI_TAB_KEY, *n));
        ui.set_terminal_active_index(tabs.iter().position(|(key, _)| **key == s.active).map_or(-1, |i| i as i32));
        let rows = tabs.into_iter()
                .map(|(key, n)| {
                    let is_ai = key == portcanvas_core::terminal_pool::AI_TAB_KEY;
                    let default_title = if is_ai {
                        text("AI 终端", ui.get_english())
                    } else {
                        format!("{} {n}", text("终端", ui.get_english()))
                    };
                    let pane = s.panes.get(key);
                    let custom_name = pane.and_then(|p| p.name.clone()).unwrap_or_default();
                    let title = if custom_name.is_empty() {
                        default_title.clone()
                    } else {
                        custom_name.clone()
                    };
                    TerminalTab {
                        key: key.as_str().into(),
                        title: title.into(),
                        custom_name: custom_name.into(),
                        default_title: default_title.into(),
                        online: pane.is_some_and(|p| p.phase == "connected"),
                        closable: !is_ai,
                    }
                })
                .collect::<Vec<_>>();
        // Update tab rows in place so Slint keeps TouchArea hover and focus state alive.
        let common = self.tabs_model.row_count().min(rows.len());
        for (index, tab) in rows.iter().take(common).enumerate() {
            if self.tabs_model.row_data(index).as_ref() != Some(tab) {
                self.tabs_model.set_row_data(index, tab.clone());
            }
        }
        if rows.len() > common {
            for tab in rows.into_iter().skip(common) {
                self.tabs_model.push(tab);
            }
        } else {
            while self.tabs_model.row_count() > common {
                self.tabs_model.remove(self.tabs_model.row_count() - 1);
            }
        }
        ui.set_terminal_active(s.active.as_str().into());
        if let Some(p) = s.current() {
            ui.set_terminal_phase(p.phase.as_str().into());
            let status = if !ui.get_connected() {
                "连接设备后可打开终端。"
            } else if s.active == AI_TAB_KEY {
                if p.phase == "connected" {
                    "AI 终端运行中（仅 AI 操控，仅可查看或终止程序）。"
                } else {
                    "AI 终端待命中（仅 AI 操控，用户只读）。"
                }
            } else if p.phase == "disconnected" {
                "设备已连接，点击「连接」打开此终端。"
            } else {
                &p.message
            };
            ui.set_terminal_status(text(status, ui.get_english()).into());
            let snapshot=self.services.terminal.get(&s.active,Some(&s.device)).ok().map(|t|t.snapshot()).unwrap_or_default();
            ui.set_terminal_information(format!("{} · {}\n{}",ui.get_host(),snapshot["session"].as_str().unwrap_or_default(),snapshot["window"].as_str().unwrap_or_default()).into());
            ui.set_terminal_project(p.project.as_str().into());
            ui.set_terminal_sending(p.sending);
            let logs = self.services.logs.terminal_snapshot(&s.active);
            ui.set_terminal_log_error(logs["phase"] == "error");
            ui.set_terminal_log_status(
                text(
                    logs["message"].as_str().unwrap_or_default(),
                    ui.get_english(),
                )
                .into(),
            );
        } else {
            ui.set_terminal_log_error(false);
            ui.set_terminal_information(text("会话信息将在连接后显示",ui.get_english()).into());
            ui.set_terminal_phase("disconnected".into());
            let status = if ui.get_connected() {
                "设备已连接，点击「连接」打开此终端。"
            } else {
                "连接设备后可打开终端。"
            };
            ui.set_terminal_status(text(status, ui.get_english()).into());
            ui.set_terminal_project("".into());
        }
        drop(s);
        self.render_editor(false);
        self.render_grid();
        if ui.get_terminal_loading() && !self.reveal_pending.get() {
            ui.set_terminal_loading(false);
            ui.window().request_redraw();
        }
    }
    fn render_editor(&self, apply: bool) {
        let Some(ui) = self.weak.upgrade() else {
            return;
        };
        let (draft, cursor, pending, items, index, truncated) = {
            let s = self.state.borrow();
            if let Some(p) = s.current() {
                let menu = p.editor.menu.as_ref();
                (
                    p.draft.clone(),
                    p.editor.cursor,
                    p.editor.pending.is_some(),
                    menu.map(|m| {
                        m.items
                            .iter()
                            .map(|i| CompletionRow {
                                label: i.label.as_str().into(),
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
                    menu.map(|m| m.selected).unwrap_or_default(),
                    menu.is_some_and(|m| m.truncated),
                )
            } else {
                (String::new(), 0, false, vec![], 0, false)
            }
        };
        ui.set_terminal_draft(draft.into());
        ui.set_terminal_command_caret(cursor as i32);
        ui.set_terminal_completions(ModelRc::new(VecModel::from(items)));
        ui.set_terminal_completion_index(index as i32);
        ui.set_terminal_completion_loading(pending);
        ui.set_terminal_completion_truncated(truncated);
        if apply {
            let revision = self.edit_revision.get().wrapping_add(1);
            self.edit_revision.set(revision);
            ui.set_terminal_command_revision(revision);
        }
    }
    fn cancel_completion(&self) {
        for p in self.state.borrow_mut().panes.values_mut() {
            p.editor.cancel();
        }
        self.render_editor(false);
    }
    fn choose_completion(&self, index: usize) {
        if self.viewing_ai() { return; }
        if let Some(p) = self.state.borrow_mut().current_mut() {
            p.editor.choose(&mut p.draft, index);
        }
        self.render_editor(true);
    }
    fn editor_key(&self, key: &str, ctrl: bool, shift: bool, alt: bool, expanded: bool) -> bool {
        if self.viewing_ai() { return false; }
        if alt {
            return false;
        }
        let has_menu = self
            .state
            .borrow()
            .current()
            .is_some_and(|p| p.editor.menu.is_some());
        if has_menu {
            if matches!(key, "\u{f700}" | "\u{f701}" | "\t") && !ctrl {
                if let Some(p) = self.state.borrow_mut().current_mut() {
                    p.editor
                        .select(if key == "\u{f700}" || shift { -1 } else { 1 });
                }
                self.render_editor(false);
                return true;
            }
            if matches!(key, "\r" | "\n") && !ctrl && !shift {
                let index = self
                    .state
                    .borrow()
                    .current()
                    .unwrap()
                    .editor
                    .menu
                    .as_ref()
                    .unwrap()
                    .selected;
                self.choose_completion(index);
                return true;
            }
        }
        if key == "\u{1b}" {
            self.cancel_completion();
            return has_menu;
        }
        if key == "\t" && !shift && !ctrl {
            self.complete_command();
            return true;
        }
        if matches!(key, "\r" | "\n") && (ctrl || (!expanded && !shift)) {
            self.cancel_completion();
            if let Some(ui) = self.weak.upgrade() {
                ui.invoke_terminal_send_command();
            }
            return true;
        }
        if !expanded && !ctrl && !shift && matches!(key, "\u{f700}" | "\u{f701}") {
            let mut s = self.state.borrow_mut();
            let Some(p) = s.current_mut() else {
                return false;
            };
            if p.draft.contains('\n') || p.editor.history.is_empty() {
                return false;
            }
            p.editor.history(&mut p.draft, key == "\u{f700}");
            drop(s);
            self.render_editor(true);
            return true;
        }
        false
    }
    fn complete_command(&self) {
        if self.viewing_ai() { return; }
        let mut s = self.state.borrow_mut();
        let (key, device) = (s.active.clone(), s.device.clone());
        let Some(p) = s.current_mut() else { return };
        if p.phase != "connected" || p.sending || p.editor.pending.is_some() {
            return;
        }
        let request = p.editor.begin(&p.draft, p.editor.cursor);
        let id = p.id;
        drop(s);
        self.render_editor(false);
        let service = match self.services.terminal.get(&key, Some(&device)) {
            Ok(service) => service,
            Err(e) => {
                self.cancel_completion();
                self.error(&e.to_string());
                return;
            }
        };
        let weak = self.weak.clone();
        self.job(async move {
            let result = service
                .complete(
                    id,
                    request.context.prefix,
                    request.context.commands,
                    request.context.directories,
                )
                .await;
            let (value, error) = match result {
                Ok(value) => (value.to_string(), String::new()),
                Err(error) => (String::new(), error.to_string()),
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.invoke_terminal_completion_result(
                    key.into(),
                    id.to_string().into(),
                    request.serial.to_string().into(),
                    value.into(),
                    error.into(),
                )
            });
        });
    }
    pub fn render_grid(&self) {
        self.grid_dirty.set(false);
        let Some(ui) = self.weak.upgrade() else {
            return;
        };
        if !ui.get_terminal_visible() || ui.get_native_hidden() {
            return;
        }
        self.last_grid_render.set(Some(Instant::now()));
        let s = self.state.borrow();
        let cells = s
            .current()
            .map(|p| p.terminal.visible_cells())
            .unwrap_or_default()
            .into_iter()
            .map(|c| TerminalCell {
                column: c.column as i32,
                row: c.row as i32,
                text: c.text.into(),
                wide: c.wide,
                bold: c.bold,
                underline: c.underline,
                ink: slint::Color::from_rgb_u8(c.foreground[0], c.foreground[1], c.foreground[2]),
                paper: slint::Color::from_rgb_u8(c.background[0], c.background[1], c.background[2]),
            })
            .collect::<Vec<_>>();
        let common = self.cells_model.row_count().min(cells.len());
        for (index, cell) in cells.iter().take(common).enumerate() {
            if self.cells_model.row_data(index).as_ref() != Some(cell) {
                self.cells_model.set_row_data(index, cell.clone());
            }
        }
        if cells.len() > common {
            for cell in cells.into_iter().skip(common) {
                self.cells_model.push(cell);
            }
        } else {
            while self.cells_model.row_count() > common {
                self.cells_model.remove(self.cells_model.row_count() - 1);
            }
        }
        let (column, row) = s.current().map(|p| p.terminal.cursor()).unwrap_or_default();
        if ui.get_terminal_cursor_column() != column as i32 {
            ui.set_terminal_cursor_column(column as i32);
        }
        if ui.get_terminal_cursor_row() != row as i32 {
            ui.set_terminal_cursor_row(row as i32);
        }
        let cursor_visible = s.current().is_some_and(|p| p.terminal.cursor_visible());
        if ui.get_terminal_cursor_visible() != cursor_visible {
            ui.set_terminal_cursor_visible(cursor_visible);
        }
        let (history, offset) = s.current().map(|p| p.terminal.scrollback()).unwrap_or_default();
        if ui.get_terminal_history_lines() != history as i32 {
            ui.set_terminal_history_lines(history as i32);
        }
        if ui.get_terminal_history_offset() != offset as i32 {
            ui.set_terminal_history_offset(offset as i32);
        }
    }
    fn schedule_grid_render(&self) {
        const FRAME_INTERVAL: Duration = Duration::from_millis(16);
        if let Some(last) = self.last_grid_render.get() {
            if let Some(wait) = FRAME_INTERVAL.checked_sub(last.elapsed()) {
                self.grid_dirty.set(true);
                if !self.render_timer.running() {
                    let target = self.self_weak.borrow().clone();
                    self.render_timer.start(slint::TimerMode::SingleShot, wait, move || {
                        if let Some(c) = target.upgrade() {
                            if c.grid_dirty.get() {
                                c.render_grid();
                            }
                        }
                    });
                }
                return;
            }
        }
        self.render_grid();
    }
    fn error(&self, message: &str) {
        if let Some(ui) = self.weak.upgrade() {
            ui.set_terminal_error(text(message, ui.get_english()).into());
        }
    }
    fn active_target(&self) -> Option<(String, String, u64)> {
        let state = self.state.borrow();
        let pane = state.current()?;
        (pane.phase == "connected").then(|| (state.active.clone(), state.device.clone(), pane.id))
    }

    fn send(&self, value: String, draft: Option<String>) -> bool {
        self.active_target().is_some_and(|(key, device, id)| {
            self.send_for(&key, &device, id, value, draft)
        })
    }

    fn send_for(
        &self,
        key: &str,
        device: &str,
        expected_id: u64,
        value: String,
        draft: Option<String>,
    ) -> bool {
        key != AI_TAB_KEY && self.queue_text(key, device, expected_id, value, draft)
    }

    fn queue_text(&self, key: &str, device: &str, expected_id: u64, value: String, draft: Option<String>) -> bool {
        let mut s = self.state.borrow_mut();
        if s.device != device {
            return false;
        }
        let Some(p) = s.panes.get_mut(key) else { return false };
        if p.phase != "connected" || p.id != expected_id {
            return false;
        }
        let scrolled_up = p.terminal.scrollback().1 > 0;
        let result = (|| {
            anyhow::ensure!(value.len() <= 65536, "单次输入过长，请分段粘贴。");
            let service = self.services.terminal.get(key, Some(device))?;
            self.input
                .try_send(Input::Text(service, expected_id, value, draft))
                .context("终端输入队列繁忙，请重试。")?;
            Ok::<_, anyhow::Error>(())
        })();
        match result {
            Ok(()) => {
                if scrolled_up {
                    p.terminal.scroll_to_bottom();
                    drop(s);
                    self.render_grid();
                }
                true
            }
            Err(e) => {
                drop(s);
                self.error(&e.to_string());
                false
            }
        }
    }
    fn rename_tab(&self, key: &str, name: &str) {
        if key == AI_TAB_KEY { return; }
        let Some(ui) = self.weak.upgrade() else {
            return;
        };
        if ui.get_dialog_kind() != 0 || ui.get_terminal_busy() {
            return;
        }
        ui.set_terminal_error("".into());
        let device = self.state.borrow().device.clone();
        if device.is_empty() {
            return;
        }
        match self.services.terminal.rename(key, name, Some(&device)) {
            Ok(_) => self.reload(),
            Err(e) => self.error(&e.to_string()),
        }
    }
    fn action(&self,action:&str){self.action_for(action,None);}
    fn action_for(&self, action: &str,target:Option<&str>) {
        let Some(ui) = self.weak.upgrade() else {
            return;
        };
        if ui.get_dialog_kind() != 0 || ui.get_terminal_busy() {
            return;
        }
        ui.set_terminal_error("".into());
        if action == "interrupt" {
            if let Some((key, device, id)) = self.active_target() {
                if target.is_none_or(|target| target == key) {
                    self.queue_text(&key, &device, id, "\u{3}".into(), None);
                }
            }
            return;
        }
        if action == "clear" {
            if self.viewing_ai() { return; }
            if let Some(p) = self.state.borrow_mut().current_mut() {
                p.terminal.clear();
            }
            self.render_grid();
            return;
        }
        let s = self.state.borrow();
        if target.is_some_and(|key|!s.panes.contains_key(key)){return;}
        let (key, device) = (target.map(str::to_owned).unwrap_or_else(||s.active.clone()), s.device.clone());
        let (cols, rows) = s.dimensions();
        drop(s);
        if key == AI_TAB_KEY && action != "create" {
            return;
        }
        if matches!(action, "reset" | "remove") {
            *self.pending.borrow_mut() = Some((key, device, action == "remove"));
            ui.set_dialog_title(
                if action == "remove" {
                    "关闭终端"
                } else {
                    "重启终端"
                }
                .into(),
            );
            ui.set_dialog_message(
                text(
                    if action == "remove" {
                        "关闭此终端会结束其中的Shell和前台程序，是否继续？"
                    } else {
                        "重启会结束此终端中的Shell和前台程序，是否继续？"
                    },
                    ui.get_english(),
                )
                .into(),
            );
            ui.set_dialog_kind(if action == "remove" { 5 } else { 4 });
            return;
        }
        if action == "create" {
            let result = self.services.terminal.create(Some(&device));
            match result {
                Ok(value) => {
                    self.reload();
                    self.state.borrow_mut().active =
                        value["key"].as_str().unwrap_or_default().into();
                    self.render();
                }
                Err(e) => self.error(&e.to_string()),
            }
            return;
        }
        let service = match self.services.terminal.get(&key, Some(&device)) {
            Ok(s) => s,
            Err(e) => {
                self.error(&e.to_string());
                return;
            }
        };
        if action == "stop" {
            service.stop();
            self.reload();
            return;
        }
        let weak = self.weak.clone();
        if action == "project" {
            let project = self
                .state
                .borrow()
                .current()
                .map(|p| p.project.clone())
                .unwrap_or_default();
            let services = self.services.clone();
            self.job(async move {
                let result = services
                    .logs
                    .set_project_for_device(&key, project, Some(&device))
                    .await;
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if let Err(e) = result {
                        ui.set_terminal_error(e.to_string().into());
                    }
                    ui.invoke_terminal_reload();
                });
            });
            return;
        }
        if action != "start" {
            return;
        }
        let packets = self.packets.clone();
        let wake = self.wake.clone();
        let sink_ui = weak.clone();
        let ack = service.clone();
        let sink = Arc::new(move |frame: Vec<u8>| {
            anyhow::ensure!(frame.len() >= 16, "终端数据帧无效。");
            let id = u64::from_le_bytes(frame[..8].try_into()?);
            let sequence = u64::from_le_bytes(frame[8..16].try_into()?);
            packets.lock().unwrap().push_back(Packet {
                service: ack.clone(),
                device: device.clone(),
                key: key.clone(),
                id,
                sequence,
                bytes: frame[16..].to_vec(),
            });
            if !wake.swap(true, Ordering::SeqCst) {
                sink_ui
                    .upgrade_in_event_loop(|ui| ui.invoke_terminal_flush())
                    .map_err(|_| anyhow::anyhow!("原生终端窗口已关闭。"))?;
            }
            Ok(())
        });
        self.job(async move {
            let result = service.start(cols as u32, rows as u32, sink).await;
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if let Err(e) = result {
                    ui.set_terminal_error(e.to_string().into());
                }
                ui.invoke_terminal_reload();
            });
        });
    }
    fn flush(&self) {
        // Clear the wake while holding the queue lock: a producer after this drain schedules a new wake.
        let packets = {
            let mut queue = self.packets.lock().unwrap();
            let packets = queue.drain(..).collect::<Vec<_>>();
            self.wake.store(false, Ordering::SeqCst);
            packets
        };
        if packets.is_empty() {
            return;
        }
        let needs_sync = {
            let s = self.state.borrow();
            packets.iter().any(|packet| {
                s.device != packet.device
                    || s.panes
                        .get(&packet.key)
                        .is_none_or(|pane| pane.stream != packet.id)
            })
        };
        if needs_sync {
            if let Ok(catalog) = self.services.terminal.list() {
                self.state.borrow_mut().sync(&catalog);
            }
        }
        let mut active_touched = false;
        for packet in packets {
            let reply = {
                let mut s = self.state.borrow_mut();
                if s.active == packet.key {
                    active_touched = true;
                }
                s.feed(&packet.device, &packet.key, packet.id, &packet.bytes)
            };
            packet.service.ack(packet.id, packet.sequence);
            if let Some(bytes) = reply.filter(|b| !b.is_empty()) {
                if self
                    .input
                    .try_send(Input::Text(
                        packet.service,
                        packet.id,
                        String::from_utf8(bytes).unwrap(),
                        None,
                    ))
                    .is_err()
                {
                    self.error("终端输入队列繁忙，请重试。");
                }
            }
        }
        if active_touched {
            self.schedule_grid_render();
        }
    }
    pub fn respond(&self, accepted: bool) {
        let Some((key, device, remove)) = self.pending.borrow_mut().take() else {
            return;
        };
        if !accepted || key == AI_TAB_KEY {
            return;
        }
        let Some(ui) = self.weak.upgrade() else {
            return;
        };
        ui.set_terminal_busy(true);
        let services = self.services.clone();
        let weak = self.weak.clone();
        self.job(async move {
            let result = async {
                if remove {
                    services.terminal.remove(&key, Some(&device)).await?;
                } else {
                    services
                        .terminal
                        .get(&key, Some(&device))?
                        .reset(false)
                        .await?;
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_terminal_busy(false);
                if let Err(e) = result {
                    ui.set_terminal_error(e.to_string().into());
                }
                ui.invoke_terminal_reload();
            });
        });
    }
    pub fn shutdown(&self) {
        self.resize_timer.stop();
        self.render_timer.stop();
        self.open_timer.stop();
        self.reveal_timer.stop();
        self.reveal_pending.set(false);
        *self.pending_guard.borrow_mut() = None;
        self.input_stop.cancel();
        for packet in self.packets.lock().unwrap().drain(..) {
            packet.service.ack(packet.id, packet.sequence);
        }
    }
}
