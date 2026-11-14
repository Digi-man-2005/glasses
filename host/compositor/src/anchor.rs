//! 3DoF anchor: the captured game is a virtual screen fixed in the room; the head's orientation
//! decides which part of it each panel pixel sees. Pure maths here (shared with the GPU shader
//! by test), plus last-moment orientation sampling, short prediction and latency statistics.
//!
//! Conventions: head frame x right, y up, z forward. `Quat` rotates head-frame vectors into the
//! room frame; `Quat::from_yaw(+a)` turns the head to the right by `a`. The virtual screen sits on
//! the room-frame plane z = 1 (unit distance), so tangent coordinates are plane coordinates.

use crate::geometry::{EyeSize, Rect};
use glassesd::imu::Quat;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Longest look-ahead used by prediction.
pub const MAX_PREDICT_S: f32 = 0.016;
/// Largest total rotation prediction may add.
pub const MAX_PREDICT_RAD: f32 = 5.0 * std::f32::consts::PI / 180.0;
/// Samples older than this are not extrapolated.
pub const STALE_S: f32 = 0.030;

#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub q: Quat,
    /// When the daemon received the IMU sample (microseconds since the Unix epoch; the daemon and
    /// the compositor run on one machine, so the clocks agree).
    pub t_us: u64,
    /// When this process received it.
    pub seen: Instant,
}

/// The newest two orientation samples. Written by the network thread, read at draw time.
/// Also measures the transport (daemon receive -> this process) and the sample spacing.
#[derive(Clone)]
pub struct OrientCell(Arc<Mutex<CellInner>>);

struct CellInner {
    samples: (Option<Sample>, Option<Sample>),
    transport: Lat,
    interval: Lat,
}

impl Default for OrientCell {
    fn default() -> Self {
        OrientCell(Arc::new(Mutex::new(CellInner { samples: (None, None), transport: Lat::new(600), interval: Lat::new(600) })))
    }
}

impl OrientCell {
    pub fn push(&self, q: Quat, t_us: u64) {
        let mut g = self.0.lock().unwrap();
        g.transport.record(now_unix_us().saturating_sub(t_us) as f32 / 1000.0);
        if let Some(prev) = g.samples.0 {
            g.interval.record(t_us.saturating_sub(prev.t_us) as f32 / 1000.0);
        }
        g.samples.1 = g.samples.0;
        g.samples.0 = Some(Sample { q, t_us, seen: Instant::now() });
    }

    /// (newest, the one before it)
    pub fn latest(&self) -> (Option<Sample>, Option<Sample>) {
        self.0.lock().unwrap().samples
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().samples = (None, None);
    }

    /// (daemon receive -> this process, spacing between consecutive samples)
    pub fn link_stats(&self) -> (Option<LatReport>, Option<LatReport>) {
        let g = self.0.lock().unwrap();
        (g.transport.report(), g.interval.report())
    }
}

pub fn now_unix_us() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0)
}

fn axis_angle(q: Quat) -> ([f32; 3], f32) {
    let q = if q.w < 0.0 { Quat { w: -q.w, x: -q.x, y: -q.y, z: -q.z } } else { q };
    let s = (q.x * q.x + q.y * q.y + q.z * q.z).sqrt();
    if s < 1e-7 {
        return ([0.0, 0.0, 0.0], 0.0);
    }
    ([q.x / s, q.y / s, q.z / s], 2.0 * s.atan2(q.w))
}

fn from_axis_angle(a: [f32; 3], ang: f32) -> Quat {
    let (s, c) = ((ang / 2.0).sin(), (ang / 2.0).cos());
    Quat { w: c, x: a[0] * s, y: a[1] * s, z: a[2] * s }
}

/// Orientation at `horizon_s` after `cur`, assuming the rotation between `prev` and `cur`
/// continues. `dt_s` is the time between the two samples. Bounded: the horizon is capped at
/// [`MAX_PREDICT_S`], the added rotation at [`MAX_PREDICT_RAD`], and nothing is extrapolated from a
/// sample pair that is degenerate (dt too small).
pub fn predict(prev: Quat, cur: Quat, dt_s: f32, horizon_s: f32) -> Quat {
    if !(dt_s > 1e-4) || horizon_s <= 0.0 {
        return cur;
    }
    let horizon = horizon_s.min(MAX_PREDICT_S);
    let step = prev.conj().mul(cur).normalized(); // head-frame rotation over dt
    let (axis, angle) = axis_angle(step);
    let add = (angle * horizon / dt_s).clamp(-MAX_PREDICT_RAD, MAX_PREDICT_RAD);
    cur.mul(from_axis_angle(axis, add)).normalized()
}

