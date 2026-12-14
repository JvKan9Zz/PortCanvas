//! PortCanvas v0.9.0 Inline Z-Order Sub-Rect Liquid Glass Engine for FemtoVG OpenGL.
//!
//! Executes directly inside `OpenGl::render` at the exact Z-order of each glass surface:
//! 1. Captures ONLY the local padded bounding box from the active framebuffer via
//!    `glBlitFramebuffer` (VRAM-to-VRAM, MSAA-safe, zero CPU readback, zero full-screen copy).
//! 2. Uses a high-water-mark texture pool (zero per-frame `glTexImage2D` allocations on iGPU).
//! 3. Runs Dual-Kawase blur ONLY on the tiny local capture sub-rect and ONLY when needed
//!    (skipped completely at 0% wallpaper or during active press/slide `clarity_morph`).
//! 4. Composites physical 3D bevel Snell refraction, inner dark meniscus, dual-lobe Fresnel
//!    specular rim, optional active prismatic edge dispersion, and exact squircle outer shadow
//!    directly back onto the active framebuffer with premultiplied alpha blending.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use glow::HasContext;

use crate::renderer::{LiquidGlassCommand, LiquidGlassStats};

static RECLAIM_REQUESTED: AtomicBool = AtomicBool::new(false);
static OVERLAY_RECLAIM_REQUESTED: AtomicBool = AtomicBool::new(false);
static CAPTURE_FAILED: AtomicBool = AtomicBool::new(false);

pub fn request_liquid_glass_reclaim() {
    RECLAIM_REQUESTED.store(true, Ordering::Relaxed);
}

pub fn take_reclaim_request() -> bool {
    RECLAIM_REQUESTED.swap(false, Ordering::Relaxed)
}

pub fn request_overlay_reclaim() {
    OVERLAY_RECLAIM_REQUESTED.store(true, Ordering::Relaxed);
}

pub fn take_overlay_reclaim_request() -> bool {
    OVERLAY_RECLAIM_REQUESTED.swap(false, Ordering::Relaxed)
}

pub fn has_capture_failed() -> bool {
    CAPTURE_FAILED.load(Ordering::Relaxed)
}

pub fn take_capture_failed() -> bool {
    CAPTURE_FAILED.swap(false, Ordering::Relaxed)
}

const VERTEX_SHADER: &str = "#version 330 core
out vec2 uv;
void main() {
    uv = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    gl_Position = vec4(uv * 2.0 - 1.0, 0.0, 1.0);
}";

const BLUR_FRAG: &str = "#version 330 core
out vec4 pixel;
uniform sampler2D source;
uniform vec2 src_valid;
uniform vec2 src_alloc;
uniform vec2 dst_valid;
uniform float offset;
uniform int mode;

vec2 clamp_uv(vec2 u) {
    vec2 lo = vec2(0.5) / src_alloc;
    vec2 hi = (src_valid - vec2(0.5)) / src_alloc;
    return clamp(u, lo, max(lo, hi));
}

void main() {
    vec2 base_px = gl_FragCoord.xy * (src_valid / max(dst_valid, vec2(1.0)));
    vec2 u = base_px / src_alloc;
    vec2 h = (vec2(1.0) / src_alloc) * offset;
    if (mode == 0) {
        vec4 sum = texture(source, clamp_uv(u)) * 4.0;
        sum += texture(source, clamp_uv(u - h));
        sum += texture(source, clamp_uv(u + h));
        sum += texture(source, clamp_uv(u + vec2(h.x, -h.y)));
        sum += texture(source, clamp_uv(u - vec2(h.x, -h.y)));
        pixel = sum * 0.125;
    } else if (mode == 2) {
        // Exact 9-tap separable 2D binomial Gaussian ([1,2,1] x [1,2,1] / 16):
        // isotropic bell curve with strong center peak (zero hollow-ring or Orton double-vision!).
        vec4 sum = texture(source, clamp_uv(u)) * 4.0;
        sum += (texture(source, clamp_uv(u + vec2(-h.x, 0.0)))
              + texture(source, clamp_uv(u + vec2( h.x, 0.0)))
              + texture(source, clamp_uv(u + vec2(0.0, -h.y)))
              + texture(source, clamp_uv(u + vec2(0.0,  h.y)))) * 2.0;
        sum += texture(source, clamp_uv(u + vec2(-h.x, -h.y)))
             + texture(source, clamp_uv(u + vec2( h.x, -h.y)))
             + texture(source, clamp_uv(u + vec2(-h.x,  h.y)))
             + texture(source, clamp_uv(u + vec2( h.x,  h.y)));
        pixel = sum * 0.0625;
    } else {
        vec4 sum = texture(source, clamp_uv(u + vec2(-h.x * 2.0, 0.0)));
        sum += texture(source, clamp_uv(u + vec2(-h.x, h.y))) * 2.0;
        sum += texture(source, clamp_uv(u + vec2(0.0, h.y * 2.0)));
        sum += texture(source, clamp_uv(u + vec2(h.x, h.y))) * 2.0;
        sum += texture(source, clamp_uv(u + vec2(h.x * 2.0, 0.0)));
        sum += texture(source, clamp_uv(u + vec2(h.x, -h.y))) * 2.0;
        sum += texture(source, clamp_uv(u + vec2(0.0, -h.y * 2.0)));
        sum += texture(source, clamp_uv(u + vec2(-h.x, -h.y))) * 2.0;
        pixel = sum / 12.0;
    }
}";

const GLASS_V2_FRAG: &str = "#version 330 core
out vec4 pixel;

uniform sampler2D source;         // Local VRAM capture sub-rect (GL bottom-left origin)
uniform sampler2D blurred;        // Local Dual-Kawase blurred sub-rect
uniform vec2 widget_center_gl;    // Widget center in GL bottom-left physical pixels
uniform vec2 cap_origin_gl;       // Capture sub-rect origin in GL bottom-left physical pixels
uniform vec2 cap_valid;           // Valid captured pixels inside capture_tex
uniform vec2 cap_alloc;           // Allocated dimensions of capture_tex
uniform vec2 blur_valid;          // Valid pixels inside blurred texture
uniform vec2 blur_alloc;          // Allocated dimensions of blurred texture
uniform vec2 surface_size;        // Logical widget size (excluding shadow_pad)
uniform float corner_radius;      // Logical corner radius
uniform float shadow_pad;         // Logical outer shadow padding
uniform float shadow_elevation;   // Analytical 3-layer elevation (0=off, 1=L1 .. 3.8=L4)
uniform float dpi_scale;          // Physical px per logical px
uniform vec3 tint;                // Theme tint RGB
uniform int quality;              // 0 = Perf, 1 = Balanced, 2 = Full
uniform float opacity;            // 0.0 .. 1.0 raw controller value
uniform int backdrop_kind;        // 0 = Wallpaper, 1 = LiveUI popup/menu, 2 = Pre-softened L4 modal
uniform int is_card;              // 0 = workbench (full range), 1 = card/overlay (0..0.50 optical range)
uniform int blur_valid_flag;      // 1 only when `blurred` holds a current valid blur texture
uniform int ink_light;            // 1 = light/white foreground ink on this panel, 0 = dark charcoal ink
uniform float press_boost;        // 1.0 resting, >1.0 pressed/sliding swell
uniform float clarity_morph;      // 0.0 resting .. 1.0 pressed/sliding crystal morph
uniform float dispersion;         // Resting chromatic dispersion
uniform float global_alpha;       // Parent Slint opacity
uniform vec2 cutout_center_gl;    // Optional active sliding bubble center (GL bottom-left px)
uniform vec2 cutout_size;         // Optional active sliding bubble logical size
uniform float cutout_radius;      // Optional active sliding bubble logical corner radius
uniform float cutout_alpha;       // 0.0 inactive .. 1.0 punch raw background under bubble
uniform int fallback_mode;        // 0 = normal backdrop glass, 1 = readable solid-frosted fallback

float sdGlass(vec2 p, vec2 hs, float r, float power) {
    vec2 inner = max(hs - vec2(r), vec2(0.0));
    vec2 q = abs(p) - inner;
    vec2 c = max(q, vec2(0.0));
    float outside = pow(pow(c.x, power) + pow(c.y, power), 1.0 / power);
    float inside = min(max(q.x, q.y), 0.0);
    return outside + inside - r;
}

// Analytical Gaussian CDF tail `0.5 * erfc(d / (sqrt(2) * sigma))` matching true Gaussian box blur
// with C-infinity smoothness across d = 0 (zero flat shelf under edges, zero hard outer cutoff).
float glassShadowCdf(float d_layer, float sigma) {
    float u = clamp(d_layer / max(sigma, 0.5), -6.0, 6.0);
    return 0.5 * (1.0 - tanh(u * (0.79788456 + 0.0356774 * u * u)));
}

vec2 clampCapUv(vec2 u) {
    vec2 lo = vec2(0.5) / cap_alloc;
    vec2 hi = (cap_valid - vec2(0.5)) / cap_alloc;
    return clamp(u, lo, max(lo, hi));
}

vec2 capToBlurUv(vec2 cap_uv) {
    vec2 norm = clamp((cap_uv * cap_alloc) / max(cap_valid, vec2(1.0)), vec2(0.0), vec2(1.0));
    vec2 lo = vec2(0.5) / blur_alloc;
    vec2 hi = (blur_valid - vec2(0.5)) / blur_alloc;
    return clamp((norm * blur_valid) / blur_alloc, lo, max(lo, hi));
}

vec3 sampleBackdrop(vec2 s_uv, float blur_mix, float rim_u) {
    vec2 cu = clampCapUv(s_uv);
    if (blur_mix <= 0.002) {
        return texture(source, cu).rgb;
    }
    // iGPU bandwidth fast-out: at >= 0.92 blur_mix, Kawase weight is 1.0, skipping 3 full-res fetches!
    if (blur_mix >= 0.92) {
        return texture(blurred, capToBlurUv(cu)).rgb;
    }
    vec3 sharp = texture(source, cu).rgb;
    vec3 kawase = texture(blurred, capToBlurUv(cu)).rgb;
    float kw = clamp(blur_mix / 0.92, 0.0, 1.0);
    // Balanced tier (and Full tier once Kawase dominates at blur_mix >= 0.48) skips the 2 micro-taps
    // to slash fragment memory bandwidth on iGPUs while keeping C1-continuous blur progression!
    if (quality < 2 || blur_mix >= 0.48) {
        return mix(sharp, kawase, kw);
    }
    // Taper micro-taps smoothly to 0 as rim_u -> 0 (`depth == bevel`) so the interior fast path
    // and bevel inner edge share the exact same sampling kernel with zero C0 seam on fine stripes!
    float micro_t = smoothstep(0.0, 0.28, blur_mix)
        * (1.0 - smoothstep(0.30, 0.48, blur_mix))
        * smoothstep(0.0, 0.35, rim_u);
    if (micro_t <= 0.001) {
        return mix(sharp, kawase, kw);
    }
    vec2 m = (vec2(1.35 * dpi_scale) / cap_alloc) * micro_t;
    vec3 s1 = texture(source, clampCapUv(cu + m)).rgb;
    vec3 s2 = texture(source, clampCapUv(cu - m)).rgb;
    vec3 soft_base = mix(sharp, 0.5 * sharp + 0.25 * (s1 + s2), micro_t);
    return mix(soft_base, kawase, kw);
}

vec3 sampleDispersionTap(vec2 s_uv, float blur_mix) {
    vec2 cu = clampCapUv(s_uv);
    if (blur_mix <= 0.04) {
        return texture(source, cu).rgb;
    }
    if (blur_mix >= 0.90) {
        return texture(blurred, capToBlurUv(cu)).rgb;
    }
    vec3 sharp = texture(source, cu).rgb;
    vec3 kawase = texture(blurred, capToBlurUv(cu)).rgb;
    return mix(sharp, kawase, clamp(blur_mix / 0.92, 0.0, 1.0));
}

// Optical blur weight:
// - Workbench wallpaper (`bg_kind == 0`) uses true progressive-radius `blurred` (continuous sigma
//   from ~1.1px at 5% to ~6.7px at 100%), so hand off cleanly to 100% pure `blurred` by 10%
//   opacity -> completely eliminates sharp+blur Orton double-vision / halo AND halves iGPU fetches!
// - Raised UI popups/modals (`bg_kind >= 1`) preserve >= 0.84 frosted guardrail.
float computeBlurMix(float amount, int bg_kind) {
    if (bg_kind == 0) {
        return smoothstep(0.0, 0.10, amount) * 0.92;
    }
    float p_b = (amount > 0.0001) ? pow(amount, 0.72) : 0.0;
    float base_blur = smoothstep(0.0, 0.62, p_b) * 0.92;
    float ui_guardrail = (bg_kind == 1) ? 0.86 : 0.84;
    return max(base_blur, ui_guardrail);
}

vec3 boostSaturation(vec3 c, float sat) {
    float luma = dot(c, vec3(0.2126, 0.7152, 0.0722));
    return clamp(mix(vec3(luma), c, sat), 0.0, 1.0);
}

// Soft-knee extreme glare protection for resting dark-mode clear glass:
// preserves vivid colors and crystal clarity while preventing stark pure-white glare
// from drowning white foreground glyphs.
vec3 protectExtremeGlare(vec3 c, float strength) {
    if (strength <= 0.001) return c;
    float luma = dot(c, vec3(0.2126, 0.7152, 0.0722));
    float excess = smoothstep(0.76, 1.0, luma);
    return mix(c, c * 0.78, excess * strength);
}

// Liquid Glass UI v2.3.0 exact card vs workbench material curves (shared across Pre-SDF fast path,
// flat interior fast path, and bevel path for strict zero-seam C0/C1 continuity).
// - Workbench shells (`card_mode == 0`): crystal-luminous low-tint light glass (`0.16` at 30%) and
//   smoked obsidian dark glass, NEVER chalky white fog.
// - Raised cards / modals / menus (`card_mode != 0`): translucent luminous glass (`0.36` light /
//   `0.60` dark at 50% overlay control — airy Glass-Lab-2.3 light tint + WCAG-safe dark obsidian).
float computeTintMix(float a, float dark_f, int card_mode) {
    if (card_mode != 0) {
        float t_norm = smoothstep(0.0, 1.0, clamp(a * 4.0, 0.0, 1.0));
        return mix(0.36, 0.60, dark_f) * t_norm;
    }
    if (dark_f > 0.5) {
        float p_dark = (a > 0.0001) ? pow(a, 1.02) : 0.0;
        return min(0.06 + 0.78 * p_dark + 0.34 * a * (1.0 - a), 0.86);
    }
    float p_light = (a > 0.0001) ? pow(a, 1.32) : 0.0;
    return 0.03 + 0.64 * p_light;
}

// Luminous glass vibrancy curve (Glass-Lab-2.3): boosts underlying backdrop chroma so light glass
// glows like real crystal optics instead of washing into flat grey fog.
float computeRestSaturation(float amount, float dark_f, int card_mode) {
    if (dark_f > 0.5) {
        return mix(1.22, 1.12, amount);
    }
    float peak = (card_mode != 0) ? 1.54 : 1.50;
    return mix(1.32, peak, smoothstep(0.05, 0.70, amount));
}

