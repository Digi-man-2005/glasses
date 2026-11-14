//! Orientation pipeline (GAME mode, 3DoF anchor): mounting rotation, host-side
//! recentre (authoritative), one-euro smoothing, slow stillness drift correction.

use std::f32::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quat {
    pub w: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Quat {
    pub const IDENTITY: Quat = Quat { w: 1.0, x: 0.0, y: 0.0, z: 0.0 };

    pub fn from_array(a: [f32; 4]) -> Quat {
        Quat { w: a[0], x: a[1], y: a[2], z: a[3] }.normalized()
    }
    pub fn norm(&self) -> f32 {
        (self.w * self.w + self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
    pub fn normalized(self) -> Quat {
        let n = self.norm();
        if n < 1e-6 {
            return Quat::IDENTITY;
        }
        Quat { w: self.w / n, x: self.x / n, y: self.y / n, z: self.z / n }
    }
    pub fn conj(self) -> Quat {
        Quat { w: self.w, x: -self.x, y: -self.y, z: -self.z }
    }
    pub fn dot(self, o: Quat) -> f32 {
        self.w * o.w + self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn mul(self, o: Quat) -> Quat {
        Quat {
            w: self.w * o.w - self.x * o.x - self.y * o.y - self.z * o.z,
            x: self.w * o.x + self.x * o.w + self.y * o.z - self.z * o.y,
            y: self.w * o.y - self.x * o.z + self.y * o.w + self.z * o.x,
            z: self.w * o.z + self.x * o.y - self.y * o.x + self.z * o.w,
        }
    }
    pub fn from_yaw(rad: f32) -> Quat {
        Quat { w: (rad / 2.0).cos(), x: 0.0, y: (rad / 2.0).sin(), z: 0.0 }
    }
    /// Twist about +Y (swing-twist decomposition), radians in (-π, π].
    pub fn yaw(&self) -> f32 {
        let q = self.normalized();
        wrap_pi(2.0 * q.y.atan2(q.w))
    }
    /// Angle between two orientations in radians.
    pub fn angle_to(self, o: Quat) -> f32 {
        2.0 * self.dot(o).abs().clamp(0.0, 1.0).acos()
    }
}

pub fn wrap_pi(mut a: f32) -> f32 {
    while a > PI {
        a -= 2.0 * PI;
    }
    while a <= -PI {
        a += 2.0 * PI;
    }
    a
}

/// One-euro filter (Casiez et al.) on a scalar.
#[derive(Debug, Clone)]
pub struct OneEuro {
    pub min_cutoff: f32,
    pub beta: f32,
    pub d_cutoff: f32,
    prev: Option<(f32, f32)>, // (x_hat, dx_hat)
}

fn alpha(cutoff: f32, dt: f32) -> f32 {
    let tau = 1.0 / (2.0 * PI * cutoff);
    1.0 / (1.0 + tau / dt)
}

impl OneEuro {
    pub fn new(min_cutoff: f32, beta: f32) -> Self {
        OneEuro { min_cutoff, beta, d_cutoff: 1.0, prev: None }
    }
    pub fn reset(&mut self) {
        self.prev = None;
    }
    pub fn filter(&mut self, x: f32, dt: f32) -> f32 {
        let dt = dt.max(1e-4);
        let Some((px, pdx)) = self.prev else {
            self.prev = Some((x, 0.0));
            return x;
        };
        let dx = (x - px) / dt;
        let dx_hat = pdx + alpha(self.d_cutoff, dt) * (dx - pdx);
        let cutoff = self.min_cutoff + self.beta * dx_hat.abs();
        let x_hat = px + alpha(cutoff, dt) * (x - px);
        self.prev = Some((x_hat, dx_hat));
        x_hat
    }
}

#[derive(Debug, Clone)]
pub struct ImuConfig {
    pub min_cutoff: f32,
    pub beta: f32,
    /// Fixed sensor-to-display mounting rotation.
    pub mount: Quat,
    /// Rad/s below which the head counts as still.
    pub still_rate: f32,
    pub still_after_s: f32,
    /// Slow yaw creep toward the current gaze while still, deg/s. 0 disables.
    pub drift_deg_per_s: f32,
    /// Only correct when the gaze is within this many degrees of the anchor.
    pub drift_window_deg: f32,
}

impl Default for ImuConfig {
    fn default() -> Self {
        ImuConfig { min_cutoff: 1.0, beta: 8.0, mount: Quat::IDENTITY, still_rate: 0.03, still_after_s: 2.0, drift_deg_per_s: 0.2, drift_window_deg: 30.0 }
    }
}

pub struct ImuPipeline {
    cfg: ImuConfig,
    filt: [OneEuro; 4],
    yaw_ref: f32,
    last_t: Option<f32>,
    last_raw: Option<Quat>,
    still_for: f32,
    last_out: Quat,
    latest_unref: Quat,
}

impl ImuPipeline {
    pub fn new(cfg: ImuConfig) -> Self {
        let f = || OneEuro::new(cfg.min_cutoff, cfg.beta);
        ImuPipeline { filt: [f(), f(), f(), f()], cfg, yaw_ref: 0.0, last_t: None, last_raw: None, still_for: 0.0, last_out: Quat::IDENTITY, latest_unref: Quat::IDENTITY }
    }

    /// Make the current gaze direction the anchor's forward.
    pub fn recentre(&mut self) {
        self.yaw_ref = self.latest_unref.yaw();
        self.still_for = 0.0;
    }

    pub fn yaw_reference(&self) -> f32 {
        self.yaw_ref
    }

    pub fn output(&self) -> Quat {
        self.last_out
    }

    /// Feed one sample (`t` in seconds, monotonic). Returns the smoothed,
    /// recentred orientation.
    pub fn push(&mut self, raw: [f32; 4], t: f32) -> Quat {
        let dt = self.last_t.map_or(0.005, |p| (t - p).max(1e-4));
        self.last_t = Some(t);
        let q = Quat::from_array(raw).mul(self.cfg.mount).normalized();
        self.latest_unref = q;

        // stillness detection on raw motion
        if let Some(p) = self.last_raw {
            let rate = p.angle_to(q) / dt;
            if rate < self.cfg.still_rate {
                self.still_for += dt;
            } else {
                self.still_for = 0.0;
            }
        }
        self.last_raw = Some(q);

        // slow drift correction: creep the yaw reference toward the gaze
        if self.cfg.drift_deg_per_s > 0.0 && self.still_for >= self.cfg.still_after_s {
            let err = wrap_pi(q.yaw() - self.yaw_ref);
            if err.abs() <= self.cfg.drift_window_deg.to_radians() {
                let step = self.cfg.drift_deg_per_s.to_radians() * dt;
                self.yaw_ref = wrap_pi(self.yaw_ref + err.clamp(-step, step));
            }
        }

        let mut r = Quat::from_yaw(-self.yaw_ref).mul(q).normalized();
        // keep the filter in one hemisphere to avoid q/-q flips
        if r.dot(self.last_out) < 0.0 {
            r = Quat { w: -r.w, x: -r.x, y: -r.y, z: -r.z };
        }
        let o = Quat {
            w: self.filt[0].filter(r.w, dt),
            x: self.filt[1].filter(r.x, dt),
            y: self.filt[2].filter(r.y, dt),
            z: self.filt[3].filter(r.z, dt),
        }
        .normalized();
        self.last_out = o;
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaw_q(deg: f32) -> [f32; 4] {
        let q = Quat::from_yaw(deg.to_radians());
        [q.w, q.x, q.y, q.z]
    }

    #[test]
    fn one_euro_first_sample_passes_and_constant_is_stable() {
        let mut f = OneEuro::new(1.0, 0.0);
        assert_eq!(f.filter(3.0, 0.005), 3.0);
        for _ in 0..100 {
            assert!((f.filter(3.0, 0.005) - 3.0).abs() < 1e-6);
        }
    }

    #[test]
    fn jitter_is_attenuated_at_rest() {
        let mut f = OneEuro::new(1.0, 0.0);
        let mut max_out = 0f32;
        for i in 0..400 {
            let noise = if i % 2 == 0 { 0.01 } else { -0.01 };
            let y = f.filter(noise, 0.005);
            if i > 50 {
                max_out = max_out.max(y.abs());
            }
        }
        assert!(max_out < 0.003, "jitter {max_out} not attenuated enough");
    }

    #[test]
    fn fast_motion_has_little_lag_with_beta() {
        let (mut slow, mut fast) = (OneEuro::new(1.0, 0.0), OneEuro::new(1.0, 20.0));
        let (mut es, mut ef) = (0.0, 0.0);
        for i in 0..200 {
            let x = i as f32 * 0.02; // ramp 4 units/s
            es = x - slow.filter(x, 0.005);
            ef = x - fast.filter(x, 0.005);
        }
        assert!(ef.abs() < es.abs() * 0.5, "beta should reduce lag: {ef} vs {es}");
    }

    #[test]
    fn quaternion_output_is_unit_and_tracks_yaw() {
        let mut p = ImuPipeline::new(ImuConfig { drift_deg_per_s: 0.0, ..Default::default() });
        let mut out = Quat::IDENTITY;
        for i in 0..400 {
            out = p.push(yaw_q(30.0), i as f32 * 0.005);
        }
        assert!((out.norm() - 1.0).abs() < 1e-4);
        assert!((out.yaw().to_degrees() - 30.0).abs() < 0.5);
    }

    #[test]
    fn recentre_zeroes_current_gaze() {
        let mut p = ImuPipeline::new(ImuConfig { drift_deg_per_s: 0.0, ..Default::default() });
        for i in 0..100 {
            p.push(yaw_q(40.0), i as f32 * 0.005);
        }
        p.recentre();
        let mut out = Quat::IDENTITY;
        for i in 100..400 {
            out = p.push(yaw_q(40.0), i as f32 * 0.005);
        }
        assert!(out.yaw().to_degrees().abs() < 1.0, "yaw after recentre {}", out.yaw().to_degrees());
        // then turning 10° right of the new centre reads +10°
        for i in 400..800 {
            out = p.push(yaw_q(50.0), i as f32 * 0.005);
        }
        assert!((out.yaw().to_degrees() - 10.0).abs() < 1.0);
    }

    #[test]
    fn handles_sign_flipped_quaternions() {
        let mut p = ImuPipeline::new(ImuConfig { drift_deg_per_s: 0.0, ..Default::default() });
        let mut yaws = vec![];
        for i in 0..200 {
            let mut q = yaw_q(10.0);
            if i % 3 == 0 {
                q = q.map(|v| -v); // same rotation, opposite sign
            }
            yaws.push(p.push(q, i as f32 * 0.005).yaw().to_degrees());
        }
        assert!(yaws.iter().all(|y| (y - 10.0).abs() < 0.5), "{yaws:?}");
    }

    #[test]
    fn drift_correction_creeps_only_when_still_and_near() {
        let cfg = ImuConfig { drift_deg_per_s: 1.0, still_after_s: 1.0, ..Default::default() };
        // still at 5° off anchor for 10 s: reference moves toward 5°, slowly
        let mut p = ImuPipeline::new(cfg.clone());
        for i in 0..2000 {
            p.push(yaw_q(5.0), i as f32 * 0.005);
        }
        let moved = p.yaw_reference().to_degrees();
        assert!(moved > 3.0 && moved <= 5.0 + 1e-3, "moved {moved}");
        // moving head: no creep
        let mut p = ImuPipeline::new(cfg.clone());
        for i in 0..2000 {
            p.push(yaw_q(5.0 + 20.0 * (i as f32 * 0.005 * 3.0).sin()), i as f32 * 0.005);
        }
        assert!(p.yaw_reference().abs() < 1e-6);
        // still but far outside the window: no creep
        let mut p = ImuPipeline::new(cfg);
        for i in 0..2000 {
            p.push(yaw_q(100.0), i as f32 * 0.005);
        }
        assert!(p.yaw_reference().abs() < 1e-6);
    }

    #[test]
    fn wrap_handles_extremes() {
        assert!((wrap_pi(3.0 * PI) - PI).abs() < 1e-5);
        assert!(wrap_pi(-PI) > 0.0);
    }
}
