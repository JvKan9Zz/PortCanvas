//! Shared PortCanvas v0.9.0 Liquid Glass Physics & Linear-sRGB Adaptive Luminance Engine.
//!
//! 1. `FluidAxis`: Authentic Apple iOS 26/27 Two-Endpoint Coupled Jelly Capsule Physics:
//!    - Leading edge tracks pointer almost 1:1 while trailing edge chases via an underdamped
//!      liquid spring -> fast drags stretch sleek & long; pauses/braking/turnarounds/wall-hits
//!      compress along the slide axis and pop cross-axis thickness tall & round.
//!    - Press-hold glide: pressing anywhere in the track glides smoothly to the held pointer and
//!      stays active/swollen while held; releasing commits the destination & starts the continuous
//!      settle back to exact resting inset bounds, returning `false` at rest (0% idle CPU).
//! 2. `FluidDroplet2D`: 2D instant-follow liquid droplet with volume-preserving 2D jelly bounce.
//! 3. `detect_surface_is_dark_*`: < 1 us CPU-side 6x4 linear-sRGB (`c^2.2`) dual-threshold
//!    luminance detector (`eff_mean > 0.50 && bright_frac >= 0.65`) matching `liquid_glass.rs`'s
//!    smooth 0%..100% optical tint curve. Zero GPU readback.

use crate::glass_model::{project, Rect};
use std::time::Instant;

#[inline]
pub fn smoothstep01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Exact analytical damped harmonic spring state (Liquid Glass UI v2.3.0).
#[derive(Clone, Copy, Debug, Default)]
pub struct SpringState {
    pub x: f32,
    pub v: f32,
}

/// Exact closed-form damped spring integrator (`zeta >= 0.9995` critically damped,
/// underdamped harmonic otherwise). Preserves `(x, v)` cleanly across mid-flight retargets
/// and returns `false` once completely settled so callers stop timers (0.0% idle CPU).
pub fn step_spring(state: &mut SpringState, target: f32, omega: f32, zeta: f32, dt: f32) -> bool {
    let scale = target.abs().max(1.0);
    if !dt.is_finite() || dt <= 0.0 {
        return !((state.x - target).abs() < 5e-4 * scale && state.v.abs() < 5e-3 * scale);
    }
    let dt = dt.clamp(1e-4, 0.05);
    let omega = omega.max(0.01);
    let zeta = zeta.max(0.0);
    let x0 = state.x - target;
    let v0 = state.v;
    if zeta >= 0.9995 {
        let e = (-omega * dt).exp();
        let c2 = v0 + omega * x0;
        state.x = target + (x0 + c2 * dt) * e;
        state.v = (c2 - omega * (x0 + c2 * dt)) * e;
    } else {
        let wd = omega * (1.0 - zeta * zeta).max(1e-6).sqrt();
        let e = (-zeta * omega * dt).exp();
        let b = (v0 + zeta * omega * x0) / wd;
        let (sin, cos) = (wd * dt).sin_cos();
        state.x = target + e * (x0 * cos + b * sin);
        state.v = e * ((b * wd - zeta * omega * x0) * cos - (x0 * wd + zeta * omega * b) * sin);
    }
    if (state.x - target).abs() < 5e-4 * scale && state.v.abs() < 5e-3 * scale {
        state.x = target;
        state.v = 0.0;
        return false;
    }
    true
}

/// Smooth iOS-style rubber-band resistance beyond bounds (`0 < resistance < 1`).
#[inline]
pub fn rubber_band(offset: f32, limit: f32, resistance: f32) -> f32 {
    if !offset.is_finite() || !limit.is_finite() || !resistance.is_finite() || limit <= 0.0 || resistance <= 0.0 {
        return 0.0;
    }
    let sign = if offset < 0.0 { -1.0 } else { 1.0 };
    let abs = offset.abs();
    sign * (1.0 - 1.0 / ((abs * resistance) / limit + 1.0)) * limit
}

#[derive(Clone, Debug)]
pub struct FluidAxis {
    rest_len: f32,
    rest_cross: f32,
    hold_len: f32,
    hold_cross: f32,
    min_pos: f32,
    max_pos: f32,

    // Coupled two-endpoint positions & velocities along the slide axis
    edge_lo: f32,
    edge_hi: f32,
    v_lo: f32,
    v_hi: f32,

    // Coupled perpendicular thickness spring (breathes tall on stop/brake, slims on high speed)
    cross_size: f32,
    v_cross: f32,

    // Continuous 0..1 morph progress (0 = static resting pill, 1 = active swollen crystal droplet)
    morph_t: f32,
    target_center: f32,
    pointer_pos: f32,
    prev_pointer: f32,
    grab_offset: f32,
    drag_dir: f32, // +1 moving toward +axis, -1 moving toward -axis
    holding: bool,
    dragging: bool,

    // Click-to-switch / press-glide two-endpoint launch phase
    click_active: bool,
    click_elapsed: f32,
    click_dir: f32,
    settle_secs: f32,
}

impl FluidAxis {
    pub fn new(
        initial_center: f32,
        rest_len: f32,
        rest_cross: f32,
        hold_len: f32,
        hold_cross: f32,
        min_pos: f32,
        max_pos: f32,
    ) -> Self {
        let half = rest_len * 0.5;
        Self {
            rest_len,
            rest_cross,
            hold_len,
            hold_cross,
            min_pos,
            max_pos,
            edge_lo: initial_center - half,
            edge_hi: initial_center + half,
            v_lo: 0.0,
            v_hi: 0.0,
            cross_size: rest_cross,
            v_cross: 0.0,
            morph_t: 0.0,
            target_center: initial_center,
            pointer_pos: initial_center,
            prev_pointer: initial_center,
            grab_offset: 0.0,
            drag_dir: 1.0,
            holding: false,
            dragging: false,
            click_active: false,
            click_elapsed: 0.0,
            click_dir: 1.0,
            settle_secs: 0.285,
        }
    }

    pub fn with_settle_secs(mut self, secs: f32) -> Self {
        self.settle_secs = secs.clamp(0.08, 0.40);
        self
    }

    pub fn center(&self) -> f32 {
        0.5 * (self.edge_lo + self.edge_hi)
    }

    pub fn target_center(&self) -> f32 {
        self.target_center
    }

    pub fn length(&self) -> f32 {
        (self.edge_hi - self.edge_lo).clamp(self.rest_len * 0.78, self.rest_len * 1.60)
    }

    pub fn cross(&self) -> f32 {
        self.cross_size
            .clamp(self.rest_cross, self.hold_cross * 1.12)
    }

    pub fn morph(&self) -> f32 {
        smoothstep01(self.morph_t)
    }