/// The orientation to draw with: newest sample, predicted to scan-out if fresh enough.
/// `to_scanout_s` = time until the frame will be shown (to the next vsync plus the scan-out allowance).
pub fn orientation_for_draw(latest: Option<Sample>, previous: Option<Sample>, now: Instant, to_scanout_s: f32, predict_on: bool) -> Option<Quat> {
    let cur = latest?;
    let age = now.saturating_duration_since(cur.seen).as_secs_f32();
    if !predict_on || age > STALE_S {
        return Some(cur.q);
    }
    let Some(prev) = previous else { return Some(cur.q) };
    let dt = (cur.t_us.saturating_sub(prev.t_us)) as f32 / 1e6;
    // already-elapsed time since the sample counts toward the look-ahead
    Some(predict(prev.q, cur.q, dt, age + to_scanout_s))
}

/// Row-major 3x3 rotation matrix of `q` (head frame -> room frame).
pub fn matrix(q: Quat) -> [[f32; 3]; 3] {
    let q = q.normalized();
    let (w, x, y, z) = (q.w, q.x, q.y, q.z);
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

/// Everything the reprojection needs for one eye, in the layout the shader reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnchorParams {
    pub rot: [[f32; 3]; 3],
    /// Panel centre in pixels.
    pub centre: [f32; 2],
    pub focal_px: f32,
    /// Where the screen's centre sits on the plane, in tangent units (right, up), at identity.
    pub plane_centre: [f32; 2],
    /// Size of the pre-scaled screen texture in pixels.
    pub tex: [u32; 2],
}

/// `dest` is where the unanchored (WORK) layout would put the screen on the panel; the anchored
/// screen starts exactly there and then stays fixed in the room.
pub fn params(q: Quat, eye: EyeSize, fov_h_deg: f32, dest: Rect) -> AnchorParams {
    let focal = (eye.w as f32 / 2.0) / (fov_h_deg.to_radians() / 2.0).tan();
    let centre = [eye.w as f32 / 2.0, eye.h as f32 / 2.0];
    let dcx = dest.x as f32 + dest.w as f32 / 2.0;
    let dcy = dest.y as f32 + dest.h as f32 / 2.0;
    AnchorParams { rot: matrix(q), centre, focal_px: focal, plane_centre: [(dcx - centre[0]) / focal, -(dcy - centre[1]) / focal], tex: [dest.w, dest.h] }
}

/// Which texel of the screen texture panel pixel centre (`px`, `py`) sees; `None` = outside the
/// screen (black). The GPU shader implements exactly this.
pub fn project(p: &AnchorParams, px: f32, py: f32) -> Option<(f32, f32)> {
    let r = [(px - p.centre[0]) / p.focal_px, -(py - p.centre[1]) / p.focal_px, 1.0];
    let m = &p.rot;
    let d = [m[0][0] * r[0] + m[0][1] * r[1] + m[0][2] * r[2], m[1][0] * r[0] + m[1][1] * r[1] + m[1][2] * r[2], m[2][0] * r[0] + m[2][1] * r[1] + m[2][2] * r[2]];
    if d[2] <= 1e-4 {
        return None;
    }
    let (tx, ty) = (d[0] / d[2], d[1] / d[2]);
    let u = p.tex[0] as f32 / 2.0 + (tx - p.plane_centre[0]) * p.focal_px;
    let v = p.tex[1] as f32 / 2.0 - (ty - p.plane_centre[1]) * p.focal_px;
    (u >= 0.0 && v >= 0.0 && u < p.tex[0] as f32 && v < p.tex[1] as f32).then_some((u, v))
}