// Broad normalized-coordinate skylight + 3D directional glass dome relief (Glass-Lab-2.3):
// Strictly independent of SDF depth `d`, so Pre-SDF fast path, flat interior, and curved bevel
// share identical volumetric shading with zero inner-frame seam!
vec3 applyGlassDomeLighting(vec3 col, vec2 p, vec2 hs, float a, float dark_f, int card_mode, float cm) {
    vec2 np = clamp(p / max(hs, vec2(1.0)), vec2(-1.0), vec2(1.0));
    float dome_sky = smoothstep(-0.85, 0.95, -np.y * 0.78 - np.x * 0.32);
    float dome_center = clamp(1.0 - dot(np, np) * 0.28, 0.0, 1.0);
    float base_lift = (card_mode != 0) ? mix(0.055, 0.048, dark_f) : mix(0.024, 0.022, dark_f);
    col += mix(vec3(1.0), vec3(0.78, 0.90, 1.0), dark_f)
        * (dome_sky * dome_center * base_lift * (1.0 - cm * 0.35));

    // Directional 3D volumetric glass dome curvature: subtle top-left sky catch & gentle lower-right depth.
    float relief = ((card_mode != 0)
        ? mix(0.65, 1.0, smoothstep(0.04, 0.45, a))
        : (0.28 + 0.32 * smoothstep(0.04, 0.75, a))) * (1.0 - cm * 0.55);
    vec2 tilt = np * (0.35 + 0.65 * np * np);
    vec3 n = normalize(vec3(tilt, 1.0));
    float light = dot(n.xy, vec2(-0.52, -0.85));
    float sky = pow(max(dot(n, normalize(vec3(-0.42, -0.78, 1.0))), 0.0), 9.0);
    col *= 1.0 - relief * max(-light, 0.0) * ((card_mode != 0) ? 0.065 : 0.050);
    col = mix(col, vec3(1.0), relief * sky * mix((card_mode != 0) ? 0.20 : 0.055, (card_mode != 0) ? 0.11 : 0.045, dark_f));
    return col;
}

void main() {
    // Exact logical coordinate centered at widget center (x right, y down).
    vec2 p = vec2(gl_FragCoord.x - widget_center_gl.x, -(gl_FragCoord.y - widget_center_gl.y)) / max(dpi_scale, 1.0);
    vec2 hs = surface_size * 0.5;
    float min_hs = min(hs.x, hs.y);
    float r = min(corner_radius, min_hs);

    float pillness = smoothstep(0.65, 0.98, r / max(min_hs, 1.0));
    float max_bevel = mix(36.0, min_hs * 0.78, pillness);
    float bevel = min(min_hs * 0.82, max(20.0, min(r * 1.45, max_bevel)));

    // Pre-SDF iGPU ULTRA-FAST PATH: strictly inside the flat interior (hs - abs(p) >= bevel + 1.5),
    // skips all transcendental pow() SDF evaluations, cutout tests, and bevel/Fresnel math while
    // applying identical Glass-Lab-2.3 dome volume and vibrancy (100% seamless at depth == bevel!).
    if (fallback_mode == 0 && cutout_alpha <= 0.001 && clarity_morph <= 0.0001 && pillness < 0.05) {
        vec2 inset_d = hs - abs(p);
        if (inset_d.x >= bevel + 1.5 && inset_d.y >= bevel + 1.5) {
            float a = clamp(opacity, 0.0, 1.0) * ((is_card != 0) ? 0.50 : 1.0);
            float amount = a;
            float dark = 1.0 - step(0.5, dot(tint, vec3(0.2126, 0.7152, 0.0722)));
            float blur_mix = computeBlurMix(amount, backdrop_kind);
            float tint_mix = computeTintMix(a, dark, is_card);
            float glare_guard = (dark > 0.5) ? (1.0 - smoothstep(0.0, 0.42, amount)) * 0.52 : 0.0;
            vec2 cu = clampCapUv((gl_FragCoord.xy - cap_origin_gl) / cap_alloc);
            vec3 color;
            if (quality == 0 || blur_mix <= 0.002) {
                color = texture(source, cu).rgb;
            } else if (blur_mix >= 0.92) {
                color = texture(blurred, capToBlurUv(cu)).rgb;
            } else {
                vec3 sharp = texture(source, cu).rgb;
                vec3 kawase = texture(blurred, capToBlurUv(cu)).rgb;
                color = mix(sharp, kawase, clamp(blur_mix / 0.92, 0.0, 1.0));
            }
            if (quality > 0) {
                color = boostSaturation(color, computeRestSaturation(amount, dark, is_card));
                color = protectExtremeGlare(color, glare_guard);
            }
            color = mix(color, tint, tint_mix);
            color = applyGlassDomeLighting(color, p, hs, a, dark, is_card, 0.0);
            pixel = vec4(clamp(color, 0.0, 1.0), 1.0) * global_alpha;
            return;
        }
    }

    float power = mix(4.0, 2.0, pillness);

    vec2 inner = max(hs - vec2(r), vec2(0.0));
    vec2 q = abs(p) - inner;
    vec2 c = max(q, vec2(0.0));
    float d = pow(pow(c.x, power) + pow(c.y, power), 1.0 / power) + min(max(q.x, q.y), 0.0) - r;

    float aa = max(0.55 / max(dpi_scale, 1.0), 0.26);
    float alpha = 1.0 - smoothstep(-aa, aa, d);
    if (alpha <= 0.001 && (shadow_pad <= 0.5 || shadow_elevation <= 0.01 || d > shadow_pad + 1.0)) {
        discard;
    }

    // Zero-extra-pass raw-backdrop punch-through for outer container bars when an inner crystal
    // droplet slides over them: strictly inside the droplet footprint, dissolve the outer bar so
    // the droplet refracts 100% raw sharp background with zero seams!
    float outer_mask = 1.0;
    if (cutout_alpha > 0.001) {
        vec2 p_cut = vec2(gl_FragCoord.x - cutout_center_gl.x, -(gl_FragCoord.y - cutout_center_gl.y)) / max(dpi_scale, 1.0);
        vec2 cut_hs = cutout_size * 0.5;
        float cut_r = min(cutout_radius, min(cut_hs.x, cut_hs.y));
        float d_cut = sdGlass(p_cut, cut_hs, cut_r, 2.0);
        outer_mask = mix(1.0, smoothstep(-0.2, 1.2, d_cut), clamp(cutout_alpha, 0.0, 1.0));
        if (outer_mask <= 0.001) {
            discard;
        }
    }
    float eff_global_alpha = global_alpha * outer_mask;

    // Smooth optical settle envelope: when press_boost < 1.0 (or a Slint-animated crystal droplet
    // fades its global_alpha 1 -> 0 on release), attenuate refraction, shadow, and rim highlight
    // cleanly to 0 with zero double-vision or sudden blink!
    float cm = clamp(clarity_morph, 0.0, 1.0);
    float settle_att = clamp(press_boost, 0.0, 1.0);
    if (cm > 0.5 && global_alpha < 0.999) {
        settle_att = min(settle_att, clamp(global_alpha, 0.0, 1.0));
    }

    float raw_amount = clamp(opacity, 0.0, 1.0) * ((is_card != 0) ? 0.50 : 1.0);
    // Press / active tab morph clears resting frost completely so held droplets turn 100% crystal-clear (Feedback #4 & Image 4).
    float amount = raw_amount * (1.0 - cm);
    float dark = 1.0 - step(0.5, dot(tint, vec3(0.2126, 0.7152, 0.0722)));

    // Analytical 3-layer physical elevation shadow (Contact AO + Directional Key + Atmospheric Ambient).
    // Runs strictly on outer fringe pixels (alpha < 1.0); ~85% flat panel interior skips this completely.
    vec4 out_shadow = vec4(0.0);
    if (shadow_pad > 0.5 && shadow_elevation > 0.01 && alpha < 1.0) {
        float e = clamp(shadow_elevation, 0.0, 4.0);
        float e_scale = smoothstep(0.0, 1.0, e);
        float t = clamp((e - 1.0) / 2.8, 0.0, 1.0);
        float t_key = pow(t, 1.15);
        float t_amb = pow(t, 1.20);
        // Proportionally restrain long-tail offsets/spreads on compact pills & circular FABs (<44px).
        float size_s = clamp(min_hs / 22.0, 0.48, 1.0);

        // Layer 1: Contact AO (tight bottom-edge separation, anchors silhouette crisply).
        float y1 = mix(0.8, 2.0, t) * mix(1.0, 1.25, cm);
        float in1 = min(mix(0.6, 0.25, t), min_hs * 0.12);
        float s1 = mix(1.8, 3.0, t);
        vec2 hs1 = max(hs - vec2(in1), vec2(0.5));
        float r1 = min(max(r - in1 * 0.85, 0.0), min(hs1.x, hs1.y));
        float d1 = sdGlass(p - vec2(0.0, y1), hs1, r1, power);

        // Layer 2: Directional Key Cast (overhead soft light with negative spread to keep sides clean).
        float y2 = mix(3.5, 12.0, t_key) * size_s * mix(1.0, 1.18, cm);
        float in2 = min(mix(2.6, 5.5, t), min_hs * 0.24);
        float s2 = mix(5.8, 14.5, t_key) * mix(0.75, 1.0, size_s);
        vec2 hs2 = max(hs - vec2(in2), vec2(0.5));
        float r2 = min(max(r - in2 * 0.85, 0.0), min(hs2.x, hs2.y));
        float d2 = sdGlass(p - vec2(0.0, y2), hs2, r2, power);

        // Layer 3: Atmospheric Ambient Diffusion (wide airy float, deep negative spread).
        float y3 = mix(8.0, 22.0, t_amb) * size_s * mix(1.0, 1.12, cm);
        float in3 = min(mix(4.8, 10.5, t), min_hs * 0.36);
        float s3 = mix(11.0, 22.0, t_key) * mix(0.70, 1.0, size_s);
        vec2 hs3 = max(hs - vec2(in3), vec2(0.5));
        float r3 = min(max(r - in3 * 0.85, 0.0), min(hs3.x, hs3.y));
        float d3 = sdGlass(p - vec2(0.0, y3), hs3, r3, power);

        // Smooth outer viewport feather guarantees exact 0.0 alpha before draw_rect edge (zero clip seam).
        float box_out = max(max(abs(p.x) - hs.x, abs(p.y) - hs.y), 0.0);
        float edge_fade = 1.0 - smoothstep(shadow_pad * 0.80, shadow_pad, box_out);

        // Optical glass transmission modulation: crystal clear (0%) transmits slightly more ambient light,
        // while frosted glass (50..100%) casts full physical density; pressed droplets pop crisply.
        float glass_mod = mix(0.84, 1.0, smoothstep(0.0, 0.75, amount)) * mix(1.0, 1.14, cm);
        float env_scale = glass_mod * settle_att * e_scale * edge_fade;

        float a1 = glassShadowCdf(d1, s1) * mix(mix(0.068, 0.125, t), mix(0.20, 0.33, t), dark) * env_scale;
        float a2 = glassShadowCdf(d2, s2) * mix(mix(0.082, 0.158, t), mix(0.22, 0.38, t), dark) * env_scale;
        float a3 = glassShadowCdf(d3, s3) * mix(mix(0.055, 0.122, t), mix(0.14, 0.28, t), dark) * env_scale;

        // Hue-tinted shadow palette (cool slate-indigo on light theme; deep obsidian-navy on dark theme).
        vec3 col_contact = mix(vec3(0.035, 0.075, 0.165), vec3(0.0, 0.008, 0.025), dark);
        vec3 col_ambient = mix(vec3(0.065, 0.125, 0.255), vec3(0.008, 0.022, 0.058), dark);

        // Exact premultiplied over-composition: Layer 1 over Layer 2 over Layer 3.
        float a23 = a2 + (1.0 - a2) * a3;
        float sh_a = a1 + (1.0 - a1) * a23;
        vec3 sh_rgb = col_contact * a1 + col_ambient * ((1.0 - a1) * a23);
        out_shadow = vec4(sh_rgb, sh_a);
    }

    if (alpha <= 0.001) {
        pixel = out_shadow * eff_global_alpha;
        return;
    }

    // Readable basic-material fallback when live VRAM capture fails (e.g. incompatible MSAA surface):
    // skips all backdrop texture sampling and picks a WCAG AAA contrast base matching the surface's
    // active foreground ink polarity (`fallback_mode == 2` -> dark smoked base for white ink;
    // `fallback_mode == 1` -> frosted ivory base for charcoal ink) right on the very first failed frame!
    if (fallback_mode != 0) {
        float depth_fb = max(-d, 0.0);
        float edge_fb = 1.0 - smoothstep(0.0, 1.35, depth_fb);
        bool fb_dark = (fallback_mode == 2);
        vec3 base_col = fb_dark ? vec3(0.095, 0.115, 0.150) : vec3(0.955, 0.968, 0.992);
        vec3 edge_col = fb_dark ? vec3(0.42, 0.50, 0.62) : vec3(0.60, 0.68, 0.80);
        vec3 col = clamp(mix(base_col, edge_col, edge_fb * (fb_dark ? 0.30 : 0.28)), 0.0, 1.0);
        float fill_a = 0.95 * alpha;
        vec4 glass_pm = vec4(col * fill_a, fill_a);
        vec4 composed = glass_pm + out_shadow * (1.0 - glass_pm.a);
        pixel = composed * eff_global_alpha;
        return;
    }

    vec2 base_uv = (gl_FragCoord.xy - cap_origin_gl) / cap_alloc;

    // Smooth continuous 0% -> 100% Glass-Lab-2.3 optical curve (card vs workbench):
    // - Card overlays use luminous translucent glass (`0.36` light / `0.52` dark at 50% control)
    //   with crisp curved-rim refraction & RGB prism dispersion;
    // - Workbench panels stay crystal-clear & vibrant across 0..100% with zero chalky veil;
    // - Active clarity_morph clears both blur and tint cleanly to 0 for crystal droplets.
    float blur_mix = computeBlurMix(amount, backdrop_kind) * (1.0 - cm);
    float tint_mix = computeTintMix(raw_amount, dark, is_card) * (1.0 - cm);
    float glare_guard = (dark > 0.5 && cm < 0.25) ? (1.0 - smoothstep(0.0, 0.42, amount)) * 0.52 : 0.0;

    float depth = max(-d, 0.0);

    // iGPU FAST PATH: Flat interior pixels skip bevel/refraction/Fresnel ALU while applying
    // identical dome relief & vibrancy so `depth == bevel` is strictly seamless!
    if (depth >= bevel && pillness < 0.05 && cm <= 0.0001) {
        vec2 cu = clampCapUv(base_uv);
        vec3 color;
        if (quality == 0 || blur_mix <= 0.002) {
            color = texture(source, cu).rgb;
        } else if (blur_mix >= 0.92) {
            color = texture(blurred, capToBlurUv(cu)).rgb;
        } else {
            vec3 sharp = texture(source, cu).rgb;
            vec3 kawase = texture(blurred, capToBlurUv(cu)).rgb;
            color = mix(sharp, kawase, clamp(blur_mix / 0.92, 0.0, 1.0));
        }
        if (quality > 0) {
            color = boostSaturation(color, computeRestSaturation(amount, dark, is_card));
            color = protectExtremeGlare(color, glare_guard);
        }
        color = mix(color, tint, tint_mix);
        color = applyGlassDomeLighting(color, p, hs, raw_amount, dark, is_card, cm);
        vec4 out_glass = vec4(clamp(color, 0.0, 1.0) * alpha, alpha);
        pixel = (out_glass + out_shadow * (1.0 - alpha)) * eff_global_alpha;
        return;
    }

    // Analytic crease-free outward surface normal (zero extra SDF evaluations).
    float smooth_k = mix(6.0, 2.0, pillness);
    vec2 sgn = vec2(p.x >= 0.0 ? 1.0 : -1.0, p.y >= 0.0 ? 1.0 : -1.0);
    vec2 grad;
    if (c.x > 0.001 && c.y > 0.001) {
        vec2 cg = vec2(pow(c.x, power - 1.0), pow(c.y, power - 1.0));
        grad = sgn * normalize(cg);
    } else {
        float dq = q.x - q.y;
        float wx = 0.5 + 0.5 * dq / sqrt(dq * dq + smooth_k * smooth_k);
        grad = sgn * normalize(vec2(wx, 1.0 - wx));
    }

    float t = clamp(depth / bevel, 0.0, 1.0);
    float u = 1.0 - t;

    float u_s = u * mix(0.935, 0.952, cm);
    float u2 = u_s * u_s;
    float u3 = u2 * u_s;
    float u4 = u2 * u2;
    float slope = u3 * pow(max(1.0 - u4, 0.005), -0.75);
    float boost = clamp(press_boost, 0.0, 1.60);
    // Refined Glass-Lab-2.3 optical bevel: smooth continuous refraction on workbench panels
    // (zero cat-ear pinching) and prominent curved lens bending on raised modals/cards!
    float steepness = ((backdrop_kind == 2) ? 2.12 : ((is_card != 0) ? mix(1.92, 2.08, pillness) : mix(1.66, 1.92, pillness))) * max(boost, 0.01);
    vec3 N = normalize(vec3(grad * slope * steepness, 1.0));

    // Active iOS 26/27 pressed/sliding morph and raised modals carry subtle spectral rim dispersion.
    float card_disp_boost = (backdrop_kind == 2 && quality == 2) ? 0.055 : ((is_card != 0 && quality == 2) ? 0.035 : 0.0);
    float eff_disp = max(dispersion + card_disp_boost, cm * 0.14) * settle_att;

    vec3 color;
    vec3 refract_delta = vec3(0.0);
    vec3 disp_delta = vec3(0.0);
    if (quality == 0) {
        color = texture(source, clampCapUv(base_uv)).rgb;
    } else {
        float ior = (quality == 2)
            ? ((backdrop_kind == 2) ? 1.68 : ((is_card != 0) ? mix(1.62, 1.70, cm) : mix(1.54, 1.64, cm)))
            : 1.42;
        float max_safe_thick = min(bevel * ((backdrop_kind == 2) ? 1.08 : 0.96), min_hs * 0.54);
        float thickness = ((quality == 2) ? max_safe_thick : (max_safe_thick * 0.72)) * mix(1.0, 1.14, cm) * settle_att;

        vec3 R = refract(vec3(0.0, 0.0, -1.0), N, 1.0 / ior);
        vec2 refract_px = (R.xy / max(-R.z, 0.46)) * thickness;

        // Smooth radial lens pull so cards, modals & panels show unmistakable continuous edge
        // curvature without pinching dark wallpaper contours or creating an interior crease.
        float rr_pull = pow(u, mix(3.2, 2.5, pillness)) * ((quality == 2) ? 1.0 : 0.65);
        float pull_cap = (backdrop_kind == 2) ? min(bevel * 0.50, 17.0) : ((is_card != 0) ? min(bevel * 0.36, 12.0) : min(bevel * 0.18, 6.5));
        vec2 radial_pull = -grad * (rr_pull * pull_cap * settle_att);
        refract_px += radial_pull;

        float r_len = length(refract_px);
        float r_cap = min(bevel * ((backdrop_kind == 2) ? 1.12 : 0.94), min_hs * 0.56) * settle_att;
        if (r_len > r_cap && r_len > 0.0001) {
            refract_px *= (r_cap / r_len);
        }

        // Upright convex-lens magnification inside pills/droplets (and subtle edge lens wrap on cards).
        float mag = (mix(0.045, 0.095, cm) * pillness + 0.032 * cm * (1.0 - pillness)) * (1.0 - amount * 0.6) * ((quality == 2) ? 1.0 : 0.0) * settle_att;
        vec2 dome_mag = -p * mag;
        vec2 total_px = refract_px + dome_mag;

        // Convert top-down logical displacement (+y down) to GL bottom-left UV displacement (-v down).
        vec2 sample_uv = base_uv + vec2(total_px.x, -total_px.y) * dpi_scale / cap_alloc;

        // Keep bevel refraction silky and seam-free per surface class:
        // - Sharp UI menus (`backdrop_kind == 1`, SelectPopup/ContextMenu): frosted Kawase bevel (zero text smear!).
        // - Pre-softened L4 modals (`backdrop_kind == 2`, Settings/Dialogs): clear curved optical bevel so
        //   soft-focus beams & contours visibly hook, refract, and rainbow-disperse around the 24px rim!
        // - Workbench wallpaper panels (`backdrop_kind == 0`): matched progressive single-radius blur_mix
        //   (zero sharp+blur Orton halo and zero unsharp-mask ringing on high-contrast curved edges!).
        float edge_blur = (backdrop_kind == 1)
            ? mix(blur_mix, blur_mix * 0.60, smoothstep(0.28, 0.98, u))
            : ((backdrop_kind == 2)
                ? blur_mix * (1.0 - smoothstep(0.14, 0.94, u) * 0.93)
                : blur_mix);
        vec3 g_ref = sampleBackdrop(sample_uv, edge_blur, u);

        if (u > 0.18) {
            vec2 cu_flat = clampCapUv(base_uv);
            vec3 flat_ref;
            if (blur_mix <= 0.002) {
                flat_ref = texture(source, cu_flat).rgb;
            } else if (blur_mix >= 0.92) {
                flat_ref = texture(blurred, capToBlurUv(cu_flat)).rgb;
            } else {
                vec3 s_f = texture(source, cu_flat).rgb;
                vec3 k_f = texture(blurred, capToBlurUv(cu_flat)).rgb;
                flat_ref = mix(s_f, k_f, clamp(blur_mix / 0.92, 0.0, 1.0));
            }
            refract_delta = g_ref - flat_ref;
        }
        if (eff_disp > 0.001 && u > 0.22) {
            float rim_disp = eff_disp * pow(smoothstep(0.22, 0.98, u), 1.5);
            vec2 d_uv = vec2(refract_px.x, -refract_px.y) * rim_disp * dpi_scale / cap_alloc;
            float disp_blur = (backdrop_kind == 1)
                ? max(edge_blur, 0.62)
                : ((backdrop_kind == 2)
                    ? max(edge_blur * 0.60, 0.14)
                    : edge_blur);
            float r_ch = sampleDispersionTap(sample_uv + d_uv, disp_blur).r;
            float b_ch = sampleDispersionTap(sample_uv - d_uv, disp_blur).b;
            disp_delta = clamp(vec3(r_ch - g_ref.r, 0.0, b_ch - g_ref.b), vec3(-0.30), vec3(0.30));
        }

        float sat_boost = mix(computeRestSaturation(amount, dark, is_card), 1.32, cm * settle_att);
        color = boostSaturation(g_ref, sat_boost);
        color = protectExtremeGlare(color, glare_guard);
    }

    // Fixed directional dual-lobe studio lighting (Glass-Lab-2.3: 137 deg key + bottom-right bounce).
    vec2 L1 = normalize(vec2(-0.68, -0.73));
    vec2 L2 = normalize(vec2(0.68, 0.73));
    float ndl1 = dot(grad, L1);
    float ndl2 = dot(grad, L2);
    float fresnel = (1.0 - clamp(N.z, 0.0, 1.0));
    fresnel *= fresnel;

    // Monolithic luminous glass tint (ZERO chalky contrast-guard fog!).
    color = mix(color, tint, tint_mix);

    // Zero-mean optical refraction & spectral RGB dispersion carry through translucent tint:
    // Preserves vivid edge bending & rainbow caustics across 0%..100% with zero ring on solid backgrounds.
    if (quality >= 1) {
        float bevel_env = smoothstep(0.16, 0.96, u) * settle_att;
        float carry_scale = (backdrop_kind == 2)
            ? 0.78
            : ((backdrop_kind == 1)
                ? ((quality == 2) ? 0.42 : 0.28)
                : ((quality == 2) ? 0.22 : 0.16));
        float carry_extra = tint_mix * carry_scale;
        float prism_w = mix(1.0, (quality == 2) ? 0.88 : 0.55, tint_mix);
        color += refract_delta * (carry_extra * bevel_env);
        color += disp_delta * (prism_w * bevel_env);
    }

    // Broad 3D directional glass dome lighting (100% seamless with Pre-SDF fast path).
    color = applyGlassDomeLighting(color, p, hs, raw_amount, dark, is_card, cm);

    // Grazing-angle outward MIRROR reflection strictly confined to the outer 3-6px lip (Glass-Lab-2.3):
    vec3 rim_env = tint;
    if (quality == 2 && u > 0.35) {
        vec2 mirror_uv = base_uv + vec2(grad.x, -grad.y) * (12.0 * dpi_scale) / cap_alloc;
        vec2 m_cu = clampCapUv(mirror_uv);
        vec3 raw_env = (blur_valid_flag != 0)
            ? texture(blurred, capToBlurUv(m_cu)).rgb
            : texture(source, m_cu).rgb;
        rim_env = boostSaturation(raw_env, 1.55);
        float grazing = (is_card != 0) ? 0.18 : 0.06;
        float mirror_w = exp(-depth / 3.4) * smoothstep(0.35, 0.98, u)
            * (mix(0.42, 0.32, dark) + grazing) * settle_att;
        color = mix(color, mix(color, rim_env, 0.62) + rim_env * 0.14, mirror_w);
    }

    // Clean 360deg corner-wrapping studio Fresnel specular bevel + grazing caustic (Glass-Lab-2.3):
    float razor_rim = exp(-depth / (1.30 + 0.25 / max(dpi_scale, 1.0)));
    float soft_lip = exp(-depth / 5.5) * 0.16;
    float spec_key = pow(max(ndl1, 0.0), 1.95);
    float spec_bounce = pow(max(ndl2, 0.0), 2.50) * 0.58;
    float spec_ambient = mix(0.10, 0.13, dark) + cm * mix(0.06, 0.14, dark);

    vec3 spec_tint = mix(
        mix(vec3(1.0), rim_env * 0.45 + 0.55, 0.28),
        mix(vec3(0.86, 0.95, 1.0), rim_env * 0.50 + 0.50, 0.36),
        dark
    );
    float clear_weight = (1.0 - amount * 0.14) * (1.0 + cm * 0.42) * settle_att;

    if (quality == 2) {
        float edge_spec = razor_rim * (spec_ambient + spec_key * 0.90 + spec_bounce * 0.52)
            + soft_lip * (0.34 + spec_key * 0.66);
        float u2c = u * u;
        float u4c = u2c * u2c;
        float u9 = u4c * u4c * u;
        float bevel_caustic = u9 * fresnel * 0.30 * (0.18 + spec_key * 0.82 + spec_bounce * 0.44);
        float card_frost_rim = (is_card != 0)
            ? exp(-depth / 1.75) * mix(0.30, 0.18, dark) * (0.32 + 0.95 * spec_bounce + 0.55 * spec_key)
            : 0.0;
        float spec_l = ((edge_spec + card_frost_rim) * mix(0.80, 0.70, dark) + bevel_caustic * mix(0.48, 0.52, dark)) * clear_weight;
        if (dark > 0.5) {
            color += spec_tint * spec_l;
        } else {
            color = mix(color, spec_tint, clamp(spec_l * 0.86, 0.0, 0.84));
        }
    } else if (quality == 1) {
        float edge_spec = razor_rim * (spec_ambient + spec_key * 0.66 + spec_bounce * 0.38) + soft_lip * 0.28;
        float spec_l = edge_spec * mix(0.64, 0.56, dark) * clear_weight;
        if (dark > 0.5) {
            color += spec_tint * spec_l;
        } else {
            color = mix(color, spec_tint, clamp(spec_l * 0.82, 0.0, 0.76));
        }
    } else {
        float edge_spec = razor_rim * (0.10 + spec_key * 0.28);
        color = mix(color, spec_tint, clamp(edge_spec * 0.36 * clear_weight, 0.0, 0.44));
    }

    // Crisp 0.85px crystal silhouette hairline: separates raised glass cleanly with zero dull fog border.
    float hairline = (1.0 - smoothstep(0.0, 0.85, depth)) * mix(0.05, 0.15, dark) * settle_att;
    color = mix(color, mix(vec3(0.08, 0.14, 0.26), vec3(0.94, 0.97, 1.0), dark), hairline);

    vec4 out_glass = vec4(clamp(color, 0.0, 1.0) * alpha, alpha);
    pixel = (out_glass + out_shadow * (1.0 - alpha)) * eff_global_alpha;
}";