    pub fn is_holding(&self) -> bool {
        self.holding
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    pub fn is_active(&self) -> bool {
        let half = self.rest_len * 0.5;
        self.holding
            || self.dragging
            || self.click_active
            || self.morph_t > 0.0001
            || ((self.target_center - half) - self.edge_lo).abs() >= 0.15
            || ((self.target_center + half) - self.edge_hi).abs() >= 0.15
            || self.v_lo.abs() >= 1.5
            || self.v_hi.abs() >= 1.5
            || (self.rest_cross - self.cross_size).abs() >= 0.15
            || self.v_cross.abs() >= 1.5
    }

    pub fn snap(&mut self, center: f32, morph: f32, len: f32, cross: f32) {
        let clamped = center.clamp(self.min_pos, self.max_pos);
        let half = len * 0.5;
        self.edge_lo = clamped - half;
        self.edge_hi = clamped + half;
        self.v_lo = 0.0;
        self.v_hi = 0.0;
        self.cross_size = cross;
        self.v_cross = 0.0;
        self.morph_t = morph.clamp(0.0, 1.0);
        self.target_center = clamped;
        self.pointer_pos = clamped;
        self.prev_pointer = clamped;
        self.grab_offset = 0.0;
        self.holding = false;
        self.dragging = false;
        self.click_active = false;
    }

    /// Programmatic / keyboard jump (e.g. keyboard tab switch or external page change).
    pub fn click_to(&mut self, dest_center: f32, animated: bool) {
        let dest = dest_center.clamp(self.min_pos, self.max_pos);
        if !animated {
            self.snap(dest, 0.0, self.rest_len, self.rest_cross);
            return;
        }
        let dist = dest - self.center();
        if dist.abs() < 0.5 && !self.is_active() {
            return;
        }
        self.holding = false;
        self.dragging = false;
        self.grab_offset = 0.0;
        self.target_center = dest;
        self.pointer_pos = dest;
        self.prev_pointer = dest;
        if dist.abs() > 10.0 {
            self.click_active = true;
            self.click_elapsed = 0.0;
            self.click_dir = if dist >= 0.0 { 1.0 } else { -1.0 };
            self.drag_dir = self.click_dir;
            self.morph_t = self.morph_t.max(0.42);
        } else {
            self.click_active = false;
        }
    }

    /// Press anywhere in the track:
    /// - Near current bubble: grabs immediately into 1:1 dragging & swells tall-round;
    /// - Elsewhere in track: launches crisp two-endpoint glide straight to the held pointer position
    ///   and STAYS active/crystal-swollen while held (switching into 1:1 drag once arrived or moved!),
    ///   never committing/settling until `release_to()` is called!
    pub fn press_at(&mut self, pointer_pos: f32, grab_radius: f32) -> bool {
        let clamped = pointer_pos.clamp(self.min_pos, self.max_pos);
        self.holding = true;
        self.pointer_pos = clamped;
        self.prev_pointer = clamped;
        let dist = clamped - self.center();
        if dist.abs() < grab_radius {
            self.dragging = true;
            self.click_active = false;
            self.grab_offset = (-dist).clamp(-32.0, 32.0);
            self.target_center = (clamped + self.grab_offset).clamp(self.min_pos, self.max_pos);
            self.morph_t = self.morph_t.max(0.24);
            true
        } else {
            self.dragging = false;
            self.grab_offset = 0.0;
            self.target_center = clamped;
            self.click_active = true;
            self.click_elapsed = 0.0;
            self.click_dir = if dist >= 0.0 { 1.0 } else { -1.0 };
            self.drag_dir = self.click_dir;
            self.morph_t = self.morph_t.max(0.45);
            false
        }
    }

    pub fn move_to(&mut self, pointer_pos: f32) {
        if !self.holding {
            return;
        }
        let clamped = pointer_pos.clamp(self.min_pos, self.max_pos);
        let delta = clamped - self.prev_pointer;
        if delta.abs() > 0.4 {
            self.drag_dir = if delta > 0.0 { 1.0 } else { -1.0 };
        }
        self.prev_pointer = clamped;
        self.pointer_pos = clamped;
        if !self.dragging && (delta.abs() > 2.5 || (clamped - self.center()).abs() < 36.0) {
            self.dragging = true;
            self.click_active = false;
            self.grab_offset = 0.0;
        }
        self.target_center = (clamped + self.grab_offset).clamp(self.min_pos, self.max_pos);
    }

    /// Release pointer: commit the final destination tab center!
    pub fn release_to(&mut self, dest_center: f32) {
        let dest = dest_center.clamp(self.min_pos, self.max_pos);
        self.holding = false;
        self.dragging = false;
        self.grab_offset = 0.0;
        self.target_center = dest;
        let dist = dest - self.center();
        if dist.abs() > 14.0 {
            if !self.click_active {
                self.click_active = true;
                self.click_elapsed = 0.0;
            }
            self.click_dir = if dist >= 0.0 { 1.0 } else { -1.0 };
        } else {
            self.click_active = false;
        }
    }

    pub fn step(&mut self, dt_sec: f32) -> bool {
        let dt = dt_sec.clamp(0.001, 0.033);
        let substeps = 3;
        let h = dt / substeps as f32;

        if self.dragging {
            self.grab_offset *= (-dt * 24.0).exp();
            if self.grab_offset.abs() < 0.1 {
                self.grab_offset = 0.0;
            }
            self.target_center =
                (self.pointer_pos + self.grab_offset).clamp(self.min_pos, self.max_pos);
        }

        let sm = smoothstep01(self.morph_t);
        let base_len = self.rest_len + (self.hold_len - self.rest_len) * sm;
        let half = base_len * 0.5;
        let goal_lo = self.target_center - half;
        let goal_hi = self.target_center + half;

        for _ in 0..substeps {
            let (k_lo, c_lo, k_hi, c_hi) = if self.dragging {
                if self.drag_dir >= 0.0 {
                    (290.0_f32, 21.5_f32, 2400.0_f32, 88.0_f32)
                } else {
                    (2400.0_f32, 88.0_f32, 290.0_f32, 21.5_f32)
                }
            } else if self.click_active {
                self.click_elapsed += h;
                let trail_ramp = smoothstep01((self.click_elapsed - 0.032) / 0.058);
                let k_lead = 360.0_f32;
                let c_lead = 31.0_f32;
                let k_trail = 45.0 + (240.0 - 45.0) * trail_ramp;
                let c_trail = 16.0 + (20.5 - 16.0) * trail_ramp;
                if self.click_dir >= 0.0 {
                    (k_trail, c_trail, k_lead, c_lead)
                } else {
                    (k_lead, c_lead, k_trail, c_trail)
                }
            } else {
                (390.0_f32, 34.0_f32, 390.0_f32, 34.0_f32)
            };

            let a_lo = k_lo * (goal_lo - self.edge_lo) - c_lo * self.v_lo;
            let a_hi = k_hi * (goal_hi - self.edge_hi) - c_hi * self.v_hi;
            self.v_lo += a_lo * h;
            self.v_hi += a_hi * h;
            self.edge_lo += self.v_lo * h;
            self.edge_hi += self.v_hi * h;

            let min_len = self.rest_len * 0.80;
            let max_len = self.rest_len * 1.56;
            let cur_len = self.edge_hi - self.edge_lo;
            if cur_len < min_len {
                let mid = 0.5 * (self.edge_lo + self.edge_hi);
                self.edge_lo = mid - min_len * 0.5;
                self.edge_hi = mid + min_len * 0.5;
            } else if cur_len > max_len {
                if self.drag_dir >= 0.0 {
                    self.edge_lo = self.edge_hi - max_len;
                } else {
                    self.edge_hi = self.edge_lo + max_len;
                }
            }
        }

        if self.click_active {
            let err_lo = (goal_lo - self.edge_lo).abs();
            let err_hi = (goal_hi - self.edge_hi).abs();
            if self.click_elapsed > 0.14
                && err_lo < 14.0
                && err_hi < 14.0
                && self.v_lo.abs() < 260.0
                && self.v_hi.abs() < 260.0
            {
                self.click_active = false;
                if self.holding {
                    self.dragging = true;
                }
            }
        }

        let want_active = self.holding
            || self.dragging
            || self.click_active
            || (goal_lo - self.edge_lo).abs() > 14.0
            || (goal_hi - self.edge_hi).abs() > 14.0;
        if want_active {
            self.morph_t = (self.morph_t + dt / 0.115).min(1.0);
        } else {
            self.morph_t = (self.morph_t - dt / self.settle_secs).max(0.0);
        }

        let sm_now = smoothstep01(self.morph_t);
        let cur_len = self.length();
        let ratio = (cur_len / self.hold_len).clamp(0.78, 1.56);
        let active_cross = (self.hold_cross / ratio.powf(0.56))
            .clamp(self.rest_cross * 1.12, self.hold_cross * 1.12);
        let target_cross = self.rest_cross + (active_cross - self.rest_cross) * sm_now;
        let ch = dt * 0.5;
        let (kc, cc) = if want_active {
            (420.0_f32, 23.0_f32)
        } else {
            (360.0_f32, 32.0_f32)
        };
        for _ in 0..2 {
            let ac = kc * (target_cross - self.cross_size) - cc * self.v_cross;
            self.v_cross += ac * ch;
            self.cross_size += self.v_cross * ch;
        }

        let settled = !self.holding
            && !self.dragging
            && !self.click_active
            && self.morph_t <= 0.0001
            && (goal_lo - self.edge_lo).abs() < 0.15
            && (goal_hi - self.edge_hi).abs() < 0.15
            && self.v_lo.abs() < 1.5
            && self.v_hi.abs() < 1.5
            && (self.rest_cross - self.cross_size).abs() < 0.15
            && self.v_cross.abs() < 1.5;
        if settled {
            let rh = self.rest_len * 0.5;
            self.edge_lo = self.target_center - rh;
            self.edge_hi = self.target_center + rh;
            self.v_lo = 0.0;
            self.v_hi = 0.0;
            self.cross_size = self.rest_cross;
            self.v_cross = 0.0;
            self.morph_t = 0.0;
            return false;
        }
        true
    }
}

/// 2D instant-follow liquid droplet with volume-preserving 2D jelly bounce.
#[derive(Clone, Debug)]
pub struct FluidDroplet2D {
    pub x: f32,
    pub y: f32,
    pub scale_x: f32,
    pub scale_y: f32,

    morph_t: f32,
    dragging: bool,
    last_drag_at: Option<Instant>,
    vx_filt: f32,
    vy_filt: f32,
    sx_val: f32,
    sx_vel: f32,
    sy_val: f32,
    sy_vel: f32,
}

impl FluidDroplet2D {
    pub fn new(x: f32, y: f32) -> Self {
        Self {
            x,
            y,
            scale_x: 1.0,
            scale_y: 1.0,
            morph_t: 0.0,
            dragging: false,
            last_drag_at: None,
            vx_filt: 0.0,
            vy_filt: 0.0,
            sx_val: 0.0,
            sx_vel: 0.0,
            sy_val: 0.0,
            sy_vel: 0.0,
        }
    }

    pub fn morph(&self) -> f32 {
        smoothstep01(self.morph_t)
    }