/// Rolling latency percentiles in milliseconds.
#[derive(Debug, Clone)]
pub struct Lat {
    window: usize,
    v: VecDeque<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LatReport {
    pub n: usize,
    pub p50_ms: f32,
    pub p95_ms: f32,
    pub max_ms: f32,
}

impl Lat {
    pub fn new(window: usize) -> Lat {
        Lat { window: window.max(1), v: VecDeque::new() }
    }
    pub fn record(&mut self, ms: f32) {
        if self.v.len() == self.window {
            self.v.pop_front();
        }
        self.v.push_back(ms);
    }
    pub fn report(&self) -> Option<LatReport> {
        if self.v.is_empty() {
            return None;
        }
        let mut s: Vec<f32> = self.v.iter().copied().collect();
        s.sort_by(|a, b| a.total_cmp(b));
        let at = |q: f32| s[(((s.len() - 1) as f32) * q).round() as usize];
        Some(LatReport { n: s.len(), p50_ms: at(0.5), p95_ms: at(0.95), max_ms: *s.last().unwrap() })
    }
}

/// Anchor-mode measurements, all in the compositor.
#[derive(Debug, Clone)]
pub struct AnchorStats {
    /// newest orientation's arrival at the daemon -> the frame using it is submitted
    pub head_motion: Lat,
    /// the orientation actually drawn: how far ahead of the sample it was predicted (ms)
    pub predicted_ms: Lat,
    pub frames: u64,
    pub frames_without_orientation: u64,
}

impl AnchorStats {
    pub fn new() -> AnchorStats {
        AnchorStats { head_motion: Lat::new(600), predicted_ms: Lat::new(600), frames: 0, frames_without_orientation: 0 }
    }
}

impl Default for AnchorStats {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EYE: EyeSize = EyeSize { w: 1920, h: 1080 };
    const FOV: f32 = 38.7;

    fn full_dest() -> Rect {
        Rect { x: 0, y: 0, w: 1920, h: 1080 }
    }

    #[test]
    fn identity_maps_every_pixel_to_itself() {
        let p = params(Quat::IDENTITY, EYE, FOV, full_dest());
        for (x, y) in [(0.5, 0.5), (960.5, 540.5), (1919.5, 1079.5), (100.5, 900.5)] {
            let (u, v) = project(&p, x, y).unwrap();
            assert!((u - x).abs() < 0.01 && (v - y).abs() < 0.01, "{x},{y} -> {u},{v}");
        }
    }

    #[test]
    fn turning_right_moves_the_screen_left_by_focal_times_tan() {
        let a = 5.0f32.to_radians();
        let p = params(Quat::from_yaw(a), EYE, FOV, full_dest());
        let f = p.focal_px;
        // the centre pixel now sees the screen point f*tan(a) to the right of the screen centre
        let (u, _) = project(&p, 960.0, 540.0).unwrap();
        assert!((u - (960.0 + f * a.tan())).abs() < 0.05, "{u}");
    }

    #[test]
    fn looking_far_away_shows_nothing_and_behind_is_never_drawn() {
        let p = params(Quat::from_yaw(60f32.to_radians()), EYE, FOV, full_dest());
        assert!(project(&p, 960.0, 540.0).is_none());
        let p = params(Quat::from_yaw(179f32.to_radians()), EYE, FOV, full_dest());
        assert!(project(&p, 960.0, 540.0).is_none());
    }

    #[test]
    fn roll_rotates_about_the_view_axis() {
        // roll by 90 degrees about z: the pixel right of centre sees the screen point below/above centre
        let h = (std::f32::consts::FRAC_PI_2 / 2.0).sin_cos();
        let q = Quat { w: h.1, x: 0.0, y: 0.0, z: h.0 };
        let p = params(q, EYE, FOV, full_dest());
        let (u, v) = project(&p, 960.0 + 100.0, 540.0).unwrap();
        assert!((u - 960.0).abs() < 0.5, "{u}");
        assert!((v - (540.0 - 100.0)).abs() < 0.5, "{v}");
    }