const GLASS_LEGACY_FRAG: &str = "#version 330 core
out vec4 pixel;
uniform sampler2D source;
uniform vec2 widget_center_gl;
uniform vec2 cap_origin_gl;
uniform vec2 cap_valid;
uniform vec2 cap_alloc;
uniform vec2 surface_size;
uniform float corner_radius;
uniform float dpi_scale;
uniform vec3 tint;
uniform int quality;
uniform float opacity;
uniform float global_alpha;

vec2 clampCapUv(vec2 u) {
    vec2 lo = vec2(0.5) / cap_alloc;
    vec2 hi = (cap_valid - vec2(0.5)) / cap_alloc;
    return clamp(u, lo, max(lo, hi));
}

void main() {
    vec2 p = vec2(gl_FragCoord.x - widget_center_gl.x, -(gl_FragCoord.y - widget_center_gl.y)) / max(dpi_scale, 1.0);
    float radius = min(corner_radius, min(surface_size.x, surface_size.y) * 0.5);
    vec2 q = abs(p) - (surface_size * 0.5 - radius);
    vec2 corner = max(q, 0.0);
    float distance = pow(pow(corner.x, 4.0) + pow(corner.y, 4.0), 0.25) + min(max(q.x, q.y), 0.0) - radius;
    float alpha = 1.0 - smoothstep(-1.0, 1.0, distance);
    if (alpha == 0.0) {
        pixel = vec4(0.0);
        return;
    }
    float amount = clamp(opacity, 0.0, 1.0);
    if (amount == 1.0) {
        pixel = vec4(tint * alpha, alpha) * global_alpha;
        return;
    }
    float edge = 1.0 - smoothstep(0.0, 20.0, max(-distance, 0.0));
    vec2 base_uv = (gl_FragCoord.xy - cap_origin_gl) / cap_alloc;
    vec2 normal = sign(p) * (q.x > q.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0));
    if (corner.x > 0.0 && corner.y > 0.0) {
        normal = sign(p) * normalize(corner * corner * corner);
    }
    vec2 px_to_uv = vec2(dpi_scale) / cap_alloc;
    vec2 sample_uv = base_uv;
    if (quality == 2) {
        vec2 off = -normal * edge * 14.0;
        sample_uv += vec2(off.x, -off.y) * px_to_uv;
    }
    vec3 color = texture(source, clampCapUv(sample_uv)).rgb;
    if (quality > 0) {
        vec2 d = (quality == 2 ? (3.0 + 5.0 * edge) : 3.0) * px_to_uv;
        color *= 4.0;
        color += 2.0 * (texture(source, clampCapUv(sample_uv + vec2(d.x, 0.0))).rgb + texture(source, clampCapUv(sample_uv - vec2(d.x, 0.0))).rgb);
        color += 2.0 * (texture(source, clampCapUv(sample_uv + vec2(0.0, d.y))).rgb + texture(source, clampCapUv(sample_uv - vec2(0.0, d.y))).rgb);
        color += texture(source, clampCapUv(sample_uv + d)).rgb + texture(source, clampCapUv(sample_uv - d)).rgb;
        color += texture(source, clampCapUv(sample_uv + vec2(d.x, -d.y))).rgb + texture(source, clampCapUv(sample_uv + vec2(-d.x, d.y))).rgb;
        color /= 16.0;
    }
    float dark = 1.0 - step(0.5, dot(tint, vec3(0.2126, 0.7152, 0.0722)));
    color = mix(color, tint, mix(0.22 + dark * 0.02, 1.0, amount));
    if (quality == 2) {
        float light = 0.5 + 0.5 * dot(normal, vec2(-0.6, -0.8));
        color += vec3(edge * light * (1.0 - amount) * mix(0.14, 0.065, dark));
    }
    float stroke_band = (1.0 - smoothstep(0.0, 1.25, abs(distance + 0.5))) * (dark > 0.5 ? 0.11 : 0.92);
    color = mix(color, vec3(1.0), stroke_band);
    pixel = vec4(clamp(color, 0.0, 1.0) * alpha, alpha) * global_alpha;
}";

