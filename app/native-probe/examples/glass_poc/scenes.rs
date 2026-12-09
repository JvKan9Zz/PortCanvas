//! Procedural high-contrast RGBA test backdrops for PortCanvas v0.9.0 Liquid Glass A/B verification.
//! Zero external asset dependencies; instant slice-based scrolling for LiveUI refraction simulation.

pub const SCENE_W: u32 = 1280;
pub const SCENE_H: u32 = 800;
const SCROLL_H: u32 = 1600;

pub struct SceneBank {
    pub blue_ribbon: Vec<u8>,
    pub contrast_grid: Vec<u8>,
    pub light_pastel: Vec<u8>,
    scroll_tall: Vec<u8>,
}

impl SceneBank {
    pub fn generate() -> Self {
        Self {
            blue_ribbon: gen_blue_ribbon(SCENE_W, SCENE_H),
            contrast_grid: gen_contrast_grid(SCENE_W, SCENE_H),
            light_pastel: gen_light_pastel(SCENE_W, SCENE_H),
            scroll_tall: gen_scroll_ui(SCENE_W, SCROLL_H),
        }
    }

    /// Return a zero-copy 1280x800 viewport slice of the scrolling PortCanvas UI scene.
    pub fn scroll_slice(&self, offset_y: u32) -> &[u8] {
        let max_y = SCROLL_H - SCENE_H;
        let y = offset_y % max_y;
        let stride = (SCENE_W as usize) * 4;
        let start = (y as usize) * stride;
        let len = (SCENE_H as usize) * stride;
        &self.scroll_tall[start..start + len]
    }
}

#[inline]
fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = clamp01((x - e0) / (e1 - e0));
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (clamp01(v) * 255.0 + 0.5) as u8
}

/// Scene 0: Image-2-inspired luminous cobalt/cyan sweeping diagonal ribbons + soft bokeh orbs.
/// Placed so sharp diagonal light & shadow bands cross directly behind the circular close button,
/// tall vertical capsule rail, main card, and draggable droplet.
fn gen_blue_ribbon(w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let inv_w = 1.0 / w as f32;
    let inv_h = 1.0 / h as f32;

    // Luminous bokeh orbs (normalized x, y, radius, brightness)
    let orbs: [(f32, f32, f32, f32); 9] = [
        (0.46, 0.72, 0.048, 0.92),
        (0.51, 0.80, 0.032, 0.85),
        (0.62, 0.28, 0.055, 0.60),
        (0.76, 0.64, 0.075, 0.50),
        (0.35, 0.44, 0.022, 0.55),
        (0.84, 0.22, 0.042, 0.70),
        (0.28, 0.84, 0.036, 0.62),
        (0.58, 0.52, 0.018, 0.75),
        (0.90, 0.78, 0.052, 0.68),
    ];

    for y in 0..h {
        let ny = y as f32 * inv_h;
        for x in 0..w {
            let nx = x as f32 * inv_w;

            // Deep sapphire to electric cyan studio base gradient.
            let mut r = mix(0.01, 0.02, nx) + 0.03 * smoothstep(0.18, 0.88, nx);
            let mut g = mix(0.11, 0.42, smoothstep(0.08, 0.92, nx)) * mix(1.0, 0.78, ny);
            let mut b = mix(0.28, 0.88, smoothstep(0.05, 0.85, nx)) * mix(1.05, 0.85, ny);

            // Diagonal folded satin ribbon coordinate crossing the left capsule & center.
            let diag = nx * 1.18 - ny * 0.42;
            let wave1 = (diag * 19.0 + (ny * 3.2).sin() * 0.65).sin();
            let wave2 = (diag * 34.0 - (ny * 2.1).cos() * 0.50).sin();

            // Sharp specular glossy ribbon folds across the left & center (dramatic under bevel refraction!).
            let left_focus = smoothstep(0.58, 0.02, nx);
            let fold_dark = smoothstep(-0.15, -0.92, wave1) * (0.45 + 0.55 * left_focus);
            let fold_bright = smoothstep(0.38, 0.96, wave1) * (0.42 + 0.58 * left_focus);
            let razor_ridge = smoothstep(0.82, 0.995, wave2) * (0.35 + 0.65 * left_focus);

            // Dramatic signature diagonal beam grazing right past the left capsule & X button (like Image 2!).
            let beam_d = ((nx - 0.145) - ny * 0.27).abs();
            let main_beam = (-beam_d * beam_d / 0.00055).exp();
            let beam_core = (-beam_d * beam_d / 0.00008).exp();
            let beam_shadow = (-((nx - 0.095) - ny * 0.25).powi(2) / 0.0009).exp();

            // Second diagonal beam across the right work area & draggable pill zone.
            let beam2_d = ((nx - 0.66) + ny * 0.31 - 0.14).abs();
            let beam2 = (-beam2_d * beam2_d / 0.0014).exp();

            // Apply satin shadow troughs & glowing cyan crests.
            r = r * (1.0 - fold_dark * 0.72) + fold_bright * 0.04 + razor_ridge * 0.16;
            g = g * (1.0 - fold_dark * 0.68) + fold_bright * 0.34 + razor_ridge * 0.38;
            b = b * (1.0 - fold_dark * 0.56) + fold_bright * 0.52 + razor_ridge * 0.44;

            r = r * (1.0 - beam_shadow * 0.68) + main_beam * 0.18 + beam_core * 0.52 + beam2 * 0.12;
            g = g * (1.0 - beam_shadow * 0.64) + main_beam * 0.56 + beam_core * 0.42 + beam2 * 0.38;
            b = b * (1.0 - beam_shadow * 0.52) + main_beam * 0.72 + beam_core * 0.35 + beam2 * 0.55;

            // Luminous cyan-white bokeh orbs & fine stardust glints.
            for (ox, oy, rad, br) in orbs {
                let dx = (nx - ox) * (w as f32 / h as f32);
                let dy = ny - oy;
                let dist = (dx * dx + dy * dy).sqrt();
                let halo = smoothstep(rad * 1.4, 0.0, dist);
                let core = smoothstep(rad * 0.55, 0.0, dist);
                let glow = (halo * halo * 0.48 + core * 0.55) * br;
                r += glow * 0.65;
                g += glow * 0.90;
                b += glow * 1.00;
            }

            // Crisp glowing diagonal accent bands behind center card so refraction bending pops.
            let band_x = ((nx * 14.0 + ny * 6.0).sin()).abs();
            let subtle_stripe = smoothstep(0.95, 1.0, band_x) * smoothstep(0.25, 0.95, nx) * 0.26;
            r += subtle_stripe * 0.40;
            g += subtle_stripe * 0.85;
            b += subtle_stripe * 1.00;

            let idx = ((y * w + x) * 4) as usize;
            out[idx] = to_u8(r);
            out[idx + 1] = to_u8(g);
            out[idx + 2] = to_u8(b);
            out[idx + 3] = 255;
        }
    }
    out
}