    #[test]
    fn a_smaller_screen_keeps_its_unanchored_place() {
        let dest = Rect { x: 600, y: 300, w: 400, h: 300 };
        let p = params(Quat::IDENTITY, EYE, FOV, dest);
        let (u, v) = project(&p, 600.5, 300.5).unwrap();
        assert!((u - 0.5).abs() < 0.05 && (v - 0.5).abs() < 0.05, "{u},{v}");
        assert!(project(&p, 599.5, 300.5).is_none());
        assert!(project(&p, 1000.5, 400.5).is_none());
    }

    fn yaw_step(from: f32, to: f32) -> (Quat, Quat) {
        (Quat::from_yaw(from.to_radians()), Quat::from_yaw(to.to_radians()))
    }

    #[test]
    fn prediction_continues_the_motion_and_is_bounded() {
        // 1 degree per 5 ms = 200 deg/s; look 8 ms ahead -> about 1.6 degrees more
        let (a, b) = yaw_step(10.0, 11.0);
        let q = predict(a, b, 0.005, 0.008);
        let gained = (q.yaw() - b.yaw()).to_degrees();
        assert!((gained - 1.6).abs() < 0.05, "{gained}");
        // a wild sample pair cannot exceed 5 degrees of prediction
        let (a, b) = yaw_step(0.0, 30.0);
        let q = predict(a, b, 0.005, 0.016);
        assert!(((q.yaw() - b.yaw()).to_degrees() - 5.0).abs() < 0.05);
        // moving the other way predicts the other way
        let (a, b) = yaw_step(11.0, 10.0);
        assert!(predict(a, b, 0.005, 0.008).yaw() < b.yaw());
    }

    #[test]
    fn prediction_horizon_is_capped_and_still_heads_do_not_move() {
        let (a, b) = yaw_step(10.0, 10.1);
        let near = predict(a, b, 0.005, 0.016);
        let far = predict(a, b, 0.005, 5.0);
        assert!((near.yaw() - far.yaw()).abs() < 1e-6, "horizon above 16 ms is capped");
        let s = Quat::from_yaw(0.3);
        assert!(predict(s, s, 0.005, 0.008).angle_to(s) < 1e-5);
        // degenerate timing: no extrapolation
        assert_eq!(predict(a, b, 0.0, 0.008), b);
    }

    #[test]
    fn stale_or_single_samples_are_not_extrapolated() {
        let t0 = Instant::now();
        let mk = |yaw: f32, t_us: u64, seen: Instant| Sample { q: Quat::from_yaw(yaw.to_radians()), t_us, seen };
        let prev = mk(10.0, 0, t0);
        let cur = mk(11.0, 5000, t0);
        let fresh = orientation_for_draw(Some(cur), Some(prev), t0 + std::time::Duration::from_millis(2), 0.006, true).unwrap();
        assert!(fresh.yaw() > cur.q.yaw());
        let stale = orientation_for_draw(Some(cur), Some(prev), t0 + std::time::Duration::from_millis(40), 0.006, true).unwrap();
        assert_eq!(stale, cur.q);
        assert_eq!(orientation_for_draw(Some(cur), None, t0, 0.006, true).unwrap(), cur.q);
        assert_eq!(orientation_for_draw(Some(cur), Some(prev), t0, 0.006, false).unwrap(), cur.q);
        assert!(orientation_for_draw(None, None, t0, 0.006, true).is_none());
    }

    #[test]
    fn orient_cell_keeps_the_newest_two() {
        let c = OrientCell::default();
        assert!(c.latest().0.is_none());
        c.push(Quat::IDENTITY, 1);
        c.push(Quat::from_yaw(0.1), 2);
        c.push(Quat::from_yaw(0.2), 3);
        let (n, p) = c.latest();
        assert_eq!((n.unwrap().t_us, p.unwrap().t_us), (3, 2));
        c.clear();
        assert!(c.latest().0.is_none());
    }

    #[test]
    fn latency_percentiles() {
        let mut l = Lat::new(100);
        assert!(l.report().is_none());
        for i in 1..=100 {
            l.record(i as f32);
        }
        let r = l.report().unwrap();
        assert_eq!(r.n, 100);
        assert!((r.p50_ms - 50.0).abs() <= 1.0 && (r.p95_ms - 95.0).abs() <= 1.0 && r.max_ms == 100.0);
        // the window drops the oldest
        l.record(1000.0);
        assert_eq!(l.report().unwrap().n, 100);
    }
}