thread_local! {
    static LAST_STATS: RefCell<LiquidGlassStats> = RefCell::new(LiquidGlassStats::default());
    static LAST_DRIVER: RefCell<String> = RefCell::new(String::new());
}

pub fn last_liquid_glass_stats() -> LiquidGlassStats {
    LAST_STATS.with(|s| *s.borrow())
}

pub fn last_liquid_glass_driver() -> String {
    LAST_DRIVER.with(|d| d.borrow().clone())
}

#[derive(Debug)]
struct BlurUniforms {
    source: Option<<glow::Context as HasContext>::UniformLocation>,
    src_valid: Option<<glow::Context as HasContext>::UniformLocation>,
    src_alloc: Option<<glow::Context as HasContext>::UniformLocation>,
    dst_valid: Option<<glow::Context as HasContext>::UniformLocation>,
    offset: Option<<glow::Context as HasContext>::UniformLocation>,
    mode: Option<<glow::Context as HasContext>::UniformLocation>,
}

#[derive(Debug)]
struct GlassUniforms {
    source: Option<<glow::Context as HasContext>::UniformLocation>,
    blurred: Option<<glow::Context as HasContext>::UniformLocation>,
    widget_center_gl: Option<<glow::Context as HasContext>::UniformLocation>,
    cap_origin_gl: Option<<glow::Context as HasContext>::UniformLocation>,
    cap_valid: Option<<glow::Context as HasContext>::UniformLocation>,
    cap_alloc: Option<<glow::Context as HasContext>::UniformLocation>,
    blur_valid: Option<<glow::Context as HasContext>::UniformLocation>,
    blur_alloc: Option<<glow::Context as HasContext>::UniformLocation>,
    surface_size: Option<<glow::Context as HasContext>::UniformLocation>,
    corner_radius: Option<<glow::Context as HasContext>::UniformLocation>,
    shadow_pad: Option<<glow::Context as HasContext>::UniformLocation>,
    shadow_elevation: Option<<glow::Context as HasContext>::UniformLocation>,
    dpi_scale: Option<<glow::Context as HasContext>::UniformLocation>,
    tint: Option<<glow::Context as HasContext>::UniformLocation>,
    quality: Option<<glow::Context as HasContext>::UniformLocation>,
    opacity: Option<<glow::Context as HasContext>::UniformLocation>,
    backdrop_kind: Option<<glow::Context as HasContext>::UniformLocation>,
    is_card: Option<<glow::Context as HasContext>::UniformLocation>,
    blur_valid_flag: Option<<glow::Context as HasContext>::UniformLocation>,
    ink_light: Option<<glow::Context as HasContext>::UniformLocation>,
    press_boost: Option<<glow::Context as HasContext>::UniformLocation>,
    clarity_morph: Option<<glow::Context as HasContext>::UniformLocation>,
    dispersion: Option<<glow::Context as HasContext>::UniformLocation>,
    global_alpha: Option<<glow::Context as HasContext>::UniformLocation>,
    cutout_center_gl: Option<<glow::Context as HasContext>::UniformLocation>,
    cutout_size: Option<<glow::Context as HasContext>::UniformLocation>,
    cutout_radius: Option<<glow::Context as HasContext>::UniformLocation>,
    cutout_alpha: Option<<glow::Context as HasContext>::UniformLocation>,
    fallback_mode: Option<<glow::Context as HasContext>::UniformLocation>,
}

#[derive(Debug)]
struct CachedBackdrop {
    source_tex: <glow::Context as HasContext>::Texture,
    source_alloc: (u32, u32),
    blur_tex: <glow::Context as HasContext>::Texture,
    blur_alloc: (u32, u32),
    // (cache_key, cap_x0, gl_cap_y0, cap_w, cap_h, quality, blur_key)
    // blur_key: 0 = unblurred, 1..=101 = workbench progressive opacity %, 200 = overlay blur.
    valid_key: Option<(u64, i32, i32, u32, u32, i32, u8)>,
    blur_valid: (u32, u32),
}

#[derive(Debug)]
pub struct LiquidGlassEngine {
    gl: Rc<glow::Context>,
    prog_v2: <glow::Context as HasContext>::Program,
    prog_legacy: Option<<glow::Context as HasContext>::Program>,
    prog_blur: <glow::Context as HasContext>::Program,
    u_v2: GlassUniforms,
    u_legacy: Option<GlassUniforms>,
    u_blur: BlurUniforms,
    vao: <glow::Context as HasContext>::VertexArray,
    scratch_fbo: <glow::Context as HasContext>::Framebuffer,
    msaa_resolve_fbo: Option<<glow::Context as HasContext>::Framebuffer>,
    msaa_resolve_rbo: Option<<glow::Context as HasContext>::Renderbuffer>,
    msaa_resolve_alloc: (u32, u32),
    msaa_resolve_format: u32,
    is_embedded: bool,
    capture_tex: <glow::Context as HasContext>::Texture,
    capture_alloc: (u32, u32),
    blur_down1: <glow::Context as HasContext>::Texture,
    blur_down2: <glow::Context as HasContext>::Texture,
    blur_up1: <glow::Context as HasContext>::Texture,
    blur_d1_alloc: (u32, u32),
    blur_d2_alloc: (u32, u32),
    blur_up1_alloc: (u32, u32),
    wp_cache: CachedBackdrop,
    overlay_cache: CachedBackdrop,
    used_overlay_this_frame: bool,
    overlay_idle_frames: u32,
    used_large_live_this_frame: bool,
    large_live_idle_frames: u32,
    queries: Vec<(<glow::Context as HasContext>::Query, bool)>,
    timer_disjoint: bool,
    active_query: Option<usize>,
    stats: LiquidGlassStats,
}

unsafe fn compile_shader(
    gl: &glow::Context,
    kind: u32,
    source: &str,
) -> Result<<glow::Context as HasContext>::Shader, String> {
    let source = if gl.version().is_embedded {
        source.replacen(
            "#version 330 core",
            "#version 300 es\nprecision highp float;\nprecision highp int;",
            1,
        )
    } else {
        source.to_owned()
    };
    let shader = gl.create_shader(kind)?;
    gl.shader_source(shader, &source);
    gl.compile_shader(shader);
    if !gl.get_shader_compile_status(shader) {
        let log = gl.get_shader_info_log(shader);
        gl.delete_shader(shader);
        return Err(log);
    }
    Ok(shader)
}

unsafe fn link_program(
    gl: &glow::Context,
    frag_src: &str,
) -> Result<<glow::Context as HasContext>::Program, String> {
    let vs = compile_shader(gl, glow::VERTEX_SHADER, VERTEX_SHADER)?;
    let fs = match compile_shader(gl, glow::FRAGMENT_SHADER, frag_src) {
        Ok(s) => s,
        Err(e) => {
            gl.delete_shader(vs);
            return Err(e);
        }
    };
    let prog = gl.create_program()?;
    gl.attach_shader(prog, vs);
    gl.attach_shader(prog, fs);
    gl.link_program(prog);
    gl.detach_shader(prog, vs);
    gl.detach_shader(prog, fs);
    gl.delete_shader(vs);
    gl.delete_shader(fs);
    if !gl.get_program_link_status(prog) {
        let log = gl.get_program_info_log(prog);
        gl.delete_program(prog);
        return Err(log);
    }
    Ok(prog)
}