    pub fn snap(&mut self, x: f32, y: f32) {
        self.x = x;
        self.y = y;
        self.morph_t = 0.0;
        self.scale_x = 1.0;
        self.scale_y = 1.0;
        self.dragging = false;
        self.last_drag_at = None;
        self.vx_filt = 0.0;
        self.vy_filt = 0.0;
        self.sx_val = 0.0;
        self.sx_vel = 0.0;
        self.sy_val = 0.0;
        self.sy_vel = 0.0;
    }

    pub fn set_drag(&mut self, tx: f32, ty: f32, dragging: bool, now: Instant) {
        if dragging {
            let dt = self
                .last_drag_at
                .map(|t| now.duration_since(t).as_secs_f32())
                .unwrap_or(0.008)
                .clamp(0.002, 0.05);
            let ivx = ((tx - self.x) / dt).abs().min(5000.0);
            let ivy = ((ty - self.y) / dt).abs().min(5000.0);
            let a = 1.0 - (-dt * 32.0).exp();
            self.vx_filt += (ivx - self.vx_filt) * a;
            self.vy_filt += (ivy - self.vy_filt) * a;
            self.x = tx;
            self.y = ty;
            self.last_drag_at = Some(now);
        } else {
            self.last_drag_at = None;
        }
        self.dragging = dragging;
    }

