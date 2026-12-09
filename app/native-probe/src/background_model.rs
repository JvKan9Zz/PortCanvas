//! Normalized crop geometry shared by pointer and keyboard operations.
use portcanvas_core::preferences::BackgroundCrop as Crop;
pub fn initial(source_aspect: f64, target_aspect: f64) -> Crop {
    let ratio = target_aspect / source_aspect;
    let width = 1f64.min(ratio);
    let height = width / ratio;
    Crop {
        x: (1. - width) / 2.,
        y: (1. - height) / 2.,
        width,
        height,
    }
}
pub fn moved(c: Crop, dx: f64, dy: f64) -> Crop {
    Crop {
        x: (c.x + dx).clamp(0., 1. - c.width),
        y: (c.y + dy).clamp(0., 1. - c.height),
        ..c
    }
}
pub fn resized(c: Crop, corner: usize, dx: f64, dy: f64, ratio: f64) -> Crop {
    let west = corner == 0 || corner == 2;
    let north = corner < 2;
    let ax = if west { c.x + c.width } else { c.x };
    let ay = if north { c.y + c.height } else { c.y };
    let max = (if west { ax } else { 1. - ax }).min((if north { ay } else { 1. - ay }) * ratio);
    let delta = if dx.abs() >= (dy * ratio).abs() {
        dx * if west { -1. } else { 1. }
    } else {
        dy * ratio * if north { -1. } else { 1. }
    };
    let width = (c.width + delta).clamp(0.03f64.min(max), max);
    let height = width / ratio;
    Crop {
        x: if west { ax - width } else { ax },
        y: if north { ay - height } else { ay },
        width,
        height,
    }
}
/// Adapts a persisted crop rectangle (saved under an arbitrary window aspect ratio)
/// to the current window aspect ratio while preserving the user's focal center and
/// manual zoom factor. Prevents non-fullscreen -> fullscreen double-cropping / over-zoom.
pub fn adapt_to_window(source_aspect: f64, window_aspect: f64, saved: Crop) -> Crop {
    if !source_aspect.is_finite()
        || source_aspect <= 0.0
        || !window_aspect.is_finite()
        || window_aspect <= 0.0
    {
        return Crop {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
    }
    let base = initial(source_aspect, window_aspect);
    if !saved.x.is_finite()
        || !saved.y.is_finite()
        || !saved.width.is_finite()
        || !saved.height.is_finite()
        || saved.width <= 0.0
        || saved.height <= 0.0
    {
        return base;
    }
    let cx = (saved.x + saved.width * 0.5).clamp(0.0, 1.0);
    let cy = (saved.y + saved.height * 0.5).clamp(0.0, 1.0);
    // `initial()` always has `max(width, height) == 1.0`, so `max(saved.width, saved.height)`
    // recovers the user's manual zoom fraction (1.0 = unzoomed cover, 0.5 = 2x zoom).
    let fill = saved.width.max(saved.height).clamp(0.03, 1.0);
    let width = (base.width * fill).clamp(1e-4, 1.0);
    let height = (base.height * fill).clamp(1e-4, 1.0);
    Crop {
        x: (cx - width * 0.5).clamp(0.0, 1.0 - width),
        y: (cy - height * 0.5).clamp(0.0, 1.0 - height),
        width,
        height,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crops_preserve_aspect_and_source_bounds_for_all_orientations() {
        for source in [0.5, 1., 16. / 9., 3.] {
            let c = initial(source, 1.5);
            assert!((c.width / c.height - 1.5 / source).abs() < 1e-9);
            let m = moved(c, 5., -5.);
            assert!(m.x + m.width <= 1. && m.y >= 0.);
            for corner in 0..4 {
                for delta in [-10., 10.] {
                    let r = resized(c, corner, delta, -delta, 1.5 / source);
                    assert!(
                        r.x >= 0.
                            && r.y >= 0.
                            && r.x + r.width <= 1. + 1e-9
                            && r.y + r.height <= 1. + 1e-9
                    );
                    assert!((r.width / r.height - 1.5 / source).abs() < 1e-9);
                }
            }
        }
    }
    #[test]
    fn adapt_to_window_restores_full_frame_and_preserves_zoom_and_focus() {
        let src_16_9 = 16.0 / 9.0;
        // Saved in non-fullscreen 4:3 window (x=0.125, y=0, w=0.75, h=1.0).
        let saved_4_3 = initial(src_16_9, 4.0 / 3.0);
        // Identity at original aspect ratio.
        let same = adapt_to_window(src_16_9, 4.0 / 3.0, saved_4_3);
        assert!((same.x - saved_4_3.x).abs() < 1e-9);
        assert!((same.y - saved_4_3.y).abs() < 1e-9);
        assert!((same.width - saved_4_3.width).abs() < 1e-9);
        assert!((same.height - saved_4_3.height).abs() < 1e-9);

        // Switching to 16:9 fullscreen restores full 16:9 frame (zero double-crop).
        let fs = adapt_to_window(src_16_9, src_16_9, saved_4_3);
        assert!(fs.x.abs() < 1e-9 && fs.y.abs() < 1e-9);
        assert!((fs.width - 1.0).abs() < 1e-9 && (fs.height - 1.0).abs() < 1e-9);

        // Switching to 21:9 ultra-wide uses 100% source width and exact aspect.
        let wide = adapt_to_window(src_16_9, 21.0 / 9.0, saved_4_3);
        assert!(wide.x.abs() < 1e-9 && (wide.width - 1.0).abs() < 1e-9);
        assert!(((wide.width * src_16_9) / wide.height - 21.0 / 9.0).abs() < 1e-9);

        // Switching to portrait 9:16 uses 100% source height and exact aspect.
        let tall = adapt_to_window(src_16_9, 9.0 / 16.0, saved_4_3);
        assert!(tall.y.abs() < 1e-9 && (tall.height - 1.0).abs() < 1e-9);
        assert!(((tall.width * src_16_9) / tall.height - 9.0 / 16.0).abs() < 1e-9);

        // Real 3024x1964 video saved in 1212x856 -> 16:9 fullscreen restores full width.
        let vid_aspect = 3024.0 / 1964.0;
        let saved_vid = initial(vid_aspect, 1212.0 / 856.0);
        let vid_fs = adapt_to_window(vid_aspect, src_16_9, saved_vid);
        assert!(vid_fs.x.abs() < 1e-9 && (vid_fs.width - 1.0).abs() < 1e-9);
        assert!(((vid_fs.width * vid_aspect) / vid_fs.height - src_16_9).abs() < 1e-9);

        // 2x zoomed & panned crop preserves zoom factor and focal center across resize.
        let zoomed = Crop {
            x: 0.55,
            y: 0.05,
            width: 0.375,
            height: 0.5,
        };
        let zoomed_same = adapt_to_window(src_16_9, 4.0 / 3.0, zoomed);
        assert!((zoomed_same.x - zoomed.x).abs() < 1e-9);
        assert!((zoomed_same.y - zoomed.y).abs() < 1e-9);
        assert!((zoomed_same.width - zoomed.width).abs() < 1e-9);
        assert!((zoomed_same.height - zoomed.height).abs() < 1e-9);

        let zoomed_fs = adapt_to_window(src_16_9, src_16_9, zoomed);
        assert!((zoomed_fs.width - 0.5).abs() < 1e-9 && (zoomed_fs.height - 0.5).abs() < 1e-9);
        assert!((zoomed_fs.x + zoomed_fs.width * 0.5 - (zoomed.x + zoomed.width * 0.5)).abs() < 1e-9);
        assert!((zoomed_fs.y + zoomed_fs.height * 0.5 - (zoomed.y + zoomed.height * 0.5)).abs() < 1e-9);

        // Degenerate saved crop falls back safely inside [0, 1].
        let bad = adapt_to_window(
            src_16_9,
            src_16_9,
            Crop {
                x: f64::NAN,
                y: 0.0,
                width: 0.0,
                height: -1.0,
            },
        );
        assert!((bad.width - 1.0).abs() < 1e-9 && (bad.height - 1.0).abs() < 1e-9);
    }
}
