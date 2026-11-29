//! Real GPU framebuffer visual proof for macOS CJK + ASCII text rendering.
//! Renders representative PortCanvas UI bands with the exact FemtoVG + winit
//! pipeline and asserts that every single text band draws visible ink pixels.
use anyhow::{Context, Result};
use glow::HasContext;
use slint::ComponentHandle;
use std::{cell::Cell, path::PathBuf, rc::Rc, time::Duration};

slint::slint! {
    export component MacosUiProof inherits Window {
        title: "PortCanvas macOS UI Proof";
        width: 920px;
        height: 560px;
        background: #f5f7fb;
        in property <string> font-family: "Microsoft YaHei UI";
        in property <int> bold-weight: 700;
        default-font-family: root.font-family;
        default-font-size: 14px;

        // Band 0 (y=0..80): Header bar
        Rectangle {
            x: 16px; y: 14px; width: 888px; height: 52px; border-radius: 14px;
            background: #ffffff; border-width: 1px; border-color: #dce4f0;
            Text { x: 86px; y: 14px; text: "PortCanvas v0.7.4 · macOS 原生字体实测"; color: #182333; font-size: 16px; font-weight: root.bold-weight; }
            Text { x: 720px; y: 16px; text: "尚未连接设备"; color: #5d697f; font-size: 13px; font-weight: 400; }
        }

        // Band 1 (y=80..170): Page title + action buttons
        Rectangle {
            x: 16px; y: 80px; width: 888px; height: 80px; border-radius: 14px;
            background: #ffffff; border-width: 1px; border-color: #dce4f0;
            Text { x: 24px; y: 22px; text: "设备连接与管理"; color: #182333; font-size: 25px; font-weight: root.bold-weight; }
            Text { x: 560px; y: 28px; text: "导入数据   导出配置   + 添加设备"; color: #202a3b; font-size: 14px; font-weight: 400; }
        }

        // Band 2 (y=170..290): Device form labels & Chinese content
        Rectangle {
            x: 16px; y: 174px; width: 888px; height: 108px; border-radius: 14px;
            background: #ffffff; border-width: 1px; border-color: #dce4f0;
            Text { x: 24px; y: 18px; text: "热点局域网 · 已保存的设备 0 · 局域网设备 0"; color: #202a3b; font-size: 15px; font-weight: root.bold-weight; }
            Text { x: 24px; y: 58px; text: "设备名称：机器人控制器   主机地址：192.168.1.100   SSH 端口：22"; color: #202a3b; font-size: 14px; font-weight: 400; }
        }

        // Band 3 (y=290..410): Mixed ASCII + CJK controls
        Rectangle {
            x: 16px; y: 296px; width: 888px; height: 108px; border-radius: 14px;
            background: #ffffff; border-width: 1px; border-color: #dce4f0;
            Text { x: 24px; y: 18px; text: "Linux 用户名：bcsh   连接方式：密码   高级选项：:0"; color: #202a3b; font-size: 14px; font-weight: 400; }
            Text { x: 24px; y: 58px; text: "远程桌面  文件管理与传输  本地运行日志  设备性能  插件  设置"; color: #202a3b; font-size: 14px; font-weight: 400; }
        }

        // Band 4 (y=410..550): Plugins & numbers
        Rectangle {
            x: 16px; y: 418px; width: 888px; height: 122px; border-radius: 14px;
            background: #ffffff; border-width: 1px; border-color: #dce4f0;
            Text { x: 24px; y: 18px; text: "128线程下载器 v0.1.0 · 视频采集 v0.2.1 · 赛台监控 v0.8.1"; color: #182333; font-size: 16px; font-weight: root.bold-weight; }
            Text { x: 24px; y: 58px; text: "选择目录  打开目录  导入本地插件  下载插件开发规范文档  确认  取消"; color: #5d697f; font-size: 13px; font-weight: 400; }
            Text { x: 24px; y: 88px; text: "当前字体族：" + root.font-family; color: #356ce5; font-size: 13px; font-weight: 400; }
        }
    }
}

fn main() -> Result<()> {
    let proof_dir = PathBuf::from(
        std::env::var_os("WCS_TEST_ROOT").context("owned WCS_TEST_ROOT required")?,
    )
    .canonicalize()?;
    let png_path = proof_dir.join("macos-ui-proof.png");
    let json_path = proof_dir.join("macos-ui-proof.json");

    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("femtovg".into())
        .select()?;

    let chosen_family = if cfg!(target_os = "macos") {
        let fam = i_slint_renderer_femtovg::register_macos_system_cjk_fonts()
            .context("macOS must resolve a renderable outline-verified CJK font family")?;
        eprintln!("macos_ui_proof resolved macOS font family: {fam}");
        fam
    } else {
        "Microsoft YaHei UI".to_owned()
    };

    let ui = MacosUiProof::new()?;
    ui.set_font_family(chosen_family.clone().into());
    ui.set_bold_weight(if cfg!(target_os = "macos") { 600 } else { 700 });

    let weak = ui.as_weak();
    let timer = slint::Timer::default();
    let done = Rc::new(Cell::new(false));
    let png_out = png_path.clone();
    let json_out = json_path.clone();
    let fam_for_report = chosen_family.clone();

    ui.window()
        .set_rendering_notifier(move |state, api| {
            if !matches!(state, slint::RenderingState::AfterRendering) || done.replace(true) {
                return;
            }
            let Some(ui) = weak.upgrade() else { return };

            let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
                panic!("NativeOpenGL required for macos_ui_proof");
            };
            let size = ui.window().size();
            assert!(size.width > 0 && size.height > 0, "empty window size");
            let mut raw = vec![0u8; size.width as usize * size.height as usize * 4];
            unsafe {
                let gl = glow::Context::from_loader_function(|name| {
                    get_proc_address(&std::ffi::CString::new(name).unwrap())
                });
                let fb = gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING);
                let rb = gl.get_parameter_i32(glow::READ_BUFFER) as u32;
                let pack = gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING);
                let stores = [
                    glow::PACK_ALIGNMENT,
                    glow::PACK_ROW_LENGTH,
                    glow::PACK_SKIP_ROWS,
                    glow::PACK_SKIP_PIXELS,
                ]
                .map(|p| (p, gl.get_parameter_i32(p)));
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
                gl.read_buffer(glow::BACK);
                for (p, _) in stores {
                    gl.pixel_store_i32(p, if p == glow::PACK_ALIGNMENT { 1 } else { 0 });
                }
                gl.read_pixels(
                    0,
                    0,
                    size.width as i32,
                    size.height as i32,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut raw)),
                );
                assert_eq!(gl.get_error(), glow::NO_ERROR, "OpenGL read_pixels error");
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, fb);
                gl.read_buffer(rb);
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, pack);
                for (p, value) in stores {
                    gl.pixel_store_i32(p, value);
                }
            }

            let mut pixels = image::RgbaImage::from_raw(size.width, size.height, raw).unwrap();
            image::imageops::flip_vertical_in_place(&mut pixels);
            pixels.save(&png_out).expect("save macos-ui-proof.png");

            let h = pixels.height() as usize;
            let w = pixels.width() as usize;
            let bands_logical = [(14usize, 66usize), (80, 160), (174, 282), (296, 404), (418, 540)];
            let mut band_ink = Vec::new();
            for (y0_l, y1_l) in bands_logical {
                let y0 = (y0_l * h / 560).min(h);
                let y1 = (y1_l * h / 560).min(h);
                let mut ink = 0usize;
                for y in y0..y1 {
                    for x in (w * 20 / 920)..(w * 900 / 920) {
                        let p = pixels.get_pixel(x as u32, y as u32).0;
                        // Dark ink or accent blue text against #ffffff card background.
                        if p[0] < 170 || p[1] < 170 {
                            ink += 1;
                        }
                    }
                }
                band_ink.push(ink);
            }

            let report = serde_json::json!({
                "fontFamily": fam_for_report,
                "scaleFactor": ui.window().scale_factor(),
                "dimensions": [pixels.width(), pixels.height()],
                "bandInkPixels": band_ink,
                "png": png_out.display().to_string(),
            });
            std::fs::write(&json_out, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
            println!("{report}");

            for (idx, count) in band_ink.iter().enumerate() {
                assert!(
                    *count >= 200,
                    "text band {idx} has only {count} ink pixels (invisible text regression!)"
                );
            }
            let _ = slint::quit_event_loop();
        })
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;

    timer.start(slint::TimerMode::SingleShot, Duration::from_secs(12), || {
        let _ = slint::quit_event_loop();
    });
    ui.run()?;
    anyhow::ensure!(json_path.is_file() && png_path.is_file(), "macos_ui_proof did not produce PNG/JSON output");
    Ok(())
}
