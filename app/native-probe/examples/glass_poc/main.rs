//! PortCanvas v0.9.0 Live Inline-Refraction Liquid Glass Lab & iOS 26/27 Interaction Showcase.
//! Demonstrates real Z-order GPU sub-rect backdrop capture in vendored `femtovg`:
//! - Draggable crystal droplet live-refracts & magnifies real Slint text, icons, and cards underneath.
//! - Buttons elastically swell outward & morph ultra-clear on press-to-release (iOS 26/27 style).
//! - Bottom TabBar & left capsule rail morph into overflowing crystal magnifying droplets on switch/slide.
//! - Crisp foreground text legibility halo keeps text readable even at 0% over black/white grids.
mod gpu;
mod physics;
mod scenes;

use anyhow::{bail, ensure, Result};
use gpu::BackdropGpu;
use i_slint_renderer_femtovg::{
    clear_liquid_glass_surfaces, liquid_glass_stats, set_liquid_glass_surfaces, LiquidGlassSurface,
};
use physics::{FluidAxis, FluidDroplet2D};
use portcanvas_native_probe::{
    background_playback::Playback,
    glass_model::Rect,
    liquid_physics::{sample_surface_luma_rgba, AdaptiveInkState},
    media::VideoFrame,
};
use scenes::{SceneBank, SCENE_H, SCENE_W};
use slint::{winit_030::WinitWindowAccessor, ComponentHandle};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Instant,
};

