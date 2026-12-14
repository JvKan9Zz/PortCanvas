use crate::{workbench::text, workbench_ui::Workbench};
use anyhow::{ensure, Context, Result};
use portcanvas_core::{
    preferences::{BackgroundCrop as Crop, BackgroundDraft, Preferences},
    services::Services,
};
use portcanvas_native_probe::{
    background_image::{self, Picture},
    background_model as geometry,
    background_playback::Playback,
};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Rgba8Pixel, SharedPixelBuffer};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, task::JoinHandle};
use tokio_util::sync::CancellationToken;
enum Asset {
    Still(Picture),
    Video(Playback),
}
struct Ready {
    asset: Option<Asset>,
    draft: Option<Arc<BackgroundDraft>>,
    preferences: Option<Preferences>,
    path: Option<PathBuf>,
}
struct Canvas {
    image: slint::Image,
    pixels: SharedPixelBuffer<Rgba8Pixel>,
    player: Option<Playback>,
    sequence: u64,
    width: u32,
    height: u32,
    path: PathBuf,
    video: bool,
}
struct Draft {
    canvas: Canvas,
    source: Arc<BackgroundDraft>,
    crop: Crop,
    ratio: f64,
}
type Pending = Arc<Mutex<Option<(u64, Ready)>>>;
pub struct Controller {
    ui: slint::Weak<Workbench>,
    services: Arc<Services>,
    runtime: Arc<Runtime>,
    jobs: Arc<Mutex<Vec<JoinHandle<()>>>>,
    ticket: Arc<AtomicU64>,
    cancel: RefCell<CancellationToken>,
    pending: Pending,
    material: Rc<crate::workbench_material::Controller>,
    saved: RefCell<Option<Canvas>>,
    saved_crop: Cell<Option<Crop>>,
    last_window_size: Cell<(u32, u32)>,
    draft: RefCell<Option<Draft>>,
    drag: Cell<Option<(f64, f64, Crop, Option<usize>)>>,
    timer: slint::Timer,
    save_timer: slint::Timer,
    uploads: Cell<u64>,
    save_error: RefCell<String>,
    hidden: Cell<Option<(bool, bool)>>,
    visibility: RefCell<Vec<serde_json::Value>>,
    last_playback: RefCell<serde_json::Value>,
}
fn picture(p: &Picture) -> SharedPixelBuffer<Rgba8Pixel> {
    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&p.rgba, p.width, p.height)
}
fn color(value: &str) -> Option<slint::Color> {
    let rgb = u32::from_str_radix(value.strip_prefix('#')?, 16).ok()?;
    Some(slint::Color::from_rgb_u8(
        (rgb >> 16) as u8,
        (rgb >> 8) as u8,
        rgb as u8,
    ))
}
fn asset(
    path: PathBuf,
    video: bool,
    crop: Option<Crop>,
    max_edge: u32,
    volume: u8,
    cancel: &CancellationToken,
) -> Result<Asset> {
    if !video {
        return Ok(Asset::Still(
            background_image::load(&path, crop, max_edge)
                .context("图片无法读取，请选择其他图片。")?,
        ));
    }
    let player = Playback::open_wallpaper(path, volume, false);
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        ensure!(!cancel.is_cancelled(), "已取消背景导入。");
        if player.read(|s| s.sequence != 0) {
            return Ok(Asset::Video(player));
        }
        if let Some(error) = player.read(|s| s.error.clone()) {
            return Err(anyhow::anyhow!("{error}")).context("媒体无法读取，请选择其他图片或视频。");
        }
        ensure!(Instant::now() < end, "视频读取超时。");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn canvas(asset: Asset, path: PathBuf) -> Canvas {
    match asset {
        Asset::Still(p) => {
            let (width, height) = (p.width, p.height);
            let pixels = picture(&p);
            Canvas {
                image: slint::Image::from_rgba8(pixels.clone()),
                pixels,
                player: None,
                sequence: 0,
                width,
                height,
                path,
                video: false,
            }
        }
        Asset::Video(player) => {
            let (sequence, pixels) = player.read(|s| (s.sequence, s.shared_pixels().unwrap()));
            let (width, height) = (pixels.width(), pixels.height());
            let image = slint::Image::from_rgba8(pixels.clone());
            Canvas {
                image,
                pixels,
                sequence,
                player: Some(player),
                width,
                height,
                path,
                video: true,
            }
        }
    }
}
impl Controller {
    pub fn install(
        ui: &Workbench,
        services: Arc<Services>,
        runtime: Arc<Runtime>,
        jobs: Arc<Mutex<Vec<JoinHandle<()>>>>,
        material: Rc<crate::workbench_material::Controller>,
    ) -> Rc<Self> {
        let c = Rc::new(Self {
            ui: ui.as_weak(),
            services,
            runtime,
            jobs,
            ticket: Arc::new(AtomicU64::new(0)),
            cancel: RefCell::new(CancellationToken::new()),
            pending: Arc::new(Mutex::new(None)),
            material,
            saved: RefCell::new(None),
            saved_crop: Cell::new(None),
            last_window_size: Cell::new((0, 0)),
            draft: RefCell::new(None),
            drag: Cell::new(None),
            timer: slint::Timer::default(),
            save_timer: slint::Timer::default(),
            uploads: Cell::new(0),
            save_error: RefCell::new(String::new()),
            hidden: Cell::new(None),
            visibility: RefCell::new(Vec::new()),
            last_playback: RefCell::new(serde_json::Value::Null),
        });
        ui.on_bg_sync({
            let c = c.clone();
            move || c.sync()
        });
        ui.on_bg_window_resized({
            let c = c.clone();
            move || {
                if let Some(ui) = c.ui.upgrade() {
                    let size = ui.window().size();
                    c.sync_window_size(size.width, size.height);
                }
            }
        });
        ui.on_bg_action({
            let c = c.clone();
            move |action| match action.as_str() {
                "image" => c.choose(false),
                "video" => c.choose(true),
                "cancel" => c.cancel_stage(),
                "color" => c.color(false),
                "picker" => c.open_picker(),
                "remove" => c.remove_background(),
                "reset" => c.color(true),
                _ => {}
            }
        });
        ui.on_bg_picker_change({let weak=ui.as_weak();move|h,s,v|{if let Some(ui)=weak.upgrade(){picker_hsv(&ui,h as f64,s as f64,v as f64);}}});
        ui.on_bg_picker_rgb({let weak=ui.as_weak();move|r,g,b|{if let Some(ui)=weak.upgrade(){let [h,s,v]=portcanvas_native_probe::color_model::hsv([r.clamp(0,255) as u8,g.clamp(0,255) as u8,b.clamp(0,255) as u8]);picker_hsv(&ui,h,s,v);}}});
        ui.on_bg_picker_hex_edited({let weak=ui.as_weak();move|value|{if let Some(ui)=weak.upgrade(){
            ui.set_bg_picker_hex(value.clone());
            if let Some(rgb)=portcanvas_native_probe::color_model::parse(value.as_str()){
                let [h,s,v]=portcanvas_native_probe::color_model::hsv(rgb);picker_hsv_input(&ui,h,s,v,false);ui.set_bg_picker_error("".into());
            }else if value.len()>=7{ui.set_bg_picker_error("请选择有效的背景颜色。".into());}
        }}});
        ui.on_bg_picker_response({let c=c.clone();move|accepted|{
            let Some(ui)=c.ui.upgrade() else{return};
            if ui.get_dialog_kind()!=14{return;}
            if accepted {
                if portcanvas_native_probe::color_model::parse(ui.get_bg_picker_hex().as_str()).is_none(){
                    ui.set_bg_picker_error("请选择有效的背景颜色。".into());
                    return;
                }
                ui.set_bg_hex(ui.get_bg_picker_hex());
            }
            ui.set_bg_color_preview(accepted);
            ui.set_dialog_kind(0);
            if accepted{c.color(false);}
        }});
        ui.on_bg_controls({
            let c = c.clone();
            move || {
                if let Some(ui) = c.ui.upgrade() {
                    if let Some(p) = c.saved.borrow().as_ref().and_then(|c| c.player.as_ref()) {
                        p.volume(ui.get_bg_volume().round().clamp(0., 100.) as u8);
                    }
                }
                c.sync();
                let weak = Rc::downgrade(&c);
                c.save_timer.start(
                    slint::TimerMode::SingleShot,
                    Duration::from_millis(200),
                    move || {
                        if let Some(c) = weak.upgrade() {
                            c.persist();
                        }
                    },
                );
            }
        });
        ui.on_bg_progress({
            let c = c.clone();
            move |ticket, done, total| {
                if ticket.parse::<u64>().ok() == Some(c.ticket.load(Ordering::SeqCst)) {
                    if let Some(ui) = c.ui.upgrade() {
                        ui.set_bg_status(format!("{} / {}", done, total).into());
                    }
                }
            }
        });
        ui.on_bg_ready({
            let c = c.clone();
            move |ticket, error| {
                if ticket.parse::<u64>().ok() == Some(c.ticket.load(Ordering::SeqCst)) {
                    c.ready(error.to_string());
                }
            }
        });
        ui.on_bg_crop_response({
            let c = c.clone();
            move |accepted| c.respond(accepted)
        });
        ui.on_bg_crop_reset({
            let c = c.clone();
            move || {
                if let (Some(ui), Some(d)) = (c.ui.upgrade(), c.draft.borrow_mut().as_mut()) {
                    d.crop = geometry::initial(1., d.ratio);
                    set_crop(&ui, d.crop);
                }
            }
        });
        ui.on_bg_crop_arrow({
            let c = c.clone();
            move |dx, dy, resize| {
                if let Some(d) = c.draft.borrow_mut().as_mut() {
                    d.crop = if resize {
                        geometry::resized(d.crop, 3, dx as f64, dy as f64, d.ratio)
                    } else {
                        geometry::moved(d.crop, dx as f64, dy as f64)
                    };
                    if let Some(ui) = c.ui.upgrade() {
                        set_crop(&ui, d.crop);
                    }
                }
            }
        });
        ui.on_bg_crop_gesture({
            let c = c.clone();
            move |kind, x, y| {
                let x = x as f64;
                let y = y as f64;
                if kind == 2 {
                    c.drag.set(None);
                    return;
                }
                if let Some(d) = c.draft.borrow_mut().as_mut() {
                    if kind == 0 {
                        let corner = [
                            (d.crop.x, d.crop.y),
                            (d.crop.x + d.crop.width, d.crop.y),
                            (d.crop.x, d.crop.y + d.crop.height),
                            (d.crop.x + d.crop.width, d.crop.y + d.crop.height),
                        ]
                        .iter()
                        .position(|&(a, b)| (x - a).abs() < 0.04 && (y - b).abs() < 0.04);
                        c.drag.set(Some((x, y, d.crop, corner)));
                    } else if let Some((a, b, start, corner)) = c.drag.get() {
                        d.crop = if let Some(corner) = corner {
                            geometry::resized(start, corner, x - a, y - b, d.ratio)
                        } else {
                            geometry::moved(start, x - a, y - b)
                        };
                        if let Some(ui) = c.ui.upgrade() {
                            set_crop(&ui, d.crop);
                        }
                    }
                }
            }
        });
        c.reload();
        c
    }
    fn spawn(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.retain(|j| !j.is_finished());
        jobs.push(self.runtime.spawn(f));
    }
    fn begin(&self, cancellable: bool) -> (u64, CancellationToken) {
        self.cancel.borrow().cancel();
        let cancel = CancellationToken::new();
        *self.cancel.borrow_mut() = cancel.clone();
        let ticket = self.ticket.fetch_add(1, Ordering::SeqCst) + 1;
        self.pending.lock().unwrap().take();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_bg_busy(true);
            ui.set_bg_cancellable(cancellable);
            ui.set_bg_error("".into());
        }
        (ticket, cancel)
    }
    fn task(self: &Rc<Self>, ticket: u64, work: impl FnOnce() -> Result<Ready> + Send + 'static) {
        let pending = self.pending.clone();
        let current = self.ticket.clone();
        let weak = self.ui.clone();
        self.spawn(async move {
            let result = tokio::task::spawn_blocking(work)
                .await
                .map_err(anyhow::Error::from)
                .and_then(|v| v);
            let error = match result {
                Ok(ready) => {
                    let mut slot = pending.lock().unwrap();
                    if current.load(Ordering::SeqCst) != ticket {
                        return;
                    }
                    *slot = Some((ticket, ready));
                    String::new()
                }
                Err(e) => {
                    if current.load(Ordering::SeqCst) != ticket {
                        return;
                    }
                    eprintln!("Background operation: {e:#}");
                    e.to_string()
                }
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.invoke_bg_ready(ticket.to_string().into(), error.into())
            });
        });
    }
    pub fn reload(self: &Rc<Self>) {
        let (ticket, cancel) = self.begin(false);
        let s = self.services.clone();
        self.task(ticket, move || saved(&s, &cancel));
    }
    fn choose(self: &Rc<Self>, video: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.get_bg_busy() || ui.get_dialog_kind() != 0 || ui.get_busy() {
            return;
        }
        if let Some(p) = self.saved.borrow().as_ref().and_then(|c| c.player.as_ref()) {
            p.paused(true);
        }
        let path = ui
            .window()
            .with_winit_window(|window| {
                let dialog = rfd::FileDialog::new().set_parent(window).set_title(text(
                    if video {
                        "选择背景视频"
                    } else {
                        "选择背景图片"
                    },
                    ui.get_english(),
                ));
                if video {
                    dialog
                        .add_filter("MP4 / WebM", &["mp4", "m4v", "webm"])
                        .pick_file()
                } else {
                    dialog
                        .add_filter("PNG / JPEG / WebP", &["png", "jpg", "jpeg", "webp"])
                        .pick_file()
                }
            })
            .flatten();
        let Some(path) = path else {
            self.sync();
            return;
        };
        let (ticket, cancel) = self.begin(true);
        let s = self.services.clone();
        let weak = self.ui.clone();
        self.task(ticket, move || {
            let directory = s.preferences.lock().unwrap().backgrounds()?;
            let mut last = Instant::now() - Duration::from_secs(1);
            let source = BackgroundDraft::open(&path, &directory, video, |done, total| {
                ensure!(!cancel.is_cancelled(), "已取消背景导入。");
                if done == total || last.elapsed() >= Duration::from_millis(100) {
                    last = Instant::now();
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.invoke_bg_progress(
                            ticket.to_string().into(),
                            portcanvas_native_probe::file_browser::bytes(done).into(),
                            portcanvas_native_probe::file_browser::bytes(total).into(),
                        )
                    });
                }
                Ok(())
            })?;
            let media = asset(source.path.clone(), video, None, 2048, 0, &cancel)?;
            Ok(Ready {
                asset: Some(media),
                path: Some(source.path.clone()),
                draft: Some(Arc::new(source)),
                preferences: None,
            })
        });
        self.sync();
    }
    fn ready(self: &Rc<Self>, error: String) {
        let Some(ui) = self.ui.upgrade() else { return };
        ui.set_bg_cancellable(false);
        if !error.is_empty() {
            ui.set_bg_color_preview(false);
            ui.set_bg_error(error.into());
            ui.set_bg_status("".into());
            self.recover_players();
            ui.set_bg_busy(false);
            self.sync();
            return;
        }
        let ready = self.pending.lock().unwrap().take();
        let Some((_, ready)) = ready else { return };
        if ready.draft.is_some()
            && (!ui.get_settings_open() || ui.get_native_hidden() || ui.get_dialog_kind() != 0)
        {
            drop(ready);
            ui.set_bg_busy(false);
            self.sync();
            return;
        }
        if let Some(source) = ready.draft {
            let media = canvas(ready.asset.unwrap(), ready.path.unwrap());
            let ratio = (ui.window().size().width as f64 / ui.window().size().height.max(1) as f64)
                / (media.width as f64 / media.height as f64);
            let crop = geometry::initial(1., ratio);
            ui.set_bg_preview(media.image.clone());
            ui.set_bg_preview_width(media.width as i32);
            ui.set_bg_preview_height(media.height as i32);
            set_crop(&ui, crop);
            *self.draft.borrow_mut() = Some(Draft {
                canvas: media,
                source,
                crop,
                ratio,
            });
            ui.set_bg_busy(false);
            ui.set_dialog_kind(8);
        } else if let Some(p) = ready.preferences {
            let previous = self.draft.borrow_mut().take();
            drop(previous);
            if ui.get_dialog_kind() == 8 {
                ui.set_dialog_kind(0);
            }
            ui.set_bg_preview(Default::default());
            let saved_color = p.background_color.clone();
            ui.set_bg_hex(
                saved_color
                    .clone()
                    .unwrap_or_else(|| "#eaf0f8".into())
                    .into(),
            );
            ui.set_bg_color(
                saved_color
                    .as_deref()
                    .and_then(color)
                    .unwrap_or(slint::Color::from_rgb_u8(238, 243, 251)),
            );
            ui.set_bg_custom(saved_color.is_some() || ready.asset.is_some());
            ui.set_bg_volume(p.background_volume as f32);

            let media = ready.asset.map(|a| canvas(a, ready.path.unwrap()));
            ui.set_bg_video(media.as_ref().is_some_and(|m| m.video));
            self.saved_crop.set(p.background_crop);
            let win = ui.window().size();
            self.last_window_size.set((win.width, win.height));
            let raw_crop = p.background_crop.unwrap_or(Crop {
                x: 0.,
                y: 0.,
                width: 1.,
                height: 1.,
            });
            let crop = match &media {
                Some(a) if a.width > 0 && a.height > 0 && win.width > 0 && win.height > 0 => {
                    geometry::adapt_to_window(
                        a.width as f64 / a.height as f64,
                        win.width as f64 / win.height as f64,
                        raw_crop,
                    )
                }
                _ => raw_crop,
            };
            set_saved_crop(&ui, crop);
            if let Some(a) = &media {
                self.material.publish(a.pixels.clone());
                ui.set_bg_width(a.width as i32);
                ui.set_bg_height(a.height as i32);
                self.uploads.set(self.uploads.get() + 1);
            } else {
                self.material.clear();
            }
            ui.set_bg_has_frame(media.is_some());
            *self.saved.borrow_mut() = media;
            ui.set_bg_color_preview(false);
        }
        ui.set_bg_busy(false);
        ui.set_bg_status("".into());
        self.sync();
    }
    fn recover_players(&self) {
        let volume = self
            .ui
            .upgrade()
            .map(|u| u.get_bg_volume() as u8)
            .unwrap_or(0);
        for data in [&self.saved] {
            if let Some(c) = data.borrow_mut().as_mut() {
                if c.video && c.player.is_none() && c.path.exists() {
                    c.player = Some(Playback::open_wallpaper(c.path.clone(), volume, true));
                    c.sequence = 0;
                }
            }
        }
        if let Some(d) = self.draft.borrow_mut().as_mut() {
            if d.canvas.video && d.canvas.player.is_none() && d.source.path.exists() {
                d.canvas.player = Some(Playback::open_wallpaper(d.source.path.clone(), 0, true));
                d.canvas.sequence = 0;
            }
        }
    }
    pub fn respond(self: &Rc<Self>, accepted: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.get_bg_busy() {
            return;
        }
        if !accepted {
            self.cancel_stage();
            return;
        }
        let (source, crop, preview) = {
            let mut draft = self.draft.borrow_mut();
            let Some(d) = draft.as_mut() else { return };
            (d.source.clone(), d.crop, d.canvas.player.take())
        };
        let previous = self
            .saved
            .borrow_mut()
            .as_mut()
            .and_then(|c| c.player.take());
        let (ticket, cancel) = self.begin(false);
        let s = self.services.clone();
        self.task(ticket, move || {
            drop(preview);
            drop(previous);
            source.commit(&s.preferences.lock().unwrap(), crop)?;
            saved(&s, &cancel)
        });
    }
    fn cancel_stage(self: &Rc<Self>) {
        self.cancel.borrow().cancel();
        self.ticket.fetch_add(1, Ordering::SeqCst);
        self.pending.lock().unwrap().take();
        let old = self.draft.borrow_mut().take();
        drop(old);
        self.drag.set(None);
        if let Some(ui) = self.ui.upgrade() {
            ui.set_bg_busy(false);
            ui.set_bg_cancellable(false);
            ui.set_bg_preview(Default::default());
            if ui.get_dialog_kind() == 8 {
                ui.set_dialog_kind(0);
            }
            ui.set_bg_status("".into());
        }
        self.sync();
    }
    fn open_picker(&self){
        let Some(ui)=self.ui.upgrade() else{return};if ui.get_dialog_kind()!=0||ui.get_bg_busy(){return;}
        let rgb=portcanvas_native_probe::color_model::parse(ui.get_bg_hex().as_str()).unwrap_or([238,243,251]);
        let [h,s,v]=portcanvas_native_probe::color_model::hsv(rgb);picker_hsv(&ui,h,s,v);
        ui.set_bg_picker_error("".into());ui.set_dialog_kind(14);
    }
    fn remove_background(self:&Rc<Self>){
        let Some(ui)=self.ui.upgrade() else{return};if ui.get_bg_busy()||ui.get_dialog_kind()!=0{return;}
        let player=self.saved.borrow_mut().as_mut().and_then(|c|c.player.take());
        let (ticket,cancel)=self.begin(false);let services=self.services.clone();
        self.task(ticket,move||{drop(player);services.preferences.lock().unwrap().remove_background_image()?;saved(&services,&cancel)});
    }
    fn color(self: &Rc<Self>, reset: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.get_bg_busy() || ui.get_dialog_kind() != 0 {
            return;
        }
        let color = if reset {
            None
        } else {
            Some(ui.get_bg_hex().to_string())
        };
        let player = self
            .saved
            .borrow_mut()
            .as_mut()
            .and_then(|c| c.player.take());
        let (ticket, cancel) = self.begin(false);
        let s = self.services.clone();
        self.task(ticket, move || {
            drop(player);
            s.preferences.lock().unwrap().save_background_color(color)?;
            saved(&s, &cancel)
        });
    }
    fn persist(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let volume = ui.get_bg_volume().round().clamp(0., 100.) as u8;

        let result = (|| {
            let store = self.services.preferences.lock().unwrap();
            let p = store.read()?;
            if p.background_volume != volume {
                store.save_background_volume(volume)?;
            }

            Ok::<_, anyhow::Error>(())
        })();
        if let Err(e) = result {
            *self.save_error.borrow_mut() = e.to_string();
            ui.set_bg_error(e.to_string().into());
        }
    }
    pub fn sync(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let hidden = ui.get_native_hidden();
        if self.hidden.replace(Some((hidden,ui.get_desktop_expanded()))) != Some((hidden,ui.get_desktop_expanded()))
            && std::env::var_os("PORTCANVAS_WORKBENCH_REPORT").is_some()
        {
            self.visibility.borrow_mut().push(serde_json::json!({"hidden":hidden,"desktopExpanded":ui.get_desktop_expanded(),"textureUploads":self.uploads.get(),"playback":snapshot(self.saved.borrow().as_ref())}));
        }
        if ui.get_bg_cancellable() && (!ui.get_settings_open() || hidden) {
            self.cancel_stage();
            return;
        }
        let preview = self.draft.borrow().is_some();
        if let Some(p) = self.saved.borrow().as_ref().and_then(|c| c.player.as_ref()) {
            p.paused(hidden || preview || ui.get_bg_busy() || (ui.get_material_solid() && ui.get_bg_volume().round() == 0.));
        }
        if let Some(p) = self
            .draft
            .borrow()
            .as_ref()
            .and_then(|d| d.canvas.player.as_ref())
        {
            p.paused(hidden || ui.get_bg_busy());
        }
        let videos = self
            .saved
            .borrow()
            .as_ref()
            .is_some_and(|c| c.player.is_some())
            || self
                .draft
                .borrow()
                .as_ref()
                .is_some_and(|d| d.canvas.player.is_some());
        if !hidden && videos && (!ui.get_material_solid() || preview) {
            if !self.timer.running() {
                let weak = Rc::downgrade(self);
                self.timer.start(
                    slint::TimerMode::Repeated,
                    Duration::from_millis(33),
                    move || {
                        if let Some(c) = weak.upgrade() {
                            c.draw();
                        }
                    },
                );
            }
        } else if self.timer.running() {
            self.timer.stop();
        }
    }
    fn draw(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        for preview in [false, true] {
            if !preview && ui.get_material_solid() { continue; }
            let mut saved = self.saved.borrow_mut();
            let mut draft = self.draft.borrow_mut();
            let c = if preview {
                draft.as_mut().map(|d| &mut d.canvas)
            } else {
                saved.as_mut()
            };
            if let Some(c) = c {
                if let Some(p) = &c.player {
                    let (pixels, sequence, error, fatal) = p.read(|s| {
                        (
                            (s.sequence != c.sequence).then(|| s.shared_pixels()).flatten(),
                            s.sequence,
                            s.error.clone().or(s.audio_error.clone()),
                            s.error.is_some(),
                        )
                    });
                    if let Some(error) = error {
                        let message = if fatal {
                            "媒体无法读取，请选择其他图片或视频。"
                        } else {
                            "背景声音不可用，视频将静音继续播放。"
                        };
                        if ui.get_bg_error() != message {
                            eprintln!("Background playback: {error}");
                            ui.set_bg_error(message.into());
                        }
                    } else if ui.get_bg_error() == "背景声音不可用，视频将静音继续播放。"
                    {
                        ui.set_bg_error("".into());
                    }
                    if fatal {
                        c.player.take();
                    }
                    if sequence != c.sequence {
                        if let Some(pixels) = pixels {
                            c.sequence = sequence;
                            let (width, height) = (pixels.width(), pixels.height());
                            let resized = (c.width, c.height) != (width, height);
                            c.width = width;
                            c.height = height;
                            let old_pixels = std::mem::replace(&mut c.pixels, pixels);
                            if preview {
                                c.image = slint::Image::from_rgba8(c.pixels.clone());
                                ui.set_bg_preview(c.image.clone());
                                if resized {
                                    ui.set_bg_preview_width(width as i32);
                                    ui.set_bg_preview_height(height as i32);
                                }
                            } else {
                                if resized {
                                    ui.set_bg_width(width as i32);
                                    ui.set_bg_height(height as i32);
                                    let win = ui.window().size();
                                    if width > 0 && height > 0 && win.width > 0 && win.height > 0 {
                                        let raw = self.saved_crop.get().unwrap_or(Crop {
                                            x: 0.,
                                            y: 0.,
                                            width: 1.,
                                            height: 1.,
                                        });
                                        let adapted = geometry::adapt_to_window(
                                            width as f64 / height as f64,
                                            win.width as f64 / win.height as f64,
                                            raw,
                                        );
                                        set_saved_crop(&ui, adapted);
                                    }
                                }
                                self.material.publish(c.pixels.clone());
                            }
                            if let Some(p) = &c.player {
                                p.recycle_pixels(old_pixels);
                            }
                            self.uploads.set(self.uploads.get() + 1);
                        }
                    }
                }
            }
        }
        if !self
            .saved
            .borrow()
            .as_ref()
            .is_some_and(|c| c.player.is_some())
            && !self
                .draft
                .borrow()
                .as_ref()
                .is_some_and(|d| d.canvas.player.is_some())
        {
            self.timer.stop();
        }
    }
    /// Dynamically adapts saved background crop (and open crop draft ratio) when the window
    /// switches between non-fullscreen, maximized, fullscreen (F11), or any aspect ratio.
    pub fn sync_window_size(&self, width: u32, height: u32) {
        if width == 0 || height == 0 || self.last_window_size.get() == (width, height) {
            return;
        }
        self.last_window_size.set((width, height));
        let Some(ui) = self.ui.upgrade() else { return };
        let win_aspect = width as f64 / height as f64;
        let mut changed = false;
        if let Some(c) = self.saved.borrow().as_ref() {
            if c.width > 0 && c.height > 0 {
                let raw = self.saved_crop.get().unwrap_or(Crop {
                    x: 0.,
                    y: 0.,
                    width: 1.,
                    height: 1.,
                });
                let adapted =
                    geometry::adapt_to_window(c.width as f64 / c.height as f64, win_aspect, raw);
                set_saved_crop(&ui, adapted);
                changed = true;
            }
        }
        if let Some(d) = self.draft.borrow_mut().as_mut() {
            if d.canvas.width > 0 && d.canvas.height > 0 {
                let src_aspect = d.canvas.width as f64 / d.canvas.height as f64;
                d.ratio = win_aspect / src_aspect;
                d.crop = geometry::adapt_to_window(src_aspect, win_aspect, d.crop);
                set_crop(&ui, d.crop);
                changed = true;
            }
        }
        if changed {
            // Ensure Slint immediately re-evaluates Image `source-clip-*` and wallpaper GPU cache
            // even on single-shot maximize/restore events triggered during BeforeRendering!
            ui.window().request_redraw();
        }
    }
    pub fn flush(&self) {
        if self.save_timer.running() { self.save_timer.stop(); self.persist(); }
    }
    pub fn shutdown(&self) {
        self.cancel.borrow().cancel();
        self.ticket.fetch_add(1, Ordering::SeqCst);
        self.timer.stop();
        if self.save_timer.running() {
            self.save_timer.stop();
            self.persist();
        }
        self.pending.lock().unwrap().take();
        *self.last_playback.borrow_mut() = snapshot(self.saved.borrow().as_ref());
        self.draft.borrow_mut().take();
        self.saved.borrow_mut().take();
    }
    pub fn report(&self) -> serde_json::Value {
        serde_json::json!({"lastPlayback":*self.last_playback.borrow(),"visibility":*self.visibility.borrow(),"textureUploads":self.uploads.get(),"saveError":*self.save_error.borrow(),"draft":self.draft.borrow().is_some(),"video":self.saved.borrow().as_ref().is_some_and(|c|c.player.is_some())})
    }
}
fn set_crop(ui: &Workbench, c: Crop) {
    ui.set_bg_crop_x(c.x as f32);
    ui.set_bg_crop_y(c.y as f32);
    ui.set_bg_crop_width(c.width as f32);
    ui.set_bg_crop_height(c.height as f32);
}
fn set_saved_crop(ui: &Workbench, c: Crop) {
    ui.set_bg_saved_crop_x(c.x as f32);
    ui.set_bg_saved_crop_y(c.y as f32);
    ui.set_bg_saved_crop_width(c.width as f32);
    ui.set_bg_saved_crop_height(c.height as f32);
}
fn saved(s: &Services, cancel: &CancellationToken) -> Result<Ready> {
    let store = s.preferences.lock().unwrap();
    let p = store.read()?;
    let path = store.background_path()?;
    drop(store);
    let media = path
        .as_ref()
        .map(|path| {
            // Load full source frame (crop = None) for both still images and videos so
            // switching between non-fullscreen and fullscreen/other window aspect ratios
            // dynamically re-frames around the saved focal point without double-cropping.
            asset(
                path.clone(),
                p.background_video.is_some(),
                None,
                2560,
                p.background_volume,
                cancel,
            )
        })
        .transpose()?;
    Ok(Ready {
        asset: media,
        draft: None,
        preferences: Some(p),
        path,
    })
}