unsafe fn configure_tex(gl: &glow::Context, tex: <glow::Context as HasContext>::Texture) {
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    for (p, v) in [
        (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
        (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
    }
}

unsafe fn cache_glass_uniforms(
    gl: &glow::Context,
    p: <glow::Context as HasContext>::Program,
) -> GlassUniforms {
    GlassUniforms {
        source: gl.get_uniform_location(p, "source"),
        blurred: gl.get_uniform_location(p, "blurred"),
        widget_center_gl: gl.get_uniform_location(p, "widget_center_gl"),
        cap_origin_gl: gl.get_uniform_location(p, "cap_origin_gl"),
        cap_valid: gl.get_uniform_location(p, "cap_valid"),
        cap_alloc: gl.get_uniform_location(p, "cap_alloc"),
        blur_valid: gl.get_uniform_location(p, "blur_valid"),
        blur_alloc: gl.get_uniform_location(p, "blur_alloc"),
        surface_size: gl.get_uniform_location(p, "surface_size"),
        corner_radius: gl.get_uniform_location(p, "corner_radius"),
        shadow_pad: gl.get_uniform_location(p, "shadow_pad"),
        shadow_elevation: gl.get_uniform_location(p, "shadow_elevation"),
        dpi_scale: gl.get_uniform_location(p, "dpi_scale"),
        tint: gl.get_uniform_location(p, "tint"),
        quality: gl.get_uniform_location(p, "quality"),
        opacity: gl.get_uniform_location(p, "opacity"),
        backdrop_kind: gl.get_uniform_location(p, "backdrop_kind"),
        is_card: gl.get_uniform_location(p, "is_card"),
        blur_valid_flag: gl.get_uniform_location(p, "blur_valid_flag"),
        ink_light: gl.get_uniform_location(p, "ink_light"),
        press_boost: gl.get_uniform_location(p, "press_boost"),
        clarity_morph: gl.get_uniform_location(p, "clarity_morph"),
        dispersion: gl.get_uniform_location(p, "dispersion"),
        global_alpha: gl.get_uniform_location(p, "global_alpha"),
        cutout_center_gl: gl.get_uniform_location(p, "cutout_center_gl"),
        cutout_size: gl.get_uniform_location(p, "cutout_size"),
        cutout_radius: gl.get_uniform_location(p, "cutout_radius"),
        cutout_alpha: gl.get_uniform_location(p, "cutout_alpha"),
        fallback_mode: gl.get_uniform_location(p, "fallback_mode"),
    }
}

fn round_up_64(n: u32) -> u32 {
    ((n.max(64) + 63) / 64) * 64
}

fn blur_d1_dims(cap_w: u32, cap_h: u32, dpi: f32) -> (u32, u32) {
    let mut w = ((cap_w as f32 / (2.0 * dpi)).ceil() as u32)
        .max(4)
        .min((cap_w + 1) / 2);
    let mut h = ((cap_h as f32 / (2.0 * dpi)).ceil() as u32)
        .max(4)
        .min((cap_h + 1) / 2);
    const MAX_D1_EDGE: u32 = 640;
    let long = w.max(h);
    if long > MAX_D1_EDGE {
        let scale = MAX_D1_EDGE as f32 / long as f32;
        w = ((w as f32 * scale).round() as u32).max(4);
        h = ((h as f32 * scale).round() as u32).max(4);
    }
    (w, h)
}

unsafe fn shrink_tex(gl: &glow::Context, tex: <glow::Context as HasContext>::Texture) {
    gl.active_texture(glow::TEXTURE0);
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::RGBA8 as i32,
        0,
        0,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        glow::PixelUnpackData::Slice(None),
    );
}

impl LiquidGlassEngine {
    pub unsafe fn new(gl: &Rc<glow::Context>) -> Result<Self, String> {
        let prog_v2 = link_program(gl, GLASS_V2_FRAG)?;
        let prog_blur = match link_program(gl, BLUR_FRAG) {
            Ok(p) => p,
            Err(e) => {
                gl.delete_program(prog_v2);
                return Err(e);
            }
        };
        let u_v2 = cache_glass_uniforms(gl, prog_v2);
        let u_blur = BlurUniforms {
            source: gl.get_uniform_location(prog_blur, "source"),
            src_valid: gl.get_uniform_location(prog_blur, "src_valid"),
            src_alloc: gl.get_uniform_location(prog_blur, "src_alloc"),
            dst_valid: gl.get_uniform_location(prog_blur, "dst_valid"),
            offset: gl.get_uniform_location(prog_blur, "offset"),
            mode: gl.get_uniform_location(prog_blur, "mode"),
        };

        let vao = gl.create_vertex_array()?;
        let scratch_fbo = gl.create_framebuffer()?;
        let capture_tex = gl.create_texture()?;
        let blur_down1 = gl.create_texture()?;
        let blur_down2 = gl.create_texture()?;
        let blur_up1 = gl.create_texture()?;
        let wp_src = gl.create_texture()?;
        let wp_blur = gl.create_texture()?;
        let ov_src = gl.create_texture()?;
        let ov_blur = gl.create_texture()?;
        for tex in [capture_tex, blur_down1, blur_down2, blur_up1, wp_src, wp_blur, ov_src, ov_blur] {
            configure_tex(gl, tex);
        }

        let driver = format!(
            "{} / {} / {}",
            gl.get_parameter_string(glow::VENDOR),
            gl.get_parameter_string(glow::RENDERER),
            gl.get_parameter_string(glow::VERSION)
        );
        LAST_DRIVER.with(|d| *d.borrow_mut() = driver);

        let is_embedded = gl.version().is_embedded;
        let timer_disjoint = is_embedded
            && gl
                .supported_extensions()
                .contains("GL_EXT_disjoint_timer_query");
        let timers = !is_embedded || timer_disjoint;
        let mut queries = Vec::new();
        if timers {
            for _ in 0..8 {
                if let Ok(q) = gl.create_query() {
                    queries.push((q, false));
                }
            }
        }

        Ok(Self {
            gl: gl.clone(),
            prog_v2,
            prog_legacy: None,
            prog_blur,
            u_v2,
            u_legacy: None,
            u_blur,
            vao,
            scratch_fbo,
            msaa_resolve_fbo: None,
            msaa_resolve_rbo: None,
            msaa_resolve_alloc: (0, 0),
            msaa_resolve_format: 0,
            is_embedded,
            capture_tex,
            capture_alloc: (0, 0),
            blur_down1,
            blur_down2,
            blur_up1,
            blur_d1_alloc: (0, 0),
            blur_d2_alloc: (0, 0),
            blur_up1_alloc: (0, 0),
            wp_cache: CachedBackdrop {
                source_tex: wp_src,
                source_alloc: (0, 0),
                blur_tex: wp_blur,
                blur_alloc: (0, 0),
                valid_key: None,
                blur_valid: (0, 0),
            },
            overlay_cache: CachedBackdrop {
                source_tex: ov_src,
                source_alloc: (0, 0),
                blur_tex: ov_blur,
                blur_alloc: (0, 0),
                valid_key: None,
                blur_valid: (0, 0),
            },
            used_overlay_this_frame: false,
            overlay_idle_frames: 0,
            used_large_live_this_frame: false,
            large_live_idle_frames: 0,
            queries,
            timer_disjoint,
            active_query: None,
            stats: LiquidGlassStats::default(),
        })
    }

    pub fn begin_frame(&mut self) {
        self.stats.frame_blur_passes = 0;
        self.stats.frame_surface_passes = 0;
        self.stats.frame_capture_pixels = 0;
        self.stats.frame_draw_pixels = 0;
        self.used_overlay_this_frame = false;
        self.used_large_live_this_frame = false;
        self.active_query = None;
        unsafe {
            let disjoint = self.timer_disjoint && self.gl.get_parameter_i32(0x8FBB) != 0;
            for (query, in_flight) in &mut self.queries {
                if *in_flight
                    && self
                        .gl
                        .get_query_parameter_u32(*query, glow::QUERY_RESULT_AVAILABLE)
                        != 0
                {
                    let elapsed = self.gl.get_query_parameter_u32(*query, glow::QUERY_RESULT);
                    *in_flight = false;
                    if !disjoint && elapsed != u32::MAX {
                        self.stats.last_gpu_us = elapsed as f64 / 1000.0;
                    }
                }
            }
        }
    }

    pub unsafe fn end_frame(&mut self) {
        if let Some(slot) = self.active_query.take() {
            self.gl.end_query(glow::TIME_ELAPSED);
            self.queries[slot].1 = true;
        }
        // Auto-reclaim transient overlay & large live scratch VRAM after 12 frames unused
        // (e.g., right after closing Settings/dialogs -> frees ~12-20 MB VRAM cleanly!).
        if self.used_overlay_this_frame {
            self.overlay_idle_frames = 0;
        } else if self.overlay_cache.source_alloc != (0, 0) || self.overlay_cache.blur_alloc != (0, 0) {
            self.overlay_idle_frames = self.overlay_idle_frames.saturating_add(1);
            if self.overlay_idle_frames >= 12 {
                self.reclaim_overlay_cache();
            }
        }
        let live_oversized = self.capture_alloc.0 > 512
            || self.capture_alloc.1 > 512
            || self.blur_up1_alloc.0 > 512
            || self.blur_up1_alloc.1 > 512
            || self.blur_d1_alloc.0 > 512
            || self.blur_d1_alloc.1 > 512
            || self.blur_d2_alloc.0 > 256
            || self.blur_d2_alloc.1 > 256
            || self.msaa_resolve_alloc != (0, 0);
        if self.used_large_live_this_frame {
            self.large_live_idle_frames = 0;
        } else if live_oversized {
            self.large_live_idle_frames = self.large_live_idle_frames.saturating_add(1);
            if self.large_live_idle_frames >= 12 {
                if self.capture_alloc.0 > 512 || self.capture_alloc.1 > 512 {
                    shrink_tex(&self.gl, self.capture_tex);
                    self.capture_alloc = (0, 0);
                }
                if self.blur_up1_alloc.0 > 512 || self.blur_up1_alloc.1 > 512 {
                    shrink_tex(&self.gl, self.blur_up1);
                    self.blur_up1_alloc = (0, 0);
                }
                if self.blur_d1_alloc.0 > 512 || self.blur_d1_alloc.1 > 512 {
                    shrink_tex(&self.gl, self.blur_down1);
                    self.blur_d1_alloc = (0, 0);
                }
                if self.blur_d2_alloc.0 > 256 || self.blur_d2_alloc.1 > 256 {
                    shrink_tex(&self.gl, self.blur_down2);
                    self.blur_d2_alloc = (0, 0);
                }
                if let Some(rbo) = self.msaa_resolve_rbo.take() {
                    self.gl.delete_renderbuffer(rbo);
                    self.msaa_resolve_alloc = (0, 0);
                    self.msaa_resolve_format = 0;
                }
                self.large_live_idle_frames = 0;
            }
        }
        LAST_STATS.with(|s| *s.borrow_mut() = self.stats);
    }

    pub unsafe fn reclaim_overlay_cache(&mut self) {
        if self.overlay_cache.source_alloc != (0, 0) || self.overlay_cache.blur_alloc != (0, 0) {
            shrink_tex(&self.gl, self.overlay_cache.source_tex);
            shrink_tex(&self.gl, self.overlay_cache.blur_tex);
            self.overlay_cache.source_alloc = (0, 0);
            self.overlay_cache.blur_alloc = (0, 0);
        }
        self.overlay_cache.valid_key = None;
        self.overlay_cache.blur_valid = (0, 0);
        self.overlay_idle_frames = 0;
        // Also shrink oversized blur/capture/MSAA scratch buffers immediately when Settings/overlays
        // close so VRAM does not remain inflated if the window sits idle afterward.
        if self.capture_alloc.0 > 512 || self.capture_alloc.1 > 512 {
            shrink_tex(&self.gl, self.capture_tex);
            self.capture_alloc = (0, 0);
        }
        if self.blur_up1_alloc.0 > 512 || self.blur_up1_alloc.1 > 512 {
            shrink_tex(&self.gl, self.blur_up1);
            self.blur_up1_alloc = (0, 0);
        }
        if self.blur_d1_alloc.0 > 512 || self.blur_d1_alloc.1 > 512 {
            shrink_tex(&self.gl, self.blur_down1);
            self.blur_d1_alloc = (0, 0);
        }
        if self.blur_d2_alloc.0 > 256 || self.blur_d2_alloc.1 > 256 {
            shrink_tex(&self.gl, self.blur_down2);
            self.blur_d2_alloc = (0, 0);
        }
        if let Some(rbo) = self.msaa_resolve_rbo.take() {
            self.gl.delete_renderbuffer(rbo);
            self.msaa_resolve_alloc = (0, 0);
            self.msaa_resolve_format = 0;
        }
        self.large_live_idle_frames = 0;
    }

    pub unsafe fn reclaim_all_caches(&mut self) {
        for tex in [
            self.capture_tex,
            self.blur_down1,
            self.blur_down2,
            self.blur_up1,
            self.wp_cache.source_tex,
            self.wp_cache.blur_tex,
            self.overlay_cache.source_tex,
            self.overlay_cache.blur_tex,
        ] {
            shrink_tex(&self.gl, tex);
        }
        if let Some(rbo) = self.msaa_resolve_rbo.take() {
            self.gl.delete_renderbuffer(rbo);
        }
        self.msaa_resolve_alloc = (0, 0);
        self.msaa_resolve_format = 0;
        self.capture_alloc = (0, 0);
        self.blur_d1_alloc = (0, 0);
        self.blur_d2_alloc = (0, 0);
        self.blur_up1_alloc = (0, 0);
        self.wp_cache.source_alloc = (0, 0);
        self.wp_cache.blur_alloc = (0, 0);
        self.wp_cache.valid_key = None;
        self.wp_cache.blur_valid = (0, 0);
        self.overlay_cache.source_alloc = (0, 0);
        self.overlay_cache.blur_alloc = (0, 0);
        self.overlay_cache.valid_key = None;
        self.overlay_cache.blur_valid = (0, 0);
        self.overlay_idle_frames = 0;
        self.large_live_idle_frames = 0;
    }

    unsafe fn ensure_capture_tex(&mut self, cap_w: u32, cap_h: u32) {
        if cap_w > self.capture_alloc.0 || cap_h > self.capture_alloc.1 {
            let aw = round_up_64(cap_w.max(self.capture_alloc.0));
            let ah = round_up_64(cap_h.max(self.capture_alloc.1));
            self.gl.active_texture(glow::TEXTURE0);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.capture_tex));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                aw as i32,
                ah as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            self.capture_alloc = (aw, ah);
        }
    }

    unsafe fn ensure_blur_scratch(&mut self, d1: (u32, u32), d2: (u32, u32), need_up1: bool) {
        if d1.0 > self.blur_d1_alloc.0 || d1.1 > self.blur_d1_alloc.1 {
            let aw = round_up_64(d1.0.max(self.blur_d1_alloc.0));
            let ah = round_up_64(d1.1.max(self.blur_d1_alloc.1));
            self.gl.active_texture(glow::TEXTURE0);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.blur_down1));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                aw as i32,
                ah as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            self.blur_d1_alloc = (aw, ah);
        }
        if need_up1 && (d1.0 > self.blur_up1_alloc.0 || d1.1 > self.blur_up1_alloc.1) {
            let aw = round_up_64(d1.0.max(self.blur_up1_alloc.0));
            let ah = round_up_64(d1.1.max(self.blur_up1_alloc.1));
            self.gl.active_texture(glow::TEXTURE0);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.blur_up1));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                aw as i32,
                ah as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            self.blur_up1_alloc = (aw, ah);
        }
        if d2.0 > self.blur_d2_alloc.0 || d2.1 > self.blur_d2_alloc.1 {
            let aw = round_up_64(d2.0.max(self.blur_d2_alloc.0));
            let ah = round_up_64(d2.1.max(self.blur_d2_alloc.1));
            self.gl.active_texture(glow::TEXTURE0);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.blur_down2));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                aw as i32,
                ah as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            self.blur_d2_alloc = (aw, ah);
        }
    }

    /// Ultra-fast 3-pass Dual-Kawase blur directly into a destination GL texture (zero temp alloc!).
    /// Used by FemtoVG's `render_gaussian_blur` for full-window backdrop layers (`blur-workbench`).
    pub unsafe fn blur_texture(
        &mut self,
        src_tex: <glow::Context as HasContext>::Texture,
        src_size: (u32, u32),
        dst_tex: <glow::Context as HasContext>::Texture,
        dst_size: (u32, u32),
    ) {
        let d1 = (dst_size.0.max(4), dst_size.1.max(4));
        let d2 = (((d1.0 + 1) / 2).max(2), ((d1.1 + 1) / 2).max(2));
        self.ensure_blur_scratch(d1, d2, false);
        self.gl.disable(glow::SCISSOR_TEST);
        self.gl.disable(glow::CULL_FACE);
        self.gl.disable(glow::DEPTH_TEST);
        self.gl.disable(glow::STENCIL_TEST);
        self.gl.disable(glow::BLEND);
        self.gl.bind_vertex_array(Some(self.vao));
        self.gl
            .bind_framebuffer(glow::FRAMEBUFFER, Some(self.scratch_fbo));
        self.gl.use_program(Some(self.prog_blur));
        Self::run_blur_pass(
            &self.gl,
            &self.u_blur,
            src_tex,
            src_size,
            src_size,
            self.blur_down1,
            d1,
            0,
            1.25,
        );
        Self::run_blur_pass(
            &self.gl,
            &self.u_blur,
            self.blur_down1,
            d1,
            self.blur_d1_alloc,
            self.blur_down2,
            d2,
            0,
            1.6,
        );
        Self::run_blur_pass(
            &self.gl,
            &self.u_blur,
            self.blur_down2,
            d2,
            self.blur_d2_alloc,
            dst_tex,
            dst_size,
            1,
            1.6,
        );
    }

    unsafe fn run_blur_pass(
        gl: &glow::Context,
        u: &BlurUniforms,
        src: <glow::Context as HasContext>::Texture,
        src_valid: (u32, u32),
        src_alloc: (u32, u32),
        dst: <glow::Context as HasContext>::Texture,
        dst_valid: (u32, u32),
        mode: i32,
        offset: f32,
    ) {
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(dst),
            0,
        );
        gl.viewport(0, 0, dst_valid.0 as i32, dst_valid.1 as i32);
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(src));
        gl.uniform_1_i32(u.source.as_ref(), 0);
        gl.uniform_2_f32(u.src_valid.as_ref(), src_valid.0 as f32, src_valid.1 as f32);
        gl.uniform_2_f32(u.src_alloc.as_ref(), src_alloc.0 as f32, src_alloc.1 as f32);
        gl.uniform_2_f32(u.dst_valid.as_ref(), dst_valid.0 as f32, dst_valid.1 as f32);
        gl.uniform_1_f32(u.offset.as_ref(), offset);
        gl.uniform_1_i32(u.mode.as_ref(), mode);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
    }

    /// Spec-compliant backdrop sub-rect blit (desktop GL 3.3+ AND OpenGL ES 3.0 MSAA §4.3.3).
    /// On GLES 3.0, multisampled `glBlitFramebuffer` requires identical src & dst bounds, so when
    /// Detects the ES 3.0 color-renderable sized internal format of the currently bound
    /// `DRAW_FRAMEBUFFER` color attachment (`BACK` for default FBO, `COLOR_ATTACHMENT0` for FBOs).
    unsafe fn detect_draw_fbo_internal_format(&self, is_fbo: bool) -> u32 {
        let attachment = if is_fbo {
            glow::COLOR_ATTACHMENT0
        } else {
            glow::BACK
        };
        while self.gl.get_error() != glow::NO_ERROR {}
        let r = self.gl.get_framebuffer_attachment_parameter_i32(
            glow::DRAW_FRAMEBUFFER,
            attachment,
            glow::FRAMEBUFFER_ATTACHMENT_RED_SIZE,
        );
        let g = self.gl.get_framebuffer_attachment_parameter_i32(
            glow::DRAW_FRAMEBUFFER,
            attachment,
            glow::FRAMEBUFFER_ATTACHMENT_GREEN_SIZE,
        );
        let b = self.gl.get_framebuffer_attachment_parameter_i32(
            glow::DRAW_FRAMEBUFFER,
            attachment,
            glow::FRAMEBUFFER_ATTACHMENT_BLUE_SIZE,
        );
        let a = self.gl.get_framebuffer_attachment_parameter_i32(
            glow::DRAW_FRAMEBUFFER,
            attachment,
            glow::FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE,
        );
        let enc = self.gl.get_framebuffer_attachment_parameter_i32(
            glow::DRAW_FRAMEBUFFER,
            attachment,
            glow::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING,
        );
        let comp = self.gl.get_framebuffer_attachment_parameter_i32(
            glow::DRAW_FRAMEBUFFER,
            attachment,
            glow::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE,
        );
        if self.gl.get_error() != glow::NO_ERROR {
            return glow::RGBA8;
        }
        if comp == glow::FLOAT as i32 && r >= 16 {
            glow::RGBA16F
        } else if enc == glow::SRGB as i32 {
            glow::SRGB8_ALPHA8
        } else if r == 10 && g == 10 && b == 10 && a == 2 {
            glow::RGB10_A2
        } else if r == 5 && g == 6 && b == 5 && a == 0 {
            glow::RGB565
        } else if r == 5 && g == 5 && b == 5 && a == 1 {
            glow::RGB5_A1
        } else if r == 4 && g == 4 && b == 4 && a == 4 {
            glow::RGBA4
        } else if r == 8 && g == 8 && b == 8 && a == 0 {
            glow::RGB8
        } else {
            glow::RGBA8
        }
    }

    /// Blits `[cap_x0..cap_x0+cap_w, gl_cap_y0..gl_cap_y0+cap_h]` from `read_fbo` into `dst_tex`
    /// (at origin `(0, 0)`). Compliant with OpenGL ES 3.0 §4.3.3 & §6.1.3: queries `SAMPLE_BUFFERS`
    /// and color format with `DRAW_FRAMEBUFFER` bound to the real `read_fbo` (even when drawing
    /// into a single-sample offscreen layer), resolves 1:1 into a format-matched single-sample
    /// renderbuffer FBO when required, checks `glGetError()` separately on BOTH blits, and never
    /// allows a failed resolve to leak stale/unwritten pixels into cache.
    unsafe fn blit_capture_subrect(
        &mut self,
        read_fbo: Option<<glow::Context as HasContext>::Framebuffer>,
        read_view: [i32; 2],
        dst_tex: <glow::Context as HasContext>::Texture,
        cap_x0: i32,
        gl_cap_y0: i32,
        cap_w: u32,
        cap_h: u32,
    ) -> Result<(), String> {
        #[cfg(debug_assertions)]
        if std::env::var_os("PORTCANVAS_INJECT_CAPTURE_FAIL").is_some() {
            return Err("Injected capture failure (PORTCANVAS_INJECT_CAPTURE_FAIL)".to_owned());
        }
        let cap_x1 = cap_x0 + cap_w as i32;
        let gl_cap_y1 = gl_cap_y0 + cap_h as i32;
        let mut src_fbo = read_fbo;
        if self.is_embedded {
            // ES 3.0 §6.1.3: SAMPLE_BUFFERS / SAMPLES and attachment queries inspect DRAW_FRAMEBUFFER!
            self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, read_fbo);
            let is_msaa = self.gl.get_parameter_i32(glow::SAMPLE_BUFFERS) > 0
                || self.gl.get_parameter_i32(glow::SAMPLES) > 1;
            if is_msaa {
                let src_format = self.detect_draw_fbo_internal_format(read_fbo.is_some());
                let need_resolve = cap_x0 != 0
                    || gl_cap_y0 != 0
                    || src_format != glow::RGBA8;
                if need_resolve {
                    let rw = read_view[0].max(1) as u32;
                    let rh = read_view[1].max(1) as u32;
                    let resolve_fbo = match self.msaa_resolve_fbo {
                        Some(f) => f,
                        None => {
                            let f = self.gl.create_framebuffer()?;
                            self.msaa_resolve_fbo = Some(f);
                            f
                        }
                    };
                    let resolve_rbo = match self.msaa_resolve_rbo {
                        Some(r) => r,
                        None => {
                            let r = self.gl.create_renderbuffer()?;
                            self.msaa_resolve_rbo = Some(r);
                            r
                        }
                    };
                    if rw > self.msaa_resolve_alloc.0
                        || rh > self.msaa_resolve_alloc.1
                        || self.msaa_resolve_format != src_format
                    {
                        let aw = round_up_64(rw.max(self.msaa_resolve_alloc.0));
                        let ah = round_up_64(rh.max(self.msaa_resolve_alloc.1));
                        self.gl.bind_renderbuffer(glow::RENDERBUFFER, Some(resolve_rbo));
                        while self.gl.get_error() != glow::NO_ERROR {}
                        self.gl.renderbuffer_storage(
                            glow::RENDERBUFFER,
                            src_format,
                            aw as i32,
                            ah as i32,
                        );
                        self.gl.bind_renderbuffer(glow::RENDERBUFFER, None);
                        let alloc_err = self.gl.get_error();
                        if alloc_err != glow::NO_ERROR {
                            return Err(format!(
                                "glRenderbufferStorage resolve format 0x{src_format:x} failed (GL error 0x{alloc_err:x})"
                            ));
                        }
                        self.msaa_resolve_alloc = (aw, ah);
                        self.msaa_resolve_format = src_format;
                    }
                    self.gl
                        .bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(resolve_fbo));
                    self.gl.framebuffer_renderbuffer(
                        glow::DRAW_FRAMEBUFFER,
                        glow::COLOR_ATTACHMENT0,
                        glow::RENDERBUFFER,
                        Some(resolve_rbo),
                    );
                    self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, read_fbo);
                    while self.gl.get_error() != glow::NO_ERROR {}
                    self.gl.blit_framebuffer(
                        0,
                        0,
                        read_view[0],
                        read_view[1],
                        0,
                        0,
                        read_view[0],
                        read_view[1],
                        glow::COLOR_BUFFER_BIT,
                        glow::NEAREST,
                    );
                    let err1 = self.gl.get_error();
                    if err1 != glow::NO_ERROR {
                        return Err(format!(
                            "glBlitFramebuffer MSAA resolve failed (format 0x{src_format:x}, GL error 0x{err1:x})"
                        ));
                    }
                    src_fbo = Some(resolve_fbo);
                }
            }
        }
        // Drain any stale GL error before Pass 2 copy so we detect capture failure accurately.
        while self.gl.get_error() != glow::NO_ERROR {}
        self.gl
            .bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.scratch_fbo));
        self.gl.framebuffer_texture_2d(
            glow::DRAW_FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(dst_tex),
            0,
        );
        self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, src_fbo);
        self.gl.blit_framebuffer(
            cap_x0,
            gl_cap_y0,
            cap_x1,
            gl_cap_y1,
            0,
            0,
            cap_w as i32,
            cap_h as i32,
            glow::COLOR_BUFFER_BIT,
            glow::NEAREST,
        );
        let err2 = self.gl.get_error();
        if err2 != glow::NO_ERROR {
            return Err(format!("glBlitFramebuffer capture failed (GL error 0x{err2:x})"));
        }
        self.stats.frame_capture_pixels += u64::from(cap_w) * u64::from(cap_h);
        Ok(())
    }

    pub unsafe fn render(
        &mut self,
        active_fbo: Option<<glow::Context as HasContext>::Framebuffer>,
        view: [i32; 2],
        read_fbo: Option<<glow::Context as HasContext>::Framebuffer>,
        read_view: [i32; 2],
        spec: &LiquidGlassCommand,
    ) -> Result<(), String> {
        let [view_w, view_h] = view;
        let [read_w, read_h] = read_view;
        if view_w <= 0 || view_h <= 0 || read_w <= 0 || read_h <= 0 || spec.global_alpha <= 0.001 {
            return Ok(());
        }
        let [x, y, w, h] = spec.rect_phys;
        if w <= 1.0 || h <= 1.0 {
            return Ok(());
        }
        let is_cross_target = spec.read_target.is_some();
        let read_dx = if is_cross_target { spec.read_offset[0] } else { 0.0 };
        let read_dy = if is_cross_target { spec.read_offset[1] } else { 0.0 };
        let read_x = x + read_dx;
        let read_y = y + read_dy;

        let dpi = spec.dpi_scale.max(1.0);
        // Determine if local Dual-Kawase blur is actually needed for this surface.
        let cm = spec.clarity_morph.clamp(0.0, 1.0);
        let mapped_op = spec.opacity.clamp(0.0, 1.0) * if spec.surface_mode != 0 { 0.50 } else { 1.0 };
        let eff_opacity = mapped_op * (1.0 - cm);
        let need_blur = !spec.legacy_v086
            && spec.quality > 0
            && (eff_opacity > 0.005 || spec.backdrop_kind >= 1)
            && cm < 0.96;
        let blur_key: u8 = if !need_blur {
            0
        } else if spec.backdrop_kind >= 1 {
            200
        } else {
            1 + (eff_opacity.clamp(0.0, 1.0) * 100.0).round() as u8
        };
        let wp_shallow_blur = spec.backdrop_kind == 0 && eff_opacity <= 0.45;

        // Persistent caches (Slot 1 wallpaper, Slot 2 Settings overlay) read directly from `read_fbo`
        // (parent/screen target even during opacity fade-in!), avoiding 20x redundant blits & blurs!
        let use_cache_slot = if !spec.legacy_v086 && spec.backdrop_cache_key != 0 {
            match spec.cache_slot {
                1 | 2 => spec.cache_slot,
                _ => 0,
            }
        } else {
            0
        };

        // For shared full-window wallpaper cache (slot 1), capture the whole viewport ONCE so all
        // wallpaper panels (nav, header, work, terminal) reuse one texture with zero extra blits/blurs!
        // For overlay cache (slot 2), check containment against existing cached rect so Settings'
        // 18px fade-in vertical slide hits the SAME cached capture & blur across all animation frames!
        let (cap_x0, gl_cap_y0, cap_w, cap_h) = if use_cache_slot == 1 {
            (0i32, 0i32, read_w as u32, read_h as u32)
        } else {
            // Backdrop VRAM capture needs full bevel refraction + 12px MIRROR halo margin (32..38px),
            // never the full L4 outer shadow_pad (up to 56px), saving blur fill-rate on modals.
            let pad_logical = if need_blur {
                spec.shadow_pad.min(38.0).max(32.0)
            } else {
                spec.shadow_pad.min(32.0).max(24.0)
            };
            let pad_phys = (pad_logical * dpi).ceil();
            let req_x0 = (read_x - pad_phys).floor().clamp(0.0, read_w as f32) as i32;
            let req_y0_top = (read_y - pad_phys).floor().clamp(0.0, read_h as f32) as i32;
            let req_x1 = (read_x + w + pad_phys).ceil().clamp(0.0, read_w as f32) as i32;
            let req_y1_top = (read_y + h + pad_phys).ceil().clamp(0.0, read_h as f32) as i32;
            let req_w = (req_x1 - req_x0).max(0) as u32;
            let req_h = (req_y1_top - req_y0_top).max(0) as u32;
            if req_w == 0 || req_h == 0 {
                return Ok(());
            }
            let req_gl_y0 = read_h - req_y1_top;
            let req_gl_y1 = req_gl_y0 + req_h as i32;
            if use_cache_slot == 2 {
                if let Some((k, cx, cy, cw, ch, _, _)) = self.overlay_cache.valid_key {
                    if k == spec.backdrop_cache_key
                        && cx <= req_x0
                        && cy <= req_gl_y0
                        && cx + cw as i32 >= req_x1
                        && cy + ch as i32 >= req_gl_y1
                    {
                        (cx, cy, cw, ch)
                    } else {
                        let slide_pad = (28.0 * dpi).ceil() as i32;
                        let ex_y0_top = (req_y0_top - slide_pad).max(0);
                        let ex_y1_top = (req_y1_top + slide_pad).min(read_h);
                        (req_x0, read_h - ex_y1_top, req_w, (ex_y1_top - ex_y0_top).max(1) as u32)
                    }
                } else {
                    let slide_pad = (28.0 * dpi).ceil() as i32;
                    let ex_y0_top = (req_y0_top - slide_pad).max(0);
                    let ex_y1_top = (req_y1_top + slide_pad).min(read_h);
                    (req_x0, read_h - ex_y1_top, req_w, (ex_y1_top - ex_y0_top).max(1) as u32)
                }
            } else {
                (req_x0, req_gl_y0, req_w, req_h)
            }
        };
        if use_cache_slot == 2 {
            self.used_overlay_this_frame = true;
        }

        if spec.measure_gpu_time && self.active_query.is_none() {
            if let Some(slot) = self.queries.iter().position(|(_, busy)| !*busy) {
                self.gl.begin_query(glow::TIME_ELAPSED, self.queries[slot].0);
                self.active_query = Some(slot);
            }
        }

        // Disable tests common to capture/blur/draw up front.
        self.gl.disable(glow::SCISSOR_TEST);
        self.gl.disable(glow::CULL_FACE);
        self.gl.disable(glow::DEPTH_TEST);
        self.gl.disable(glow::STENCIL_TEST);
        self.gl.bind_vertex_array(Some(self.vao));

        let mut fallback_mode = 0i32;
        let (src_tex, src_alloc, blur_tex, blur_valid, blur_alloc) = if use_cache_slot != 0 {
            let cache_ref = if use_cache_slot == 1 {
                &self.wp_cache
            } else {
                &self.overlay_cache
            };
            let exact_src_match = matches!(
                cache_ref.valid_key,
                Some((k, cx, cy, cw, ch, _, _))
                    if k == spec.backdrop_cache_key
                        && cx == cap_x0
                        && cy == gl_cap_y0
                        && cw == cap_w
                        && ch == cap_h
            );
            let exact_blur_match = exact_src_match
                && (!need_blur
                    || matches!(
                        cache_ref.valid_key,
                        Some((_, _, _, _, _, q, bk)) if q == spec.quality && bk == blur_key
                    ));

            if exact_blur_match {
                let c = if use_cache_slot == 1 {
                    &self.wp_cache
                } else {
                    &self.overlay_cache
                };
                if need_blur {
                    (c.source_tex, c.source_alloc, c.blur_tex, c.blur_valid, c.blur_alloc)
                } else {
                    (c.source_tex, c.source_alloc, c.source_tex, (cap_w, cap_h), c.source_alloc)
                }
            } else {
                // Allocate ONLY DPI-normalized blur scratch textures (never wasted capture_tex or blur_up1!).
                let d1 = blur_d1_dims(cap_w, cap_h, dpi);
                let d2 = (((d1.0 + 1) / 2).max(2), ((d1.1 + 1) / 2).max(2));
                if need_blur && spec.quality == 2 {
                    self.ensure_blur_scratch(d1, d2, false);
                }
                let cache = if use_cache_slot == 1 {
                    &mut self.wp_cache
                } else {
                    &mut self.overlay_cache
                };
                if cap_w > cache.source_alloc.0 || cap_h > cache.source_alloc.1 {
                    let aw = round_up_64(cap_w.max(cache.source_alloc.0));
                    let ah = round_up_64(cap_h.max(cache.source_alloc.1));
                    self.gl.active_texture(glow::TEXTURE0);
                    self.gl.bind_texture(glow::TEXTURE_2D, Some(cache.source_tex));
                    self.gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        glow::RGBA8 as i32,
                        aw as i32,
                        ah as i32,
                        0,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(None),
                    );
                    cache.source_alloc = (aw, ah);
                }
                self.gl.disable(glow::BLEND);
                let mut capture_ok = true;
                if !exact_src_match {
                    let dst_tex = if use_cache_slot == 1 {
                        self.wp_cache.source_tex
                    } else {
                        self.overlay_cache.source_tex
                    };
                    if self
                        .blit_capture_subrect(
                            read_fbo, read_view, dst_tex, cap_x0, gl_cap_y0, cap_w, cap_h,
                        )
                        .is_err()
                    {
                        capture_ok = false;
                    }
                }
                let cache = if use_cache_slot == 1 {
                    &mut self.wp_cache
                } else {
                    &mut self.overlay_cache
                };

                if !capture_ok {
                    // Never leave stale or unwritten pixels marked valid in cache; draw contrast-safe
                    // fallback panel matching active ink polarity and signal host app to drop inline glass.
                    cache.valid_key = None;
                    CAPTURE_FAILED.store(true, Ordering::Relaxed);
                    fallback_mode = if spec.ink_is_light { 2 } else { 1 };
                    #[cfg(debug_assertions)]
                    if std::env::var_os("PORTCANVAS_INJECT_CAPTURE_FAIL").is_some() {
                        eprintln!(
                            "[inject-capture-fail] cache_slot={} rect=({:.0},{:.0},{:.0}x{:.0}) ink_is_light={} fallback_mode={}",
                            spec.cache_slot,
                            spec.rect_phys[0],
                            spec.rect_phys[1],
                            spec.rect_phys[2],
                            spec.rect_phys[3],
                            spec.ink_is_light,
                            fallback_mode,
                        );
                    }
                    let safe_alloc = (cache.source_alloc.0.max(1), cache.source_alloc.1.max(1));
                    (
                        cache.source_tex,
                        safe_alloc,
                        cache.source_tex,
                        (cap_w, cap_h),
                        safe_alloc,
                    )
                } else if need_blur {
                    let out_dim = if spec.quality == 2 || wp_shallow_blur { d1 } else { d2 };
                    if out_dim.0 > cache.blur_alloc.0 || out_dim.1 > cache.blur_alloc.1 {
                        let aw = round_up_64(out_dim.0.max(cache.blur_alloc.0));
                        let ah = round_up_64(out_dim.1.max(cache.blur_alloc.1));
                        self.gl.active_texture(glow::TEXTURE0);
                        self.gl.bind_texture(glow::TEXTURE_2D, Some(cache.blur_tex));
                        self.gl.tex_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            glow::RGBA8 as i32,
                            aw as i32,
                            ah as i32,
                            0,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelUnpackData::Slice(None),
                        );
                        cache.blur_alloc = (aw, ah);
                    }
                    self.gl
                        .bind_framebuffer(glow::FRAMEBUFFER, Some(self.scratch_fbo));
                    self.gl.use_program(Some(self.prog_blur));
                    let stride_s = (0.5 * (cap_w as f32 / d1.0.max(1) as f32)).max(0.75);
                    if spec.backdrop_kind == 0 {
                        // True progressive-radius single optical blur for workbench wallpaper:
                        // - 1%..45% (`wp_shallow_blur`): tight half-res `d1` 9-tap Gaussian (NO 1/4-res
                        //   giant halo; ~2.1px clean optical frost at 30%, ZERO Orton double-vision!).
                        // - 45%..100%: C0-continuous 3-pass `d1 -> d2 -> d1` ramp (~2.7px -> ~6.7px).
                        if wp_shallow_blur {
                            let t = (eff_opacity / 0.45).clamp(0.0, 1.0);
                            if spec.quality == 2 {
                                let k1 = (0.45 + 0.80 * t) * stride_s;
                                let k2 = 0.15 + 1.35 * t;
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    cache.source_tex,
                                    (cap_w, cap_h),
                                    cache.source_alloc,
                                    self.blur_down1,
                                    d1,
                                    0,
                                    k1,
                                );
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    self.blur_down1,
                                    d1,
                                    self.blur_d1_alloc,
                                    cache.blur_tex,
                                    d1,
                                    2,
                                    k2,
                                );
                                self.stats.frame_blur_passes += 2;
                                self.stats.total_blur_passes += 2;
                            } else {
                                let k1_bal = (0.50 + 0.95 * t) * stride_s;
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    cache.source_tex,
                                    (cap_w, cap_h),
                                    cache.source_alloc,
                                    cache.blur_tex,
                                    d1,
                                    2,
                                    k1_bal,
                                );
                                self.stats.frame_blur_passes += 1;
                                self.stats.total_blur_passes += 1;
                            }
                        } else {
                            let s = ((eff_opacity - 0.45) / 0.55).clamp(0.0, 1.0);
                            if spec.quality == 2 {
                                let k_d1 = (1.25 + 0.35 * s) * stride_s;
                                let k_d2 = 0.48 + 1.12 * s;
                                let k_u1 = 0.60 + 1.45 * s;
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    cache.source_tex,
                                    (cap_w, cap_h),
                                    cache.source_alloc,
                                    self.blur_down1,
                                    d1,
                                    0,
                                    k_d1,
                                );
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    self.blur_down1,
                                    d1,
                                    self.blur_d1_alloc,
                                    self.blur_down2,
                                    d2,
                                    0,
                                    k_d2,
                                );
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    self.blur_down2,
                                    d2,
                                    self.blur_d2_alloc,
                                    cache.blur_tex,
                                    d1,
                                    2,
                                    k_u1,
                                );
                                self.stats.frame_blur_passes += 3;
                                self.stats.total_blur_passes += 3;
                            } else {
                                let k_bal = (0.95 + 0.95 * s) * stride_s;
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    cache.source_tex,
                                    (cap_w, cap_h),
                                    cache.source_alloc,
                                    cache.blur_tex,
                                    d2,
                                    2,
                                    k_bal,
                                );
                                self.stats.frame_blur_passes += 1;
                                self.stats.total_blur_passes += 1;
                            }
                        }
                    } else {
                        let is_ui_card = spec.surface_mode != 0;
                        let (k_d1, k_d2, k_u1, k_bal) = if is_ui_card {
                            (1.35_f32, 1.85_f32, 1.85_f32, 1.75_f32)
                        } else {
                            (1.25_f32, 1.65_f32, 1.65_f32, 1.5_f32)
                        };
                        if spec.quality == 2 {
                            Self::run_blur_pass(
                                &self.gl,
                                &self.u_blur,
                                cache.source_tex,
                                (cap_w, cap_h),
                                cache.source_alloc,
                                self.blur_down1,
                                d1,
                                0,
                                k_d1,
                            );
                            Self::run_blur_pass(
                                &self.gl,
                                &self.u_blur,
                                self.blur_down1,
                                d1,
                                self.blur_d1_alloc,
                                self.blur_down2,
                                d2,
                                0,
                                k_d2,
                            );
                            Self::run_blur_pass(
                                &self.gl,
                                &self.u_blur,
                                self.blur_down2,
                                d2,
                                self.blur_d2_alloc,
                                cache.blur_tex,
                                d1,
                                1,
                                k_u1,
                            );
                            self.stats.frame_blur_passes += 3;
                            self.stats.total_blur_passes += 3;
                        } else {
                            Self::run_blur_pass(
                                &self.gl,
                                &self.u_blur,
                                cache.source_tex,
                                (cap_w, cap_h),
                                cache.source_alloc,
                                cache.blur_tex,
                                d2,
                                0,
                                k_bal,
                            );
                            self.stats.frame_blur_passes += 1;
                            self.stats.total_blur_passes += 1;
                        }
                    }
                    cache.blur_valid = out_dim;
                    cache.valid_key = Some((
                        spec.backdrop_cache_key,
                        cap_x0,
                        gl_cap_y0,
                        cap_w,
                        cap_h,
                        spec.quality,
                        blur_key,
                    ));
                    (
                        cache.source_tex,
                        cache.source_alloc,
                        cache.blur_tex,
                        cache.blur_valid,
                        cache.blur_alloc,
                    )
                } else {
                    cache.valid_key = Some((
                        spec.backdrop_cache_key,
                        cap_x0,
                        gl_cap_y0,
                        cap_w,
                        cap_h,
                        spec.quality,
                        0,
                    ));
                    (
                        cache.source_tex,
                        cache.source_alloc,
                        cache.source_tex,
                        (cap_w, cap_h),
                        cache.source_alloc,
                    )
                }
            }
        } else {
            if cap_w > 512 || cap_h > 512 {
                self.used_large_live_this_frame = true;
            }
            self.ensure_capture_tex(cap_w, cap_h);
            let (d1, d2) = if need_blur {
                let d1 = blur_d1_dims(cap_w, cap_h, dpi);
                let d2 = (((d1.0 + 1) / 2).max(2), ((d1.1 + 1) / 2).max(2));
                self.ensure_blur_scratch(d1, d2, spec.quality == 2);
                (d1, d2)
            } else {
                ((0, 0), (0, 0))
            };

            // 1. Live GPU-only VRAM sub-rect capture (desktop GL + GLES 3.0 MSAA spec-compliant).
            self.gl.disable(glow::BLEND);
            let dst_tex = self.capture_tex;
            if self
                .blit_capture_subrect(
                    read_fbo, read_view, dst_tex, cap_x0, gl_cap_y0, cap_w, cap_h,
                )
                .is_err()
            {
                CAPTURE_FAILED.store(true, Ordering::Relaxed);
                fallback_mode = if spec.ink_is_light { 2 } else { 1 };
                #[cfg(debug_assertions)]
                if std::env::var_os("PORTCANVAS_INJECT_CAPTURE_FAIL").is_some() {
                    eprintln!(
                        "[inject-capture-fail] cache_slot=0 rect=({:.0},{:.0},{:.0}x{:.0}) ink_is_light={} fallback_mode={}",
                        spec.rect_phys[0],
                        spec.rect_phys[1],
                        spec.rect_phys[2],
                        spec.rect_phys[3],
                        spec.ink_is_light,
                        fallback_mode,
                    );
                }
                let safe_alloc = (self.capture_alloc.0.max(1), self.capture_alloc.1.max(1));
                (
                    self.capture_tex,
                    safe_alloc,
                    self.capture_tex,
                    (cap_w, cap_h),
                    safe_alloc,
                )
            } else {
                // 2. Local sub-rect blur pyramid (only when this surface needs blur!).
                let (bt, bv, ba) = if need_blur {
                    self.gl
                        .bind_framebuffer(glow::FRAMEBUFFER, Some(self.scratch_fbo));
                    self.gl.use_program(Some(self.prog_blur));
                    let stride_s = (0.5 * (cap_w as f32 / d1.0.max(1) as f32)).max(0.75);
                    if spec.backdrop_kind == 0 {
                        if wp_shallow_blur {
                            let t = (eff_opacity / 0.45).clamp(0.0, 1.0);
                            if spec.quality == 2 {
                                let k1 = (0.45 + 0.80 * t) * stride_s;
                                let k2 = 0.15 + 1.35 * t;
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    self.capture_tex,
                                    (cap_w, cap_h),
                                    self.capture_alloc,
                                    self.blur_down1,
                                    d1,
                                    0,
                                    k1,
                                );
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    self.blur_down1,
                                    d1,
                                    self.blur_d1_alloc,
                                    self.blur_up1,
                                    d1,
                                    2,
                                    k2,
                                );
                                self.stats.frame_blur_passes += 2;
                                self.stats.total_blur_passes += 2;
                                (self.blur_up1, d1, self.blur_up1_alloc)
                            } else {
                                let k1_bal = (0.50 + 0.95 * t) * stride_s;
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    self.capture_tex,
                                    (cap_w, cap_h),
                                    self.capture_alloc,
                                    self.blur_down1,
                                    d1,
                                    2,
                                    k1_bal,
                                );
                                self.stats.frame_blur_passes += 1;
                                self.stats.total_blur_passes += 1;
                                (self.blur_down1, d1, self.blur_d1_alloc)
                            }
                        } else {
                            let s = ((eff_opacity - 0.45) / 0.55).clamp(0.0, 1.0);
                            if spec.quality == 2 {
                                let k_d1 = (1.25 + 0.35 * s) * stride_s;
                                let k_d2 = 0.48 + 1.12 * s;
                                let k_u1 = 0.60 + 1.45 * s;
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    self.capture_tex,
                                    (cap_w, cap_h),
                                    self.capture_alloc,
                                    self.blur_down1,
                                    d1,
                                    0,
                                    k_d1,
                                );
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    self.blur_down1,
                                    d1,
                                    self.blur_d1_alloc,
                                    self.blur_down2,
                                    d2,
                                    0,
                                    k_d2,
                                );
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    self.blur_down2,
                                    d2,
                                    self.blur_d2_alloc,
                                    self.blur_up1,
                                    d1,
                                    2,
                                    k_u1,
                                );
                                self.stats.frame_blur_passes += 3;
                                self.stats.total_blur_passes += 3;
                                (self.blur_up1, d1, self.blur_up1_alloc)
                            } else {
                                let k_bal = (0.95 + 0.95 * s) * stride_s;
                                Self::run_blur_pass(
                                    &self.gl,
                                    &self.u_blur,
                                    self.capture_tex,
                                    (cap_w, cap_h),
                                    self.capture_alloc,
                                    self.blur_down2,
                                    d2,
                                    2,
                                    k_bal,
                                );
                                self.stats.frame_blur_passes += 1;
                                self.stats.total_blur_passes += 1;
                                (self.blur_down2, d2, self.blur_d2_alloc)
                            }
                        }
                    } else {
                        let is_ui_card = spec.surface_mode != 0;
                        let (k_d1, k_d2, k_u1, k_bal) = if is_ui_card {
                            (1.35_f32, 1.85_f32, 1.85_f32, 1.75_f32)
                        } else {
                            (1.25_f32, 1.65_f32, 1.65_f32, 1.5_f32)
                        };
                        if spec.quality == 2 {
                            Self::run_blur_pass(
                                &self.gl,
                                &self.u_blur,
                                self.capture_tex,
                                (cap_w, cap_h),
                                self.capture_alloc,
                                self.blur_down1,
                                d1,
                                0,
                                k_d1,
                            );
                            Self::run_blur_pass(
                                &self.gl,
                                &self.u_blur,
                                self.blur_down1,
                                d1,
                                self.blur_d1_alloc,
                                self.blur_down2,
                                d2,
                                0,
                                k_d2,
                            );
                            Self::run_blur_pass(
                                &self.gl,
                                &self.u_blur,
                                self.blur_down2,
                                d2,
                                self.blur_d2_alloc,
                                self.blur_up1,
                                d1,
                                1,
                                k_u1,
                            );
                            self.stats.frame_blur_passes += 3;
                            self.stats.total_blur_passes += 3;
                            (self.blur_up1, d1, self.blur_up1_alloc)
                        } else {
                            Self::run_blur_pass(
                                &self.gl,
                                &self.u_blur,
                                self.capture_tex,
                                (cap_w, cap_h),
                                self.capture_alloc,
                                self.blur_down2,
                                d2,
                                0,
                                k_bal,
                            );
                            self.stats.frame_blur_passes += 1;
                            self.stats.total_blur_passes += 1;
                            (self.blur_down2, d2, self.blur_d2_alloc)
                        }
                    }
                } else {
                    (self.capture_tex, (cap_w, cap_h), self.capture_alloc)
                };
                (self.capture_tex, self.capture_alloc, bt, bv, ba)
            }
        };

        // 3. Composite physical Liquid Glass + exact outer shadow directly onto active_fbo!
        // Clamp draw rect to the visible viewport so off-screen margins / sliding drawers never waste fill!
        let sh_phys = (spec.shadow_pad * dpi).ceil();
        let draw_x0 = (x - sh_phys).floor().clamp(0.0, view_w as f32) as i32;
        let draw_y0_top = (y - sh_phys).floor().clamp(0.0, view_h as f32) as i32;
        let draw_x1 = (x + w + sh_phys).ceil().clamp(0.0, view_w as f32) as i32;
        let draw_y1_top = (y + h + sh_phys).ceil().clamp(0.0, view_h as f32) as i32;
        let draw_w = draw_x1 - draw_x0;
        let draw_h = draw_y1_top - draw_y0_top;
        if draw_w <= 0 || draw_h <= 0 {
            return Ok(());
        }
        let gl_draw_y0 = view_h - draw_y1_top;

        self.gl.bind_framebuffer(glow::FRAMEBUFFER, active_fbo);
        self.gl.viewport(draw_x0, gl_draw_y0, draw_w, draw_h);
        if let Some([cx, cy, cw, ch]) = spec.clip_phys {
            let sx = cx.floor().clamp(0.0, view_w as f32) as i32;
            let sy_top = cy.floor().clamp(0.0, view_h as f32) as i32;
            let sy_bot = (cy + ch).ceil().clamp(0.0, view_h as f32) as i32;
            let sw = ((cx + cw).ceil().clamp(0.0, view_w as f32) as i32 - sx).max(0);
            let sh = (sy_bot - sy_top).max(0);
            self.gl.enable(glow::SCISSOR_TEST);
            self.gl.scissor(sx, view_h - sy_bot, sw, sh);
        } else {
            self.gl.disable(glow::SCISSOR_TEST);
        }

        self.gl.enable(glow::BLEND);
        self.gl
            .blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);

        let (program, u) = if spec.legacy_v086 && fallback_mode == 0 {
            if self.prog_legacy.is_none() {
                let p = link_program(&self.gl, GLASS_LEGACY_FRAG)?;
                self.u_legacy = Some(cache_glass_uniforms(&self.gl, p));
                self.prog_legacy = Some(p);
            }
            (self.prog_legacy.unwrap(), self.u_legacy.as_ref().unwrap())
        } else {
            (self.prog_v2, &self.u_v2)
        };
        self.gl.use_program(Some(program));

        self.gl.active_texture(glow::TEXTURE0);
        self.gl.bind_texture(glow::TEXTURE_2D, Some(src_tex));
        self.gl.uniform_1_i32(u.source.as_ref(), 0);

        if !spec.legacy_v086 || fallback_mode != 0 {
            self.gl.active_texture(glow::TEXTURE1);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(blur_tex));
            self.gl.uniform_1_i32(u.blurred.as_ref(), 1);
            self.gl.uniform_1_i32(u.fallback_mode.as_ref(), fallback_mode);
            self.gl
                .uniform_2_f32(u.blur_valid.as_ref(), blur_valid.0 as f32, blur_valid.1 as f32);
            self.gl
                .uniform_2_f32(u.blur_alloc.as_ref(), blur_alloc.0 as f32, blur_alloc.1 as f32);
            self.gl.uniform_1_f32(u.shadow_pad.as_ref(), spec.shadow_pad);
            self.gl
                .uniform_1_f32(u.shadow_elevation.as_ref(), spec.shadow_elevation);
            self.gl
                .uniform_1_i32(u.backdrop_kind.as_ref(), spec.backdrop_kind);
            self.gl
                .uniform_1_i32(u.is_card.as_ref(), if spec.surface_mode != 0 { 1 } else { 0 });
            self.gl.uniform_1_i32(
                u.blur_valid_flag.as_ref(),
                if need_blur && fallback_mode == 0 { 1 } else { 0 },
            );
            self.gl.uniform_1_i32(
                u.ink_light.as_ref(),
                if spec.ink_is_light { 1 } else { 0 },
            );
            self.gl
                .uniform_1_f32(u.press_boost.as_ref(), spec.press_boost);
            self.gl
                .uniform_1_f32(u.clarity_morph.as_ref(), spec.clarity_morph);
            self.gl
                .uniform_1_f32(u.dispersion.as_ref(), spec.dispersion);
            if let Some([lcx, lcy, cw, ch, cr, ca]) = spec.cutout_local {
                let cut_cx_gl = x + lcx * dpi;
                let cut_cy_gl = view_h as f32 - (y + lcy * dpi);
                self.gl
                    .uniform_2_f32(u.cutout_center_gl.as_ref(), cut_cx_gl, cut_cy_gl);
                self.gl.uniform_2_f32(u.cutout_size.as_ref(), cw, ch);
                self.gl.uniform_1_f32(u.cutout_radius.as_ref(), cr);
                self.gl.uniform_1_f32(u.cutout_alpha.as_ref(), ca);
            } else {
                self.gl.uniform_1_f32(u.cutout_alpha.as_ref(), 0.0);
            }
        }

        let cx_gl = x + w * 0.5;
        let cy_gl = view_h as f32 - (y + h * 0.5);
        // Map draw-target GL frag coords cleanly into capture_tex coords (exact even when reading
        // from a parent screen FBO while drawing inside an offscreen opacity layer FBO!).
        let cap_origin_draw_x = cap_x0 as f32 - read_dx;
        let cap_origin_draw_y = gl_cap_y0 as f32 + (view_h - read_h) as f32 + read_dy;
        self.gl.uniform_2_f32(u.widget_center_gl.as_ref(), cx_gl, cy_gl);
        self.gl
            .uniform_2_f32(u.cap_origin_gl.as_ref(), cap_origin_draw_x, cap_origin_draw_y);
        self.gl
            .uniform_2_f32(u.cap_valid.as_ref(), cap_w as f32, cap_h as f32);
        self.gl.uniform_2_f32(
            u.cap_alloc.as_ref(),
            src_alloc.0 as f32,
            src_alloc.1 as f32,
        );
        self.gl.uniform_2_f32(
            u.surface_size.as_ref(),
            spec.logical_size[0],
            spec.logical_size[1],
        );
        self.gl
            .uniform_1_f32(u.corner_radius.as_ref(), spec.corner_radius);
        self.gl.uniform_1_f32(u.dpi_scale.as_ref(), dpi);
        self.gl.uniform_3_f32_slice(u.tint.as_ref(), &spec.tint);
        self.gl.uniform_1_i32(u.quality.as_ref(), spec.quality);
        self.gl
            .uniform_1_f32(u.opacity.as_ref(), spec.opacity.clamp(0.0, 1.0));
        self.gl
            .uniform_1_f32(u.global_alpha.as_ref(), spec.global_alpha.clamp(0.0, 1.0));

        self.gl.draw_arrays(glow::TRIANGLES, 0, 3);
        self.stats.frame_surface_passes += 1;
        self.stats.total_surface_passes += 1;
        self.stats.frame_draw_pixels += (draw_w as u64) * (draw_h as u64);

        Ok(())
    }

    pub unsafe fn destroy(self) {
        for (q, _) in self.queries {
            self.gl.delete_query(q);
        }
        if let Some(fbo) = self.msaa_resolve_fbo {
            self.gl.delete_framebuffer(fbo);
        }
        if let Some(rbo) = self.msaa_resolve_rbo {
            self.gl.delete_renderbuffer(rbo);
        }
        self.gl.delete_framebuffer(self.scratch_fbo);
        self.gl.delete_texture(self.capture_tex);
        self.gl.delete_texture(self.blur_down1);
        self.gl.delete_texture(self.blur_down2);
        self.gl.delete_texture(self.blur_up1);
        self.gl.delete_texture(self.wp_cache.source_tex);
        self.gl.delete_texture(self.wp_cache.blur_tex);
        self.gl.delete_texture(self.overlay_cache.source_tex);
        self.gl.delete_texture(self.overlay_cache.blur_tex);
        self.gl.delete_vertex_array(self.vao);
        self.gl.delete_program(self.prog_blur);
        if let Some(p) = self.prog_legacy {
            self.gl.delete_program(p);
        }
        self.gl.delete_program(self.prog_v2);
    }
}

