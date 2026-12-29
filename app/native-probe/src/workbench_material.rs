use crate::workbench_ui::Workbench;
use i_slint_renderer_femtovg::{
    clear_liquid_glass_surfaces, has_liquid_glass_capture_failed, liquid_glass_driver,
    liquid_glass_stats, probe_liquid_glass_ready, reclaim_liquid_glass_caches,
    reclaim_overlay_caches, set_liquid_glass_surfaces, take_liquid_glass_capture_failed,
    LiquidGlassSurface,
};
use portcanvas_native_probe::{
    effects_policy::{Responsiveness, SystemEffects},
    glass_model::Rect,
    liquid_physics::{
        sample_overlay_luma_color, sample_overlay_luma_rgba, sample_settings_luma_color,
        sample_settings_luma_rgba, sample_surface_luma_color, sample_surface_luma_rgba,
        AdaptiveInkState, FluidAxis,
    },
};
#[cfg(windows)]
use portcanvas_native_probe::windows_effects::WindowsEffects;
#[cfg(target_os = "macos")]
use portcanvas_native_probe::macos_effects::MacEffects as WindowsEffects;
#[cfg(target_os = "macos")]
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Rgba8Pixel, SharedPixelBuffer};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

// Only debug builds accept deterministic policy/heartbeat inputs for isolated GUI tests.
#[derive(Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Fixture {
    policy: SystemEffects,
    active: bool,
    late_ms: u64,
}
fn fixture() -> Option<Fixture> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("PORTCANVAS_EFFECTS_FIXTURE") {
        return Some(
            std::fs::read(path)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or(Fixture {
                    policy: SystemEffects {
                        unavailable: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
        );
    }
    None
}

// Left navigation rail (7 items: height=58px, spacing=6px -> pitch=64px, centers at 29..413).
const NAV_PAGES: [i32; 7] = [0, 5, 6, 3, 8, 10, 9];
const NAV_FIRST_CENTER: f32 = 29.0;
const NAV_PITCH: f32 = 64.0;

#[inline]
fn nav_index_to_center(idx: i32) -> f32 {
    NAV_FIRST_CENTER + (idx.clamp(0, 6) as f32) * NAV_PITCH
}

#[inline]
fn y_to_nav_index(ly: f32) -> i32 {
    ((ly - NAV_FIRST_CENTER) / NAV_PITCH)
        .round()
        .clamp(0.0, 6.0) as i32
}

#[inline]
fn page_to_nav_index(page: i32) -> i32 {
    NAV_PAGES.iter().position(|&p| p == page).unwrap_or(0) as i32
}

// Settings sidebar (4 items: height=42px, pitch=50px, centers at 21, 71, 121, 171).
const SETTINGS_FIRST_CENTER: f32 = 21.0;
const SETTINGS_PITCH: f32 = 50.0;

#[inline]
fn settings_index_to_center(idx: i32) -> f32 {
    SETTINGS_FIRST_CENTER + (idx.clamp(0, 3) as f32) * SETTINGS_PITCH
}

#[inline]
fn y_to_settings_index(ly: f32) -> i32 {
    ((ly - SETTINGS_FIRST_CENTER) / SETTINGS_PITCH)
        .round()
        .clamp(0.0, 3.0) as i32
}

#[derive(PartialEq, Clone, Copy)]
struct LumaKey {
    revision: u64,
    has_frame: bool,
    bg_custom: bool,
    bg_color_preview: bool,
    bg_rgb: [u8; 3],
    tint_rgb: [u8; 3],
    opacity_q: i32,
    crop: [u32; 4],
    window: (i32, i32),
    nav_q: [i32; 4],
    header_q: [i32; 4],
    work_q: [i32; 4],
    settings_q: [i32; 4],
    dialog_q: [i32; 4],
    popup_q: [i32; 4],
    work_float_q: [i32; 4],
    scroll_btn_q: [i32; 4],
    session_menu_q: [i32; 4],
    terminal_float_q: [i32; 4],
    popup_over_overlay: bool,
    popup_dark_backdrop: bool,
    dialog_scrim_kind: u8,
    settings_active: bool,
    dialog_active: bool,
}

pub struct Controller {
    ui: slint::Weak<Workbench>,
    #[cfg(target_os = "macos")]
    first_draw_acknowledged: Cell<bool>,
    #[cfg(target_os = "macos")]
    native_background: Cell<Option<(u64, [f32; 4])>>,
    #[cfg(target_os = "macos")]
    native_color: Cell<Option<slint::Color>>,
    #[cfg(target_os = "macos")]
    native_material_state: RefCell<Option<(Vec<[u32; 6]>, i32, u32, bool, bool)>>,
    #[cfg(target_os = "macos")]
    native_material_active: Cell<bool>,
    #[cfg(target_os = "macos")]
    chrome: RefCell<Option<portcanvas_native_probe::macos_window::Chrome>>,
    render_count: Cell<u64>,
    pixels: RefCell<Option<SharedPixelBuffer<Rgba8Pixel>>>,
    revision: Cell<u64>,
    backdrop_blur_rev: Cell<u64>,
    last_blur_layer_key: Cell<u64>,
    settings_was_open: Cell<bool>,
    settings_open_epoch: Cell<u64>,
    luma_key: RefCell<Option<LumaKey>>,
    luma_sampled_at: Cell<Option<Instant>>,
    nav_ink: RefCell<AdaptiveInkState>,
    header_ink: RefCell<AdaptiveInkState>,
    main_ink: RefCell<AdaptiveInkState>,
    settings_ink: RefCell<AdaptiveInkState>,
    dialog_ink: RefCell<AdaptiveInkState>,
    popup_ink: RefCell<AdaptiveInkState>,
    work_float_ink: RefCell<AdaptiveInkState>,
    scroll_btn_ink: RefCell<AdaptiveInkState>,
    session_menu_ink: RefCell<AdaptiveInkState>,
    terminal_float_ink: RefCell<AdaptiveInkState>,
    last_ink_ctrl_key: Cell<(u64, bool, bool, bool, [u8; 3], [u8; 3], i32, [u32; 4])>,
    nav_axis: RefCell<FluidAxis>,
    settings_axis: RefCell<FluidAxis>,
    render_opacity: Cell<f32>,
    opacity_initialized: Cell<bool>,
    physics_active: Cell<bool>,
    physics_last_tick: Cell<Option<Instant>>,
    last_frame_quality: Cell<i32>,
    failed: Cell<bool>,
    software_mode: Cell<bool>,
    software_reason: RefCell<String>,
    capture_fail_redraw_queued: Cell<bool>,
    uploads: Cell<u64>,
    passes: Cell<u64>,
    quality_passes: [Cell<u64>; 3],
    visibility: RefCell<Vec<serde_json::Value>>,
    released: Cell<bool>,
    driver: RefCell<String>,
    error: RefCell<String>,
    os: RefCell<Option<WindowsEffects>>,
    os_report: serde_json::Value,
    policy: Cell<SystemEffects>,
    synthetic: Cell<bool>,
    fixture_active: Cell<bool>,
    fixture_late: Cell<u64>,
    heartbeat: slint::Timer,
    monitor: RefCell<Responsiveness>,
    epoch: Instant,
    last_tick: Cell<Instant>,
    last_render: Cell<Option<Instant>>,
    frame_started: Cell<Option<Instant>>,
    settings_frames: RefCell<Vec<serde_json::Value>>,
    prompted: Cell<bool>,
    ticks: Cell<u64>,
    unsubscribe_errors: RefCell<Vec<String>>,
    transitions: RefCell<Vec<serde_json::Value>>,
    record_geometry: bool,
    last_geometry: Cell<Option<(bool, [f32; 4], [f32; 17])>>,
    geometry: RefCell<Vec<serde_json::Value>>,
    select_events: RefCell<Vec<serde_json::Value>>,
    before_render_hook: RefCell<Option<Box<dyn Fn(u32, u32)>>>,
}

impl Controller {
    pub fn install(ui: &Workbench, pending_draw: Arc<AtomicU64>) -> anyhow::Result<Rc<Self>> {
        let weak = ui.as_weak();
        let os = WindowsEffects::new(move || {
            let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_material_refresh());
        });
        let os_report = os.report();
        // Left vertical nav rail: resting 66w x 58h -> held vertical 74w x 82h (distinct portrait swell!).
        let nav_axis = FluidAxis::new(
            NAV_FIRST_CENTER,
            58.0,
            66.0,
            82.0,
            74.0,
            NAV_FIRST_CENTER,
            nav_index_to_center(6),
        );
        // Settings vertical sidebar: resting 142w x 42h -> held 152w x 54h.
        let settings_axis = FluidAxis::new(
            SETTINGS_FIRST_CENTER,
            42.0,
            142.0,
            54.0,
            152.0,
            SETTINGS_FIRST_CENTER,
            settings_index_to_center(3),
        );
        let c = Rc::new(Self {
            ui: ui.as_weak(),
            #[cfg(target_os = "macos")]
            first_draw_acknowledged: Cell::new(false),
            #[cfg(target_os = "macos")]
            native_background: Cell::new(None),
            #[cfg(target_os = "macos")]
            native_color: Cell::new(None),
            #[cfg(target_os = "macos")]
            native_material_state: RefCell::new(None),
            #[cfg(target_os = "macos")]
            native_material_active: Cell::new(false),
            #[cfg(target_os = "macos")]
            chrome: RefCell::new(None),
            render_count: Cell::new(0),
            pixels: RefCell::new(None),
            revision: Cell::new(0),
            backdrop_blur_rev: Cell::new(0),
            last_blur_layer_key: Cell::new(0),
            settings_was_open: Cell::new(false),
            settings_open_epoch: Cell::new(0),
            luma_key: RefCell::new(None),
            luma_sampled_at: Cell::new(None),
            nav_ink: RefCell::new(AdaptiveInkState::new(false)),
            header_ink: RefCell::new(AdaptiveInkState::new(false)),
            main_ink: RefCell::new(AdaptiveInkState::new(false)),
            settings_ink: RefCell::new(AdaptiveInkState::new(false)),
            dialog_ink: RefCell::new(AdaptiveInkState::new(false)),
            popup_ink: RefCell::new(AdaptiveInkState::new(false)),
            work_float_ink: RefCell::new(AdaptiveInkState::new(false)),
            scroll_btn_ink: RefCell::new(AdaptiveInkState::new(false)),
            session_menu_ink: RefCell::new(AdaptiveInkState::new(false)),
            terminal_float_ink: RefCell::new(AdaptiveInkState::new(false)),
            last_ink_ctrl_key: Cell::new((0, false, false, false, [0, 0, 0], [0, 0, 0], -1, [0; 4])),
            nav_axis: RefCell::new(nav_axis),
            settings_axis: RefCell::new(settings_axis),
            render_opacity: Cell::new((ui.get_bg_material() / 100.0).clamp(0.0, 1.0)),
            opacity_initialized: Cell::new(false),
            physics_active: Cell::new(false),
            physics_last_tick: Cell::new(None),
            last_frame_quality: Cell::new(2),
            failed: Cell::new(false),
            software_mode: Cell::new(false),
            software_reason: RefCell::new(String::new()),
            capture_fail_redraw_queued: Cell::new(false),
            uploads: Cell::new(0),
            passes: Cell::new(0),
            quality_passes: Default::default(),
            visibility: RefCell::new(Vec::new()),
            released: Cell::new(true),
            driver: RefCell::new(String::new()),
            error: RefCell::new(String::new()),
            os: RefCell::new(Some(os)),
            os_report,
            policy: Cell::new(Default::default()),
            synthetic: Cell::new(false),
            fixture_active: Cell::new(false),
            fixture_late: Cell::new(0),
            heartbeat: Default::default(),
            monitor: RefCell::new(Default::default()),
            epoch: Instant::now(),
            last_tick: Cell::new(Instant::now()),
            last_render: Cell::new(None),
            frame_started: Cell::new(None),
            settings_frames: RefCell::new(Vec::new()),
            prompted: Cell::new(false),
            ticks: Cell::new(0),
            unsubscribe_errors: Default::default(),
            transitions: Default::default(),
            record_geometry: std::env::var_os("PORTCANVAS_WORKBENCH_REPORT").is_some(),
            last_geometry: Cell::new(None),
            geometry: RefCell::new(Vec::new()),
            select_events: RefCell::new(Vec::new()),
            before_render_hook: RefCell::new(None),
        });
        ui.set_observe_motion(c.record_geometry);
        ui.on_select_popup_state({
            let c = c.clone();
            move |open| {
                if c.record_geometry && c.select_events.borrow().len() < 64 {
                    c.select_events.borrow_mut().push(serde_json::json!({
                        "open": open,
                        "atMs": c.epoch.elapsed().as_secs_f64() * 1000.0
                    }));
                }
            }
        });
        ui.on_material_refresh({
            let c = c.clone();
            move || c.refresh()
        });
        ui.on_material_controls({
            let c = c.clone();
            move || {
                c.reset_monitor();
                if let Some(ui) = c.ui.upgrade() {
                    c.visibility(ui.get_native_hidden());
                    c.wake_physics(&ui);
                }
            }
        });
        ui.on_glass_opacity_changed({
            let c = c.clone();
            move || {
                if let Some(ui) = c.ui.upgrade() {
                    if !c.opacity_initialized.get() {
                        c.render_opacity
                            .set((ui.get_bg_material() / 100.0).clamp(0.0, 1.0));
                        c.opacity_initialized.set(true);
                    }
                    c.wake_physics(&ui);
                }
            }
        });
        ui.on_nav_pointer({
            let c = c.clone();
            move |kind, ly| {
                let Some(ui) = c.ui.upgrade() else { return };
                let motion = !ui.get_material_solid() && !ui.get_native_hidden();
                match kind {
                    0 => {
                        if motion {
                            let grabbed = c.nav_axis.borrow_mut().press_at(ly, 38.0);
                            ui.set_nav_dragging(grabbed);
                            ui.set_nav_hover_index(y_to_nav_index(ly));
                            c.wake_physics(&ui);
                        } else {
                            let idx = y_to_nav_index(ly);
                            ui.set_page(NAV_PAGES[idx as usize]);
                            c.nav_axis.borrow_mut().snap(
                                nav_index_to_center(idx),
                                0.0,
                                58.0,
                                66.0,
                            );
                            c.sync_nav_to_ui(&ui);
                        }
                    }
                    1 => {
                        if motion {
                            let mut axis = c.nav_axis.borrow_mut();
                            axis.move_to(ly);
                            let dragging = axis.is_dragging();
                            drop(axis);
                            ui.set_nav_dragging(dragging);
                            ui.set_nav_hover_index(y_to_nav_index(ly));
                            c.wake_physics(&ui);
                        }
                    }
                    _ => {
                        let idx = y_to_nav_index(ly);
                        ui.set_nav_dragging(false);
                        ui.set_nav_hover_index(-1);
                        if motion {
                            c.nav_axis
                                .borrow_mut()
                                .release_to(nav_index_to_center(idx));
                            c.wake_physics(&ui);
                        } else {
                            c.nav_axis.borrow_mut().snap(
                                nav_index_to_center(idx),
                                0.0,
                                58.0,
                                66.0,
                            );
                            c.sync_nav_to_ui(&ui);
                        }
                        let target_page = NAV_PAGES[idx as usize];
                        if ui.get_page() != target_page {
                            ui.set_page(target_page);
                        }
                    }
                }
            }
        });
        ui.on_nav_page_synced({
            let c = c.clone();
            move |nav_idx| {
                let Some(ui) = c.ui.upgrade() else { return };
                let center = nav_index_to_center(nav_idx);
                let mut axis = c.nav_axis.borrow_mut();
                if axis.is_holding() {
                    return;
                }
                if (axis.target_center() - center).abs() < 0.5 {
                    return;
                }
                let animated = !ui.get_material_solid() && !ui.get_native_hidden();
                axis.click_to(center, animated);
                drop(axis);
                c.sync_nav_to_ui(&ui);
                if animated {
                    c.wake_physics(&ui);
                }
            }
        });
        ui.on_settings_pointer({
            let c = c.clone();
            move |kind, ly| {
                let Some(ui) = c.ui.upgrade() else { return };
                let motion = !ui.get_material_solid() && !ui.get_native_hidden();
                match kind {
                    0 => {
                        if motion {
                            let grabbed = c.settings_axis.borrow_mut().press_at(ly, 30.0);
                            ui.set_settings_dragging(grabbed);
                            ui.set_settings_hover_index(y_to_settings_index(ly));
                            c.wake_physics(&ui);
                        } else {
                            let idx = y_to_settings_index(ly);
                            ui.set_settings_section(idx);
                            c.settings_axis.borrow_mut().snap(
                                settings_index_to_center(idx),
                                0.0,
                                42.0,
                                142.0,
                            );
                            c.sync_settings_to_ui(&ui);
                        }
                    }
                    1 => {
                        if motion {
                            let mut axis = c.settings_axis.borrow_mut();
                            axis.move_to(ly);
                            let dragging = axis.is_dragging();
                            drop(axis);
                            ui.set_settings_dragging(dragging);
                            ui.set_settings_hover_index(y_to_settings_index(ly));
                            c.wake_physics(&ui);
                        }
                    }
                    _ => {
                        let idx = y_to_settings_index(ly);
                        ui.set_settings_dragging(false);
                        ui.set_settings_hover_index(-1);
                        if motion {
                            c.settings_axis
                                .borrow_mut()
                                .release_to(settings_index_to_center(idx));
                            c.wake_physics(&ui);
                        } else {
                            c.settings_axis.borrow_mut().snap(
                                settings_index_to_center(idx),
                                0.0,
                                42.0,
                                142.0,
                            );
                            c.sync_settings_to_ui(&ui);
                        }
                        if ui.get_settings_section() != idx {
                            ui.set_settings_section(idx);
                        }
                    }
                }
            }
        });
        ui.on_settings_tab_synced({
            let c = c.clone();
            move |idx| {
                let Some(ui) = c.ui.upgrade() else { return };
                let center = settings_index_to_center(idx);
                let mut axis = c.settings_axis.borrow_mut();
                if axis.is_holding() {
                    return;
                }
                if (axis.target_center() - center).abs() < 0.5 {
                    return;
                }
                let animated = !ui.get_material_solid() && !ui.get_native_hidden();
                axis.click_to(center, animated);
                drop(axis);
                c.sync_settings_to_ui(&ui);
                if animated {
                    c.wake_physics(&ui);
                }
            }
        });
        ui.on_material_response({
            let c = c.clone();
            move |accepted| {
                let Some(ui) = c.ui.upgrade() else { return };
                if ui.get_dialog_kind() != 12 {
                    return;
                }
                ui.set_dialog_kind(0);
                if accepted
                    && !c.policy.get().solid()
                    && c.policy.get().effective(ui.get_glass_quality()) == ui.get_glass_quality()
                {
                    ui.set_glass_quality(ui.get_material_suggestion_target());
                    ui.invoke_glass_controls(true);
                }
            }
        });
        c.refresh();
        let sw_before = c.clone();
        let sw_after = c.clone();
        let sw_weak = ui.as_weak();
        let sw_pending_draw = pending_draw.clone();
        i_slint_backend_winit::set_software_frame_hooks(
            Box::new(move |width, height| {
                sw_before.render_count.set(sw_before.render_count.get() + 1);
                if let Some(ui) = sw_before.ui.upgrade() {
                    if !sw_before.software_mode.get() {
                        sw_before.enter_software_mode(
                            &ui,
                            i_slint_backend_winit::software_fallback_reason(),
                        );
                    }
                    if let Some(hook) = sw_before.before_render_hook.borrow().as_ref() {
                        hook(width, height);
                    }
                    sw_before.step_physics(&ui);
                    sw_before.sync_non_inline_ink(&ui);
                }
            }),
            Box::new(move || {
                if let Some(ui) = sw_after.ui.upgrade() {
                    if ui.get_settings_preparing() {
                        ui.set_settings_preparing(false);
                        ui.window().request_redraw();
                    }
                    if sw_after.physics_active.get() && !ui.get_native_hidden() {
                        ui.window().request_redraw();
                    } else {
                        sw_after.physics_last_tick.set(None);
                    }
                }
                sw_after.last_render.set(Some(Instant::now()));
                let ticket = sw_pending_draw.swap(0, Ordering::SeqCst);
                if ticket != 0 {
                    let _ = sw_weak.upgrade_in_event_loop(move |ui| {
                        ui.invoke_desktop_drawn(ticket.to_string().into())
                    });
                }
            }),
        );
        let render = c.clone();
        let weak = ui.as_weak();
        // One owner for material setup/passes/teardown AND existing desktop frame acknowledgement.
        match ui.window().set_rendering_notifier(move |state, api| match state {
                slint::RenderingState::RenderingSetup => {
                    render.failed.set(false);
                    render.luma_key.borrow_mut().take();
                }
                slint::RenderingState::BeforeRendering => {
                    render.render_count.set(render.render_count.get() + 1);
                    if render.record_geometry {
                        render.frame_started.set(Some(Instant::now()));
                    }
                    if let Some(ui) = render.ui.upgrade() {
                        let size = ui.window().size();
                        if let Some(hook) = render.before_render_hook.borrow().as_ref() {
                            hook(size.width, size.height);
                        }
                    }
                    render.draw(api);
                    if render
                        .ui
                        .upgrade()
                        .is_some_and(|ui| ui.get_blur_workbench())
                    {
                        // The workbench is the first explicit cached Layer. Settings and dialogs
                        // are siblings, rendered at full sharpness after it.
                        i_slint_renderer_femtovg::blur_first_cached_layer(
                            3.,
                            render.backdrop_blur_rev.get(),
                        );
                    }
                }
                slint::RenderingState::AfterRendering => {
                    #[cfg(target_os = "macos")]
                    if !render.first_draw_acknowledged.replace(true) {
                        if let Err(error) =
                            portcanvas_native_probe::macos_update::acknowledge_launch()
                        {
                            eprintln!("Update launch acknowledgement: {error:#}");
                        }
                    }
                    #[cfg(target_os = "macos")]
                    render.schedule_macos_present();

                    // Collect live inline FemtoVG GPU pass metrics & driver identity.
                    let stats = liquid_glass_stats();
                    if stats.frame_surface_passes > 0 {
                        let p = u64::from(stats.frame_surface_passes);
                        render.passes.set(render.passes.get() + p);
                        let q = render.last_frame_quality.get().clamp(0, 2) as usize;
                        render.quality_passes[q].set(render.quality_passes[q].get() + p);
                        render.released.set(false);
                        if render.driver.borrow().is_empty() {
                            let drv = liquid_glass_driver();
                            if !drv.is_empty() {
                                *render.driver.borrow_mut() = drv;
                            }
                        }
                    }

                    if let Some(ui) = render.ui.upgrade() {
                        if has_liquid_glass_capture_failed()
                            && !render.failed.get()
                            && !render.capture_fail_redraw_queued.replace(true)
                        {
                            // Guarantee an immediate automatic downgrade frame even when the capture
                            // failure occurred on the final frame of a static UI with zero user input.
                            let weak = render.ui.clone();
                            let _ = weak.upgrade_in_event_loop(|ui| {
                                ui.set_material_status("GPU 玻璃不可用，当前显示基础材质。".into());
                                ui.set_inline_glass(false);
                                ui.set_material_active(false);
                                ui.window().request_redraw();
                            });
                            ui.window().request_redraw();
                        }
                        if ui.get_settings_preparing() {
                            ui.set_settings_preparing(false);
                            ui.window().request_redraw();
                        }
                        if render.physics_active.get() && !ui.get_native_hidden() {
                            ui.window().request_redraw();
                        } else {
                            render.physics_last_tick.set(None);
                        }
                    }
                    if render.record_geometry {
                        if let (Some(started), Some(ui)) =
                            (render.frame_started.take(), render.ui.upgrade())
                        {
                            let phase = ui.get_chrome_layout().settings_opacity;
                            if (ui.get_settings_open() || phase > 0.0)
                                && render.settings_frames.borrow().len() < 240
                            {
                                render.settings_frames.borrow_mut().push(serde_json::json!({
                                    "atMs": render.epoch.elapsed().as_secs_f64() * 1000.0,
                                    "drawMs": started.elapsed().as_secs_f64() * 1000.0,
                                    "phase": phase
                                }));
                            }
                        }
                    }
                    render.last_render.set(Some(Instant::now()));
                    render.watch();
                    let ticket = pending_draw.swap(0, Ordering::SeqCst);
                    if ticket != 0 {
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            ui.invoke_desktop_drawn(ticket.to_string().into())
                        });
                    }
                }
                slint::RenderingState::RenderingTeardown => {
                    #[cfg(target_os = "macos")]
                    if let Some(chrome) = render.chrome.borrow().as_ref() {
                        chrome.cancel_commit();
                    }
                    render.release();
                }
                _ => {}
            }) {
            Ok(()) => {}
            Err(slint::SetRenderingNotifierError::Unsupported) => {
                c.enter_software_mode(ui, i_slint_backend_winit::software_fallback_reason());
            }
            Err(e) => anyhow::bail!("原生绘制通知不可用：{e:?}"),
        }
        Ok(c)
    }

    fn enter_software_mode(&self, ui: &Workbench, fallback_reason: Option<String>) {
        let first = !self.software_mode.replace(true);
        self.failed.set(true);
        clear_liquid_glass_surfaces();
        self.sync_non_inline_ink(ui);
        if ui.get_inline_glass() {
            ui.set_inline_glass(false);
        }
        if ui.get_material_active() {
            ui.set_material_active(false);
        }
        if ui.get_settings_preparing() {
            ui.set_settings_preparing(false);
        }
        if first {
            if let Some(reason) = fallback_reason.filter(|s| !s.trim().is_empty()) {
                portcanvas_native_probe::debug_log::warn(
                    "graphics",
                    &format!("OpenGL unavailable, fell back to software renderer: {reason}"),
                );
                *self.software_reason.borrow_mut() = reason.clone();
                *self.error.borrow_mut() = reason;
                *self.driver.borrow_mut() = "Software (OpenGL fallback)".to_owned();
                ui.set_material_status(
                    "OpenGL 不可用，已自动切换为软件渲染（已关闭液态玻璃）。".into(),
                );
            } else {
                portcanvas_native_probe::debug_log::info(
                    "graphics",
                    "software renderer active (SLINT_BACKEND)",
                );
                *self.driver.borrow_mut() = "Software".to_owned();
                ui.set_material_status("当前使用软件渲染模式（已关闭液态玻璃）。".into());
            }
            ui.window().request_redraw();
        }
    }

    fn wake_physics(&self, ui: &Workbench) {
        if !self.physics_active.get() {
            self.physics_last_tick.set(Some(Instant::now()));
            self.physics_active.set(true);
        }
        ui.window().request_redraw();
    }

    fn sync_nav_to_ui(&self, ui: &Workbench) {
        let axis = self.nav_axis.borrow();
        let cy = axis.center();
        let w = axis.cross();
        let h = axis.length();
        let m = axis.morph();
        if (ui.get_nav_bubble_cy() - cy).abs() > 0.01 {
            ui.set_nav_bubble_cy(cy);
        }
        if (ui.get_nav_bubble_w() - w).abs() > 0.01 {
            ui.set_nav_bubble_w(w);
        }
        if (ui.get_nav_bubble_h() - h).abs() > 0.01 {
            ui.set_nav_bubble_h(h);
        }
        if (ui.get_nav_morph() - m).abs() > 0.001 {
            ui.set_nav_morph(m);
        }
    }

    fn sync_settings_to_ui(&self, ui: &Workbench) {
        let axis = self.settings_axis.borrow();
        let cy = axis.center();
        let w = axis.cross();
        let h = axis.length();
        let m = axis.morph();
        if (ui.get_settings_bubble_cy() - cy).abs() > 0.01 {
            ui.set_settings_bubble_cy(cy);
        }
        if (ui.get_settings_bubble_w() - w).abs() > 0.01 {
            ui.set_settings_bubble_w(w);
        }
        if (ui.get_settings_bubble_h() - h).abs() > 0.01 {
            ui.set_settings_bubble_h(h);
        }
        if (ui.get_settings_morph() - m).abs() > 0.001 {
            ui.set_settings_morph(m);
        }
    }

    fn step_physics(&self, ui: &Workbench) {
        let now = Instant::now();
        let dt = self
            .physics_last_tick
            .replace(Some(now))
            .map(|t| now.duration_since(t).as_secs_f32())
            .unwrap_or(1.0 / 120.0)
            .clamp(0.001, 0.033);

        // Keep initial nav/settings alignment synced if page/section changed before first frame.
        if !self.opacity_initialized.get() {
            let init_op = (ui.get_bg_material() / 100.0).clamp(0.0, 1.0);
            self.render_opacity.set(init_op);
            self.opacity_initialized.set(true);
            let nav_idx = page_to_nav_index(ui.get_page());
            self.nav_axis
                .borrow_mut()
                .snap(nav_index_to_center(nav_idx), 0.0, 58.0, 66.0);
            self.sync_nav_to_ui(ui);
            let set_idx = ui.get_settings_section().clamp(0, 3);
            self.settings_axis
                .borrow_mut()
                .snap(settings_index_to_center(set_idx), 0.0, 42.0, 142.0);
            self.sync_settings_to_ui(ui);
        }

        // Smooth 0% -> 100% opacity interpolation (Video #2 smooth ramp on click, instant feel on drag).
        let target_op = (ui.get_bg_material() / 100.0).clamp(0.0, 1.0);
        let cur_op = self.render_opacity.get();
        let diff_op = target_op - cur_op;
        let op_active = if ui.get_material_solid() || diff_op.abs() <= 0.0008 {
            if cur_op != target_op {
                self.render_opacity.set(target_op);
            }
            false
        } else {
            let k = 1.0 - (-dt / 0.042).exp();
            self.render_opacity.set(cur_op + diff_op * k);
            true
        };

        let mut nav_active = false;
        if self.nav_axis.borrow().is_active() {
            nav_active = self.nav_axis.borrow_mut().step(dt);
            self.sync_nav_to_ui(ui);
        }
        let mut set_active = false;
        if self.settings_axis.borrow().is_active() {
            set_active = self.settings_axis.borrow_mut().step(dt);
            self.sync_settings_to_ui(ui);
        }

        self.physics_active.set(op_active || nav_active || set_active);
    }

    fn sync_non_inline_ink(&self, ui: &Workbench) {
        let dark_theme = ui.get_material_tint().red() < 128;
        self.luma_key.borrow_mut().take();
        if ui.get_nav_on_dark() != dark_theme {
            ui.set_nav_on_dark(dark_theme);
        }
        if ui.get_header_on_dark() != dark_theme {
            ui.set_header_on_dark(dark_theme);
        }
        if ui.get_work_on_dark() != dark_theme {
            ui.set_work_on_dark(dark_theme);
        }
        if ui.get_settings_on_dark() != dark_theme {
            ui.set_settings_on_dark(dark_theme);
        }
        if ui.get_dialog_on_dark() != dark_theme {
            ui.set_dialog_on_dark(dark_theme);
        }
        if ui.get_popup_on_dark() != dark_theme {
            ui.set_popup_on_dark(dark_theme);
        }
        if ui.get_float_on_dark() != dark_theme {
            ui.set_float_on_dark(dark_theme);
        }
        if ui.get_scroll_btn_on_dark() != dark_theme {
            ui.set_scroll_btn_on_dark(dark_theme);
        }
        if ui.get_session_menu_on_dark() != dark_theme {
            ui.set_session_menu_on_dark(dark_theme);
        }
        if ui.get_terminal_float_on_dark() != dark_theme {
            ui.set_terminal_float_on_dark(dark_theme);
        }
    }

    fn update_adaptive_ink(
        &self,
        ui: &Workbench,
        base_opacity: f32,
        tint_rgb: [u8; 3],
        win_size: (f32, f32),
    ) {
        let has_frame = ui.get_bg_has_frame() && !ui.get_bg_color_preview();
        let bg_custom = ui.get_bg_custom();
        let bg_color_preview = ui.get_bg_color_preview();
        let dark_theme = ui.get_material_tint().red() < 128;
        let bg_color = if bg_color_preview {
            ui.get_bg_picker_color()
        } else if bg_custom {
            ui.get_bg_color()
        } else if dark_theme {
            slint::Color::from_rgb_u8(18, 20, 24)
        } else {
            slint::Color::from_rgb_u8(239, 244, 250)
        };
        let bg_rgb = [bg_color.red(), bg_color.green(), bg_color.blue()];
        let crop = [
            ui.get_bg_saved_crop_x(),
            ui.get_bg_saved_crop_y(),
            ui.get_bg_saved_crop_width(),
            ui.get_bg_saved_crop_height(),
        ];
        let full_win = Rect {
            x: 0.0,
            y: 0.0,
            width: win_size.0.max(1.0),
            height: win_size.1.max(1.0),
        };
        let nr = ui.get_material_nav_rect();
        let nav_rect = if nr.width > 8.0 && nr.height > 8.0 {
            Rect {
                x: nr.x,
                y: nr.y,
                width: nr.width,
                height: nr.height,
            }
        } else {
            full_win
        };
        let hr = ui.get_material_header_rect();
        let header_rect = if hr.width > 16.0 && hr.height > 8.0 {
            Rect {
                x: hr.x,
                y: hr.y,
                width: hr.width,
                height: hr.height,
            }
        } else {
            Rect {
                x: 0.0,
                y: 0.0,
                width: win_size.0.max(1.0),
                height: 58.0_f32.min(win_size.1.max(1.0)),
            }
        };
        let wr = ui.get_desktop_work_rect();
        let work_rect = if wr.width > 32.0 && wr.height > 32.0 {
            Rect {
                x: wr.x,
                y: wr.y,
                width: wr.width,
                height: wr.height,
            }
        } else {
            full_win
        };
        let sr = ui.get_material_settings_rect();
        let settings_rect = if sr.width > 64.0 && sr.height > 64.0 {
            Rect {
                x: sr.x,
                y: sr.y,
                width: sr.width,
                height: sr.height,
            }
        } else {
            let sw = (win_size.0 - 64.0).clamp(64.0, 840.0);
            let sh = (win_size.1 - 64.0).clamp(64.0, 640.0);
            Rect {
                x: ((win_size.0 - sw) * 0.5).max(0.0),
                y: ((win_size.1 - sh) * 0.5).max(0.0),
                width: sw,
                height: sh,
            }
        };
        let dr = ui.get_material_dialog_rect();
        let dialog_rect = if dr.width > 32.0 && dr.height > 32.0 {
            Rect {
                x: dr.x,
                y: dr.y,
                width: dr.width,
                height: dr.height,
            }
        } else {
            settings_rect
        };
        let pr = ui.get_material_popup_rect();
        let popup_rect = (pr.width > 16.0 && pr.height > 16.0).then_some(Rect {
            x: pr.x,
            y: pr.y,
            width: pr.width,
            height: pr.height,
        });
        let wfr = ui.get_material_work_float_rect();
        let work_float_rect = (wfr.width > 16.0 && wfr.height > 16.0).then_some(Rect {
            x: wfr.x,
            y: wfr.y,
            width: wfr.width,
            height: wfr.height,
        });
        let sbr = ui.get_material_scroll_btn_rect();
        let scroll_btn_rect = (sbr.width > 16.0 && sbr.height > 16.0).then_some(Rect {
            x: sbr.x,
            y: sbr.y,
            width: sbr.width,
            height: sbr.height,
        });
        let smr = ui.get_material_session_menu_rect();
        let session_menu_rect = (smr.width > 16.0 && smr.height > 16.0).then_some(Rect {
            x: smr.x,
            y: smr.y,
            width: smr.width,
            height: smr.height,
        });
        let tfr = ui.get_material_terminal_float_rect();
        let terminal_float_rect = (tfr.width > 16.0 && tfr.height > 16.0).then_some(Rect {
            x: tfr.x,
            y: tfr.y,
            width: tfr.width,
            height: tfr.height,
        });
        let popup_over_overlay = ui.get_secondary_overlay_open();
        let popup_dark_backdrop = ui.get_context_menu_dark_backdrop();
        let painted_dialog = ui.get_painted_dialog();
        let settings_active = ui.get_material_settings_visible()
            || popup_over_overlay
            || !ui.get_toast_message().is_empty();
        let dialog_active = painted_dialog != 0 || ui.get_dialog_kind() != 0;
        let rect_center_in = |inner: Rect, outer: Rect| -> bool {
            let cx = inner.x + inner.width * 0.5;
            let cy = inner.y + inner.height * 0.5;
            cx >= outer.x
                && cx <= outer.x + outer.width
                && cy >= outer.y
                && cy <= outer.y + outer.height
        };
        // 0 = ColorPicker not overlapping Settings (0% scrim, single 50% glass)
        // 1 = General modal dialog (28.2% black scrim, single 50% glass)
        // 2 = ColorPicker overlapping open Settings panel (13% #233450 scrim + 50% Settings + 50% ColorPicker)
        let dialog_scrim_kind: u8 = if painted_dialog == 14 {
            if ui.get_settings_open() && rect_center_in(dialog_rect, settings_rect) {
                2
            } else {
                0
            }
        } else {
            1
        };
        let qrect = |r: Rect| -> [i32; 4] {
            [
                (r.x / 4.0).round() as i32,
                (r.y / 4.0).round() as i32,
                (r.width / 4.0).round() as i32,
                (r.height / 4.0).round() as i32,
            ]
        };
        let key = LumaKey {
            revision: self.revision.get(),
            has_frame,
            bg_custom,
            bg_color_preview,
            bg_rgb,
            tint_rgb,
            opacity_q: (base_opacity * 200.0).round() as i32,
            crop: crop.map(f32::to_bits),
            window: (win_size.0.round() as i32, win_size.1.round() as i32),
            nav_q: qrect(nav_rect),
            header_q: qrect(header_rect),
            work_q: qrect(work_rect),
            settings_q: if settings_active { qrect(settings_rect) } else { [0; 4] },
            dialog_q: if dialog_active { qrect(dialog_rect) } else { [0; 4] },
            popup_q: popup_rect.map(qrect).unwrap_or([0; 4]),
            work_float_q: work_float_rect.map(qrect).unwrap_or([0; 4]),
            scroll_btn_q: scroll_btn_rect.map(qrect).unwrap_or([0; 4]),
            session_menu_q: session_menu_rect.map(qrect).unwrap_or([0; 4]),
            terminal_float_q: terminal_float_rect.map(qrect).unwrap_or([0; 4]),
            popup_over_overlay,
            popup_dark_backdrop,
            dialog_scrim_kind,
            settings_active,
            dialog_active,
        };
        let is_video = ui.get_bg_video() && has_frame;
        let now = Instant::now();
        let prev_key = *self.luma_key.borrow();
        if let Some(previous) = prev_key {
            // Throttle changes in video pixels only. Geometry and user controls still sample immediately.
            if previous == key || (is_video
                && LumaKey { revision: key.revision, ..previous } == key
                && self.luma_sampled_at.get().is_some_and(|at| now.duration_since(at) < Duration::from_millis(220)))
            {
                return;
            }
        }
        *self.luma_key.borrow_mut() = Some(key);
        self.luma_sampled_at.set(Some(now));
        let prev_settings_active = prev_key.is_some_and(|k| k.settings_active);
        let prev_dialog_active = prev_key.is_some_and(|k| k.dialog_active);

        // Non-video backdrops (static photos, solid colors, default gradient) ALWAYS evaluate
        // deterministically in 1 step — including after geometry changes such as terminal drawer
        // open/close, window resize, or menu anchor movement — so static surfaces can NEVER freeze
        // mid-EMA! Live video playback (`bg_video == true`) keeps EMA + hysteresis + 0.80s dwell,
        // snapping immediately only on explicit user control changes.
        let static_rev = if is_video { 0 } else { self.revision.get() };
        let ctrl_key = (
            static_rev,
            has_frame,
            bg_custom,
            bg_color_preview,
            bg_rgb,
            tint_rgb,
            (base_opacity * 200.0).round() as i32,
            crop.map(f32::to_bits),
        );
        let user_ctrl_changed = self.last_ink_ctrl_key.replace(ctrl_key) != ctrl_key;
        let deterministic = !is_video || user_ctrl_changed;

        let (dlg_scrim_rgb, dlg_scrim_a, dlg_extra_layer) = match dialog_scrim_kind {
            0 => ([0u8, 0, 0], 0.0_f32, false),
            2 => ([35u8, 52, 80], 0.13_f32, true),
            _ => ([0u8, 0, 0], 0.282_f32, false),
        };
        let (pop_scrim_rgb, pop_scrim_a, pop_extra_layer) = if popup_over_overlay {
            if painted_dialog != 0 && painted_dialog != 14 {
                ([0u8, 0, 0], 0.282_f32, true)
            } else {
                ([35u8, 52, 80], 0.13_f32, true)
            }
        } else {
            ([0u8, 0, 0], 0.0_f32, false)
        };

        let (
            (nav_m, nav_bf),
            (hdr_m, hdr_bf),
            (main_m, main_bf),
            set_sample,
            dlg_sample,
            pop_sample,
            wf_sample,
            sb_sample,
            sm_sample,
            tf_sample,
        ) = if has_frame {
            if let Some(pixels) = self.pixels.borrow().as_ref() {
                let bytes = pixels.as_bytes();
                let img_size = (pixels.width(), pixels.height());
                let set_sample = settings_active.then(|| {
                    sample_settings_luma_rgba(
                        bytes,
                        img_size,
                        crop,
                        win_size,
                        settings_rect,
                        tint_rgb,
                        base_opacity,
                    )
                });
                let dlg_sample = dialog_active.then(|| {
                    sample_overlay_luma_rgba(
                        bytes,
                        img_size,
                        crop,
                        win_size,
                        dialog_rect,
                        tint_rgb,
                        base_opacity,
                        dlg_scrim_rgb,
                        dlg_scrim_a,
                        dlg_extra_layer,
                    )
                });
                let pop_sample = popup_rect.map(|rect| {
                    if popup_dark_backdrop {
                        // Context menu over dark `#161a20` log viewer terminal surface.
                        sample_surface_luma_color([22, 26, 32], tint_rgb, 0.50)
                    } else {
                        sample_overlay_luma_rgba(
                            bytes,
                            img_size,
                            crop,
                            win_size,
                            rect,
                            tint_rgb,
                            base_opacity,
                            pop_scrim_rgb,
                            pop_scrim_a,
                            pop_extra_layer,
                        )
                    }
                });
                let wf_sample = work_float_rect.map(|rect| {
                    sample_overlay_luma_rgba(
                        bytes,
                        img_size,
                        crop,
                        win_size,
                        rect,
                        tint_rgb,
                        base_opacity,
                        [0, 0, 0],
                        0.0,
                        false,
                    )
                });
                let sb_sample = scroll_btn_rect.map(|rect| {
                    sample_overlay_luma_rgba(
                        bytes,
                        img_size,
                        crop,
                        win_size,
                        rect,
                        tint_rgb,
                        base_opacity,
                        [0, 0, 0],
                        0.0,
                        false,
                    )
                });
                let sm_sample = session_menu_rect.map(|rect| {
                    sample_overlay_luma_rgba(
                        bytes,
                        img_size,
                        crop,
                        win_size,
                        rect,
                        tint_rgb,
                        base_opacity,
                        [0, 0, 0],
                        0.0,
                        false,
                    )
                });
                let tf_sample = terminal_float_rect.map(|rect| {
                    sample_overlay_luma_rgba(
                        bytes,
                        img_size,
                        crop,
                        win_size,
                        rect,
                        tint_rgb,
                        base_opacity,
                        [0, 0, 0],
                        0.0,
                        false,
                    )
                });
                (
                    sample_surface_luma_rgba(
                        bytes,
                        img_size,
                        crop,
                        win_size,
                        nav_rect,
                        tint_rgb,
                        base_opacity,
                        0.0,
                    ),
                    sample_surface_luma_rgba(
                        bytes,
                        img_size,
                        crop,
                        win_size,
                        header_rect,
                        tint_rgb,
                        base_opacity,
                        0.0,
                    ),
                    sample_surface_luma_rgba(
                        bytes,
                        img_size,
                        crop,
                        win_size,
                        work_rect,
                        tint_rgb,
                        base_opacity,
                        0.0,
                    ),
                    set_sample,
                    dlg_sample,
                    pop_sample,
                    wf_sample,
                    sb_sample,
                    sm_sample,
                    tf_sample,
                )
            } else {
                let m = sample_surface_luma_color(bg_rgb, tint_rgb, base_opacity);
                let pop_sample = popup_rect.map(|_| {
                    if popup_dark_backdrop {
                        sample_surface_luma_color([22, 26, 32], tint_rgb, 0.50)
                    } else {
                        sample_overlay_luma_color(
                            bg_rgb,
                            tint_rgb,
                            base_opacity,
                            pop_scrim_rgb,
                            pop_scrim_a,
                            pop_extra_layer,
                        )
                    }
                });
                let float_sample = sample_overlay_luma_color(
                    bg_rgb,
                    tint_rgb,
                    base_opacity,
                    [0, 0, 0],
                    0.0,
                    false,
                );
                (
                    m,
                    m,
                    m,
                    settings_active.then(|| sample_settings_luma_color(bg_rgb, tint_rgb, base_opacity)),
                    dialog_active.then(|| {
                        sample_overlay_luma_color(
                            bg_rgb,
                            tint_rgb,
                            base_opacity,
                            dlg_scrim_rgb,
                            dlg_scrim_a,
                            dlg_extra_layer,
                        )
                    }),
                    pop_sample,
                    work_float_rect.map(|_| float_sample),
                    scroll_btn_rect.map(|_| float_sample),
                    session_menu_rect.map(|_| float_sample),
                    terminal_float_rect.map(|_| float_sample),
                )
            }
        } else {
            let m = sample_surface_luma_color(bg_rgb, tint_rgb, base_opacity);
            let pop_sample = popup_rect.map(|_| {
                if popup_dark_backdrop {
                    sample_surface_luma_color([22, 26, 32], tint_rgb, 0.50)
                } else {
                    sample_overlay_luma_color(
                        bg_rgb,
                        tint_rgb,
                        base_opacity,
                        pop_scrim_rgb,
                        pop_scrim_a,
                        pop_extra_layer,
                    )
                }
            });
            let float_sample = sample_overlay_luma_color(
                bg_rgb,
                tint_rgb,
                base_opacity,
                [0, 0, 0],
                0.0,
                false,
            );
            (
                m,
                m,
                m,
                settings_active.then(|| sample_settings_luma_color(bg_rgb, tint_rgb, base_opacity)),
                dialog_active.then(|| {
                    sample_overlay_luma_color(
                        bg_rgb,
                        tint_rgb,
                        base_opacity,
                        dlg_scrim_rgb,
                        dlg_scrim_a,
                        dlg_extra_layer,
                    )
                }),
                pop_sample,
                work_float_rect.map(|_| float_sample),
                scroll_btn_rect.map(|_| float_sample),
                session_menu_rect.map(|_| float_sample),
                terminal_float_rect.map(|_| float_sample),
            )
        };
        let nav_dark = self
            .nav_ink
            .borrow_mut()
            .update(nav_m, nav_bf, deterministic, now);
        let header_dark = self
            .header_ink
            .borrow_mut()
            .update(hdr_m, hdr_bf, deterministic, now);
        let work_dark = self
            .main_ink
            .borrow_mut()
            .update(main_m, main_bf, deterministic, now);
        if ui.get_nav_on_dark() != nav_dark {
            ui.set_nav_on_dark(nav_dark);
        }
        if ui.get_header_on_dark() != header_dark {
            ui.set_header_on_dark(header_dark);
        }
        if ui.get_work_on_dark() != work_dark {
            ui.set_work_on_dark(work_dark);
        }
        if let Some((set_m, set_bf)) = set_sample {
            let settings_dark = self.settings_ink.borrow_mut().update(
                set_m,
                set_bf,
                deterministic || !prev_settings_active,
                now,
            );
            if ui.get_settings_on_dark() != settings_dark {
                ui.set_settings_on_dark(settings_dark);
            }
        }
        if let Some((dlg_m, dlg_bf)) = dlg_sample {
            let dialog_dark = self.dialog_ink.borrow_mut().update(
                dlg_m,
                dlg_bf,
                deterministic || !prev_dialog_active,
                now,
            );
            if ui.get_dialog_on_dark() != dialog_dark {
                ui.set_dialog_on_dark(dialog_dark);
            }
        }
        // Popups/context menus/floaters snap immediately to their newly opened anchor coordinates.
        if let Some((pop_m, pop_bf)) = pop_sample {
            let popup_dark = self.popup_ink.borrow_mut().update(pop_m, pop_bf, true, now);
            if ui.get_popup_on_dark() != popup_dark {
                ui.set_popup_on_dark(popup_dark);
            }
        }
        if let Some((wf_m, wf_bf)) = wf_sample {
            let work_float_dark = self
                .work_float_ink
                .borrow_mut()
                .update(wf_m, wf_bf, true, now);
            if ui.get_float_on_dark() != work_float_dark {
                ui.set_float_on_dark(work_float_dark);
            }
        }
        if let Some((sb_m, sb_bf)) = sb_sample {
            let scroll_btn_dark = self
                .scroll_btn_ink
                .borrow_mut()
                .update(sb_m, sb_bf, true, now);
            if ui.get_scroll_btn_on_dark() != scroll_btn_dark {
                ui.set_scroll_btn_on_dark(scroll_btn_dark);
            }
        }
        if let Some((sm_m, sm_bf)) = sm_sample {
            let session_menu_dark = self
                .session_menu_ink
                .borrow_mut()
                .update(sm_m, sm_bf, true, now);
            if ui.get_session_menu_on_dark() != session_menu_dark {
                ui.set_session_menu_on_dark(session_menu_dark);
            }
        }
        if let Some((tf_m, tf_bf)) = tf_sample {
            let terminal_float_dark = self
                .terminal_float_ink
                .borrow_mut()
                .update(tf_m, tf_bf, true, now);
            if ui.get_terminal_float_on_dark() != terminal_float_dark {
                ui.set_terminal_float_on_dark(terminal_float_dark);
            }
        }
    }

    fn reset_monitor(&self) {
        self.heartbeat.stop();
        self.monitor.borrow_mut().reset();
        self.last_tick.set(Instant::now());
    }

    fn refresh(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let synthetic = fixture();
        let policy = synthetic.as_ref().map(|f| f.policy).unwrap_or_else(|| {
            self.os
                .borrow()
                .as_ref()
                .map(|o| o.read())
                .unwrap_or_default()
        });
        self.synthetic.set(synthetic.is_some());
        self.fixture_active
            .set(synthetic.as_ref().is_some_and(|f| f.active));
        self.fixture_late
            .set(synthetic.map(|f| f.late_ms.min(10000)).unwrap_or(0));
        let changed = self.policy.replace(policy) != policy;
        if std::env::var_os("PORTCANVAS_WORKBENCH_REPORT").is_some()
            && (changed || self.transitions.borrow().is_empty())
        {
            self.transitions.borrow_mut().push(serde_json::json!({
                "policy": policy,
                "preferred": ui.get_glass_quality(),
                "opacity": ui.get_bg_material(),
                "beforePasses": self.passes.get(),
                "beforeUploads": self.uploads.get()
            }));
        }
        self.reset_monitor();
        ui.set_high_contrast(policy.high_contrast);
        ui.set_material_solid(policy.solid());
        ui.set_material_status(
            if self.software_mode.get() {
                if self.software_reason.borrow().is_empty() {
                    "当前使用软件渲染模式（已关闭液态玻璃）。"
                } else {
                    "OpenGL 不可用，已自动切换为软件渲染（已关闭液态玻璃）。"
                }
            } else if policy.notice().is_empty() && self.failed.get() {
                "GPU 玻璃不可用，当前显示基础材质。"
            } else {
                policy.notice()
            }
            .into(),
        );
        if changed && ui.get_dialog_kind() == 12 {
            ui.set_dialog_kind(0);
        }
        self.luma_key.borrow_mut().take();
        ui.window().request_redraw();
    }

    fn can_monitor(&self, ui: &Workbench) -> bool {
        !self.prompted.get()
            && !ui.get_native_hidden()
            && !ui.get_desktop_expanded()
            && !ui.get_settings_open()
            && !ui.get_update_busy()
            && ui.get_native_focused()
            && ui.get_dialog_kind() == 0
            && !ui.get_system_busy()
            && !ui.get_migration_busy()
            && !ui.get_busy()
            && !ui.get_bg_busy()
            && !ui.get_file_mutating()
            && !ui.get_terminal_busy()
            && ui.get_glass_loaded()
            && ui.get_glass_quality() > 0
            && (ui.get_material_active() || ui.get_native_material())
            && self.policy.get() == SystemEffects::default()
    }

    fn watch(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if !self.can_monitor(&ui) {
            self.reset_monitor();
            return;
        }
        if !self.heartbeat.running() {
            self.last_tick.set(Instant::now());
            let weak = Rc::downgrade(self);
            self.heartbeat.start(
                slint::TimerMode::Repeated,
                Duration::from_millis(250),
                move || {
                    if let Some(c) = weak.upgrade() {
                        c.tick();
                    }
                },
            );
        }
    }

    fn tick(&self) {
        let Some(ui) = self.ui.upgrade() else {
            self.reset_monitor();
            return;
        };
        if !self.can_monitor(&ui)
            || (!self.fixture_active.get()
                && self
                    .last_render
                    .get()
                    .is_none_or(|t| t.elapsed() > Duration::from_millis(500)))
        {
            self.reset_monitor();
            return;
        }
        let now = Instant::now();
        let previous = self.last_tick.replace(now);
        let late = if self.synthetic.get() {
            self.fixture_late.get()
        } else {
            now.duration_since(previous).as_millis().saturating_sub(250) as u64
        };
        self.ticks.set(self.ticks.get() + 1);
        if self
            .monitor
            .borrow_mut()
            .sample(self.epoch.elapsed().as_millis() as u64, late)
        {
            self.prompted.set(true);
            self.heartbeat.stop();
            let target = (ui.get_glass_quality() - 1).max(0);
            ui.set_material_suggestion_target(target);
            ui.set_dialog_title("降低玻璃效果？".into());
            ui.set_dialog_message(
                crate::workbench::text(
                    if target == 1 {
                        "界面持续响应较慢，是否将玻璃效果切换到均衡？"
                    } else {
                        "界面持续响应较慢，是否将玻璃效果切换到轻量？"
                    },
                    ui.get_english(),
                )
                .into(),
            );
            ui.set_dialog_kind(12);
        }
    }

    /// Register a lightweight callback invoked on `BeforeRendering` with current physical window size.
    pub fn set_window_resize_hook(&self, hook: impl Fn(u32, u32) + 'static) {
        *self.before_render_hook.borrow_mut() = Some(Box::new(hook));
    }

    /// Share the same CPU buffer with Slint's backdrop Image & adaptive luminance sampler.
    pub fn publish(&self, pixels: SharedPixelBuffer<Rgba8Pixel>) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_bg_frame(slint::Image::from_rgba8(pixels.clone()));
            *self.pixels.borrow_mut() = Some(pixels);
            self.revision.set(self.revision.get().wrapping_add(1));
            self.uploads.set(self.uploads.get() + 1);
            ui.window().request_redraw();
        }
    }

    pub fn clear(&self) {
        self.pixels.borrow_mut().take();
        self.revision.set(self.revision.get().wrapping_add(1));
        self.luma_key.borrow_mut().take();
        #[cfg(target_os = "macos")]
        self.native_background.set(None);
        if let Some(ui) = self.ui.upgrade() {
            ui.set_bg_frame(Default::default());
            ui.set_material_nav(Default::default());
            ui.set_material_header(Default::default());
            ui.set_material_terminal(Default::default());
            ui.set_material_work(Default::default());
            ui.window().request_redraw();
        }
    }

    fn release(&self) {
        clear_liquid_glass_surfaces();
        reclaim_liquid_glass_caches();
        self.luma_key.borrow_mut().take();
        self.released.set(true);
    }

    fn draw(&self, api: &slint::GraphicsAPI) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.record_geometry {
            let r = ui.get_desktop_work_rect();
            let c = ui.get_chrome_layout();
            let state = (
                ui.get_desktop_expanded(),
                [r.x, r.y, r.width, r.height],
                [
                    c.nav,
                    c.drawer,
                    c.drawer_x,
                    c.settings_y,
                    c.settings_opacity,
                    c.settings_tab,
                    c.page,
                    c.dialog_y,
                    c.dialog_opacity,
                    c.advanced,
                    c.connection_height,
                    c.busy_phase,
                    c.busy_wave,
                    c.busy,
                    c.select_phase,
                    c.select_y,
                    c.select_height,
                ],
            );
            if self.last_geometry.replace(Some(state)) != Some(state)
                && self.geometry.borrow().len() < 2048
            {
                self.geometry.borrow_mut().push(serde_json::json!({
                    "ms": self.epoch.elapsed().as_millis(),
                    "expanded": state.0,
                    "rect": state.1,
                    "chrome": state.2
                }));
            }
        }
        #[cfg(target_os = "macos")]
        {
            if self.chrome.borrow().is_none() {
                let weak = self.ui.clone();
                let chrome = ui
                    .window()
                    .with_winit_window(|window| {
                        portcanvas_native_probe::macos_window::Chrome::new(window, move |action| {
                            if let Some(ui) = weak.upgrade() {
                                ui.invoke_native_action(action);
                            }
                        })
                    })
                    .flatten();
                *self.chrome.borrow_mut() = chrome;
            }
            let mut panels = vec![];
            if !ui.get_desktop_expanded() {
                panels.push(ui.get_desktop_work_rect());
                panels.push(ui.get_material_nav_rect());
            }
            panels.push(ui.get_material_header_rect());
            if ui.get_terminal_visible() && !ui.get_desktop_expanded() {
                panels.push(ui.get_material_terminal_rect());
            }
            let ordinary = panels.len();
            if ui.get_material_settings_visible() {
                panels.push(ui.get_material_settings_rect());
            }
            let extra_modal = ui.get_material_extra_modal_rect();
            if extra_modal.width > 16.0 && extra_modal.height > 16.0 {
                panels.push(extra_modal);
            }
            if ui.get_painted_dialog() != 0 {
                panels.push(ui.get_material_dialog_rect());
            }
            let rects = panels
                .iter()
                .enumerate()
                .map(|(n, r)| {
                    [
                        r.x,
                        r.y,
                        r.width,
                        r.height,
                        r.radius,
                        if n >= ordinary { 1.0 } else { 0.0 },
                    ]
                })
                .collect::<Vec<_>>();
            let enabled = !self.policy.get().solid() && !ui.get_native_hidden();
            let quality = self.policy.get().effective(ui.get_glass_quality());
            let opacity = ui.get_bg_material() / 100.;
            let dark = ui.get_material_tint().red() < 128;
            let color = if ui.get_bg_custom() {
                ui.get_bg_color()
            } else {
                ui.get_material_tint()
            };
            if let Some(chrome) = self.chrome.borrow().as_ref() {
                let crop = [
                    ui.get_bg_saved_crop_x(),
                    ui.get_bg_saved_crop_y(),
                    ui.get_bg_saved_crop_width(),
                    ui.get_bg_saved_crop_height(),
                ];
                let key = (self.revision.get(), crop);
                if self.native_background.get() != Some(key) {
                    let pixels = self.pixels.borrow();
                    chrome.background(
                        pixels.as_ref().map(|p| (p.as_bytes(), p.width(), p.height())),
                        crop,
                    );
                    self.native_background.set(Some(key));
                    self.uploads
                        .set(self.uploads.get() + u64::from(pixels.is_some()));
                }
                if self.native_color.replace(Some(color)) != Some(color) {
                    chrome.color(color);
                }
            }
            let mat_state = (
                rects
                    .iter()
                    .map(|r| r.map(f32::to_bits))
                    .collect::<Vec<_>>(),
                quality,
                opacity.to_bits(),
                dark,
                enabled,
            );
            let active = if self.native_material_state.borrow().as_ref() != Some(&mat_state) {
                let updated = self
                    .chrome
                    .borrow_mut()
                    .as_mut()
                    .is_some_and(|chrome| chrome.update(&rects, quality, opacity, dark, enabled));
                *self.native_material_state.borrow_mut() = Some(mat_state);
                self.native_material_active.set(updated);
                updated
            } else {
                self.native_material_active.get()
            };
            if ui.get_native_material() != active {
                ui.set_native_material(active);
            }
            if active {
                clear_liquid_glass_surfaces();
                self.sync_non_inline_ink(&ui);
                if ui.get_inline_glass() {
                    reclaim_liquid_glass_caches();
                    ui.set_inline_glass(false);
                }
                if ui.get_material_active() {
                    ui.set_material_active(false);
                }
                self.step_physics(&ui);
                return;
            }
        }
        if ui.get_native_hidden() {
            return;
        }
        self.step_physics(&ui);

        // Track Settings open/close session edges BEFORE any solid/non-GL/failed early return so
        // toggling system transparency OFF while Settings is open and then closing Settings NEVER
        // skips VRAM reclaim or epoch tracking!
        let settings_open_now = ui.get_settings_open();
        let settings_was_open = self.settings_was_open.replace(settings_open_now);
        if settings_open_now && !settings_was_open {
            self.settings_open_epoch
                .set(self.settings_open_epoch.get().wrapping_add(1));
            self.backdrop_blur_rev
                .set(self.backdrop_blur_rev.get().wrapping_add(1));
        } else if !settings_open_now && settings_was_open {
            reclaim_overlay_caches();
        }

        // If any live VRAM capture failed on the previous frame (e.g. incompatible MSAA driver),
        // latch failure cleanly into basic material + non-inline ink polarity and release GPU caches.
        if take_liquid_glass_capture_failed() {
            self.capture_fail_redraw_queued.set(false);
            if !self.failed.get() {
                self.failed.set(true);
                *self.error.borrow_mut() = "GPU backdrop capture failed".to_owned();
                ui.set_material_status("GPU 玻璃不可用，当前显示基础材质。".into());
                reclaim_liquid_glass_caches();
                #[cfg(debug_assertions)]
                if std::env::var_os("PORTCANVAS_INJECT_CAPTURE_FAIL").is_some() {
                    eprintln!("[inject-capture-fail] auto-downgraded failed=true inline_glass=false");
                }
            }
        }

        let is_opengl = matches!(api, slint::GraphicsAPI::NativeOpenGL { .. });
        let gl_probe = if !self.policy.get().solid() && !self.failed.get() {
            if is_opengl {
                probe_liquid_glass_ready()
            } else {
                Err("Native OpenGL unavailable".to_owned())
            }
        } else {
            Ok(())
        };
        if let Err(reason) = gl_probe {
            self.failed.set(true);
            *self.error.borrow_mut() = reason;
            ui.set_material_status("GPU 玻璃不可用，当前显示基础材质。".into());
        }
        if self.policy.get().solid() || !is_opengl || self.failed.get() {
            clear_liquid_glass_surfaces();
            self.sync_non_inline_ink(&ui);
            if ui.get_inline_glass() {
                reclaim_liquid_glass_caches();
                ui.set_inline_glass(false);
                ui.window().request_redraw();
            }
            if ui.get_material_active() {
                ui.set_material_active(false);
            }
            return;
        }

        let quality = self.policy.get().effective(ui.get_glass_quality()).clamp(0, 2);
        self.last_frame_quality.set(quality);
        let base_opacity = self.render_opacity.get().clamp(0.0, 1.0);
        let dark_theme = ui.get_material_tint().red() < 128;
        let tint_rgb = if dark_theme {
            [19u8, 28, 43]
        } else {
            [242u8, 247, 255]
        };
        let tint = tint_rgb.map(|c| c as f32 / 255.0);

        let win_phys = ui.window().size();
        let win_size = win_phys.to_logical(ui.window().scale_factor());
        self.update_adaptive_ink(&ui, base_opacity, tint_rgb, (win_size.width, win_size.height));

        // Build deterministic GPU backdrop cache keys so static wallpaper panels (Slot 0) and
        // settled Settings overlay (Slot 1) run 0 VRAM blits & 0 Dual-Kawase blur passes on
        // hover, scroll, typing, and slider/pill interaction frames!
        use std::hash::{Hash, Hasher};
        let has_frame = ui.get_bg_has_frame() && !ui.get_bg_color_preview();
        let bg_color = if ui.get_bg_color_preview() {
            ui.get_bg_picker_color()
        } else if ui.get_bg_custom() {
            ui.get_bg_color()
        } else if dark_theme {
            slint::Color::from_rgb_u8(18, 20, 24)
        } else {
            slint::Color::from_rgb_u8(239, 244, 250)
        };
        let mut wp_hasher = std::collections::hash_map::DefaultHasher::new();
        self.revision.get().hash(&mut wp_hasher);
        has_frame.hash(&mut wp_hasher);
        ui.get_bg_custom().hash(&mut wp_hasher);
        ui.get_bg_color_preview().hash(&mut wp_hasher);
        [bg_color.red(), bg_color.green(), bg_color.blue()].hash(&mut wp_hasher);
        [
            ui.get_bg_saved_crop_x().to_bits(),
            ui.get_bg_saved_crop_y().to_bits(),
            ui.get_bg_saved_crop_width().to_bits(),
            ui.get_bg_saved_crop_height().to_bits(),
        ]
        .hash(&mut wp_hasher);
        let dpi_bits = ui.window().scale_factor().to_bits();
        dark_theme.hash(&mut wp_hasher);
        dpi_bits.hash(&mut wp_hasher);
        win_phys.width.hash(&mut wp_hasher);
        win_phys.height.hash(&mut wp_hasher);
        let wp_cache_key = wp_hasher.finish().max(1);

        // Coalesce full-window cached-layer re-blur when modals are open (quantize opacity to 4% steps
        // during drag, exact at 0/100%, and include quality/theme/language so live changes inside
        // Settings always refresh the blurred workbench layer cleanly).
        if ui.get_blur_workbench() {
            let mut bl_hasher = std::collections::hash_map::DefaultHasher::new();
            wp_cache_key.hash(&mut bl_hasher);
            ((base_opacity * 25.0).round() as i32).hash(&mut bl_hasher);
            quality.hash(&mut bl_hasher);
            ui.get_theme().hash(&mut bl_hasher);
            ui.get_english().hash(&mut bl_hasher);
            ui.get_page().hash(&mut bl_hasher);
            ui.get_terminal_visible().hash(&mut bl_hasher);
            let bl_key = bl_hasher.finish().max(1);
            if self.last_blur_layer_key.replace(bl_key) != bl_key {
                self.backdrop_blur_rev
                    .set(self.backdrop_blur_rev.get().wrapping_add(1));
            }
        }

        let settings_caching = ui.get_blur_workbench()
            && !ui.get_settings_preparing()
            && settings_open_now;
        let (slot0_cache, slot0_key) = if ui.get_stage_expanded() {
            (0u8, 0u64)
        } else {
            (1u8, wp_cache_key)
        };
        // Share overlay_cache across the entire Settings glide-in AND settled state (1 capture + blur)
        // since the dim scrim is already at its final 13% alpha from Frame 1 — zero settle-frame
        // darkening jump, fresh capture on every new Settings open epoch, and aligned with
        // backdrop_blur_rev for smooth opacity/quality/theme changes!
        let (slot1_cache, slot1_key) = if settings_caching {
            let mut ov_hasher = std::collections::hash_map::DefaultHasher::new();
            wp_cache_key.hash(&mut ov_hasher);
            self.settings_open_epoch.get().hash(&mut ov_hasher);
            self.backdrop_blur_rev.get().hash(&mut ov_hasher);
            quality.hash(&mut ov_hasher);
            ui.get_page().hash(&mut ov_hasher);
            ui.get_terminal_visible().hash(&mut ov_hasher);
            (2u8, ov_hasher.finish().max(1))
        } else {
            (0u8, 0u64)
        };

        let nav_m = ui.get_nav_morph();
        let set_m = ui.get_settings_morph();

        let make = |corner_radius: f32,
                    shadow_pad: f32,
                    shadow_elevation: f32,
                    opacity: f32,
                    backdrop_kind: i32,
                    press_boost: f32,
                    clarity_morph: f32,
                    dispersion: f32,
                    cache_slot: u8,
                    backdrop_cache_key: u64,
                    ink_is_light: bool| {
            Some(LiquidGlassSurface {
                corner_radius,
                shadow_pad,
                shadow_elevation,
                opacity,
                quality,
                backdrop_kind,
                press_boost,
                clarity_morph,
                dispersion,
                tint,
                legacy_v086: false,
                clip_to_scissor: false,
                cutout_local: None, // Never punch through parent glass to raw wallpaper!
                cache_slot,
                backdrop_cache_key,
                measure_gpu_time: false,
                ink_is_light,
            })
        };

        // Fixed 50% opacity for Settings & all secondary modals/popups/context menus (independent of slider).
        const SECONDARY_MODAL_OPACITY: f32 = 0.50;
        // Unified default 5-tier Liquid Glass shadow elevation scale (L0 inset = 0.0):
        // L1 Base Shell (1.0) < L2 Active Crystal (1.6) < L3 Floating Dock (2.4)
        // < L3+ Popover/Menu/Tooltip (2.95) < L4 Top-Level Modal (3.8).
        const SHADOW_ELEV_L1_SHELL: f32 = 1.0;
        const SHADOW_ELEV_L2_CRYSTAL: f32 = 1.6;
        const SHADOW_ELEV_L3_DOCK: f32 = 2.4;
        const SHADOW_ELEV_L3_POPOVER: f32 = 2.95;
        const SHADOW_ELEV_L4_MODAL: f32 = 3.8;
        let floating_ui_op = (base_opacity * 0.72 + 0.12).min(1.0);
        let panel_disp = if quality == 2 {
            0.095
        } else if quality == 1 {
            0.045
        } else {
            0.0
        };
        let work_ink_light = ui.get_work_on_dark();
        let nav_ink_light = ui.get_nav_on_dark();
        let settings_ink_light = ui.get_settings_on_dark();
        let popup_ink_light = ui.get_popup_on_dark();
        let slot2_ink_light = if ui.get_painted_dialog() != 0 {
            ui.get_dialog_on_dark()
        } else {
            settings_ink_light
        };

        // Inline FemtoVG Liquid Glass Slot Table (matched by sentinel rgba(7, 13, slot_id, 1/255)):
        // 0: L1 Base shell panels (nav, header, work, terminal, fullscreen floating toolbars)
        // 1: L4 Settings modal panel (fixed 50% Liquid Glass over blurred workbench, cached when settled)
        // 2: L4 Dialogs, QuickConnect, AI modals, terminal rename (fixed 50% modal elevation)
        // 3: L3 Scroll-through floating UI docks (AI bottom composer, queued tray, desktop toolbar)
        // 4: L2 Left nav rail active vertical jelly crystal bubble
        // 5: L2 Settings sidebar active vertical jelly crystal bubble
        // 6: L2 iOS 26/27 LiquidSlider active crystal refracting thumb
        // 7: L2 SegmentedChoice active crystal sliding pill
        // 8: L2 Interactive button (ActionButton / DesktopTool / NavButton) press clarity lens
        // 9: L3+ Floating popovers, context menus, dropdowns, tooltips, FAB, preview card, toast (fixed 50%)
        let slots = [
            // Slot 0 (L1): Primary wallpaper shell panels (shared full-window GPU backdrop cache!)
            make(0.0, 24.0, SHADOW_ELEV_L1_SHELL, base_opacity, 0, 1.12, 0.0, panel_disp, slot0_cache, slot0_key, work_ink_light),
            // Slot 1 (L4): Settings modal panel (fixed 50% opacity, cached across fade-in & settled!)
            make(0.0, 56.0, SHADOW_ELEV_L4_MODAL, SECONDARY_MODAL_OPACITY, 1, 1.12, 0.0, panel_disp, slot1_cache, slot1_key, settings_ink_light),
            // Slot 2 (L4): Dialogs / QuickConnect / AI modals / terminal rename (fixed 50%)
            make(0.0, 56.0, SHADOW_ELEV_L4_MODAL, SECONDARY_MODAL_OPACITY, 1, 1.12, 0.0, panel_disp, 0, 0, slot2_ink_light),
            // Slot 3 (L3): Scroll-through floating UI docks (AI composer dock & queued tray)
            make(0.0, 32.0, SHADOW_ELEV_L3_DOCK, floating_ui_op, 1, 1.10, 0.0, panel_disp, 0, 0, work_ink_light),
            // Slot 4 (L2): Active left nav rail vertical crystal slider bubble
            make(
                16.0 + nav_m * 14.0,
                22.0,
                nav_m * SHADOW_ELEV_L2_CRYSTAL,
                base_opacity,
                0,
                nav_m * 1.44,
                nav_m,
                nav_m * 0.09,
                0,
                0,
                nav_ink_light,
            ),
            // Slot 5 (L2): Active settings sidebar vertical crystal slider bubble
            make(
                12.0 + set_m * 8.0,
                20.0,
                set_m * SHADOW_ELEV_L2_CRYSTAL,
                SECONDARY_MODAL_OPACITY,
                0,
                set_m * 1.42,
                set_m,
                set_m * 0.085,
                0,
                0,
                settings_ink_light,
            ),
            // Slot 6 (L2): Active iOS 26/27 LiquidSlider crystal thumb (auto-pill: corner_radius = -1.0)
            make(-1.0, 18.0, SHADOW_ELEV_L2_CRYSTAL, 0.0, 0, 1.44, 1.0, 0.09, 0, 0, settings_ink_light),
            // Slot 7 (L2): Active SegmentedChoice crystal sliding pill (auto-pill: corner_radius = -1.0)
            make(-1.0, 18.0, SHADOW_ELEV_L2_CRYSTAL, 0.0, 0, 1.40, 1.0, 0.08, 0, 0, settings_ink_light),
            // Slot 8 (L2): Active interactive button press clarity lens (inherits exact Slint border-radius)
            make(0.0, 18.0, SHADOW_ELEV_L2_CRYSTAL, 0.0, 0, 1.34, 1.0, 0.055, 0, 0, work_ink_light),
            // Slot 9 (L3+): Floating popovers / menus / dropdowns / tooltips / FAB / preview / toast (fixed 50%)
            make(0.0, 36.0, SHADOW_ELEV_L3_POPOVER, SECONDARY_MODAL_OPACITY, 1, 1.12, 0.0, panel_disp, 0, 0, popup_ink_light),
        ];
        set_liquid_glass_surfaces(&slots);

        if !ui.get_inline_glass() {
            ui.set_inline_glass(true);
        }
        if !ui.get_material_active() {
            ui.set_material_active(true);
        }
        if ui.get_material_status() == "GPU 玻璃不可用，当前显示基础材质。" {
            ui.set_material_status(self.policy.get().notice().into());
        }
    }

    pub fn report(&self) -> serde_json::Value {
        #[cfg(target_os = "macos")]
        let native_material = self.chrome.borrow().as_ref().map(|c| c.report());
        #[cfg(not(target_os = "macos"))]
        let native_material: Option<serde_json::Value> = None;
        serde_json::json!({
            "sourceUploads": self.uploads.get(),
            "materialPasses": self.passes.get(),
            "renderCount": self.render_count.get(),
            "qualityPasses": self.quality_passes.each_ref().map(Cell::get),
            "visibility": *self.visibility.borrow(),
            "released": self.released.get(),
            "driver": *self.driver.borrow(),
            "error": *self.error.borrow(),
            "softwareRenderer": self.software_mode.get(),
            "softwareReason": *self.software_reason.borrow(),
            "nativeMaterial": native_material,
            "policy": self.policy.get(),
            "os": self.os_report,
            "subscriptionsReleased": self.os.borrow().is_none() && self.unsubscribe_errors.borrow().is_empty(),
            "unsubscribeErrors": *self.unsubscribe_errors.borrow(),
            "synthetic": self.synthetic.get(),
            "heartbeatTicks": self.ticks.get(),
            "prompted": self.prompted.get(),
            "transitions": *self.transitions.borrow(),
            "selectEvents": *self.select_events.borrow(),
            "settingsFrames": *self.settings_frames.borrow(),
            "chromeFields": [
                "navY", "drawerWidth", "drawerX", "settingsY", "settingsOpacity",
                "settingsTabY", "pagePhase", "dialogY", "dialogOpacity", "advancedHeight",
                "connectionHeight", "busyPhase", "busyWave", "busy", "selectPhase",
                "selectY", "selectHeight"
            ],
            "geometry": *self.geometry.borrow()
        })
    }

    pub fn visibility(&self, hidden: bool) {
        if hidden {
            self.reset_monitor();
            self.physics_last_tick.set(None);
            reclaim_liquid_glass_caches();
            #[cfg(target_os = "macos")]
            if let Some(chrome) = self.chrome.borrow().as_ref() {
                chrome.cancel_commit();
            }
        }
        if std::env::var_os("PORTCANVAS_WORKBENCH_REPORT").is_some() {
            self.visibility.borrow_mut().push(serde_json::json!({
                "hidden": hidden,
                "desktopExpanded": self.ui.upgrade().is_some_and(|ui| ui.get_desktop_expanded()),
                "sourceUploads": self.uploads.get(),
                "materialPasses": self.passes.get(),
                "heartbeatTicks": self.ticks.get()
            }));
        }
    }

    #[cfg(target_os = "macos")]
    fn schedule_macos_present(&self) {
        if portcanvas_native_probe::macos_window::Chrome::in_display() {
            return;
        }
        if self.ui.upgrade().is_none_or(|ui| ui.get_native_hidden()) {
            if let Some(chrome) = self.chrome.borrow().as_ref() {
                chrome.cancel_commit();
            }
            return;
        }
        if let Some(chrome) = self.chrome.borrow().as_ref() {
            chrome.commit_display();
        }
    }

    #[cfg(target_os = "macos")]
    pub fn show_window(&self) {
        if let Some(chrome) = self.chrome.borrow().as_ref() {
            chrome.show();
        }
    }

    #[cfg(target_os = "macos")]
    pub fn hide_window(&self) {
        if let Some(chrome) = self.chrome.borrow().as_ref() {
            chrome.hide();
        }
    }

    pub fn shutdown(&self) {
        self.reset_monitor();
        clear_liquid_glass_surfaces();
        #[cfg(target_os = "macos")]
        if let Some(chrome) = self.chrome.borrow().as_ref() {
            chrome.cancel_commit();
        }
        if let Some(mut os) = self.os.borrow_mut().take() {
            *self.unsubscribe_errors.borrow_mut() = os.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use i_slint_renderer_femtovg::decode_liquid_glass_sentinel;

    #[test]
    fn shared_slot_sentinels_encode_per_panel_ink_polarity() {
        // Shared Slot 0 (nav/header/work): dark header (#070dc001) vs light work (#070d4001)
        assert_eq!(decode_liquid_glass_sentinel(7, 13, 0xC0, 1), Some((0, Some(true))));
        assert_eq!(decode_liquid_glass_sentinel(7, 13, 0x40, 1), Some((0, Some(false))));
        // Shared Slot 2 (Modal dialogs): independent polarities
        assert_eq!(decode_liquid_glass_sentinel(7, 13, 0x42, 1), Some((2, Some(false))));
        assert_eq!(decode_liquid_glass_sentinel(7, 13, 0xC2, 1), Some((2, Some(true))));
        // Dedicated Slot 9 (L3+ Popovers / ContextMenu / ToolHint / Toast): independent polarities
        assert_eq!(decode_liquid_glass_sentinel(7, 13, 0x49, 1), Some((9, Some(false))));
        assert_eq!(decode_liquid_glass_sentinel(7, 13, 0xC9, 1), Some((9, Some(true))));
        // Legacy sentinels without override bit fall back to slot spec
        assert_eq!(decode_liquid_glass_sentinel(7, 13, 0x00, 1), Some((0, None)));
        assert_eq!(decode_liquid_glass_sentinel(7, 13, 0x02, 1), Some((2, None)));
        assert_eq!(decode_liquid_glass_sentinel(7, 13, 0xC0, 2), None);
    }

    #[test]
    fn default_shadow_elevation_tiers_are_strictly_ordered_and_unclipped() {
        fn cdf(d: f32, sigma: f32) -> f32 {
            let u = (d / sigma.max(0.5)).clamp(-6.0, 6.0);
            0.5 * (1.0 - (u * (0.79788456 + 0.0356774 * u * u)).tanh())
        }
        fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
            let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        }
        fn bottom_alpha(dist: f32, elev: f32, pad: f32, dark: bool) -> f32 {
            if pad <= 0.5 || elev <= 0.01 {
                return 0.0;
            }
            let e = elev.clamp(0.0, 4.0);
            let t = ((e - 1.0) / 2.8).clamp(0.0, 1.0);
            let tk = t.powf(1.15);
            let ta = t.powf(1.20);
            let fade = 1.0 - smoothstep(pad * 0.80, pad, dist.max(0.0));
            let env = smoothstep(0.0, 1.0, e) * fade;
            let a1 = cdf(dist - (0.8 + 1.2 * t) + (0.6 - 0.35 * t), 1.8 + 1.2 * t)
                * if dark { 0.20 + 0.13 * t } else { 0.068 + 0.057 * t }
                * env;
            let a2 = cdf(dist - (3.5 + 8.5 * tk) + (2.6 + 2.9 * t), 5.8 + 8.7 * tk)
                * if dark { 0.22 + 0.16 * t } else { 0.082 + 0.076 * t }
                * env;
            let a3 = cdf(dist - (8.0 + 14.0 * ta) + (4.8 + 5.7 * t), 11.0 + 11.0 * tk)
                * if dark { 0.14 + 0.14 * t } else { 0.055 + 0.067 * t }
                * env;
            let a23 = a2 + (1.0 - a2) * a3;
            a1 + (1.0 - a1) * a23
        }
        let tiers = [
            (0.0f32, 0.0f32), // L0 inset
            (1.0, 24.0),      // L1 base shell
            (1.6, 22.0),      // L2 active crystal
            (2.4, 32.0),      // L3 floating dock
            (2.95, 36.0),     // L3+ popover/menu/tooltip/toast
            (3.8, 56.0),      // L4 top-level modal
        ];
        for dark in [false, true] {
            let near: Vec<f32> = tiers
                .iter()
                .map(|&(e, pad)| bottom_alpha(1.0, e, pad, dark))
                .collect();
            for pair in near.windows(2) {
                assert!(pair[1] > pair[0], "elevation order broken (dark={dark}): {near:?}");
            }
            for &(e, pad) in &tiers[1..] {
                assert!(bottom_alpha(pad, e, pad, dark) < 1e-5, "clipped at pad={pad}");
            }
        }
    }
}