    pub fn step(&mut self, dt_sec: f32, now: Instant) -> bool {
        let dt = dt_sec.clamp(0.001, 0.033);
        let since_move = self
            .last_drag_at
            .map(|t| now.duration_since(t).as_secs_f32())
            .unwrap_or(1.0);
        if !self.dragging || since_move > 0.020 {
            let decay = (-dt * 22.0).exp();
            self.vx_filt *= decay;
            self.vy_filt *= decay;
        }

        let tx = (self.vx_filt / 980.0).tanh();
        let ty = (self.vy_filt / 980.0).tanh();
        let h = dt * 0.5;
        for _ in 0..2 {
            let ax = 360.0 * (tx - self.sx_val) - 21.0 * self.sx_vel;
            let ay = 360.0 * (ty - self.sy_val) - 21.0 * self.sy_vel;
            self.sx_vel += ax * h;
            self.sx_val += self.sx_vel * h;
            self.sy_vel += ay * h;
            self.sy_val += self.sy_vel * h;
        }
        self.scale_x = (1.0 + 0.24 * self.sx_val - 0.11 * self.sy_val).clamp(0.84, 1.28);
        self.scale_y = (1.0 + 0.24 * self.sy_val - 0.11 * self.sx_val).clamp(0.84, 1.28);

        if self.dragging {
            self.morph_t = (self.morph_t + dt / 0.09).min(1.0);
        } else {
            self.morph_t = (self.morph_t - dt / 0.22).max(0.0);
        }

        let settled = !self.dragging
            && self.morph_t <= 0.0001
            && self.vx_filt < 3.0
            && self.vy_filt < 3.0
            && self.sx_val.abs() < 0.004
            && self.sy_val.abs() < 0.004
            && self.sx_vel.abs() < 0.02
            && self.sy_vel.abs() < 0.02;
        if settled {
            self.vx_filt = 0.0;
            self.vy_filt = 0.0;
            self.sx_val = 0.0;
            self.sx_vel = 0.0;
            self.sy_val = 0.0;
            self.sy_vel = 0.0;
            self.scale_x = 1.0;
            self.scale_y = 1.0;
            self.morph_t = 0.0;
            return false;
        }
        true
    }
}

/// Linear-light sRGB relative luminance (`c^2.2`) of a normalized `[0..1]` sRGB color.
#[inline]
pub fn srgb_linear_luma_f32(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r.clamp(0.0, 1.0).powf(2.2)
        + 0.7152 * g.clamp(0.0, 1.0).powf(2.2)
        + 0.0722 * b.clamp(0.0, 1.0).powf(2.2)
}

/// Linear-light sRGB relative luminance (`c^2.2`) so saturated blues/purples accurately read as
/// perceptually dark instead of flipping prematurely to dark ink.
#[inline]
pub fn srgb_linear_luma(r: u8, g: u8, b: u8) -> f32 {
    srgb_linear_luma_f32(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
}

/// Exact Liquid Glass UI v2.3.0 tint blend factor matching `liquid_glass.rs` (`computeTintMix`):
/// - `is_card == true`: maps raw `0..1` controller once to `0..0.50` optical amount with smooth
///   quadratic/linear ramp through the `0.30` anchor (`0.58` light / `0.62` dark), yielding exact
///   `0.5442` light / `0.5849` dark at fixed `50%` raised overlay controller.
/// - `is_card == false` (dense workbench shell): full `0..1` range with luminous milk-glass light
///   curve and gamma-compensated smoked dark curve.
#[inline]
pub fn glass_tint_mix_surface(opacity: f32, dark_theme: bool, is_card: bool) -> f32 {
    let a = opacity.clamp(0.0, 1.0) * if is_card { 0.50 } else { 1.0 };
    if is_card {
        let anchor = if dark_theme { 0.62 } else { 0.58 };
        let end_t = if dark_theme { 0.92 } else { 0.91 };
        let slope_t = (end_t - anchor) / 0.70;
        if a >= 0.30 {
            anchor + (a - 0.30) * slope_t
        } else {
            let f = a / 0.30;
            anchor * f + (anchor - 0.30 * slope_t) * f * (1.0 - f)
        }
    } else if dark_theme {
        let p = if a > 0.0001 { a.powf(1.12) } else { 0.0 };
        (0.06 + 0.74 * p + 0.30 * a * (1.0 - a)).min(0.84)
    } else {
        let p = if a > 0.0001 { a.powf(1.25) } else { 0.0 };
        0.04 + 0.70 * p
    }
}

/// Exact workbench tint blend factor matching `liquid_glass.rs` (`GLASS_V2_FRAG` light curve).
#[inline]
pub fn glass_tint_mix(opacity: f32) -> f32 {
    glass_tint_mix_surface(opacity, false, false)
}

/// Theme-aware workbench tint blend factor matching `liquid_glass.rs` to exact GPU precision.
#[inline]
pub fn glass_tint_mix_for_tint(opacity: f32, tint_rgb: [u8; 3]) -> f32 {
    let tint_luma = (0.2126 * tint_rgb[0] as f32
        + 0.7152 * tint_rgb[1] as f32
        + 0.0722 * tint_rgb[2] as f32)
        / 255.0;
    glass_tint_mix_surface(opacity, tint_luma < 0.5, false)
}

/// Raised overlay / standalone card tint blend factor (`is_card = true`).
#[inline]
pub fn glass_card_tint_mix(opacity: f32, dark_theme: bool) -> f32 {
    glass_tint_mix_surface(opacity, dark_theme, true)
}

/// Liquid Glass UI v2.3.0 surface tint RGB palette (`#F8FBFF`/`#FFFFFF` light, `#1B1E24`/`#252931` dark).
#[inline]
pub fn glass_surface_tint_rgb(dark_theme: bool, raised: bool) -> [u8; 3] {
    if dark_theme {
        if raised { [37, 41, 49] } else { [27, 30, 36] }
    } else if raised {
        [255, 255, 255]
    } else {
        [248, 251, 255]
    }
}

/// Strictly deterministic (zero path-dependence) WCAG perceptual crossover:
/// - Returns `false` (deep charcoal ink) when `eff_mean >= 0.235 && bright_frac >= 0.55`
///   (where black ink >= 5.1:1 cleanly outperforms white ink <= 3.5:1).
/// - Returns `true` (crisp pure white ink) otherwise.
/// Used on initialization and EVERY explicit user control change (Light <-> Dark <-> System,
/// wallpaper/crop/color change, opacity slider) so the exact same `(backdrop, theme, opacity)`
/// ALWAYS produces the exact same foreground polarity regardless of prior state!
#[inline]
pub fn eval_adaptive_dark_deterministic(eff_mean: f32, bright_frac: f32) -> bool {
    !(eff_mean >= 0.235 && bright_frac >= 0.55)
}

/// Hysteresis evaluator around the WCAG perceptual crossover (`Y ~= 0.255`, where black ink
/// contrast `~6:1` cleanly overtakes white ink `~3:1`):
/// - When currently on dark (white ink): flip to black ink once `mean_y > 0.275 && bright_frac >= 0.65`
/// - When currently on light (black ink): flip to white ink once `mean_y < 0.235 || bright_frac < 0.55`
#[inline]
pub fn eval_adaptive_dark(was_dark: bool, eff_mean: f32, bright_frac: f32) -> bool {
    if was_dark {
        !(eff_mean > 0.275 && bright_frac >= 0.65)
    } else {
        eff_mean < 0.235 || bright_frac < 0.55
    }
}

/// Returns `true` when foreground text over `rect` should use crisp WHITE ink (dark, colored, or
/// high-contrast mixed backdrop), or `false` when the GPU-composited glass surface is perceptually
/// light (`mean_y > 0.275 && bright_frac(y > 0.18) >= 0.65`) and should use deep charcoal ink.
/// Mirrors `liquid_glass.rs` by compositing in sRGB FIRST before decoding WCAG linear luminance.
pub fn detect_surface_is_dark_rgba(
    rgba: &[u8],
    img_size: (u32, u32),
    crop: [f32; 4],
    window: (f32, f32),
    rect: Rect,
    tint_rgb: [u8; 3],
    opacity: f32,
) -> bool {
    detect_surface_is_dark_rgba_hyst(rgba, img_size, crop, window, rect, tint_rgb, opacity, true)
}

/// Exact blur mix factor matching `liquid_glass.rs` (`GLASS_V2_FRAG` smooth 0%..72% curve).
#[inline]
pub fn glass_blur_mix(opacity: f32) -> f32 {
    smoothstep01(opacity.clamp(0.0, 1.0) / 0.72) * 0.96
}

/// Hysteresis-aware variant of `detect_surface_is_dark_rgba` for smooth opacity slider sweeps.
/// Samples a dense anti-aliased 16x10 (160-point) grid across `rect`, models Dual-Kawase blur
/// spatial averaging toward the neighborhood mean, composites in sRGB FIRST (matching the GPU
/// shader), and decodes WCAG relative luminance (`c^2.2`).
pub fn detect_surface_is_dark_rgba_hyst(
    rgba: &[u8],
    img_size: (u32, u32),
    crop: [f32; 4],
    window: (f32, f32),
    rect: Rect,
    tint_rgb: [u8; 3],
    opacity: f32,
    was_dark: bool,
) -> bool {
    let (img_w, img_h) = img_size;
    if rgba.is_empty()
        || img_w == 0
        || img_h == 0
        || window.0 <= 1.0
        || window.1 <= 1.0
        || rect.width <= 0.0
        || rect.height <= 0.0
    {
        return detect_surface_is_dark_color_hyst([18, 20, 24], tint_rgb, opacity, was_dark);
    }
    let uv = project(img_size, crop, window, rect);
    let tint_srgb = [
        tint_rgb[0] as f32 / 255.0,
        tint_rgb[1] as f32 / 255.0,
        tint_rgb[2] as f32 / 255.0,
    ];
    let tint_mix = glass_tint_mix_for_tint(opacity, tint_rgb);
    let blur_mix = glass_blur_mix(opacity);
    let blur_smooth = smoothstep01(blur_mix / 0.48);

    const NX: usize = 16;
    const NY: usize = 10;
    let mut raw = [[0.0_f32; 3]; NX * NY];
    let mut mean_r = 0.0_f32;
    let mut mean_g = 0.0_f32;
    let mut mean_b = 0.0_f32;
    let mut count = 0_usize;

    // Golden-ratio stratified quasi-random jitter inside each cell: guarantees every sample sits
    // on a distinct X and distinct Y scanline so periodic horizontal text stripes or video bars
    // NEVER produce beat-frequency luminance oscillation during scrolling!
    for gy in 0..NY {
        for gx in 0..NX {
            let jx = ((gy as f32 * 0.6180339 + 0.25) % 1.0).clamp(0.05, 0.95);
            let jy = ((gx as f32 * 0.3819660 + 0.25) % 1.0).clamp(0.05, 0.95);
            let fx = (gx as f32 + jx) / NX as f32;
            let fy = (gy as f32 + jy) / NY as f32;
            let u = (uv[0] + uv[2] * fx).clamp(0.0, 1.0);
            let v = (uv[1] + uv[3] * fy).clamp(0.0, 1.0);
            let px = (u * (img_w - 1) as f32).round() as usize;
            let py = (v * (img_h - 1) as f32).round() as usize;
            let idx = (py * img_w as usize + px) * 4;
            if idx + 2 < rgba.len() {
                let r = rgba[idx] as f32 / 255.0;
                let g = rgba[idx + 1] as f32 / 255.0;
                let b = rgba[idx + 2] as f32 / 255.0;
                raw[count] = [r, g, b];
                mean_r += r;
                mean_g += g;
                mean_b += b;
                count += 1;
            }
        }
    }
    if count == 0 {
        return was_dark;
    }
    let inv = 1.0 / count as f32;
    mean_r *= inv;
    mean_g *= inv;
    mean_b *= inv;

    let mut sum_y = 0.0_f32;
    let mut bright = 0_u32;
    for rgb in &raw[..count] {
        let br = rgb[0] * (1.0 - blur_smooth) + mean_r * blur_smooth;
        let bg = rgb[1] * (1.0 - blur_smooth) + mean_g * blur_smooth;
        let bb = rgb[2] * (1.0 - blur_smooth) + mean_b * blur_smooth;

        let rc = br * (1.0 - tint_mix) + tint_srgb[0] * tint_mix;
        let gc = bg * (1.0 - tint_mix) + tint_srgb[1] * tint_mix;
        let bc = bb * (1.0 - tint_mix) + tint_srgb[2] * tint_mix;

        let eff_y = srgb_linear_luma_f32(rc, gc, bc);
        sum_y += eff_y;
        if eff_y > 0.18 {
            bright += 1;
        }
    }
    eval_adaptive_dark(was_dark, sum_y * inv, bright as f32 * inv)
}

/// Sample raw `(eff_mean, bright_frac)` from an RGBA backdrop using golden-ratio stratified
/// 16x10 sampling + Dual-Kawase blur averaging + GPU-sRGB tint compositing.
pub fn sample_surface_luma_rgba(
    rgba: &[u8],
    img_size: (u32, u32),
    crop: [f32; 4],
    window: (f32, f32),
    rect: Rect,
    tint_rgb: [u8; 3],
    opacity: f32,
    min_blur_mix: f32,
) -> (f32, f32) {
    let (img_w, img_h) = img_size;
    if rgba.is_empty()
        || img_w == 0
        || img_h == 0
        || window.0 <= 1.0
        || window.1 <= 1.0
        || rect.width <= 0.0
        || rect.height <= 0.0
    {
        return sample_surface_luma_color([18, 20, 24], tint_rgb, opacity);
    }
    let uv = project(img_size, crop, window, rect);
    let tint_srgb = [
        tint_rgb[0] as f32 / 255.0,
        tint_rgb[1] as f32 / 255.0,
        tint_rgb[2] as f32 / 255.0,
    ];
    let tint_mix = glass_tint_mix_for_tint(opacity, tint_rgb);
    let blur_mix = glass_blur_mix(opacity).max(min_blur_mix);
    let blur_smooth = smoothstep01(blur_mix / 0.48);

    const NX: usize = 16;
    const NY: usize = 10;
    let mut raw = [[0.0_f32; 3]; NX * NY];
    let mut mean_r = 0.0_f32;
    let mut mean_g = 0.0_f32;
    let mut mean_b = 0.0_f32;
    let mut count = 0_usize;

    for gy in 0..NY {
        for gx in 0..NX {
            let jx = ((gy as f32 * 0.6180339 + 0.25) % 1.0).clamp(0.05, 0.95);
            let jy = ((gx as f32 * 0.3819660 + 0.25) % 1.0).clamp(0.05, 0.95);
            let fx = (gx as f32 + jx) / NX as f32;
            let fy = (gy as f32 + jy) / NY as f32;
            let u = (uv[0] + uv[2] * fx).clamp(0.0, 1.0);
            let v = (uv[1] + uv[3] * fy).clamp(0.0, 1.0);
            let px = (u * (img_w - 1) as f32).round() as usize;
            let py = (v * (img_h - 1) as f32).round() as usize;
            let idx = (py * img_w as usize + px) * 4;
            if idx + 2 < rgba.len() {
                let r = rgba[idx] as f32 / 255.0;
                let g = rgba[idx + 1] as f32 / 255.0;
                let b = rgba[idx + 2] as f32 / 255.0;
                raw[count] = [r, g, b];
                mean_r += r;
                mean_g += g;
                mean_b += b;
                count += 1;
            }
        }
    }
    if count == 0 {
        return (0.05, 0.0);
    }
    let inv = 1.0 / count as f32;
    mean_r *= inv;
    mean_g *= inv;
    mean_b *= inv;

    let mut sum_y = 0.0_f32;
    let mut bright = 0_u32;
    for rgb in &raw[..count] {
        let br = rgb[0] * (1.0 - blur_smooth) + mean_r * blur_smooth;
        let bg = rgb[1] * (1.0 - blur_smooth) + mean_g * blur_smooth;
        let bb = rgb[2] * (1.0 - blur_smooth) + mean_b * blur_smooth;

        let rc = br * (1.0 - tint_mix) + tint_srgb[0] * tint_mix;
        let gc = bg * (1.0 - tint_mix) + tint_srgb[1] * tint_mix;
        let bc = bb * (1.0 - tint_mix) + tint_srgb[2] * tint_mix;

        let eff_y = srgb_linear_luma_f32(rc, gc, bc);
        sum_y += eff_y;
        if eff_y > 0.18 {
            bright += 1;
        }
    }
    (sum_y * inv, bright as f32 * inv)
}

/// Solid/gradient variant of `sample_surface_luma_rgba`.
pub fn sample_surface_luma_color(bg_rgb: [u8; 3], tint_rgb: [u8; 3], opacity: f32) -> (f32, f32) {
    let tint_mix = glass_tint_mix_for_tint(opacity, tint_rgb);
    let rc = (bg_rgb[0] as f32 / 255.0) * (1.0 - tint_mix) + (tint_rgb[0] as f32 / 255.0) * tint_mix;
    let gc = (bg_rgb[1] as f32 / 255.0) * (1.0 - tint_mix) + (tint_rgb[1] as f32 / 255.0) * tint_mix;
    let bc = (bg_rgb[2] as f32 / 255.0) * (1.0 - tint_mix) + (tint_rgb[2] as f32 / 255.0) * tint_mix;
    let eff_y = srgb_linear_luma_f32(rc, gc, bc);
    (eff_y, if eff_y > 0.18 { 1.0 } else { 0.0 })
}

/// Raised card/popup luminance sampler directly over a solid backdrop (e.g., dark log viewer),
/// using v2.3.0 fixed `card` material curve (`opacity = 0.50` -> `0.5442` light / `0.5849` dark).
pub fn sample_card_luma_color(bg_rgb: [u8; 3], dark_theme: bool, opacity: f32) -> (f32, f32) {
    let raised = glass_surface_tint_rgb(dark_theme, true);
    let tint_mix = glass_card_tint_mix(opacity, dark_theme);
    let rc = (bg_rgb[0] as f32 / 255.0) * (1.0 - tint_mix) + (raised[0] as f32 / 255.0) * tint_mix;
    let gc = (bg_rgb[1] as f32 / 255.0) * (1.0 - tint_mix) + (raised[1] as f32 / 255.0) * tint_mix;
    let bc = (bg_rgb[2] as f32 / 255.0) * (1.0 - tint_mix) + (raised[2] as f32 / 255.0) * tint_mix;
    let eff_y = srgb_linear_luma_f32(rc, gc, bc);
    (eff_y, if eff_y > 0.18 { 1.0 } else { 0.0 })
}

/// Approximate multi-layer overlay backdrop compositor for CPU ink polarity sampling:
/// 1) Underlying workbench glass (`base_opacity * 0.65` conservative area-weighted coverage
///    accounting for ~35% bare wallpaper gutters beneath floating overlays, using `wb_tint_srgb`),
/// 2) Optional overlay dim scrim (`scrim_rgb` at `scrim_alpha`, e.g. 13% `#233450` for Settings/AI,
///    28.2% `#000000` for general dialogs, or 0% for popups/context menus directly over workbench),
/// 3) Fixed 50% `card` material-control overlay (`raised_tint_srgb`, `0.5442` light / `0.5849` dark),
///    plus optional extra 50% `card` popup layer when a menu/dropdown opens over an open overlay.
#[inline]
fn composite_overlay_srgb(
    bg: [f32; 3],
    wb_tint_srgb: [f32; 3],
    wb_tint_mix: f32,
    scrim_srgb: [f32; 3],
    scrim_alpha: f32,
    raised_tint_srgb: [f32; 3],
    modal_tint_mix: f32,
    extra_popup_mix: f32,
) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    for i in 0..3 {
        let after_wb = bg[i] * (1.0 - wb_tint_mix) + wb_tint_srgb[i] * wb_tint_mix;
        let after_scrim = after_wb * (1.0 - scrim_alpha) + scrim_srgb[i] * scrim_alpha;
        let after_modal =
            after_scrim * (1.0 - modal_tint_mix) + raised_tint_srgb[i] * modal_tint_mix;
        out[i] = after_modal * (1.0 - extra_popup_mix) + raised_tint_srgb[i] * extra_popup_mix;
    }
    out
}

/// Region-accurate overlay/dialog/popup RGBA luminance sampler matching its exact scrim & tint stack.
#[allow(clippy::too_many_arguments)]
pub fn sample_overlay_luma_rgba(
    rgba: &[u8],
    img_size: (u32, u32),
    crop: [f32; 4],
    window: (f32, f32),
    rect: Rect,
    tint_rgb: [u8; 3],
    base_opacity: f32,
    scrim_rgb: [u8; 3],
    scrim_alpha: f32,
    extra_popup_layer: bool,
) -> (f32, f32) {
    let (img_w, img_h) = img_size;
    if rgba.is_empty()
        || img_w == 0
        || img_h == 0
        || window.0 <= 1.0
        || window.1 <= 1.0
        || rect.width <= 0.0
        || rect.height <= 0.0
    {
        return sample_overlay_luma_color(
            [18, 20, 24],
            tint_rgb,
            base_opacity,
            scrim_rgb,
            scrim_alpha,
            extra_popup_layer,
        );
    }
    let uv = project(img_size, crop, window, rect);
    let tint_srgb = [
        tint_rgb[0] as f32 / 255.0,
        tint_rgb[1] as f32 / 255.0,
        tint_rgb[2] as f32 / 255.0,
    ];
    let dark_theme = (0.2126 * tint_srgb[0] + 0.7152 * tint_srgb[1] + 0.0722 * tint_srgb[2]) < 0.5;
    let raised_rgb = glass_surface_tint_rgb(dark_theme, true);
    let raised_srgb = [
        raised_rgb[0] as f32 / 255.0,
        raised_rgb[1] as f32 / 255.0,
        raised_rgb[2] as f32 / 255.0,
    ];
    let scrim_srgb = [
        scrim_rgb[0] as f32 / 255.0,
        scrim_rgb[1] as f32 / 255.0,
        scrim_rgb[2] as f32 / 255.0,
    ];
    let wb_tint_mix = glass_tint_mix_surface((base_opacity * 0.65).clamp(0.0, 1.0), dark_theme, false);
    let modal_tint_mix = glass_card_tint_mix(0.50, dark_theme);
    let extra_popup_mix = if extra_popup_layer { modal_tint_mix } else { 0.0 };
    let blur_smooth = smoothstep01(glass_blur_mix(0.25).max(0.96) / 0.48);

    const NX: usize = 16;
    const NY: usize = 10;
    let mut raw = [[0.0_f32; 3]; NX * NY];
    let mut mean_r = 0.0_f32;
    let mut mean_g = 0.0_f32;
    let mut mean_b = 0.0_f32;
    let mut count = 0_usize;

    for gy in 0..NY {
        for gx in 0..NX {
            let jx = ((gy as f32 * 0.6180339 + 0.25) % 1.0).clamp(0.05, 0.95);
            let jy = ((gx as f32 * 0.3819660 + 0.25) % 1.0).clamp(0.05, 0.95);
            let fx = (gx as f32 + jx) / NX as f32;
            let fy = (gy as f32 + jy) / NY as f32;
            let u = (uv[0] + uv[2] * fx).clamp(0.0, 1.0);
            let v = (uv[1] + uv[3] * fy).clamp(0.0, 1.0);
            let px = (u * (img_w - 1) as f32).round() as usize;
            let py = (v * (img_h - 1) as f32).round() as usize;
            let idx = (py * img_w as usize + px) * 4;
            if idx + 2 < rgba.len() {
                let r = rgba[idx] as f32 / 255.0;
                let g = rgba[idx + 1] as f32 / 255.0;
                let b = rgba[idx + 2] as f32 / 255.0;
                raw[count] = [r, g, b];
                mean_r += r;
                mean_g += g;
                mean_b += b;
                count += 1;
            }
        }
    }
    if count == 0 {
        return (0.05, 0.0);
    }
    let inv = 1.0 / count as f32;
    mean_r *= inv;
    mean_g *= inv;
    mean_b *= inv;

    let mut sum_y = 0.0_f32;
    let mut bright = 0_u32;
    for rgb in &raw[..count] {
        let br = rgb[0] * (1.0 - blur_smooth) + mean_r * blur_smooth;
        let bg = rgb[1] * (1.0 - blur_smooth) + mean_g * blur_smooth;
        let bb = rgb[2] * (1.0 - blur_smooth) + mean_b * blur_smooth;
        let c = composite_overlay_srgb(
            [br, bg, bb],
            tint_srgb,
            wb_tint_mix,
            scrim_srgb,
            scrim_alpha.clamp(0.0, 1.0),
            raised_srgb,
            modal_tint_mix,
            extra_popup_mix,
        );
        let eff_y = srgb_linear_luma_f32(c[0], c[1], c[2]);
        sum_y += eff_y;
        if eff_y > 0.18 {
            bright += 1;
        }
    }
    (sum_y * inv, bright as f32 * inv)
}

/// Solid/gradient variant of `sample_overlay_luma_rgba`.
pub fn sample_overlay_luma_color(
    bg_rgb: [u8; 3],
    tint_rgb: [u8; 3],
    base_opacity: f32,
    scrim_rgb: [u8; 3],
    scrim_alpha: f32,
    extra_popup_layer: bool,
) -> (f32, f32) {
    let tint_srgb = [
        tint_rgb[0] as f32 / 255.0,
        tint_rgb[1] as f32 / 255.0,
        tint_rgb[2] as f32 / 255.0,
    ];
    let dark_theme = (0.2126 * tint_srgb[0] + 0.7152 * tint_srgb[1] + 0.0722 * tint_srgb[2]) < 0.5;
    let raised_rgb = glass_surface_tint_rgb(dark_theme, true);
    let raised_srgb = [
        raised_rgb[0] as f32 / 255.0,
        raised_rgb[1] as f32 / 255.0,
        raised_rgb[2] as f32 / 255.0,
    ];
    let scrim_srgb = [
        scrim_rgb[0] as f32 / 255.0,
        scrim_rgb[1] as f32 / 255.0,
        scrim_rgb[2] as f32 / 255.0,
    ];
    let bg = [
        bg_rgb[0] as f32 / 255.0,
        bg_rgb[1] as f32 / 255.0,
        bg_rgb[2] as f32 / 255.0,
    ];
    let wb_tint_mix = glass_tint_mix_surface((base_opacity * 0.65).clamp(0.0, 1.0), dark_theme, false);
    let modal_tint_mix = glass_card_tint_mix(0.50, dark_theme);
    let extra_popup_mix = if extra_popup_layer { modal_tint_mix } else { 0.0 };
    let c = composite_overlay_srgb(
        bg,
        tint_srgb,
        wb_tint_mix,
        scrim_srgb,
        scrim_alpha.clamp(0.0, 1.0),
        raised_srgb,
        modal_tint_mix,
        extra_popup_mix,
    );
    let eff_y = srgb_linear_luma_f32(c[0], c[1], c[2]);
    (eff_y, if eff_y > 0.18 { 1.0 } else { 0.0 })
}

/// Region-accurate Settings / Secondary-Modal RGBA luminance sampler matching the real GPU stack.
pub fn sample_settings_luma_rgba(
    rgba: &[u8],
    img_size: (u32, u32),
    crop: [f32; 4],
    window: (f32, f32),
    rect: Rect,
    tint_rgb: [u8; 3],
    base_opacity: f32,
) -> (f32, f32) {
    sample_overlay_luma_rgba(
        rgba,
        img_size,
        crop,
        window,
        rect,
        tint_rgb,
        base_opacity,
        [35, 52, 80],
        0.13,
        false,
    )
}

/// Solid/gradient variant of `sample_settings_luma_rgba`.
pub fn sample_settings_luma_color(
    bg_rgb: [u8; 3],
    tint_rgb: [u8; 3],
    base_opacity: f32,
) -> (f32, f32) {
    sample_overlay_luma_color(bg_rgb, tint_rgb, base_opacity, [35, 52, 80], 0.13, false)
}

/// Stateful adaptive ink tracker with dual modes:
/// - **Deterministic immediate mode** (`!initialized || user_control_changed`, e.g. startup,
///   toggling Light/Dark/System, switching wallpaper/crop/color, dragging opacity): 0ms instant
///   path-independent evaluation so Light -> Dark -> Light ALWAYS yields the exact same ink color!
/// - **Dynamic backdrop mode** (scrolling UI or live video playback): temporal EMA (`tau = 0.35s`)
///   + wide dynamic hysteresis `[0.215, 0.295]` + `0.80s` minimum dwell cooldown so scrolling text
///   or flashing video backgrounds NEVER cause white <-> black ink bouncing!
#[derive(Clone, Debug)]
pub struct AdaptiveInkState {
    pub is_dark: bool,
    ema_mean: f32,
    ema_bright: f32,
    initialized: bool,
    last_update: Option<Instant>,
    last_dynamic_flip: Option<Instant>,
}

impl AdaptiveInkState {
    pub fn new(initial_dark: bool) -> Self {
        Self {
            is_dark: initial_dark,
            ema_mean: if initial_dark { 0.05 } else { 0.75 },
            ema_bright: if initial_dark { 0.0 } else { 1.0 },
            initialized: false,
            last_update: None,
            last_dynamic_flip: None,
        }
    }