/// Scene 1: High-contrast calibration grid + diagonal hairlines (the ultimate refraction lie-detector!).
fn gen_contrast_grid(w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        for x in 0..w {
            let cell_x = (x / 32) % 2;
            let cell_y = (y / 32) % 2;
            let checker = (cell_x ^ cell_y) == 0;

            let mut r = if checker { 0.11 } else { 0.88 };
            let mut g = if checker { 0.14 } else { 0.91 };
            let mut b = if checker { 0.20 } else { 0.95 };

            // Bold 2px cyan/cobalt major grid lines every 64px.
            let major_x = x % 64 < 2;
            let major_y = y % 64 < 2;
            if major_x || major_y {
                r = 0.08;
                g = 0.52;
                b = 0.96;
            }

            // Vivid orange/coral 45-degree diagonal reference lines every 96px.
            let diag = (x + y) % 96;
            if diag < 3 {
                r = 0.96;
                g = 0.36;
                b = 0.24;
            }

            let idx = ((y * w + x) * 4) as usize;
            out[idx] = to_u8(r);
            out[idx + 1] = to_u8(g);
            out[idx + 2] = to_u8(b);
            out[idx + 3] = 255;
        }
    }
    out
}

/// Scene 2: Bright airy light-mode wallpaper with colorful geometric ribbons & crisp shapes.
fn gen_light_pastel(w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let inv_w = 1.0 / w as f32;
    let inv_h = 1.0 / h as f32;
    for y in 0..h {
        let ny = y as f32 * inv_h;
        for x in 0..w {
            let nx = x as f32 * inv_w;
            let mut r = mix(0.84, 0.96, nx * 0.6 + ny * 0.4);
            let mut g = mix(0.90, 0.94, 1.0 - ny * 0.4);
            let mut b = mix(0.98, 0.92, nx * 0.5);

            // Sweeping saturated sky-blue / coral / teal ribbons so light-mode glass bending is unmistakable
            // (phase aligned so vivid blue & dark-indigo diagonal lines cross right through the top-left X button!).
            let d1 = ((nx * 1.15 - ny * 0.55) * 14.0 + 1.55).sin();
            let ribbon_blue = smoothstep(0.45, 0.92, d1);
            let ribbon_coral = smoothstep(-0.52, -0.94, d1);

            r = mix(r, 0.16, ribbon_blue * 0.65);
            g = mix(g, 0.52, ribbon_blue * 0.55);
            b = mix(b, 0.96, ribbon_blue * 0.45);

            r = mix(r, 0.97, ribbon_coral * 0.55);
            g = mix(g, 0.44, ribbon_coral * 0.55);
            b = mix(b, 0.56, ribbon_coral * 0.45);

            // Crisp soft dark-indigo diagonal lines for clear rim curvature inspection.
            let line = ((nx * 18.0 + ny * 8.0).sin()).abs();
            if line > 0.96 {
                let s = smoothstep(0.96, 1.0, line) * 0.55;
                r = mix(r, 0.14, s);
                g = mix(g, 0.24, s);
                b = mix(b, 0.54, s);
            }

            let idx = ((y * w + x) * 4) as usize;
            out[idx] = to_u8(r);
            out[idx + 1] = to_u8(g);
            out[idx + 2] = to_u8(b);
            out[idx + 3] = 255;
        }
    }
    out
}