#[cfg(test)]
mod tests {
    use super::blur_d1_dims;

    fn glass_shadow_cdf(d_layer: f32, sigma: f32) -> f32 {
        let u = (d_layer / sigma.max(0.5)).clamp(-6.0, 6.0);
        0.5 * (1.0 - (u * (0.79788456 + 0.0356774 * u * u)).tanh())
    }

    fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
        let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    fn eval_bottom_shadow_alpha(
        dist_below: f32,
        elevation: f32,
        shadow_pad: f32,
        min_hs: f32,
        dark: bool,
        opacity: f32,
    ) -> f32 {
        if shadow_pad <= 0.5 || elevation <= 0.01 {
            return 0.0;
        }
        let e = elevation.clamp(0.0, 4.0);
        let e_scale = smoothstep(0.0, 1.0, e);
        let t = ((e - 1.0) / 2.8).clamp(0.0, 1.0);
        let t_key = t.powf(1.15);
        let t_amb = t.powf(1.20);
        let size_s = (min_hs / 22.0).clamp(0.48, 1.0);
        let y1 = 0.8 + (2.0 - 0.8) * t;
        let in1 = (0.6 + (0.25 - 0.6) * t).min(min_hs * 0.12);
        let s1 = 1.8 + (3.0 - 1.8) * t;
        let d1 = dist_below - y1 + in1;

        let y2 = (3.5 + (12.0 - 3.5) * t_key) * size_s;
        let in2 = (2.6 + (5.5 - 2.6) * t).min(min_hs * 0.24);
        let s2 = (5.8 + (14.5 - 5.8) * t_key) * (0.75 + 0.25 * size_s);
        let d2 = dist_below - y2 + in2;

        let y3 = (8.0 + (22.0 - 8.0) * t_amb) * size_s;
        let in3 = (4.8 + (10.5 - 4.8) * t).min(min_hs * 0.36);
        let s3 = (11.0 + (22.0 - 11.0) * t_key) * (0.70 + 0.30 * size_s);
        let d3 = dist_below - y3 + in3;

        let edge_fade = 1.0 - smoothstep(shadow_pad * 0.80, shadow_pad, dist_below.max(0.0));
        let glass_mod = 0.84 + 0.16 * smoothstep(0.0, 0.75, opacity);
        let env_scale = glass_mod * e_scale * edge_fade;

        let w1 = if dark { 0.20 + 0.13 * t } else { 0.068 + 0.057 * t };
        let w2 = if dark { 0.22 + 0.16 * t } else { 0.082 + 0.076 * t };
        let w3 = if dark { 0.14 + 0.14 * t } else { 0.055 + 0.067 * t };

        let a1 = glass_shadow_cdf(d1, s1) * w1 * env_scale;
        let a2 = glass_shadow_cdf(d2, s2) * w2 * env_scale;
        let a3 = glass_shadow_cdf(d3, s3) * w3 * env_scale;
        let a23 = a2 + (1.0 - a2) * a3;
        a1 + (1.0 - a1) * a23
    }