    pub fn update(
        &mut self,
        mean_y: f32,
        bright_frac: f32,
        user_control_changed: bool,
        now: Instant,
    ) -> bool {
        if !self.initialized || user_control_changed {
            self.ema_mean = mean_y;
            self.ema_bright = bright_frac;
            self.initialized = true;
            self.last_update = Some(now);
            // Strictly deterministic on startup and explicit user actions so theme switches
            // (Light -> Dark -> Light) or wallpaper changes NEVER inherit stale hysteresis state!
            self.is_dark = eval_adaptive_dark_deterministic(mean_y, bright_frac);
            // Clear dynamic cooldown on explicit user action so user always feels immediate response.
            self.last_dynamic_flip = None;
            return self.is_dark;
        }

        let dt = self
            .last_update
            .replace(now)
            .map(|t| now.duration_since(t).as_secs_f32())
            .unwrap_or(0.016)
            .clamp(0.001, 0.25);
        // Temporal low-pass smoothing (tau = 0.35s) rejects brief flashes & scrolling card ripples.
        let alpha = 1.0 - (-dt / 0.35).exp();
        self.ema_mean += (mean_y - self.ema_mean) * alpha;
        self.ema_bright += (bright_frac - self.ema_bright) * alpha;

        // Wider dynamic hysteresis + 0.80s dwell cooldown stops any repeated back-and-forth flips!
        let cooldown_ok = self
            .last_dynamic_flip
            .is_none_or(|t| now.duration_since(t).as_secs_f32() >= 0.80);
        if cooldown_ok {
            let next = if self.is_dark {
                !(self.ema_mean > 0.295 && self.ema_bright >= 0.68)
            } else {
                self.ema_mean < 0.215 || self.ema_bright < 0.50
            };
            if next != self.is_dark {
                self.is_dark = next;
                self.last_dynamic_flip = Some(now);
            }
        }
        self.is_dark
    }
}

/// Solid/gradient background variant of `detect_surface_is_dark_rgba`.
pub fn detect_surface_is_dark_color(bg_rgb: [u8; 3], tint_rgb: [u8; 3], opacity: f32) -> bool {
    detect_surface_is_dark_color_hyst(bg_rgb, tint_rgb, opacity, true)
}

/// Hysteresis-aware solid/gradient background variant matching GPU sRGB compositing.
pub fn detect_surface_is_dark_color_hyst(
    bg_rgb: [u8; 3],
    tint_rgb: [u8; 3],
    opacity: f32,
    was_dark: bool,
) -> bool {
    let tint_mix = glass_tint_mix_for_tint(opacity, tint_rgb);
    let rc = (bg_rgb[0] as f32 / 255.0) * (1.0 - tint_mix) + (tint_rgb[0] as f32 / 255.0) * tint_mix;
    let gc = (bg_rgb[1] as f32 / 255.0) * (1.0 - tint_mix) + (tint_rgb[1] as f32 / 255.0) * tint_mix;
    let bc = (bg_rgb[2] as f32 / 255.0) * (1.0 - tint_mix) + (tint_rgb[2] as f32 / 255.0) * tint_mix;
    let eff_y = srgb_linear_luma_f32(rc, gc, bc);
    let bright_frac = if eff_y > 0.18 { 1.0 } else { 0.0 };
    eval_adaptive_dark(was_dark, eff_y, bright_frac)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_hold_glides_and_waits_for_release_before_settling() {
        let mut axis = FluidAxis::new(29.0, 58.0, 66.0, 82.0, 74.0, 29.0, 413.0);
        axis.press_at(285.0, 42.0);
        for _ in 0..45 {
            assert!(axis.step(1.0 / 120.0));
        }
        assert!(axis.is_holding());
        assert!(axis.morph() > 0.95, "must stay swollen while held");
        assert!(
            (axis.center() - 285.0).abs() < 25.0,
            "should glide smoothly to held pointer position (center={})",
            axis.center()
        );

        axis.release_to(285.0);
        let mut steps = 0;
        while axis.step(1.0 / 120.0) && steps < 200 {
            steps += 1;
        }
        assert!(!axis.is_active(), "must fully settle to 0% idle CPU");
        assert!((axis.center() - 285.0).abs() < 0.01);
        assert!((axis.length() - 58.0).abs() < 0.01);
        assert!((axis.cross() - 66.0).abs() < 0.01);
        assert!(axis.morph() == 0.0);
    }

    #[test]
    fn fast_drag_stretches_long_and_hold_brake_swells_cross_axis() {
        let mut axis = FluidAxis::new(50.0, 60.0, 58.0, 80.0, 74.0, 50.0, 400.0);
        axis.press_at(50.0, 40.0);
        for i in 1..=20 {
            axis.move_to(50.0 + i as f32 * 14.0);
            axis.step(1.0 / 120.0);
        }
        let fast_len = axis.length();
        assert!(
            fast_len > 82.0,
            "fast drag should stretch beyond hold_len (got {fast_len})"
        );
        // Stop & hold: trailing edge catches up and cross-axis swells tall/wide.
        for _ in 0..45 {
            axis.step(1.0 / 120.0);
        }
        assert!(
            axis.cross() > 70.0,
            "braked hold should swell cross-axis (got {})",
            axis.cross()
        );
    }

    #[test]
    fn adaptive_luma_handles_dark_grid_light_and_high_opacity_frost() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let light_tint = [245, 249, 255];

        // 1. Saturated deep blue at 0% and 30% with light tint -> MUST use white ink (dark=true).
        let blue = vec![15, 70, 210, 255].repeat(64 * 64);
        assert!(detect_surface_is_dark_rgba(
            &blue,
            (64, 64),
            [0.0, 0.0, 1.0, 1.0],
            (100.0, 100.0),
            rect,
            light_tint,
            0.0
        ));
        assert!(detect_surface_is_dark_rgba(
            &blue,
            (64, 64),
            [0.0, 0.0, 1.0, 1.0],
            (100.0, 100.0),
            rect,
            light_tint,
            0.30
        ));
        // Same deep blue at 65% and 100% light frosted glass -> MUST flip to crisp dark ink (dark=false).
        assert!(!detect_surface_is_dark_rgba(
            &blue,
            (64, 64),
            [0.0, 0.0, 1.0, 1.0],
            (100.0, 100.0),
            rect,
            light_tint,
            0.65
        ));
        assert!(!detect_surface_is_dark_rgba(
            &blue,
            (64, 64),
            [0.0, 0.0, 1.0, 1.0],
            (100.0, 100.0),
            rect,
            light_tint,
            1.0
        ));

        // 2. High-contrast 50/50 black/white checkerboard at 0% -> MUST keep white ink (dark=true),
        //    and at 35% light frosted blur (blended uniform light gray-white) -> MUST flip to black ink!
        let mut grid = Vec::with_capacity(64 * 64 * 4);
        for y in 0..64 {
            for x in 0..64 {
                let white = ((x / 8) + (y / 8)) % 2 == 0;
                let v = if white { 255 } else { 10 };
                grid.extend_from_slice(&[v, v, v, 255]);
            }
        }
        assert!(detect_surface_is_dark_rgba(
            &grid,
            (64, 64),
            [0.0, 0.0, 1.0, 1.0],
            (100.0, 100.0),
            rect,
            light_tint,
            0.0
        ));
        assert!(!detect_surface_is_dark_rgba(
            &grid,
            (64, 64),
            [0.0, 0.0, 1.0, 1.0],
            (100.0, 100.0),
            rect,
            light_tint,
            0.35
        ));

        // 3. Light pastel backdrop at 0% -> MUST use dark charcoal ink (dark=false).
        let pastel = vec![232, 238, 248, 255].repeat(64 * 64);
        assert!(!detect_surface_is_dark_rgba(
            &pastel,
            (64, 64),
            [0.0, 0.0, 1.0, 1.0],
            (100.0, 100.0),
            rect,
            light_tint,
            0.0
        ));
    }