fn snapshot(canvas: Option<&Canvas>) -> serde_json::Value {
    canvas.and_then(|c|c.player.as_ref()).map(|p|p.read(|s|serde_json::json!({"sequence":s.sequence,"loops":s.loops,"position":s.position,"audioActive":s.audio_active,"audioVolume":s.audio_volume,"error":s.error,"audioError":s.audio_error}))).unwrap_or(serde_json::Value::Null)
}

fn picker_hsv(ui:&Workbench,h:f64,s:f64,v:f64){
    picker_hsv_input(ui,h,s,v,true);
}
fn picker_hsv_input(ui:&Workbench,h:f64,s:f64,v:f64,update_hex:bool){
    use portcanvas_native_probe::color_model::rgb;
    let [r,g,b]=rgb(h,s,v);let [hr,hg,hb]=rgb(h,1.,1.);
    if ui.get_dialog_kind()==14 {ui.set_bg_color_preview(true);}
    ui.set_bg_picker_hue(h as f32);ui.set_bg_picker_saturation(s.clamp(0.,1.) as f32);ui.set_bg_picker_brightness(v.clamp(0.,1.) as f32);
    ui.set_bg_picker_red(r as i32);ui.set_bg_picker_green(g as i32);ui.set_bg_picker_blue(b as i32);
    ui.set_bg_picker_color(slint::Color::from_rgb_u8(r,g,b));ui.set_bg_picker_hue_color(slint::Color::from_rgb_u8(hr,hg,hb));
    if update_hex{ui.set_bg_picker_hex(format!("#{r:02X}{g:02X}{b:02X}").into());}
}