    #[test]
    fn analytical_shadow_cdf_matches_gaussian_reference() {
        assert!((glass_shadow_cdf(0.0, 5.0) - 0.5).abs() < 1e-4);
        assert!((glass_shadow_cdf(5.0, 5.0) - 0.1587).abs() < 0.002);
        assert!((glass_shadow_cdf(-5.0, 5.0) - 0.8413).abs() < 0.002);
        assert!(glass_shadow_cdf(15.0, 5.0) < 0.002);
        assert!(glass_shadow_cdf(1000.0, 5.0).is_finite());
    }

    #[test]
    fn multi_layer_shadow_hierarchy_is_strictly_ordered_and_unclipped() {
        let tiers = [
            (0.0f32, 0.0f32),  // L0 inset
            (1.0, 24.0),       // L1 base shell
            (1.6, 22.0),       // L2 active crystal
            (2.4, 32.0),       // L3 floating dock
            (2.8, 36.0),       // L3+ popover/menu/tooltip
            (3.8, 56.0),       // L4 top-level modal
        ];
        for dark in [false, true] {
            let near_alphas: Vec<f32> = tiers
                .iter()
                .map(|&(e, pad)| eval_bottom_shadow_alpha(1.0, e, pad, 160.0, dark, 0.5))
                .collect();
            for pair in near_alphas.windows(2) {
                assert!(
                    pair[1] > pair[0],
                    "expected strict elevation ordering (dark={dark}): {near_alphas:?}"
                );
            }
            // Boundary feather must guarantee zero visible seam at shadow_pad.
            for &(e, pad) in &tiers[1..] {
                let at_edge = eval_bottom_shadow_alpha(pad, e, pad, 160.0, dark, 0.5);
                assert!(at_edge < 1e-5, "shadow clipped at pad={pad}: {at_edge}");
                let pre_edge = eval_bottom_shadow_alpha(pad * 0.92, e, pad, 160.0, dark, 0.5);
                assert!(pre_edge < 0.02, "abrupt fade before pad={pad}: {pre_edge}");
            }
        }
    }