fn fill_rect(buf: &mut [u8], w: u32, h: u32, rx: u32, ry: u32, rw: u32, rh: u32, rgb: [u8; 3]) {
    let x1 = (rx + rw).min(w);
    let y1 = (ry + rh).min(h);
    for y in ry.min(h)..y1 {
        for x in rx.min(w)..x1 {
            let idx = ((y * w + x) * 4) as usize;
            buf[idx] = rgb[0];
            buf[idx + 1] = rgb[1];
            buf[idx + 2] = rgb[2];
            buf[idx + 3] = 255;
        }
    }
}

/// Scene 3: Tall scrollable simulated PortCanvas UI (cards, status pills, terminal lines, charts)
/// to benchmark LiveUI scrolling refraction and the Decision 5 0%-opacity micro-blur guardrail.
fn gen_scroll_ui(w: u32, h: u32) -> Vec<u8> {
    let mut out = gen_blue_ribbon(w, h);
    // Darken slightly so simulated UI cards pop cleanly like real PortCanvas dark workspace.
    for px in out.chunks_exact_mut(4) {
        px[0] = ((px[0] as u16 * 55) / 100) as u8;
        px[1] = ((px[1] as u16 * 62) / 100) as u8;
        px[2] = ((px[2] as u16 * 72) / 100) as u8;
    }

    let accents: [[u8; 3]; 5] = [
        [56, 189, 248],  // Cyan
        [52, 211, 153],  // Emerald
        [251, 146, 60],  // Amber
        [167, 139, 250], // Violet
        [244, 114, 182], // Rose
    ];

    // Draw repeating workspace cards + simulated code/log lines + status badges across 1600px height.
    let card_h = 136u32;
    let gap = 18u32;
    let step = card_h + gap;
    for row in 0..(h / step + 1) {
        let cy = row * step + 16;
        let accent = accents[(row as usize) % accents.len()];

        // Left column simulated log/nav cards + right column wide content cards.
        for (cx, cw) in [(24u32, 110u32), (154u32, 610u32), (790u32, 460u32)] {
            // Card body
            fill_rect(&mut out, w, h, cx, cy, cw, card_h, [18, 28, 46]);
            // Card top accent stripe & bright border highlight
            fill_rect(&mut out, w, h, cx, cy, cw, 3, accent);
            fill_rect(&mut out, w, h, cx, cy + card_h.saturating_sub(1), cw, 1, [48, 72, 108]);

            // Simulated bright icon square + bold title bar
            fill_rect(&mut out, w, h, cx + 16, cy + 18, 28, 28, accent);
            fill_rect(
                &mut out,
                w,
                h,
                cx + 56,
                cy + 22,
                (cw / 2).min(240),
                12,
                [235, 244, 255],
            );
            fill_rect(
                &mut out,
                w,
                h,
                cx + 56,
                cy + 40,
                (cw / 3).min(150),
                7,
                [135, 168, 212],
            );

            // Simulated crisp terminal/log text rows (high-contrast text lines that test guardrail!).
            for line in 0..4u32 {
                let ly = cy + 62 + line * 16;
                let line_w = ((cw.saturating_sub(48)) * (62 + ((row * 17 + line * 29) % 35))) / 100;
                // Prompt token
                fill_rect(&mut out, w, h, cx + 16, ly, 26, 7, accent);
                // Text glyph blocks (spaced clusters to mimic real characters sliding under glass)
                let mut tx = cx + 50;
                let max_x = cx + 16 + line_w;
                let mut seg = 0u32;
                while tx + 10 < max_x {
                    let sw = 14 + ((row * 13 + line * 7 + seg * 11) % 38);
                    let col = if seg % 4 == 0 {
                        [226, 238, 252]
                    } else if seg % 3 == 0 {
                        [148, 206, 255]
                    } else {
                        [180, 198, 224]
                    };
                    fill_rect(&mut out, w, h, tx, ly, sw.min(max_x - tx), 6, col);
                    tx += sw + 8;
                    seg += 1;
                }
            }
        }
    }
    out
}