slint::slint! {
    import {VerticalBox,HorizontalBox,Palette} from "std-widgets.slint";

    // Clean coordinated foreground text: pure crisp white on dark backdrops, pure deep ink on
    // light backdrops, with only a whisper-soft 1px depth shadow in dark mode (zero harsh 4-way
    // black/white double-stroke outline!).
    component GlassText inherits Rectangle {
        in property <string> text;
        in property <length> font-size:13px;
        in property <int> font-weight:500;
        in property <color> ink:#ffffff;
        in property <bool> dark-mode:true;
        in property <float> halo-strength:0.85;
        in property <TextHorizontalAlignment> horizontal-alignment:left;
        in property <TextVerticalAlignment> vertical-alignment:top;
        in property <TextWrap> wrap:no-wrap;
        in property <TextOverflow> overflow:clip;
        background:transparent;
        preferred-width:fg.preferred-width;
        preferred-height:fg.preferred-height;
        // Single subtle bottom depth shadow ONLY in dark mode; light mode uses pure clean dark ink.
        if root.dark-mode && root.halo-strength > 0.08: Text {
            x:0px; y:1px; width:parent.width; height:parent.height;
            text:root.text; font-size:root.font-size; font-weight:root.font-weight;
            horizontal-alignment:root.horizontal-alignment;
            vertical-alignment:root.vertical-alignment;
            wrap:root.wrap; overflow:root.overflow;
            color:rgba(2, 6, 18, clamp(root.halo-strength * 0.38, 0.0, 0.42));
            animate color { duration:160ms; easing:ease-out; }
        }
        fg:=Text {
            x:0px; y:0px; width:parent.width; height:parent.height;
            text:root.text; font-size:root.font-size; font-weight:root.font-weight;
            horizontal-alignment:root.horizontal-alignment;
            vertical-alignment:root.vertical-alignment;
            wrap:root.wrap; overflow:root.overflow;
            color:root.ink;
            animate color { duration:160ms; easing:ease-out; }
        }
    }

    component HudChip inherits Rectangle {
        in property <string> label;
        in property <bool> active:false;
        callback clicked();
        height:28px;
        preferred-width:txt.preferred-width + 18px;
        horizontal-stretch:0;
        border-radius:14px;
        background:root.active ? rgb(37, 99, 235) : touch.has-hover ? #ffffff26 : #ffffff14;
        border-width:1px;
        border-color:root.active ? #60a5fa : #ffffff24;
        txt:=Text {
            text:root.label;
            width:parent.width;height:parent.height;
            color:#f8fafc;
            font-size:12px;
            font-weight:root.active ? 600 : 400;
            horizontal-alignment:center;
            vertical-alignment:center;
        }
        touch:=TouchArea { clicked=>{ root.clicked(); } }
    }

    component RailItem inherits Rectangle {
        in property <string> label;
        in property <image> icon;
        in property <bool> selected:false;
        in property <bool> dark-mode:true;
        in property <float> halo-strength:0.85;
        width:62px;height:74px;
        background:transparent;
        if root.dark-mode && root.halo-strength > 0.1: Image {
            x:(parent.width - self.width) / 2; y:16px;
            source:root.icon; width:22px; height:22px; image-fit:contain;
            colorize:rgba(2, 6, 18, clamp(root.halo-strength * 0.34, 0.0, 0.38));
        }
        Image {
            x:(parent.width - self.width) / 2; y:15px;
            source:root.icon;
            width:22px;height:22px;
            image-fit:contain;
            colorize:root.dark-mode ? (root.selected ? #ffffff : #e2ecfb) : (root.selected ? rgb(11, 18, 32) : #253247);
        }
        GlassText {
            x:2px; y:42px;
            width:parent.width - 4px; height:16px;
            text:root.label;
            font-size:12px;
            font-weight:root.selected ? 600 : 500;
            ink:root.dark-mode ? (root.selected ? #ffffff : #e2ecfb) : (root.selected ? rgb(11, 18, 32) : #253247);
            dark-mode:root.dark-mode;
            halo-strength:root.halo-strength;
            horizontal-alignment:center;
            vertical-alignment:center;
        }
    }

    component TabBarItem inherits Rectangle {
        in property <string> label;
        in property <image> icon;
        in property <bool> selected:false;
        in property <bool> dark-mode:true;
        in property <float> halo-strength:0.85;
        width:116px; height:64px;
        background:transparent;
        if root.dark-mode && root.halo-strength > 0.1: Image {
            x:(parent.width - self.width) / 2; y:12px;
            source:root.icon; width:22px; height:22px; image-fit:contain;
            colorize:rgba(2, 6, 18, clamp(root.halo-strength * 0.34, 0.0, 0.38));
        }
        Image {
            x:(parent.width - self.width) / 2; y:11px;
            source:root.icon; width:22px; height:22px; image-fit:contain;
            colorize:root.dark-mode
                ? (root.selected ? #ffffff : #e2ecfb)
                : (root.selected ? rgb(11, 18, 32) : #253247);
        }
        GlassText {
            x:4px; y:36px;
            width:parent.width - 8px; height:16px;
            text:root.label;
            font-size:12px;
            font-weight:root.selected ? 600 : 500;
            ink:root.dark-mode
                ? (root.selected ? #ffffff : #e2ecfb)
                : (root.selected ? rgb(11, 18, 32) : #253247);
            dark-mode:root.dark-mode;
            halo-strength:root.halo-strength;
            horizontal-alignment:center;
            vertical-alignment:center;
        }
    }

    export component Probe inherits Window {
        init => { Palette.color-scheme = ColorScheme.dark; }
        title:"PortCanvas v0.9.0 · Liquid Glass 实时下层折射 & iOS 26/27 交互实验室";
        preferred-width:1160px;preferred-height:740px;
        min-width:980px;min-height:660px;
        in property <string> ui-font:"Microsoft YaHei UI";
        default-font-family:root.ui-font;
        default-font-size:13px;

        // Full-window backdrop texture
        in property <image> source-image;

        // Interactive optical parameters
        in-out property <bool> legacy-v086:false;
        in-out property <int> scene-index:0; // 0=BlueRibbon, 1=Grid, 2=Light, 3=ScrollUI, 4=External
        in property <bool> has-external:false;
        in-out property <int> quality:2; // 0=Performance, 1=Balanced, 2=Full
        in-out property <float> material-opacity:0;
        in-out property <bool> dark-mode:true;
        in-out property <bool> subtle-dispersion:false;
        in-out property <bool> auto-scroll:false;

        // Left vertical rail two-endpoint coupled jelly slider (authentic iOS 26/27 physics!)
        in-out property <int> selected-rail:0;
        in-out property <bool> rail-dragging:false;
        in-out property <float> rail-bubble-cy:37.0;
        in-out property <float> rail-bubble-w:62.0;
        in-out property <float> rail-bubble-h:74.0;
        in-out property <float> rail-morph:0.0;

        // Bottom iOS 26/27 Floating TabBar two-endpoint coupled jelly slider (Video sheet_01 & sheet_04!)
        // 4 tab slots around center dark `+` button: 0=首页, 1=热点, (center +), 2=游戏库, 3=我
        in-out property <int> active-tab:3;
        in-out property <bool> tab-dragging:false;
        in-out property <float> tab-bubble-cx:552.0;
        in-out property <float> tab-bubble-w:112.0;
        in-out property <float> tab-bubble-h:56.0;
        in-out property <float> tab-morph:0.0;

        // Tightened smooth band (inner..outer): icons touching the curved bubble rim stay 100% BEHIND
        // the glass (pure crisp refraction with ZERO unrefracted front ghosting), and smoothly fade
        // into the sharp front layer only once the bubble core centers onto them!
        function smooth-band(dist: float, inner: float, outer: float) -> float {
            let d = abs(dist);
            let t = clamp((outer - d) / max(outer - inner, 1.0), 0.0, 1.0);
            return t * t * (3.0 - 2.0 * t);
        }

        // Circular Close Button (×) iOS 26/27 press swell + crystal clarity morph
        in-out property <bool> close-press-override:false;
        property <bool> close-active:close-touch.pressed || root.close-press-override;
        out property <float> close-morph:root.close-active ? 1.0 : 0.0;
        animate close-morph {
            duration:root.close-press-override ? 0ms : (root.close-active ? 120ms : 290ms);
            easing:root.close-active ? cubic-bezier(0.22, 1.45, 0.36, 1) : cubic-bezier(0.20, 1.38, 0.35, 1);
        }

        // Draggable Crystal Liquid Droplet (2D jelly bounce + live text/UI refraction!)
        in-out property <float> drop-x:812;
        in-out property <float> drop-y:152;
        in-out property <float> droplet-morph:0.0;
        in-out property <float> drop-scale-x:1.0;
        in-out property <float> drop-scale-y:1.0;
        property <bool> drop-dragging:false;
        property <float> drag-offset-x:0;
        property <float> drag-offset-y:0;

        // Real-time per-zone effective backdrop darkness detection (true = white ink, false = deep black ink).
        // Updated instantaneously (<2us) on every scene switch, scroll, video frame, opacity drag, or droplet move!
        in-out property <bool> close-on-dark:true;
        in-out property <bool> rail-on-dark:true;
        in-out property <bool> card-on-dark:true;
        in-out property <bool> tab-on-dark:true;
        in-out property <bool> drop-on-dark:true;

        // Top HUD iOS 26/27 Liquid Glass Opacity Slider (Video #2: solid white pill -> crystal lens!)
        in-out property <float> slider-cx:16.0;
        in-out property <float> slider-w:32.0;
        in-out property <float> slider-h:19.0;
        in-out property <float> slider-morph:0.0;
        in-out property <bool> slider-dragging:false;

        // Runtime status & telemetry
        in property <bool> video:false;
        in property <bool> native-hidden:false;
        in property <bool> benchmarking:false;
        in property <string> perf-driver:"OpenGL initializing…";
        in property <string> perf-metrics:"等待首帧 GPU 计时…";
        in property <string> perf-counts:"BlurPasses: 0 · GlassPasses: 0";
        in property <string> notice:"试试把右侧“液态试镜”直接拖到中间文字上，或按住/拖动底部 TabBar 与左侧按钮体验 iOS 26/27 液滴切换！";

        out property <float> view-width:root.width / 1px;
        out property <float> view-height:root.height / 1px;

        // Subtle dark-mode drop shadow strength & real-time per-zone coordinated ink palette
        property <float> halo-strength:clamp(1.0 - root.material-opacity / 65.0, 0.0, 1.0);
        property <color> close-fg:root.close-on-dark ? #ffffff : rgb(11, 18, 32);
        property <color> card-fg-primary:root.card-on-dark ? #ffffff : rgb(11, 18, 32);
        property <color> card-fg-secondary:root.card-on-dark ? #e6eef9 : #243247;
        property <color> drop-fg:root.drop-on-dark ? #e6eef9 : #243247;

        callback controls();
        callback scene-changed(int);
        callback poll();
        callback scroll-tick();
        callback benchmark();
        callback rail-pointer(int, float);
        callback tab-pointer(int, float);
        callback drop-pointer(int, float, float);
        callback slider-pointer(int, float);

        Timer { interval:16ms; running:root.video && root.scene-index == 4 && !root.native-hidden; triggered=>{ root.poll(); } }
        Timer { interval:16ms; running:root.auto-scroll && root.scene-index == 3 && !root.native-hidden; triggered=>{ root.scroll-tick(); } }
        Timer { interval:16ms; running:root.benchmarking && !root.native-hidden; triggered=>{ root.benchmark(); } }

        // Full-window backdrop
        Image { source:root.source-image; width:parent.width; height:parent.height; image-fit:fill; }

        // ── Top HUD Controls Bar ──
        Rectangle {
            x:16px; y:12px; width:parent.width - 32px; height:48px;
            border-radius:16px;
            background:#09111fd4;
            border-width:1px; border-color:#ffffff24;
            HorizontalBox {
                padding-left:12px; padding-right:12px; padding-top:0px; padding-bottom:0px;
                spacing:8px; alignment:start;

                HudChip { label:"v0.9.0 物理透镜"; active:!root.legacy-v086; clicked=>{ root.legacy-v086 = false; root.controls(); } }
                HudChip { label:"v0.8.6 旧版"; active:root.legacy-v086; clicked=>{ root.legacy-v086 = true; root.controls(); } }

                Rectangle { width:1px; height:20px; y:14px; background:#ffffff22; horizontal-stretch:0; }

                HudChip { label:"图二蓝韵"; active:root.scene-index == 0; clicked=>{ root.scene-index = 0; root.dark-mode = true; root.scene-changed(0); } }
                HudChip { label:"网格验弯"; active:root.scene-index == 1; clicked=>{ root.scene-index = 1; root.scene-changed(1); } }
                HudChip { label:"浅色背景"; active:root.scene-index == 2; clicked=>{ root.scene-index = 2; root.dark-mode = false; root.scene-changed(2); } }
                HudChip { label:"滚动界面"; active:root.scene-index == 3; clicked=>{ root.scene-index = 3; root.dark-mode = true; root.auto-scroll = true; root.scene-changed(3); } }
                if root.has-external: HudChip { label:"外部素材"; active:root.scene-index == 4; clicked=>{ root.scene-index = 4; root.scene-changed(4); } }

                Rectangle { width:1px; height:20px; y:14px; background:#ffffff22; horizontal-stretch:0; }

                HudChip { label:"轻量"; active:root.quality == 0; clicked=>{ root.quality = 0; root.controls(); } }
                HudChip { label:"均衡"; active:root.quality == 1; clicked=>{ root.quality = 1; root.controls(); } }
                HudChip { label:"完整"; active:root.quality == 2; clicked=>{ root.quality = 2; root.controls(); } }

                Rectangle { width:1px; height:20px; y:14px; background:#ffffff22; horizontal-stretch:0; }

                HudChip { label:root.dark-mode ? "深色玻璃" : "浅色玻璃"; active:false; clicked=>{ root.dark-mode = !root.dark-mode; root.controls(); } }
                HudChip { label:"微色散"; active:root.subtle-dispersion; clicked=>{ root.subtle-dispersion = !root.subtle-dispersion; root.controls(); } }
                if root.scene-index == 3: HudChip { label:root.auto-scroll ? "暂停滚动" : "自动滚动"; active:root.auto-scroll; clicked=>{ root.auto-scroll = !root.auto-scroll; root.controls(); } }

                Rectangle { horizontal-stretch:1; background:transparent; }

                Text {
                    text:"不透明 " + round(root.material-opacity) + "%";
                    color:#e2e8f0; font-size:12px; font-weight:500; vertical-alignment:center; horizontal-stretch:0;
                }
                // Authentic iOS 26/27 Liquid Glass Opacity Slider (Video #2):
                // 6px rounded track (#007aff active blue + cool gray trough) + solid white resting
                // capsule that swells into a crystal-clear refracting glass droplet when held/dragged!
                Rectangle {
                    width:168px; height:48px; horizontal-stretch:0; background:transparent;
                    // Subtle reference tick dots right under the track (0%, 50%, 100%)
                    Rectangle { x:15px; y:33px; width:3px; height:3px; border-radius:1.5px; background:rgba(226, 232, 240, 0.28); }
                    Rectangle { x:82.5px; y:33px; width:3px; height:3px; border-radius:1.5px; background:rgba(226, 232, 240, 0.28); }
                    Rectangle { x:150px; y:33px; width:3px; height:3px; border-radius:1.5px; background:rgba(226, 232, 240, 0.28); }
                    // Slim 6px unfilled gray capsule trough
                    Rectangle {
                        x:16px; y:21px; width:136px; height:6px; border-radius:3px;
                        background:rgba(203, 213, 225, 0.30);
                    }
                    // Slim 6px iOS system blue (#007aff) active fill extending right to thumb center!
                    Rectangle {
                        x:16px; y:21px;
                        width:max(0px, (root.slider-cx - 16.0) * 1px);
                        height:6px; border-radius:3px;
                        background:rgb(0, 122, 255);
                    }
                    // Resting solid white thumb capsule (smoothly fades out 1->0 as crystal glass fades in!)
                    if root.slider-morph < 0.995: Rectangle {
                        property <length> sw:root.slider-w * 1px;
                        property <length> sh:root.slider-h * 1px;
                        x:root.slider-cx * 1px - sw / 2;
                        y:24px - sh / 2;
                        width:sw; height:sh;
                        border-radius:min(sw, sh) / 2;
                        background:#ffffff;
                        drop-shadow-blur:6px;
                        drop-shadow-offset-y:2px;
                        drop-shadow-color:rgba(2, 6, 18, 0.32);
                        opacity:clamp(1.0 - root.slider-morph, 0.0, 1.0);
                    }
                    // Slot 7: Active swollen crystal-clear Liquid Glass thumb refracting the blue track junction!
                    if root.slider-morph > 0.005: Rectangle {
                        property <length> sw:root.slider-w * 1px;
                        property <length> sh:root.slider-h * 1px;
                        x:root.slider-cx * 1px - sw / 2;
                        y:24px - sh / 2;
                        width:sw; height:sh;
                        opacity:root.slider-morph;
                        background:#070d0701;
                    }
                    TouchArea {
                        width:parent.width; height:parent.height;
                        mouse-cursor:root.slider-dragging ? MouseCursor.grabbing : MouseCursor.pointer;
                        pointer-event(ev) => {
                            if ev.button == PointerEventButton.left {
                                let lx = self.mouse-x / 1px;
                                if ev.kind == PointerEventKind.down {
                                    root.slider-pointer(0, lx);
                                } else if ev.kind == PointerEventKind.up || ev.kind == PointerEventKind.cancel {
                                    root.slider-pointer(2, lx);
                                }
                            }
                        }
                        moved => {
                            if self.pressed {
                                root.slider-pointer(1, self.mouse-x / 1px);
                            }
                        }
                    }
                }
            }
        }

        // ── Slot 0: Circular Close Button (×) with iOS 26/27 Outward Press Swell & Ultra-Clear Morph ──
        Rectangle {
            property <float> s:1.0 + root.close-morph * 0.22;
            property <length> bw:58px * s;
            property <length> bh:58px * s;
            x:71px - bw / 2; y:115px - bh / 2;
            width:bw; height:bh;
            // Inline FemtoVG Liquid Glass marker for Slot 0: exact r=7, g=13, b=0, a=1
            background:#070d0001;
        }
        Rectangle {
            x:42px; y:86px; width:58px; height:58px; background:transparent;
            property <float> icon-s:1.0 + root.close-morph * 0.14;
            if root.close-on-dark && root.halo-strength > 0.1: Image {
                x:18px; y:19px; width:22px; height:22px;
                source:@image-url("../../src/icons/close.svg"); image-fit:contain;
                transform-origin:{ x:11px, y:11px }; transform-scale:icon-s;
                colorize:rgba(2, 6, 18, clamp(root.halo-strength * 0.34, 0.0, 0.38));
            }
            Image {
                x:18px; y:18px; width:22px; height:22px;
                source:@image-url("../../src/icons/close.svg"); image-fit:contain;
                transform-origin:{ x:11px, y:11px }; transform-scale:icon-s;
                colorize:root.close-fg;
            }
            close-touch:=TouchArea {
                pointer-event(ev) => {
                    if ev.kind == PointerEventKind.down || ev.kind == PointerEventKind.up {
                        root.controls();
                    }
                }
            }
        }

        // ── Slot 1: Tall Vertical Capsule Rail (Image 2 counterpart + draggable liquid slider!) ──
        Rectangle {
            x:33px; y:162px; width:76px; height:368px;
            background:#070d0101;
        }
        // Resting inset pill: shares the EXACT same shrinking capsule geometry as Slot 2 and
        // fades smoothly 0% -> 100% across the entire 225ms settle (borderless soft fill like iOS 26!).
        if root.rail-morph < 0.995: Rectangle {
            property <length> rw:root.rail-bubble-w * 1px;
            property <length> rh:root.rail-bubble-h * 1px;
            x:71px - rw / 2;
            y:176px + root.rail-bubble-cy * 1px - rh / 2;
            width:rw; height:rh;
            border-radius:min(rw, rh) / 2;
            background:root.rail-on-dark ? rgba(255, 255, 255, 0.16) : rgba(15, 23, 42, 0.085);
            opacity:clamp(1.0 - root.rail-morph, 0.0, 1.0);
        }
        // Single unified icon layer ALWAYS behind the crystal bubble:
        Rectangle {
            x:40px; y:176px; width:62px; height:336px; background:transparent;
            RailItem { y:0px; label:"主页"; icon:@image-url("../../src/icons/home.svg"); selected:root.smooth-band(root.rail-bubble-cy - 37.0, 20.0, 52.0) > 0.5; dark-mode:root.rail-on-dark; halo-strength:root.halo-strength; }
            RailItem { y:84px; label:"下载"; icon:@image-url("../../src/icons/download.svg"); selected:root.smooth-band(root.rail-bubble-cy - 121.0, 20.0, 52.0) > 0.5; dark-mode:root.rail-on-dark; halo-strength:root.halo-strength; }
            RailItem { y:168px; label:"插件"; icon:@image-url("../../src/icons/plugins.svg"); selected:root.smooth-band(root.rail-bubble-cy - 205.0, 20.0, 52.0) > 0.5; dark-mode:root.rail-on-dark; halo-strength:root.halo-strength; }
            RailItem { y:252px; label:"设置"; icon:@image-url("../../src/icons/settings.svg"); selected:root.smooth-band(root.rail-bubble-cy - 289.0, 20.0, 52.0) > 0.5; dark-mode:root.rail-on-dark; halo-strength:root.halo-strength; }
        }
        // Slot 2: Active Swollen Vertical Crystal Droplet driven by two-endpoint coupled jelly spring!
        if root.rail-morph > 0.005: Rectangle {
            property <length> pw:root.rail-bubble-w * 1px;
            property <length> ph:root.rail-bubble-h * 1px;
            x:71px - pw / 2;
            y:176px + root.rail-bubble-cy * 1px - ph / 2;
            width:pw; height:ph;
            opacity:root.rail-morph;
            background:#070d0201;
        }
        // Unified TouchArea over the left rail: click triggers S-curve slow->fast->slow glide;
        // dragging stretches along vertical drag speed!
        TouchArea {
            x:33px; y:168px; width:76px; height:352px;
            mouse-cursor:root.rail-dragging ? MouseCursor.grabbing : MouseCursor.pointer;
            pointer-event(ev) => {
                if ev.button == PointerEventButton.left {
                    let ly = (self.mouse-y / 1px) - 8.0;
                    if ev.kind == PointerEventKind.down {
                        root.rail-pointer(0, ly);
                    } else if ev.kind == PointerEventKind.up || ev.kind == PointerEventKind.cancel {
                        root.rail-pointer(2, ly);
                    }
                }
            }
            moved => {
                if self.pressed {
                    let ly = (self.mouse-y / 1px) - 8.0;
                    root.rail-pointer(1, ly);
                }
            }
        }

        // ── Slot 3: Main Work-Area Squircle Card (Apple n=4 Squircle) ──
        Rectangle {
            x:152px; y:86px; width:616px; height:356px;
            background:#070d0301;
        }
        VerticalBox {
            x:184px; y:112px; width:552px; height:306px;
            padding:0px; spacing:13px;
            HorizontalBox {
                padding:0px; spacing:10px; vertical-stretch:0;
                GlassText {
                    text:"个性化设置";
                    font-size:30px; font-weight:700;
                    ink:root.card-fg-primary; dark-mode:root.card-on-dark; halo-strength:root.halo-strength;
                    vertical-alignment:center;
                }
                Rectangle {
                    y:8px; height:24px; preferred-width:badge-txt.preferred-width + 18px;
                    horizontal-stretch:0; border-radius:12px;
                    background:root.legacy-v086 ? #f59e0b58 : rgba(14, 165, 233, 0.35);
                    border-width:1px; border-color:root.legacy-v086 ? #fbbf24cc : #7dd3fccc;
                    badge-txt:=GlassText {
                        text:root.legacy-v086 ? "v0.8.6 旧着色器" : "v0.9.0 就地折射";
                        width:parent.width; height:parent.height;
                        ink:#ffffff; dark-mode:true; halo-strength:0.7;
                        font-size:11px; font-weight:600;
                        horizontal-alignment:center; vertical-alignment:center;
                    }
                }
                Rectangle { horizontal-stretch:1; background:transparent; }
            }
            GlassText {
                width:parent.width;
                text:"中心零畸变清透读写 · FemtoVG Z 序就地 GPU 抓取 · iOS 26/27 弹性液滴交互";
                font-size:14px; font-weight:600;
                ink:root.card-fg-secondary; dark-mode:root.card-on-dark; halo-strength:root.halo-strength;
                wrap:word-wrap;
            }
            Rectangle {
                height:1px; background:root.card-on-dark ? #ffffff30 : #0f172a22; vertical-stretch:0;
            }
            VerticalBox {
                padding:0px; spacing:8px;
                GlassText { width:parent.width; text:"[实时下层折射] 把右侧“可拖拽液态试镜”直接拖到这段文字上，字形实时弯折放大"; font-size:13px; font-weight:500; ink:root.card-fg-primary; dark-mode:root.card-on-dark; halo-strength:root.halo-strength; }
                GlassText { width:parent.width; text:"[按压弹性清透] 按住左上 × 或底部 TabBar 不松手：液滴外扩膨胀 + 瞬间变极清透"; font-size:13px; font-weight:500; ink:root.card-fg-secondary; dark-mode:root.card-on-dark; halo-strength:root.halo-strength; }
                GlassText { width:parent.width; text:"[文字可见护栏] 实时检测底图明暗与磨砂叠加，深底纯白 / 浅底纯黑毫秒切换"; font-size:13px; font-weight:500; ink:root.card-fg-secondary; dark-mode:root.card-on-dark; halo-strength:root.halo-strength; }
            }
            // Mini sample card strip near bottom of work-area so bottom TabBar visibly refracts colorful UI cards!
            HorizontalBox {
                padding:0px; spacing:10px; height:52px; vertical-stretch:0;
                Rectangle {
                    border-radius:12px; background:rgba(14, 165, 233, 0.34); border-width:1px; border-color:#38bdf899;
                    GlassText { x:12px; width:parent.width - 24px; height:parent.height; text:"终末地 · SSH 活跃"; font-size:13px; font-weight:600; ink:#ffffff; dark-mode:true; halo-strength:0.6; vertical-alignment:center; }
                }
                Rectangle {
                    border-radius:12px; background:#f59e0b55; border-width:1px; border-color:#fbbf2499;
                    GlassText { x:12px; width:parent.width - 24px; height:parent.height; text:"Slay the Spire II"; font-size:13px; font-weight:600; ink:#ffffff; dark-mode:true; halo-strength:0.6; vertical-alignment:center; }
                }
                Rectangle {
                    border-radius:12px; background:#a855f755; border-width:1px; border-color:#c084fc99;
                    GlassText { x:12px; width:parent.width - 24px; height:parent.height; text:"异环 · 性能监控"; font-size:13px; font-weight:600; ink:#ffffff; dark-mode:true; halo-strength:0.6; vertical-alignment:center; }
                }
            }
            GlassText {
                width:parent.width;
                text:root.notice;
                font-size:12px; font-weight:500;
                ink:root.card-fg-secondary; dark-mode:root.card-on-dark; halo-strength:root.halo-strength;
                wrap:word-wrap;
            }
        }

        // ── Bottom Floating iOS 26/27 Liquid Glass TabBar (Direct Images 3 -> 4 -> 5!) ──
        // Colorful game/app preview cards peeking right behind the bar so resting & active glass refract real UI!
        Rectangle {
            x:164px; y:464px; width:592px; height:76px; background:transparent;
            HorizontalBox {
                padding:0px; spacing:8px;
                Rectangle { border-radius:10px; background:#ec4899bb; Text { x:10px; y:4px; width:parent.width - 20px; height:24px; text:"GTA VI"; font-size:15px; font-weight:800; color:#ffffffbb; vertical-alignment:center; } }
                Rectangle { border-radius:10px; background:#3b82f6bb; Text { x:10px; y:4px; width:parent.width - 20px; height:24px; text:"终末地"; font-size:15px; font-weight:800; color:#ffffffbb; vertical-alignment:center; } }
                Rectangle { border-radius:10px; background:#6366f1bb; Text { x:10px; y:4px; width:parent.width - 20px; height:24px; text:"异环"; font-size:15px; font-weight:800; color:#ffffffbb; vertical-alignment:center; } }
                Rectangle { border-radius:10px; background:#f59e0bbb; Text { x:10px; y:4px; width:parent.width - 20px; height:24px; text:"Slay Spire"; font-size:15px; font-weight:800; color:#fff7edcc; vertical-alignment:center; } }
            }
        }

        // Slot 4: Outer TabBar Liquid Glass Capsule (616x68, r=34)
        Rectangle {
            x:152px; y:469px; width:616px; height:68px;
            background:#070d0401;
        }

        // Resting inset selection pill (Video S1 #16->#20 & S6 #3->#8): shares the EXACT same
        // shrinking capsule bounds as Slot 5, borderless soft fill fading IN continuously 0% -> 100%!
        if root.tab-morph < 0.995: Rectangle {
            property <length> tw:root.tab-bubble-w * 1px;
            property <length> th:root.tab-bubble-h * 1px;
            x:152px + root.tab-bubble-cx * 1px - tw / 2;
            y:503px - th / 2;
            width:tw; height:th;
            border-radius:min(tw, th) / 2;
            background:root.tab-on-dark ? rgba(255, 255, 255, 0.16) : rgba(15, 23, 42, 0.085);
            opacity:clamp(1.0 - root.tab-morph, 0.0, 1.0);
        }

        // Single unified TabBar icon layer ALWAYS behind Slot 5:
        Rectangle {
            x:152px; y:471px; width:616px; height:64px; background:transparent;
            TabBarItem { x:6px; label:"首页"; icon:@image-url("../../src/icons/home.svg"); selected:root.smooth-band(root.tab-bubble-cx - 64.0, 26.0, 68.0) > 0.5; dark-mode:root.tab-on-dark; halo-strength:root.halo-strength; }
            TabBarItem { x:128px; label:"热点"; icon:@image-url("../../src/icons/monitor.svg"); selected:root.smooth-band(root.tab-bubble-cx - 186.0, 26.0, 68.0) > 0.5; dark-mode:root.tab-on-dark; halo-strength:root.halo-strength; }
            // Center dark squircle `+` button matching Images 3-5
            Rectangle {
                x:276px; y:11px; width:64px; height:42px; border-radius:13px;
                background:rgba(30, 41, 59, 0.91); border-width:1px; border-color:#ffffff28;
                Image {
                    x:21px; y:10px; width:22px; height:22px;
                    source:@image-url("../../src/icons/plus.svg"); image-fit:contain; colorize:#ffffff;
                }
            }
            TabBarItem { x:372px; label:"游戏库"; icon:@image-url("../../src/icons/plugins.svg"); selected:root.smooth-band(root.tab-bubble-cx - 430.0, 26.0, 68.0) > 0.5; dark-mode:root.tab-on-dark; halo-strength:root.halo-strength; }
            TabBarItem { x:494px; label:"我"; icon:@image-url("../../src/icons/devices.svg"); selected:root.smooth-band(root.tab-bubble-cx - 552.0, 26.0, 68.0) > 0.5; dark-mode:root.tab-on-dark; halo-strength:root.halo-strength; }
        }

        // Slot 5: Active iOS 26/27 Swollen Crystal Magnifying Bubble driven by two-endpoint coupled jelly spring!
        if root.tab-morph > 0.005: Rectangle {
            property <length> bw:root.tab-bubble-w * 1px;
            property <length> bh:root.tab-bubble-h * 1px;
            x:152px + root.tab-bubble-cx * 1px - bw / 2;
            y:503px - bh / 2;
            width:bw; height:bh;
            opacity:root.tab-morph;
            background:#070d0501;
        }

        // Interactive TouchArea covering the whole TabBar: click triggers S-curve slow->fast->slow glide;
        // dragging stretches along horizontal drag speed!
        TouchArea {
            x:152px; y:465px; width:616px; height:76px;
            mouse-cursor:root.tab-dragging ? MouseCursor.grabbing : MouseCursor.pointer;
            pointer-event(ev) => {
                if ev.button == PointerEventButton.left {
                    let lx = self.mouse-x / 1px;
                    if ev.kind == PointerEventKind.down {
                        root.tab-pointer(0, lx);
                    } else if ev.kind == PointerEventKind.up || ev.kind == PointerEventKind.cancel {
                        root.tab-pointer(2, lx);
                    }
                }
            }
            moved => {
                if self.pressed {
                    let lx = self.mouse-x / 1px;
                    root.tab-pointer(1, lx);
                }
            }
        }

        // ── Bottom-Right Live Telemetry HUD ──
        Rectangle {
            x:parent.width - 364px; y:parent.height - 164px;
            width:344px; height:144px;
            border-radius:16px;
            background:#09111fd8;
            border-width:1px; border-color:#ffffff24;
            VerticalBox {
                padding:14px; spacing:6px;
                Text { text:"实时核显性能观测 (FemtoVG 就地抓取)"; color:#7dd3fc; font-size:12px; font-weight:700; }
                Text { text:root.perf-driver; color:#cbd5e1; font-size:11px; overflow:elide; }
                Text { text:root.perf-metrics; color:#f8fafc; font-size:12px; font-weight:600; wrap:word-wrap; }
                Text { text:root.perf-counts; color:#94a3b8; font-size:11px; wrap:word-wrap; }
            }
        }

        // ── Slot 6: Draggable Crystal Liquid Droplet (2D Jelly Bounce + Live Text Refraction!) ──
        Rectangle {
            property <float> ds:1.0 + root.droplet-morph * 0.08;
            property <length> dw:280px * ds * root.drop-scale-x;
            property <length> dh:92px * ds * root.drop-scale-y;
            x:root.drop-x * 1px + 140px - dw / 2;
            y:root.drop-y * 1px + 46px - dh / 2;
            width:dw; height:dh;
            background:#070d0601;
        }
        Rectangle {
            x:root.drop-x * 1px; y:root.drop-y * 1px;
            width:280px; height:92px; background:transparent;
            GlassText {
                x:24px; y:parent.height - 24px;
                width:parent.width - 48px; height:18px;
                text:"液态试镜 · 可拖拽";
                font-size:11px; font-weight:600;
                ink:root.drop-fg; dark-mode:root.drop-on-dark; halo-strength:root.halo-strength;
                horizontal-alignment:center; vertical-alignment:center;
                opacity:(root.drop-dragging || root.drop-x < 770) ? 0.0 : 0.85;
            }
            drop-touch:=TouchArea {
                mouse-cursor:self.pressed ? MouseCursor.grabbing : MouseCursor.grab;
                pointer-event(ev) => {
                    if ev.button == PointerEventButton.left {
                        if ev.kind == PointerEventKind.down {
                            root.drop-dragging = true;
                            root.drag-offset-x = self.mouse-x / 1px;
                            root.drag-offset-y = self.mouse-y / 1px;
                            root.drop-pointer(0, root.drop-x, root.drop-y);
                        } else if ev.kind == PointerEventKind.up {
                            root.drop-dragging = false;
                            root.drop-pointer(2, root.drop-x, root.drop-y);
                        }
                    }
                }
                moved => {
                    if root.drop-dragging {
                        let nx = max(16, min(root.view-width - 296, root.drop-x + (self.mouse-x / 1px) - root.drag-offset-x));
                        let ny = max(68, min(root.view-height - 108, root.drop-y + (self.mouse-y / 1px) - root.drag-offset-y));
                        root.drop-pointer(1, nx, ny);
                    }
                }
            }
        }
    }
}

struct CliConfig {
    external_source: Option<PathBuf>,
    report_path: Option<PathBuf>,
    benchmark_seconds: u64,
    screenshot_path: Option<PathBuf>,
    initial_scene: i32,
    initial_legacy: bool,
    initial_quality: i32,
    initial_opacity: f32,
    initial_dark: bool,
    initial_dispersion: bool,
    drop_pos: Option<(f32, f32)>,
    tab_morph_preview: Option<(f32, f32, f32)>,  // (morph 0..1, center_x, signed_motion)
    rail_morph_preview: Option<(f32, f32, f32)>, // (morph 0..1, center_y, signed_motion)
    slider_preview: Option<(f32, f32)>,          // (morph 0..1, opacity 0..100)
    close_press_preview: bool,
}

fn parse_cli() -> Result<CliConfig> {
    let mut cfg = CliConfig {
        external_source: None,
        report_path: None,
        benchmark_seconds: 0,
        screenshot_path: None,
        initial_scene: 0,
        initial_legacy: false,
        initial_quality: 2,
        initial_opacity: 0.0,
        initial_dark: true,
        initial_dispersion: false,
        drop_pos: None,
        tab_morph_preview: None,
        rail_morph_preview: None,
        slider_preview: None,
        close_press_preview: false,
    };
    let mut positional = Vec::new();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let s = arg.to_string_lossy();
        match s.as_ref() {
            "--scene" => {
                let v = args.next().ok_or_else(|| anyhow::anyhow!("--scene requires 0..4"))?;
                cfg.initial_scene = v.to_string_lossy().parse::<i32>()?.clamp(0, 4);
                if cfg.initial_scene == 2 {
                    cfg.initial_dark = false;
                }
            }
            "--legacy" => cfg.initial_legacy = true,
            "--quality" => {
                let v = args.next().ok_or_else(|| anyhow::anyhow!("--quality requires 0..2"))?;
                cfg.initial_quality = v.to_string_lossy().parse::<i32>()?.clamp(0, 2);
            }
            "--opacity" => {
                let v = args.next().ok_or_else(|| anyhow::anyhow!("--opacity requires 0..100"))?;
                cfg.initial_opacity = v.to_string_lossy().parse::<f32>()?.clamp(0.0, 100.0);
            }
            "--light" => cfg.initial_dark = false,
            "--dark" => cfg.initial_dark = true,
            "--dispersion" => cfg.initial_dispersion = true,
            "--drop-pos" => {
                let v = args.next().ok_or_else(|| anyhow::anyhow!("--drop-pos requires x,y"))?;
                let txt = v.to_string_lossy();
                let (xs, ys) = txt
                    .split_once(',')
                    .ok_or_else(|| anyhow::anyhow!("--drop-pos format x,y"))?;
                cfg.drop_pos = Some((xs.parse()?, ys.parse()?));
            }
            "--tab-morph-preview" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--tab-morph-preview requires morph,cx[,motion]"))?;
                let txt = v.to_string_lossy();
                let parts: Vec<&str> = txt.split(',').collect();
                ensure!(parts.len() >= 2, "--tab-morph-preview format morph,cx[,motion]");
                let m: f32 = parts[0].parse()?;
                let cx: f32 = parts[1].parse()?;
                let mv: f32 = if parts.len() >= 3 {
                    parts[2].parse()?
                } else if m > 0.5 {
                    0.88
                } else {
                    0.0
                };
                cfg.tab_morph_preview = Some((m, cx, mv));
            }
            "--rail-morph-preview" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--rail-morph-preview requires morph,cy[,motion]"))?;
                let txt = v.to_string_lossy();
                let parts: Vec<&str> = txt.split(',').collect();
                ensure!(parts.len() >= 2, "--rail-morph-preview format morph,cy[,motion]");
                let m: f32 = parts[0].parse()?;
                let cy: f32 = parts[1].parse()?;
                let mv: f32 = if parts.len() >= 3 {
                    parts[2].parse()?
                } else if m > 0.5 {
                    0.88
                } else {
                    0.0
                };
                cfg.rail_morph_preview = Some((m, cy, mv));
            }
            "--slider-preview" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--slider-preview requires morph,opacity"))?;
                let txt = v.to_string_lossy();
                let (ms, os) = txt
                    .split_once(',')
                    .ok_or_else(|| anyhow::anyhow!("--slider-preview format morph,opacity"))?;
                cfg.slider_preview = Some((ms.parse()?, os.parse()?));
            }
            "--close-press-preview" => cfg.close_press_preview = true,
            "--screenshot" => {
                let v = args.next().ok_or_else(|| anyhow::anyhow!("--screenshot requires path"))?;
                let p = PathBuf::from(v);
                ensure!(p.is_absolute(), "--screenshot path must be absolute");
                cfg.screenshot_path = Some(p);
            }
            "--report" => {
                let v = args.next().ok_or_else(|| anyhow::anyhow!("--report requires path"))?;
                let p = PathBuf::from(v);
                ensure!(p.is_absolute(), "--report path must be absolute");
                cfg.report_path = Some(p);
            }
            "--benchmark-seconds" => {
                let v = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--benchmark-seconds requires seconds"))?;
                cfg.benchmark_seconds = v.to_string_lossy().parse::<u64>()?;
            }
            other if other.starts_with("--") => bail!("Unknown option: {other}"),
            _ => positional.push(arg),
        }
    }
    if !positional.is_empty() {
        let src = PathBuf::from(&positional[0]);
        ensure!(src.is_absolute(), "external source path must be absolute");
        cfg.external_source = Some(src);
        cfg.initial_scene = 4;
    }
    if positional.len() >= 2 && cfg.report_path.is_none() {
        let rep = PathBuf::from(&positional[1]);
        ensure!(rep.is_absolute(), "report path must be absolute");
        cfg.report_path = Some(rep);
    }
    if positional.len() >= 3 && cfg.benchmark_seconds == 0 {
        cfg.benchmark_seconds = positional[2].to_string_lossy().parse::<u64>()?;
    }
    Ok(cfg)
}

struct PhysicsState {
    rail: FluidAxis,
    tab: FluidAxis,
    slider: FluidAxis,
    droplet: FluidDroplet2D,
    last_tick: Instant,
}

const SLIDER_MIN_X: f32 = 16.0;
const SLIDER_MAX_X: f32 = 152.0;

fn opacity_to_slider_x(op: f32) -> f32 {
    SLIDER_MIN_X + (op.clamp(0.0, 100.0) / 100.0) * (SLIDER_MAX_X - SLIDER_MIN_X)
}

fn slider_x_to_opacity(x: f32) -> f32 {
    (((x - SLIDER_MIN_X) / (SLIDER_MAX_X - SLIDER_MIN_X)) * 100.0).clamp(0.0, 100.0)
}

fn rail_slot_center(idx: i32) -> f32 {
    37.0 + (idx.clamp(0, 3) as f32) * 84.0
}

fn y_to_rail(ly: f32) -> i32 {
    if ly < 79.0 {
        0
    } else if ly < 163.0 {
        1
    } else if ly < 247.0 {
        2
    } else {
        3
    }
}

fn tab_slot_center(idx: i32) -> f32 {
    match idx.clamp(0, 3) {
        0 => 64.0,
        1 => 186.0,
        2 => 430.0,
        _ => 552.0,
    }
}

fn x_to_tab(lx: f32) -> i32 {
    if lx < 126.0 {
        0
    } else if lx < 276.0 {
        1
    } else if lx < 490.0 {
        2
    } else {
        3
    }
}

struct State {
    backdrop: RefCell<Option<BackdropGpu>>,
    physics: RefCell<PhysicsState>,
    physics_active: Cell<bool>,
    scenes: SceneBank,
    external_frame: RefCell<Option<Arc<VideoFrame>>>,
    player: RefCell<Option<Playback>>,
    scroll_y: Cell<u32>,
    backdrop_rev: Cell<u64>,
    uploaded_rev: Cell<Option<u64>>,
    source_dimensions: Cell<Option<(u32, u32)>>,
    render_started: Cell<Option<(i32, Instant)>>,
    frame_us: RefCell<Vec<(i32, f64)>>,
    gpu_us_samples: RefCell<Vec<(i32, f64)>>,
    last_recorded_gpu_us: Cell<f64>,
    input: Cell<Option<Instant>>,
    input_us: RefCell<Vec<f64>>,
    error: RefCell<String>,
    hidden: Cell<bool>,
    hides: Cell<u64>,
    screenshot_path: RefCell<Option<PathBuf>>,
    screenshot_frames_left: Cell<u32>,
    driver: RefCell<String>,
    uploads: Cell<u64>,
    ink_state: RefCell<AdaptiveInkState>,
    last_ink_ctrl_key: Cell<(i32, bool, i32)>,
}

fn summary(samples: &[(i32, f64)]) -> serde_json::Value {
    let mut result = serde_json::Map::new();
    for (mode, name) in [(0, "performance"), (1, "balanced"), (2, "full")] {
        let mut values = samples
            .iter()
            .filter(|(m, _)| *m == mode)
            .map(|(_, n)| *n)
            .collect::<Vec<_>>();
        values.sort_by(f64::total_cmp);
        if !values.is_empty() {
            let p95 = ((values.len() - 1) as f64 * 0.95).ceil() as usize;
            result.insert(
                name.into(),
                serde_json::json!({
                    "samples": values.len(),
                    "p50": values[values.len() / 2],
                    "p95": values[p95],
                    "max": values[values.len() - 1],
                }),
            );
        }
    }
    result.into()
}

/// Real-time unified window-level effective darkness detector (using shared `liquid_physics`):
/// - Golden-ratio stratified 16x10 sampling eliminates periodic horizontal stripe aliasing;
/// - Explicit user controls (scene switch, theme toggle, opacity drag) respond immediately (0ms);
/// - Continuous dynamic frames (scrolling UI / external video) pass through 0.35s EMA smoothing +
///   wide `[0.215, 0.295]` hysteresis + 0.80s dwell cooldown so text NEVER bounces back and forth!
fn update_adaptive_ink(s: &State, ui: &Probe) {
    let ext_guard = s.external_frame.borrow();
    let scene_idx = ui.get_scene_index();
    let (img_w, img_h, rgba): (u32, u32, &[u8]) = match scene_idx {
        0 => (SCENE_W, SCENE_H, s.scenes.blue_ribbon.as_slice()),
        1 => (SCENE_W, SCENE_H, s.scenes.contrast_grid.as_slice()),
        2 => (SCENE_W, SCENE_H, s.scenes.light_pastel.as_slice()),
        3 => (SCENE_W, SCENE_H, s.scenes.scroll_slice(s.scroll_y.get())),
        _ => match ext_guard.as_ref() {
            Some(f) => (f.width, f.height, f.rgba.as_slice()),
            None => (SCENE_W, SCENE_H, s.scenes.blue_ribbon.as_slice()),
        },
    };
    let op = (ui.get_material_opacity() / 100.0).clamp(0.0, 1.0);
    let dark_theme = ui.get_dark_mode();
    let tint_rgb = if dark_theme {
        [19u8, 28, 43]
    } else {
        [242u8, 247, 255]
    };
    let min_blur = if scene_idx == 3 { 0.32 } else { 0.0 };
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        width: img_w as f32,
        height: img_h as f32,
    };
    let (eff_mean, bright_frac) = sample_surface_luma_rgba(
        rgba,
        (img_w, img_h),
        [0.0, 0.0, 1.0, 1.0],
        (img_w as f32, img_h as f32),
        rect,
        tint_rgb,
        op,
        min_blur,
    );

    let ctrl_key = (scene_idx, dark_theme, (op * 200.0).round() as i32);
    let user_ctrl_changed = s.last_ink_ctrl_key.replace(ctrl_key) != ctrl_key;
    let unified_dark = s.ink_state.borrow_mut().update(
        eff_mean,
        bright_frac,
        user_ctrl_changed,
        Instant::now(),
    );

    let (close_dark, rail_dark, card_dark, drop_dark, tab_dark) = (
        unified_dark,
        unified_dark,
        unified_dark,
        unified_dark,
        unified_dark,
    );

    if ui.get_close_on_dark() != close_dark {
        ui.set_close_on_dark(close_dark);
    }
    if ui.get_rail_on_dark() != rail_dark {
        ui.set_rail_on_dark(rail_dark);
    }
    if ui.get_card_on_dark() != card_dark {
        ui.set_card_on_dark(card_dark);
    }
    if ui.get_tab_on_dark() != tab_dark {
        ui.set_tab_on_dark(tab_dark);
    }
    if ui.get_drop_on_dark() != drop_dark {
        ui.set_drop_on_dark(drop_dark);
    }
}

fn build_slot_table(ui: &Probe) -> Vec<Option<LiquidGlassSurface>> {
    let quality = ui.get_quality();
    let base_opacity = (ui.get_material_opacity() / 100.0).clamp(0.0, 1.0);
    let dark = ui.get_dark_mode();
    let tint = if dark {
        [0.075, 0.11, 0.17]
    } else {
        [0.95, 0.97, 1.0]
    };
    let legacy = ui.get_legacy_v086();
    let disp: f32 = if ui.get_subtle_dispersion() { 0.032 } else { 0.0 };
    let live_ui = i32::from(ui.get_scene_index() == 3);

    let close_m = ui.get_close_morph();
    let rail_m = ui.get_rail_morph();
    let tab_m = ui.get_tab_morph();
    let drop_m = ui.get_droplet_morph();
    let slider_m = ui.get_slider_morph();

    let make = |r: f32,
                shadow_pad: f32,
                opacity: f32,
                kind: i32,
                press: f32,
                clarity: f32,
                d: f32,
                cutout_local: Option<[f32; 6]>| {
        Some(LiquidGlassSurface {
            corner_radius: r,
            shadow_pad,
            shadow_elevation: 1.8,
            opacity,
            quality,
            backdrop_kind: kind,
            surface_mode: 0,
            press_boost: press,
            clarity_morph: clarity,
            dispersion: d,
            tint,
            legacy_v086: legacy,
            clip_to_scissor: false,
            cutout_local,
            cache_slot: 0,
            backdrop_cache_key: 0,
            measure_gpu_time: true,
            ink_is_light: dark,
        })
    };

    // Two-endpoint coupled jelly bubble dimensions.
    // IMPORTANT: Keep outer parent glass intact underneath active sliding bubbles (cutout = None)
    // so high-opacity light frosted glass never punches through to a dark raw wallpaper and renders
    // dark adaptive text unreadable!
    let rail_bw = ui.get_rail_bubble_w();
    let rail_bh = ui.get_rail_bubble_h();
    let rail_br = rail_bw.min(rail_bh) * 0.5;

    let tab_bw = ui.get_tab_bubble_w();
    let tab_bh = ui.get_tab_bubble_h();
    let tab_br = tab_bw.min(tab_bh) * 0.5;

    vec![
        // Slot 0: Circular X button (unified lush resting curvature 1.04 + outward press swell!)
        make(
            29.0 * (1.0 + close_m * 0.22),
            24.0,
            base_opacity,
            live_ui,
            1.04 + close_m * 0.30,
            close_m,
            disp.max(close_m * 0.055),
            None,
        ),
        // Slot 1: Left vertical capsule rail (stays intact behind Slot 2; unified 1.04 lush curvature!)
        make(38.0, 24.0, base_opacity, live_ui, 1.04, 0.0, disp, None),
        // Slot 2: Active swollen vertical rail crystal bubble (press_boost attenuates smoothly 1.44 -> 0 on settle!)
        make(
            rail_br,
            24.0,
            base_opacity,
            0,
            rail_m * 1.44,
            rail_m,
            disp.max(rail_m * 0.095),
            None,
        ),
        // Slot 3: Main work-area squircle card (lush 1.04 bevel rim + 100% flat zero-distortion center!)
        make(24.0, 24.0, base_opacity, live_ui, 1.04, 0.0, disp, None),
        // Slot 4: Bottom iOS 26/27 Floating TabBar outer capsule (true 0% crystal clear at 0%, unified 1.04 curvature!)
        make(34.0, 24.0, base_opacity, live_ui, 1.04, 0.0, disp, None),
        // Slot 5: Active iOS 26/27 Swollen TabBar Magnifying Bubble (press_boost attenuates smoothly 1.44 -> 0 on settle!)
        make(
            tab_br,
            24.0,
            base_opacity,
            0,
            tab_m * 1.44,
            tab_m,
            disp.max(tab_m * 0.105),
            None,
        ),
        // Slot 6: Draggable Crystal Liquid Droplet (2D jelly bounce!)
        make(
            (92.0 * (1.0 + drop_m * 0.08) * ui.get_drop_scale_y())
                .min(280.0 * (1.0 + drop_m * 0.08) * ui.get_drop_scale_x())
                * 0.5,
            24.0,
            base_opacity,
            0,
            1.04 + drop_m * 0.30,
            drop_m,
            disp.max(drop_m * 0.055),
            None,
        ),
        // Slot 7: Top HUD iOS 26/27 Liquid Glass Slider Thumb (ultra-clear refracting blue track junction!)
        make(
            ui.get_slider_w().min(ui.get_slider_h()) * 0.5,
            16.0,
            0.0,
            0,
            slider_m * 1.42,
            slider_m,
            slider_m * 0.085,
            None,
        ),
    ]
}

fn main() -> Result<()> {
    let cfg = parse_cli()?;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("femtovg".into())
        .select()?;

    let windows_font = i_slint_renderer_femtovg::register_windows_system_ui_font();

    let mut is_video = false;
    let mut external_frame = None;
    let mut player = None;
    if let Some(ref src) = cfg.external_source {
        is_video = matches!(
            src.extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "mp4" | "m4v" | "webm"
        );
        if is_video {
            player = Some(Playback::open(src.clone(), 0, false));
        } else {
            let size = image::ImageReader::open(src)?.into_dimensions()?;
            ensure!(
                u64::from(size.0) * u64::from(size.1) * 4 <= 128 * 1024 * 1024,
                "probe image pixel budget exceeded"
            );
            let img = image::open(src)?.thumbnail(1920, 1080).into_rgba8();
            external_frame = Some(Arc::new(VideoFrame {
                width: img.width(),
                height: img.height(),
                timestamp_100ns: 0,
                duration_100ns: None,
                rgba: img.into_raw(),
            }));
        }
    }

    let scenes = SceneBank::generate();
    let ui = Probe::new()?;
    if let Some(font) = windows_font {
        ui.set_ui_font(font.into());
    }
    ui.set_has_external(cfg.external_source.is_some());
    ui.set_video(is_video);
    ui.set_scene_index(cfg.initial_scene);
    ui.set_legacy_v086(cfg.initial_legacy);
    ui.set_quality(cfg.initial_quality);
    ui.set_material_opacity(cfg.initial_opacity);
    ui.set_dark_mode(cfg.initial_dark);
    ui.set_subtle_dispersion(cfg.initial_dispersion);
    ui.set_benchmarking(cfg.benchmark_seconds > 0);
    let init_slider_x = opacity_to_slider_x(cfg.initial_opacity);
    let mut init_phys = PhysicsState {
        // Left vertical rail (true 90-degree vertical transpose!):
        // rest 74px tall x 62px wide -> held vertical jewel 98px tall x 84px wide (clearly taller
        // than wide, framing icon+label cleanly while overflowing 76px rail on left/right!)
        rail: FluidAxis::new(37.0, 74.0, 62.0, 98.0, 84.0, 37.0, 289.0),
        // Bottom horizontal TabBar:
        // rest 112px wide x 56px tall -> held horizontal jewel 106px wide x 84px tall (wider than tall,
        // overflowing 68px bar on top/bottom like video S4 #10/#14!)
        tab: FluidAxis::new(552.0, 112.0, 56.0, 106.0, 84.0, 64.0, 552.0),
        // Top HUD iOS 26/27 Liquid Glass Opacity Slider thumb (Video #2!):
        // rest 32w x 19h solid white capsule -> held 45w x 29h crystal refracting lens, crisp 155ms settle!
        slider: FluidAxis::new(
            init_slider_x,
            32.0,
            19.0,
            45.0,
            29.0,
            SLIDER_MIN_X,
            SLIDER_MAX_X,
        )
        .with_settle_secs(0.155),
        droplet: FluidDroplet2D::new(812.0, 152.0),
        last_tick: Instant::now(),
    };
    ui.set_slider_cx(init_slider_x);
    if let Some((morph, op)) = cfg.slider_preview {
        let sx = opacity_to_slider_x(op);
        let sw = 32.0 + (45.0 - 32.0) * morph;
        let sh = 19.0 + (29.0 - 19.0) * morph;
        init_phys.slider.snap(sx, morph, sw, sh);
        ui.set_material_opacity(op);
        ui.set_slider_cx(sx);
        ui.set_slider_w(sw);
        ui.set_slider_h(sh);
        ui.set_slider_morph(morph);
    }
    if let Some((dx, dy)) = cfg.drop_pos {
        init_phys.droplet.snap(dx, dy);
        ui.set_drop_x(dx);
        ui.set_drop_y(dy);
    }
    if let Some((morph, cx, mode)) = cfg.tab_morph_preview {
        let (bw, bh) = if mode > 0.3 {
            (158.0, 69.0)
        } else if mode < -0.3 {
            (106.0, 84.0)
        } else {
            (112.0 - 6.0 * morph, 56.0 + 28.0 * morph)
        };
        init_phys.tab.snap(cx, morph, bw, bh);
        ui.set_tab_bubble_cx(cx);
        ui.set_tab_bubble_w(bw);
        ui.set_tab_bubble_h(bh);
        ui.set_tab_morph(morph);
    }
    if let Some((morph, cy, mode)) = cfg.rail_morph_preview {
        // True vertical proportions: fast drag 116h x 72w; held/brake 98h x 84w (clearly vertical!)
        let (bh, bw) = if mode > 0.3 {
            (116.0, 72.0)
        } else if mode < -0.3 {
            (98.0, 84.0)
        } else {
            (74.0 + 24.0 * morph, 62.0 + 22.0 * morph)
        };
        init_phys.rail.snap(cy, morph, bh, bw);
        ui.set_rail_bubble_cy(cy);
        ui.set_rail_bubble_w(bw);
        ui.set_rail_bubble_h(bh);
        ui.set_rail_morph(morph);
    }
    if cfg.close_press_preview {
        ui.set_close_press_override(true);
    }

    let has_shot = cfg.screenshot_path.is_some();
    let state = Rc::new(State {
        backdrop: RefCell::new(None),
        physics: RefCell::new(init_phys),
        physics_active: Cell::new(false),
        scenes,
        external_frame: RefCell::new(external_frame),
        player: RefCell::new(player),
        scroll_y: Cell::new(0),
        backdrop_rev: Cell::new(1),
        uploaded_rev: Cell::new(None),
        source_dimensions: Cell::new(None),
        render_started: Cell::new(None),
        frame_us: RefCell::new(Vec::new()),
        gpu_us_samples: RefCell::new(Vec::new()),
        last_recorded_gpu_us: Cell::new(0.0),
        input: Cell::new(None),
        input_us: RefCell::new(Vec::new()),
        error: RefCell::new(String::new()),
        hidden: Cell::new(false),
        hides: Cell::new(0),
        screenshot_path: RefCell::new(cfg.screenshot_path),
        screenshot_frames_left: Cell::new(if has_shot { 5 } else { 0 }),
        driver: RefCell::new(String::new()),
        uploads: Cell::new(0),
        ink_state: RefCell::new(AdaptiveInkState::new(cfg.initial_dark)),
        last_ink_ctrl_key: Cell::new((-1, cfg.initial_dark, -1)),
    });

    ui.on_controls({
        let s = state.clone();
        let weak = ui.as_weak();
        move || {
            s.input.set(Some(Instant::now()));
            if let Some(ui) = weak.upgrade() {
                ui.window().request_redraw();
            }
        }
    });

    ui.on_rail_pointer({
        let s = state.clone();
        let weak = ui.as_weak();
        move |kind, ly| {
            let now = Instant::now();
            s.input.set(Some(now));
            let clamped = ly.clamp(37.0, 289.0);
            let mut p = s.physics.borrow_mut();
            if !s.physics_active.get() {
                p.last_tick = now;
            }
            match kind {
                0 => {
                    // Press & hold anywhere on the vertical rail: smoothly glides to the held
                    // pointer position and stays swollen/crystal-active until release!
                    p.rail.press_at(clamped, 52.0);
                    s.physics_active.set(true);
                    if let Some(ui) = weak.upgrade() {
                        ui.set_rail_dragging(true);
                        ui.set_rail_bubble_cy(p.rail.center());
                        ui.set_rail_bubble_h(p.rail.length());
                        ui.set_rail_bubble_w(p.rail.cross());
                        ui.set_rail_morph(p.rail.morph());
                        ui.window().request_redraw();
                    }
                }
                1 => {
                    p.rail.move_to(clamped);
                    s.physics_active.set(true);
                    if let Some(ui) = weak.upgrade() {
                        ui.window().request_redraw();
                    }
                }
                _ => {
                    // Release commits the destination tab and glides/settles cleanly into it!
                    let idx = y_to_rail(clamped);
                    p.rail.release_to(rail_slot_center(idx));
                    s.physics_active.set(true);
                    if let Some(ui) = weak.upgrade() {
                        ui.set_selected_rail(idx);
                        ui.set_rail_dragging(false);
                        ui.window().request_redraw();
                    }
                }
            }
        }
    });

    ui.on_tab_pointer({
        let s = state.clone();
        let weak = ui.as_weak();
        move |kind, lx| {
            let now = Instant::now();
            s.input.set(Some(now));
            let clamped = lx.clamp(64.0, 552.0);
            let mut p = s.physics.borrow_mut();
            if !s.physics_active.get() {
                p.last_tick = now;
            }
            match kind {
                0 => {
                    // Press & hold anywhere on the TabBar: smoothly glides to the held cursor
                    // spot and remains active/tracking until pointer release commits the tab!
                    p.tab.press_at(clamped, 64.0);
                    s.physics_active.set(true);
                    if let Some(ui) = weak.upgrade() {
                        ui.set_tab_dragging(true);
                        ui.set_tab_bubble_cx(p.tab.center());
                        ui.set_tab_bubble_w(p.tab.length());
                        ui.set_tab_bubble_h(p.tab.cross());
                        ui.set_tab_morph(p.tab.morph());
                        ui.window().request_redraw();
                    }
                }
                1 => {
                    p.tab.move_to(clamped);
                    s.physics_active.set(true);
                    if let Some(ui) = weak.upgrade() {
                        ui.window().request_redraw();
                    }
                }
                _ => {
                    // Release commits the tab switch & smoothly settles into resting pill!
                    let idx = x_to_tab(clamped);
                    p.tab.release_to(tab_slot_center(idx));
                    s.physics_active.set(true);
                    if let Some(ui) = weak.upgrade() {
                        ui.set_active_tab(idx);
                        ui.set_tab_dragging(false);
                        ui.window().request_redraw();
                    }
                }
            }
        }
    });

    ui.on_slider_pointer({
        let s = state.clone();
        let weak = ui.as_weak();
        move |kind, lx| {
            let now = Instant::now();
            s.input.set(Some(now));
            let clamped = lx.clamp(SLIDER_MIN_X, SLIDER_MAX_X);
            let mut p = s.physics.borrow_mut();
            if !s.physics_active.get() {
                p.last_tick = now;
            }
            match kind {
                0 => {
                    p.slider.press_at(clamped, 26.0);
                    s.physics_active.set(true);
                    if let Some(ui) = weak.upgrade() {
                        ui.set_slider_dragging(true);
                        ui.set_slider_cx(p.slider.center());
                        ui.set_slider_w(p.slider.length());
                        ui.set_slider_h(p.slider.cross());
                        ui.set_slider_morph(p.slider.morph());
                        ui.set_material_opacity(slider_x_to_opacity(p.slider.center()));
                        ui.window().request_redraw();
                    }
                }
                1 => {
                    p.slider.move_to(clamped);
                    s.physics_active.set(true);
                    if let Some(ui) = weak.upgrade() {
                        ui.window().request_redraw();
                    }
                }
                _ => {
                    p.slider.release_to(clamped);
                    s.physics_active.set(true);
                    if let Some(ui) = weak.upgrade() {
                        ui.set_slider_dragging(false);
                        ui.window().request_redraw();
                    }
                }
            }
        }
    });

    ui.on_drop_pointer({
        let s = state.clone();
        let weak = ui.as_weak();
        move |kind, tx, ty| {
            let now = Instant::now();
            s.input.set(Some(now));
            let mut p = s.physics.borrow_mut();
            if !s.physics_active.get() {
                p.last_tick = now;
            }
            p.droplet.set_drag(tx, ty, kind != 2, now);
            s.physics_active.set(true);
            if let Some(ui) = weak.upgrade() {
                ui.set_drop_x(p.droplet.x);
                ui.set_drop_y(p.droplet.y);
                ui.window().request_redraw();
            }
        }
    });

    ui.on_scene_changed({
        let s = state.clone();
        let weak = ui.as_weak();
        move |_| {
            s.input.set(Some(Instant::now()));
            s.backdrop_rev.set(s.backdrop_rev.get().wrapping_add(1));
            if let Some(ui) = weak.upgrade() {
                ui.window().request_redraw();
            }
        }
    });

    ui.on_scroll_tick({
        let s = state.clone();
        let weak = ui.as_weak();
        move || {
            s.scroll_y.set(s.scroll_y.get().wrapping_add(3));
            s.backdrop_rev.set(s.backdrop_rev.get().wrapping_add(1));
            if let Some(ui) = weak.upgrade() {
                ui.window().request_redraw();
            }
        }
    });

    ui.on_poll({
        let s = state.clone();
        let weak = ui.as_weak();
        let seq = Cell::new(0u64);
        move || {
            if let Some(player) = s.player.borrow().as_ref() {
                let (sequence, frame, error) =
                    player.read(|p| (p.sequence, p.frame.clone(), p.error.clone()));
                if let Some(error) = error {
                    *s.error.borrow_mut() = error;
                }
                if sequence != seq.get() {
                    seq.set(sequence);
                    *s.external_frame.borrow_mut() = frame;
                    s.backdrop_rev.set(s.backdrop_rev.get().wrapping_add(1));
                    if let Some(ui) = weak.upgrade() {
                        ui.window().request_redraw();
                    }
                }
            }
        }
    });

    let started = Instant::now();
    let bench_secs = cfg.benchmark_seconds;
    ui.on_benchmark({
        let s = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let elapsed = started.elapsed().as_secs_f64();
                if elapsed >= bench_secs as f64 {
                    let _ = ui.hide();
                    let _ = slint::quit_event_loop();
                    return;
                }
                let quality = ((elapsed / (bench_secs as f64 / 3.0)) as i32).min(2);
                if ui.get_quality() != quality {
                    ui.set_quality(quality);
                }
                // Sweep draggable droplet across real text + sweep iOS TabBar crystal bubble simultaneously!
                let p = (elapsed * 1.5).sin() as f32;
                let cos_p = (elapsed * 1.5).cos().abs() as f32;
                ui.set_drop_x(380.0 + p * 220.0);
                ui.set_drop_y(215.0 + (elapsed * 2.0).cos() as f32 * 50.0);
                ui.set_drop_scale_x(1.0 + 0.18 * cos_p);
                ui.set_drop_scale_y(1.0 - 0.08 * cos_p);
                ui.set_tab_morph(1.0);
                ui.set_tab_bubble_cx(308.0 + p * 220.0);
                ui.set_tab_bubble_w(106.0 + 52.0 * cos_p);
                ui.set_tab_bubble_h(86.0 - 16.0 * cos_p);
                if ui.get_scene_index() == 3 {
                    s.scroll_y.set(s.scroll_y.get().wrapping_add(4));
                    s.backdrop_rev.set(s.backdrop_rev.get().wrapping_add(1));
                }
                ui.window().request_redraw();
            }
        }
    });

    ui.window().on_winit_window_event({
        let s = state.clone();
        let weak = ui.as_weak();
        move |window, event| {
            use slint::winit_030::{winit::event::WindowEvent, EventResult};
            if let WindowEvent::Occluded(hidden) = event {
                s.hidden.set(*hidden);
            }
            if matches!(event, WindowEvent::Occluded(_) | WindowEvent::Resized(_)) {
                let hidden = s.hidden.get()
                    || window
                        .with_winit_window(|w| w.is_minimized() == Some(true))
                        .unwrap_or(false);
                if let Some(ui) = weak.upgrade() {
                    if hidden != ui.get_native_hidden() {
                        ui.set_native_hidden(hidden);
                        s.hides.set(s.hides.get() + 1);
                        if let Some(p) = s.player.borrow().as_ref() {
                            p.paused(hidden);
                        }
                    }
                }
            }
            EventResult::Propagate
        }
    });

    ui.window()
        .set_rendering_notifier({
            let s = state.clone();
            let weak = ui.as_weak();
            move |phase, api| unsafe {
                match phase {
                    slint::RenderingState::RenderingSetup => {
                        let result = match api {
                            slint::GraphicsAPI::NativeOpenGL { get_proc_address } => {
                                BackdropGpu::new(glow::Context::from_loader_function_cstr(|name| {
                                    get_proc_address(name)
                                }))
                            }
                            _ => Err(anyhow::anyhow!("OpenGL renderer required")),
                        };
                        match result {
                            Ok(bg) => {
                                *s.driver.borrow_mut() = bg.driver.clone();
                                let short_driver = bg
                                    .driver
                                    .split(" / ")
                                    .nth(1)
                                    .unwrap_or(&bg.driver)
                                    .to_owned();
                                *s.backdrop.borrow_mut() = Some(bg);
                                s.uploaded_rev.set(None);
                                s.source_dimensions.set(None);
                                if let Some(ui) = weak.upgrade() {
                                    ui.set_perf_driver(short_driver.into());
                                    ui.window().request_redraw();
                                }
                            }
                            Err(e) => *s.error.borrow_mut() = format!("{e:#}"),
                        }
                    }
                    slint::RenderingState::BeforeRendering => {
                        let Some(ui) = weak.upgrade() else { return };
                        let frame_now = Instant::now();
                        s.render_started.set(Some((ui.get_quality(), frame_now)));

                        // 0. Step two-endpoint coupled jelly physics directly on native VSync clock.
                        if s.physics_active.get() {
                            let mut p = s.physics.borrow_mut();
                            let dt = frame_now.duration_since(p.last_tick).as_secs_f32();
                            p.last_tick = frame_now;

                            let a_rail = p.rail.step(dt);
                            let a_tab = p.tab.step(dt);
                            let a_slider = p.slider.step(dt);
                            let a_drop = p.droplet.step(dt, frame_now);

                            ui.set_rail_bubble_cy(p.rail.center());
                            ui.set_rail_bubble_h(p.rail.length());
                            ui.set_rail_bubble_w(p.rail.cross());
                            ui.set_rail_morph(p.rail.morph());

                            ui.set_tab_bubble_cx(p.tab.center());
                            ui.set_tab_bubble_w(p.tab.length());
                            ui.set_tab_bubble_h(p.tab.cross());
                            ui.set_tab_morph(p.tab.morph());

                            let scx = p.slider.center();
                            ui.set_slider_cx(scx);
                            ui.set_slider_w(p.slider.length());
                            ui.set_slider_h(p.slider.cross());
                            ui.set_slider_morph(p.slider.morph());
                            let new_op = slider_x_to_opacity(scx);
                            if (ui.get_material_opacity() - new_op).abs() > 0.02 {
                                ui.set_material_opacity(new_op);
                            }

                            ui.set_drop_x(p.droplet.x);
                            ui.set_drop_y(p.droplet.y);
                            ui.set_droplet_morph(p.droplet.morph());
                            ui.set_drop_scale_x(p.droplet.scale_x);
                            ui.set_drop_scale_y(p.droplet.scale_y);

                            s.physics_active.set(a_rail || a_tab || a_slider || a_drop);
                        }

                        // 0.5 Instantaneous per-zone backdrop luminance check (<2 us, zero GPU readback)
                        // so white/black text responds on the exact frame any background or opacity changes!
                        update_adaptive_ink(&s, &ui);

                        // 1. Register this frame's live inline Liquid Glass optical slots in FemtoVG.
                        set_liquid_glass_surfaces(build_slot_table(&ui));

                        // 2. Upload backdrop texture ONLY when scene or scroll offset actually changed.
                        let rev = s.backdrop_rev.get();
                        if s.uploaded_rev.get() != Some(rev) {
                            if let Some(bg) = s.backdrop.borrow_mut().as_mut() {
                                let ext_guard = s.external_frame.borrow();
                                let upload: Option<(u32, u32, &[u8])> = match ui.get_scene_index() {
                                    0 => Some((SCENE_W, SCENE_H, s.scenes.blue_ribbon.as_slice())),
                                    1 => Some((SCENE_W, SCENE_H, s.scenes.contrast_grid.as_slice())),
                                    2 => Some((SCENE_W, SCENE_H, s.scenes.light_pastel.as_slice())),
                                    3 => Some((
                                        SCENE_W,
                                        SCENE_H,
                                        s.scenes.scroll_slice(s.scroll_y.get()),
                                    )),
                                    _ => ext_guard
                                        .as_ref()
                                        .map(|f| (f.width, f.height, f.rgba.as_slice())),
                                };
                                if let Some((w, h, rgba)) = upload {
                                    match bg.upload(w, h, rgba) {
                                        Ok(img) => {
                                            if s.source_dimensions.get() != Some((w, h)) {
                                                ui.set_source_image(img);
                                                s.source_dimensions.set(Some((w, h)));
                                            }
                                            s.uploads.set(bg.uploads);
                                            s.uploaded_rev.set(Some(rev));
                                        }
                                        Err(e) => *s.error.borrow_mut() = format!("{e:#}"),
                                    }
                                }
                            }
                        }
                    }
                    slint::RenderingState::AfterRendering => {
                        let stats = liquid_glass_stats();
                        if let Some((mode, time)) = s.render_started.take() {
                            let cpu_us = time.elapsed().as_secs_f64() * 1e6;
                            s.frame_us.borrow_mut().push((mode, cpu_us));
                            if stats.last_gpu_us > 0.0
                                && (stats.last_gpu_us - s.last_recorded_gpu_us.get()).abs() > 0.01
                            {
                                s.last_recorded_gpu_us.set(stats.last_gpu_us);
                                s.gpu_us_samples
                                    .borrow_mut()
                                    .push((mode, stats.last_gpu_us));
                            }
                            if let Some(ui) = weak.upgrade() {
                                let scale = ui.window().scale_factor();
                                let gpu_str = if stats.last_gpu_us > 0.0 {
                                    format!(
                                        "{:.0} µs ({:.2} ms)",
                                        stats.last_gpu_us,
                                        stats.last_gpu_us / 1000.0
                                    )
                                } else {
                                    "采样中…".into()
                                };
                                let metrics = format!(
                                    "DPI {:.2}x · GPU: {} · 帧耗: {:.0} µs",
                                    scale, gpu_str, cpu_us
                                );
                                let counts = format!(
                                    "本帧 Blur: {} · Glass: {} · 抓取: {:.2} Mpx",
                                    stats.frame_blur_passes,
                                    stats.frame_surface_passes,
                                    stats.frame_capture_pixels as f64 / 1_000_000.0
                                );
                                let w = weak.clone();
                                let _ = w.upgrade_in_event_loop(move |ui| {
                                    if ui.get_perf_metrics() != metrics.as_str() {
                                        ui.set_perf_metrics(metrics.into());
                                    }
                                    if ui.get_perf_counts() != counts.as_str() {
                                        ui.set_perf_counts(counts.into());
                                    }
                                });
                            }
                        }
                        if let Some(time) = s.input.take() {
                            s.input_us
                                .borrow_mut()
                                .push(time.elapsed().as_secs_f64() * 1e6);
                        }
                        // Schedule the next native VSync frame ONLY while fluid physics is active
                        // (drops immediately to 0 redraws / 0% CPU the frame all springs settle!).
                        if s.physics_active.get()
                            && !s.hidden.get()
                            && s.screenshot_frames_left.get() == 0
                        {
                            let _ = slint::invoke_from_event_loop({
                                let w = weak.clone();
                                move || {
                                    if let Some(ui) = w.upgrade() {
                                        ui.window().request_redraw();
                                    }
                                }
                            });
                        }
                        let left = s.screenshot_frames_left.get();
                        if left > 0 {
                            let next = left - 1;
                            s.screenshot_frames_left.set(next);
                            if next == 0 {
                                if let (Some(path), Some(ui), Some(bg)) = (
                                    s.screenshot_path.borrow_mut().take(),
                                    weak.upgrade(),
                                    s.backdrop.borrow().as_ref(),
                                ) {
                                    let phys = ui.window().size();
                                    if let Err(e) =
                                        bg.capture_backbuffer_png(&path, phys.width, phys.height)
                                    {
                                        *s.error.borrow_mut() = format!("screenshot: {e:#}");
                                    }
                                    if bench_secs == 0 {
                                        let _ = slint::invoke_from_event_loop({
                                            let w = weak.clone();
                                            move || {
                                                if let Some(ui) = w.upgrade() {
                                                    let _ = ui.hide();
                                                }
                                                let _ = slint::quit_event_loop();
                                            }
                                        });
                                    }
                                }
                            } else if weak.upgrade().is_some() {
                                let _ = slint::invoke_from_event_loop({
                                    let w = weak.clone();
                                    move || {
                                        if let Some(ui) = w.upgrade() {
                                            ui.window().request_redraw();
                                        }
                                    }
                                });
                            }
                        }
                    }
                    slint::RenderingState::RenderingTeardown => {
                        clear_liquid_glass_surfaces();
                        if let Some(bg) = s.backdrop.borrow_mut().take() {
                            bg.destroy();
                        }
                    }
                    _ => {}
                }
            }
        })
        .map_err(|e| anyhow::anyhow!("render notifier: {e:?}"))?;

    let result = ui.run();
    if let Some(mut player) = state.player.borrow_mut().take() {
        player.close()?;
    }
    let final_scale = ui.window().scale_factor();
    let final_legacy = ui.get_legacy_v086();
    let final_scene = ui.get_scene_index();
    drop(ui);

    let stats = liquid_glass_stats();
    if let Some(output) = cfg.report_path {
        let report = serde_json::json!({
            "driver": state.driver.borrow().as_str(),
            "sourceUploads": state.uploads.get(),
            "totalBlurPasses": stats.total_blur_passes,
            "totalSurfacePasses": stats.total_surface_passes,
            "lastFrameCapturePixels": stats.frame_capture_pixels,
            "lastFrameDrawPixels": stats.frame_draw_pixels,
            "dpiScale": final_scale,
            "legacyV086": final_legacy,
            "sceneIndex": final_scene,
            "shaderGpuUs": summary(&state.gpu_us_samples.borrow()),
            "uiCpuFrameUs": summary(&state.frame_us.borrow()),
            "inputToAfterRenderUs": *state.input_us.borrow(),
            "hideTransitions": state.hides.get(),
            "seconds": started.elapsed().as_secs_f64(),
            "video": is_video,
            "forcedRedraw": bench_secs > 0,
            "released": state.backdrop.borrow().is_none(),
            "error": state.error.borrow().as_str(),
        });
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(output, serde_json::to_vec_pretty(&report)?)?;
    }

    result?;
    ensure!(state.error.borrow().is_empty(), "{}", state.error.borrow());
    ensure!(state.backdrop.borrow().is_none(), "GPU teardown missing");
    Ok(())
}