    #[test]
    fn blur_d1_caps_long_edge_to_640() {
        assert_eq!(blur_d1_dims(2560, 1440, 1.0), (640, 360));
        assert_eq!(blur_d1_dims(1920, 1080, 1.5), (640, 360));
        assert_eq!(blur_d1_dims(800, 600, 1.0), (400, 300));
    }

    #[test]
    fn v230_card_and_workbench_tint_curves_match_spec() {
        let compute_tint = |opacity: f32, dark: bool, is_card: bool| -> f32 {
            let a = opacity.clamp(0.0, 1.0) * if is_card { 0.50 } else { 1.0 };
            if is_card {
                let anchor = if dark { 0.62 } else { 0.58 };
                let end_t = if dark { 0.92 } else { 0.91 };
                let slope_t = (end_t - anchor) / 0.70;
                if a >= 0.30 {
                    anchor + (a - 0.30) * slope_t
                } else {
                    let f = a / 0.30;
                    anchor * f + (anchor - 0.30 * slope_t) * f * (1.0 - f)
                }
            } else if dark {
                let p = if a > 0.0001 { a.powf(1.12) } else { 0.0 };
                (0.06 + 0.74 * p + 0.30 * a * (1.0 - a)).min(0.84)
            } else {
                let p = if a > 0.0001 { a.powf(1.25) } else { 0.0 };
                0.04 + 0.70 * p
            }
        };
        // Fixed 50% card material-control tier (a = 0.25) -> 0.5442 light / 0.5849 dark.
        assert!((compute_tint(0.50, false, true) - 0.5442).abs() < 0.0005);
        assert!((compute_tint(0.50, true, true) - 0.5849).abs() < 0.0005);
        // 60% card slider hits 0.30 optical anchor -> 0.58 light / 0.62 dark.
        assert!((compute_tint(0.60, false, true) - 0.58).abs() < 1e-5);
        assert!((compute_tint(0.60, true, true) - 0.62).abs() < 1e-5);
        // 0% card stays crystal clear (0.0); workbench endpoints match v2.3.0 spec.
        assert_eq!(compute_tint(0.0, false, true), 0.0);
        assert_eq!(compute_tint(0.0, true, true), 0.0);
        assert!((compute_tint(0.0, false, false) - 0.04).abs() < 1e-5);
        assert!((compute_tint(1.0, false, false) - 0.74).abs() < 1e-5);
        assert!((compute_tint(0.0, true, false) - 0.06).abs() < 1e-5);
        assert!((compute_tint(1.0, true, false) - 0.80).abs() < 1e-5);
    }
}