    #[test]
    fn scrolling_striped_ui_never_bounces_ink_back_and_forth() {
        // Simulate a 320x640 tall dark UI with periodic bright white 12px title/text stripes every 32px.
        let w = 320u32;
        let tall_h = 640u32;
        let view_h = 200u32;
        let mut tall = vec![0u8; (w * tall_h * 4) as usize];
        for y in 0..tall_h {
            let bright_stripe = (y % 32) < 10;
            let col = if bright_stripe {
                [235u8, 244, 255, 255]
            } else {
                [18u8, 28, 46, 255]
            };
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                tall[idx..idx + 4].copy_from_slice(&col);
            }
        }
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: w as f32,
            height: view_h as f32,
        };
        let light_tint = [242, 247, 255];
        let mut tracker = AdaptiveInkState::new(true);
        let base_t = Instant::now();
        let mut flips = 0u32;
        let mut prev = tracker.is_dark;
        // Sweep across 200 scroll frames right near the borderline opacity (45% light glass)!
        for step in 0..200u32 {
            let off_y = (step * 2) % (tall_h - view_h);
            let start = (off_y * w * 4) as usize;
            let len = (view_h * w * 4) as usize;
            let slice = &tall[start..start + len];
            let (m, bf) = sample_surface_luma_rgba(
                slice,
                (w, view_h),
                [0.0, 0.0, 1.0, 1.0],
                (w as f32, view_h as f32),
                rect,
                light_tint,
                0.45,
                0.32,
            );
            let now = base_t + std::time::Duration::from_millis(step as u64 * 16);
            let dark = tracker.update(m, bf, step == 0, now);
            if step > 0 && dark != prev {
                flips += 1;
            }
            prev = dark;
        }
        assert_eq!(
            flips, 0,
            "scrolling striped backdrop must NEVER bounce white <-> black ink (got {flips} flips)"
        );
    }

    #[test]
    fn theme_roundtrip_light_dark_light_is_strictly_deterministic() {
        // Borderline wallpaper sitting inside the old [0.235..0.275] / [0.55..0.65] hysteresis dead-zone:
        // Light(25%) -> Dark(25%) -> Light(25%) MUST return the exact same black ink (`false`)!
        let mut tracker = AdaptiveInkState::new(false);
        let t0 = Instant::now();
        let light_initial = tracker.update(0.255, 0.60, true, t0);
        assert!(!light_initial, "Light(25%) should pick dark ink");

        let dark_mode = tracker.update(0.110, 0.20, true, t0 + std::time::Duration::from_millis(50));
        assert!(dark_mode, "Dark(25%) should pick white ink");

        let light_after_roundtrip =
            tracker.update(0.255, 0.60, true, t0 + std::time::Duration::from_millis(100));
        assert_eq!(
            light_after_roundtrip, light_initial,
            "Light -> Dark -> Light at identical opacity must NEVER get stuck on white ink"
        );

        // Dark mode at 50% over bright pastel #E7DFF4 must stay authentically dark (white ink)
        // thanks to perceptual sRGB gamma compensation in `glass_tint_mix_for_tint`.
        let (dm, dbf) = sample_surface_luma_color([231, 223, 244], [19, 28, 43], 0.50);
        assert!(
            eval_adaptive_dark_deterministic(dm, dbf),
            "Dark Mode at 50% over #E7DFF4 should use white ink (got mean_y={dm:.3}, bf={dbf:.2})"
        );

        // Settings 3-layer model (workbench + 13% #233450 scrim + v2.3.0 fixed 50% card overlay):
        // Light mode over mid-gray stays dark ink; Dark mode over #E7DFF4 stays white ink.
        let (sl_m, sl_bf) = sample_settings_luma_color([160, 165, 175], [248, 251, 255], 0.25);
        assert!(
            !eval_adaptive_dark_deterministic(sl_m, sl_bf),
            "Light Settings over mid-gray should pick black ink (mean_y={sl_m:.3})"
        );
        let (sd_m, sd_bf) = sample_settings_luma_color([231, 223, 244], [27, 30, 36], 0.0);
        assert!(
            eval_adaptive_dark_deterministic(sd_m, sd_bf),
            "Dark Settings over #E7DFF4 even at 0% workbench opacity should pick white ink (mean_y={sd_m:.3})"
        );
        // Mid-gray #999999 Dark 0% trap (Pitfall #11): fixed 50% dark card overlay stays white ink!
        let (mg_m, mg_bf) = sample_card_luma_color([153, 153, 153], true, 0.50);
        assert!(
            eval_adaptive_dark_deterministic(mg_m, mg_bf),
            "Dark fixed-50% card overlay over #999999 must pick white ink (mean_y={mg_m:.3})"
        );
    }

    #[test]
    fn region_geometry_and_overlay_models_are_independent_and_deterministic() {
        // Vertical split wallpaper: top 25% pitch black (header), bottom 75% bright white (work).
        let (w, h) = (100u32, 100u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            let v = if y < 25 { 14u8 } else { 244u8 };
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let light_tint = [242u8, 247, 255];
        let header_rect = Rect { x: 0.0, y: 0.0, width: 100.0, height: 15.0 };
        let work_rect = Rect { x: 0.0, y: 30.0, width: 100.0, height: 70.0 };
        let (hm, hbf) = sample_surface_luma_rgba(&rgba, (w, h), [0.0, 0.0, 1.0, 1.0], (100.0, 100.0), header_rect, light_tint, 0.0, 0.0);
        let (wm, wbf) = sample_surface_luma_rgba(&rgba, (w, h), [0.0, 0.0, 1.0, 1.0], (100.0, 100.0), work_rect, light_tint, 0.0, 0.0);
        assert!(eval_adaptive_dark_deterministic(hm, hbf), "dark top header must use white ink");
        assert!(!eval_adaptive_dark_deterministic(wm, wbf), "bright bottom work area must use charcoal ink");

        // Static geometry shift (e.g. terminal drawer closing onto bright area) must flip in 1 deterministic step,
        // NOT stay stuck in a single-step EMA (~0.51 < 0.68) when the window goes idle!
        let mut tracker = AdaptiveInkState::new(true);
        let t0 = Instant::now();
        assert!(tracker.update(0.02, 0.0, true, t0));
        assert!(
            !tracker.update(wm, wbf, true, t0 + std::time::Duration::from_millis(16)),
            "static geometry change must update ink deterministically in 1 step"
        );

        // General dialog (#000000 @ 28.2% scrim) vs popup directly over workbench (0% scrim) at same region:
        let (dlg_m, _) = sample_overlay_luma_color([110, 115, 125], light_tint, 0.0, [0, 0, 0], 0.282, false);
        let (pop_m, _) = sample_overlay_luma_color([110, 115, 125], light_tint, 0.0, [0, 0, 0], 0.0, false);
        assert!(dlg_m < pop_m, "28% black dialog scrim must yield darker effective luma than 0%-scrim popup");

        // Right-click menu over dark log viewer (#161a20) at 50% glass:
        let (log_dark_m, log_dark_bf) = sample_surface_luma_color([22, 26, 32], [19, 28, 43], 0.50);
        assert!(eval_adaptive_dark_deterministic(log_dark_m, log_dark_bf));
        let (log_light_m, log_light_bf) = sample_surface_luma_color([22, 26, 32], light_tint, 0.50);
        assert!(
            eval_adaptive_dark_deterministic(log_light_m, log_light_bf) == (log_light_m < 0.235 || log_light_bf < 0.55),
            "log viewer context menu polarity must follow deterministic WCAG threshold"
        );
    }

    #[test]
    fn color_picker_over_settings_and_fallback_panel_contrast() {
        let light_tint = [248u8, 251, 255];
        let dark_tint = [27u8, 30, 36];
        let contrast = |l1: f32, l2: f32| -> f32 {
            let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
            (hi + 0.05) / (lo + 0.05)
        };
        let white_ink_l = srgb_linear_luma(0xf8, 0xfa, 0xfc);
        let dark_ink_l = srgb_linear_luma(0x0b, 0x12, 0x20);

        // v2.3.0 fixed 50% card overlay (`0.5442` #FFFFFF light / `0.5849` #252931 dark):
        // 1) Light Settings over pure black (#000000) at 0% workbench reaches ~0.57 sRGB ->
        //    charcoal ink achieves >= 6:1 WCAG AA/AAA contrast cleanly beating white ink!
        let (set_m, set_bf) = sample_overlay_luma_color([0, 0, 0], light_tint, 0.0, [35, 52, 80], 0.13, false);
        assert!(
            !eval_adaptive_dark_deterministic(set_m, set_bf),
            "v2.3.0 Light card-50% Settings over black should pick charcoal ink (got mean_y={set_m:.3})"
        );
        assert!(
            contrast(set_m, dark_ink_l) >= 6.0,
            "Light Settings charcoal contrast over black must be >= 6:1 (got {:.2}:1)",
            contrast(set_m, dark_ink_l)
        );
        // 2) Dark Settings over pure white (#FFFFFF) at 0% workbench stays smoked obsidian ->
        //    white ink achieves >= 4.5:1 WCAG AA contrast!
        let (dset_m, dset_bf) = sample_overlay_luma_color([255, 255, 255], dark_tint, 0.0, [35, 52, 80], 0.13, false);
        assert!(
            eval_adaptive_dark_deterministic(dset_m, dset_bf),
            "v2.3.0 Dark card-50% Settings over pure white must pick white ink (got mean_y={dset_m:.3})"
        );
        assert!(
            contrast(white_ink_l, dset_m) >= 4.5,
            "Dark Settings white ink contrast over pure white must be >= 4.5:1 (got {:.2}:1)",
            contrast(white_ink_l, dset_m)
        );
        // 3) ColorPicker overlapping Settings adds its own 50% light card tint -> brighter charcoal ink.
        let (cp_m, cp_bf) = sample_overlay_luma_color([0, 0, 0], light_tint, 0.0, [35, 52, 80], 0.13, true);
        assert!(
            !eval_adaptive_dark_deterministic(cp_m, cp_bf) && cp_m > set_m,
            "ColorPicker overlapping Settings must stay charcoal ink and brighter (cp={cp_m:.3}, set={set_m:.3})"
        );

        // Capture-failure fallback panel WCAG AAA contrast for both extreme ink polarities:
        let fb_dark_l = srgb_linear_luma_f32(0.095, 0.115, 0.150);
        assert!(
            contrast(white_ink_l, fb_dark_l) >= 12.0,
            "fallback dark panel must guarantee WCAG AAA contrast for white ink (got {:.2}:1)",
            contrast(white_ink_l, fb_dark_l)
        );
        let fb_light_l = srgb_linear_luma_f32(0.955, 0.968, 0.992);
        assert!(
            contrast(fb_light_l, dark_ink_l) >= 12.0,
            "fallback light panel must guarantee WCAG AAA contrast for charcoal ink (got {:.2}:1)",
            contrast(fb_light_l, dark_ink_l)
        );
    }

    #[test]
    fn analytical_step_spring_settles_and_preserves_reversal_velocity() {
        // Underdamped spring (`press`: omega=16, zeta=0.60) overshoots gently and settles cleanly to 0 idle.
        let mut s = SpringState { x: 0.0, v: 0.0 };
        let mut peak = 0.0_f32;
        let mut steps = 0;
        while step_spring(&mut s, 1.0, 16.0, 0.60, 1.0 / 60.0) && steps < 300 {
            peak = peak.max(s.x);
            steps += 1;
        }
        assert!(peak > 1.05 && peak < 1.15, "expected gentle overshoot (peak={peak})");
        assert_eq!(s.x, 1.0);
        assert_eq!(s.v, 0.0);
        assert!(steps < 120);

        // Critically damped spring (`fill`: omega=18, zeta=1.0) never overshoots.
        let mut c = SpringState { x: 0.0, v: 0.0 };
        let mut c_peak = 0.0_f32;
        let mut c_steps = 0;
        while step_spring(&mut c, 1.0, 18.0, 1.0, 1.0 / 60.0) && c_steps < 300 {
            c_peak = c_peak.max(c.x);
            c_steps += 1;
        }
        assert!(c_peak <= 1.0001, "critically damped must not overshoot (peak={c_peak})");
        assert_eq!(c.x, 1.0);
        assert_eq!(c.v, 0.0);

        // Mid-flight reversal preserves velocity smoothly without snapping.
        let mut rev = SpringState { x: 0.0, v: 0.0 };
        for _ in 0..5 {
            step_spring(&mut rev, 1.0, 16.0, 0.60, 1.0 / 60.0);
        }
        let v_before = rev.v;
        assert!(v_before > 1.0);
        step_spring(&mut rev, 0.0, 16.0, 0.60, 1.0 / 60.0);
        assert!(rev.v < v_before, "reversal decelerates continuously from existing velocity");
        // Zero/negative dt must not advance state; non-positive resistance must stay finite & 0.
        let mut frozen = SpringState { x: 0.25, v: 3.0 };
        assert!(step_spring(&mut frozen, 1.0, 16.0, 0.8, 0.0));
        assert_eq!((frozen.x, frozen.v), (0.25, 3.0));
        assert!(step_spring(&mut frozen, 1.0, 16.0, 0.8, -0.016));
        assert_eq!((frozen.x, frozen.v), (0.25, 3.0));
        assert!(rubber_band(50.0, 10.0, 0.55) > 0.0 && rubber_band(50.0, 10.0, 0.55) < 10.0);
        assert_eq!(rubber_band(50.0, 10.0, 0.0), 0.0);
        assert_eq!(rubber_band(50.0, 10.0, -0.5), 0.0);
    }

    #[test]
    fn v230_card_and_workbench_tint_curves_match_shader_spec() {
        // Fixed 50% card controller (a = 0.25) -> exact 0.5442 light / 0.5849 dark.
        assert!((glass_card_tint_mix(0.50, false) - 0.5442).abs() < 0.0005);
        assert!((glass_card_tint_mix(0.50, true) - 0.5849).abs() < 0.0005);
        // 60% card controller hits 0.30 optical anchor -> 0.58 light / 0.62 dark.
        assert!((glass_card_tint_mix(0.60, false) - 0.58).abs() < 1e-5);
        assert!((glass_card_tint_mix(0.60, true) - 0.62).abs() < 1e-5);
        assert_eq!(glass_card_tint_mix(0.0, false), 0.0);
        assert_eq!(glass_card_tint_mix(0.0, true), 0.0);
        // Workbench full range matches optical-shader-glsl.md §3.2.
        assert!((glass_tint_mix_surface(0.0, false, false) - 0.04).abs() < 1e-5);
        assert!((glass_tint_mix_surface(1.0, false, false) - 0.74).abs() < 1e-5);
        assert!((glass_tint_mix_surface(0.0, true, false) - 0.06).abs() < 1e-5);
        assert!((glass_tint_mix_surface(1.0, true, false) - 0.80).abs() < 1e-5);
        // Surface palette tokens.
        assert_eq!(glass_surface_tint_rgb(false, false), [248, 251, 255]);
        assert_eq!(glass_surface_tint_rgb(false, true), [255, 255, 255]);
        assert_eq!(glass_surface_tint_rgb(true, false), [27, 30, 36]);
        assert_eq!(glass_surface_tint_rgb(true, true), [37, 41, 49]);
    }
}
