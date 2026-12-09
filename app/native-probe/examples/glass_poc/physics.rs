//! Authentic Apple iOS 26/27 Two-Endpoint Coupled Jelly Capsule Physics for PortCanvas v0.9.0.
//! Matches frame-by-frame analysis of the real iOS Liquid Glass TabBar:
//! - Dragging: the leading endpoint (along drag direction) locks tightly to the pointer while
//!   the trailing endpoint follows via an underdamped liquid spring:
//!     * Fast drag -> stretches long & slim along the motion direction;
//!     * Braking / pause / wall stop / turnaround -> trailing edge catches up & compresses width
//!       inward while volume conservation pops cross-axis height tall & round overflowing the bar!
//! - Click-to-switch: instant takeoff (zero delay), leading edge shoots toward target while
//!   trailing edge lags ~42ms behind -> sleek mid-flight stretch -> tall-round landing catch.
//! - Smooth settle: continuous 220ms Hermite morph (`1.0 -> 0.0`) shrinking seamlessly into exact
//!   resting inset pill bounds with zero blink, pop, or double-vision, stopping at 0% idle CPU.

use std::time::Instant;

#[inline]
fn smoothstep01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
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
            settle_secs: 0.225,
        }
    }

    pub fn with_settle_secs(mut self, secs: f32) -> Self {
        self.settle_secs = secs.clamp(0.08, 0.40);
        self
    }

    pub fn center(&self) -> f32 {
        0.5 * (self.edge_lo + self.edge_hi)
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

    pub fn snap(&mut self, center: f32, morph: f32, len: f32, cross: f32) {
        let half = len * 0.5;
        self.edge_lo = center - half;
        self.edge_hi = center + half;
        self.v_lo = 0.0;
        self.v_hi = 0.0;
        self.cross_size = cross;
        self.v_cross = 0.0;
        self.morph_t = morph.clamp(0.0, 1.0);
        self.target_center = center;
        self.pointer_pos = center;
        self.prev_pointer = center;
        self.grab_offset = 0.0;
        self.holding = false;
        self.dragging = false;
        self.click_active = false;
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
        // Once pointer moves noticeably (or bubble already caught up), engage tight 1:1 tracking.
        if !self.dragging && (delta.abs() > 2.5 || (clamped - self.center()).abs() < 36.0) {
            self.dragging = true;
            self.click_active = false;
            self.grab_offset = 0.0;
        }
        self.target_center = (clamped + self.grab_offset).clamp(self.min_pos, self.max_pos);
    }

    /// Release pointer: commit the final destination tab center!
    /// - Quick tap mid-flight continues its crisp two-endpoint flight cleanly into `dest_center`;
    /// - Held/dragged release smoothly snaps into `dest_center` and triggers the 225ms smooth settle.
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

        // Smooth base half-length transitions from resting pill to slightly compact held jewel
        let sm = smoothstep01(self.morph_t);
        let base_len = self.rest_len + (self.hold_len - self.rest_len) * sm;
        let half = base_len * 0.5;
        let goal_lo = self.target_center - half;
        let goal_hi = self.target_center + half;

        for _ in 0..substeps {
            let (k_lo, c_lo, k_hi, c_hi) = if self.dragging {
                // Leading edge tracks cursor almost 1:1; trailing edge chases via elastic liquid spring!
                if self.drag_dir >= 0.0 {
                    (290.0_f32, 21.5_f32, 2400.0_f32, 88.0_f32)
                } else {
                    (2400.0_f32, 88.0_f32, 290.0_f32, 21.5_f32)
                }
            } else if self.click_active {
                self.click_elapsed += h;
                // Leading edge launches immediately; trailing edge holds briefly (~42ms) then snaps
                // after it, producing authentic iOS mid-flight elongation + tall-round landing catch!
                let trail_ramp = smoothstep01((self.click_elapsed - 0.025) / 0.045);
                let k_lead = 480.0_f32;
                let c_lead = 34.0_f32;
                let k_trail = 50.0 + (300.0 - 50.0) * trail_ramp;
                let c_trail = 17.0 + (21.5 - 17.0) * trail_ramp;
                if self.click_dir >= 0.0 {
                    (k_trail, c_trail, k_lead, c_lead)
                } else {
                    (k_lead, c_lead, k_trail, c_trail)
                }
            } else {
                // Smooth symmetric spring settling cleanly into exact resting pill bounds
                (520.0_f32, 38.0_f32, 520.0_f32, 38.0_f32)
            };

            let a_lo = k_lo * (goal_lo - self.edge_lo) - c_lo * self.v_lo;
            let a_hi = k_hi * (goal_hi - self.edge_hi) - c_hi * self.v_hi;
            self.v_lo += a_lo * h;
            self.v_hi += a_hi * h;
            self.edge_lo += self.v_lo * h;
            self.edge_hi += self.v_hi * h;

            // Enforce safe elastic stretch/compression limits so endpoints never cross or over-stretch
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

        // End launch phase once both endpoints have arrived near the destination/held spot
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
                // If user is STILL holding down at this position, transition seamlessly into live drag hold!
                if self.holding {
                    self.dragging = true;
                }
            }
        }

        // Smooth morph envelope:
        // - Lift: rapid crisp 85ms swell while holding OR flying (`dt / 0.085`);
        // - Settle: ONLY starts after pointer is released (`!holding`) & flight finishes (`dt / 0.225`)!
        let want_active = self.holding
            || self.dragging
            || self.click_active
            || (goal_lo - self.edge_lo).abs() > 14.0
            || (goal_hi - self.edge_hi).abs() > 14.0;
        if want_active {
            self.morph_t = (self.morph_t + dt / 0.085).min(1.0);
        } else {
            self.morph_t = (self.morph_t - dt / self.settle_secs).max(0.0);
        }

        // Coupled volume-preserving cross-axis height spring:
        // - Fast drag / mid-flight (stretched long): slims down sleek near bar height;
        // - Held still / braking / wall stop / turnaround (compressed narrow): pops TALL & ROUND!
        // - Settling (`morph_t -> 0`): smoothly shrinks right down to exact `rest_cross`!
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

/// 2D instant-follow liquid droplet (`可拖拽液态试镜`) with volume-preserving 2D jelly bounce.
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
            // Underdamped elastic jelly spring gives opposing rebound pop when braking!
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
