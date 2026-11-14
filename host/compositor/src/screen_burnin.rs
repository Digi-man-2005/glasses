//! Burn-in protection for the virtual MONITORS (the overlay has its own, see `burnin.rs`).
//! Three layers, all pure functions of time and content so they are testable without a GPU:
//!   1. a slow whole-frame pixel orbit (same shift in both eyes),
//!   2. static-region dimming: blocks of the captured picture that have not changed for a long time fade,
//!   3. an idle policy for the whole display: dim, then blank, when there is neither input nor a meaningful
//!      content change; `focus mode` pauses that (but never the orbit).
//! Values are per mode (WORK is gentler than GAME so a trading desk is not disrupted).

use serde::Serialize;

/// Block grid over the captured picture.
pub const GX: usize = 32;
pub const GY: usize = 18;
pub const BLOCKS: usize = GX * GY;
const SAMPLES: usize = 16; // 4 x 4 lattice per block

/// Whole-frame orbit, radius 3 px. Visited in turn.
pub const ORBIT3: [(i32, i32); 9] = [(0, 0), (3, 0), (3, 3), (0, 3), (-3, 3), (-3, 0), (-3, -3), (0, -3), (3, -3)];

pub use glassesd::burnin_cfg::{BurnInCfg, ModeCfg};

/// The orbit shift (pixels) at time `t` seconds. `phase_s` offsets it (different from the overlay's orbit).
pub fn orbit_shift(cfg: &ModeCfg, t: f64, phase_s: f64) -> (i32, i32) {
    if !cfg.enabled || cfg.orbit_radius_px <= 0 || !cfg.orbit_step_s.is_finite() || cfg.orbit_step_s <= 0.0 {
        return (0, 0);
    }
    let i = (((t + phase_s).max(0.0) / cfg.orbit_step_s) as usize) % ORBIT3.len();
    let (x, y) = ORBIT3[i];
    (x * cfg.orbit_radius_px / 3, y * cfg.orbit_radius_px / 3)
}

fn luma(p: &[u8]) -> i32 {
    // BGRA
    (p[0] as i32 * 29 + p[1] as i32 * 150 + p[2] as i32 * 77) >> 8
}

/// Tracks how long every block of one captured picture has been unchanged and what dim factor it gets.
#[derive(Debug, Clone)]
pub struct StaticTracker {
    size: (u32, u32),
    prev: Vec<[u8; SAMPLES]>,
    unchanged_s: Vec<f32>,
    dim: Vec<f32>,
    /// (time, blocks changed) in the last second
    recent: std::collections::VecDeque<(f64, usize)>,
}

impl Default for StaticTracker {
    fn default() -> Self {
        StaticTracker { size: (0, 0), prev: vec![], unchanged_s: vec![0.0; BLOCKS], dim: vec![1.0; BLOCKS], recent: Default::default() }
    }
}

impl StaticTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Look at a new captured frame (BGRA, tightly packed). Returns how many blocks changed.
    pub fn observe(&mut self, w: u32, h: u32, bgra: &[u8], now_s: f64) -> usize {
        if w == 0 || h == 0 || bgra.len() < (w as usize) * (h as usize) * 4 {
            return 0;
        }
        let fresh = self.size != (w, h) || self.prev.len() != BLOCKS;
        if fresh {
            self.size = (w, h);
            self.prev = vec![[0; SAMPLES]; BLOCKS];
            self.unchanged_s = vec![0.0; BLOCKS];
            self.dim = vec![1.0; BLOCKS];
        }
        let (bw, bh) = (w as usize / GX, h as usize / GY);
        if bw < 4 || bh < 4 {
            return 0;
        }
        let mut changed = 0;
        for by in 0..GY {
            for bx in 0..GX {
                let mut s = [0u8; SAMPLES];
                for k in 0..SAMPLES {
                    let (sx, sy) = (bx * bw + (k % 4) * bw / 4 + bw / 8, by * bh + (k / 4) * bh / 4 + bh / 8);
                    let o = (sy * w as usize + sx) * 4;
                    s[k] = luma(&bgra[o..o + 4]).clamp(0, 255) as u8;
                }
                let i = by * GX + bx;
                let (mut sum, mut max) = (0i32, 0i32);
                for k in 0..SAMPLES {
                    let d = (s[k] as i32 - self.prev[i][k] as i32).abs();
                    sum += d;
                    max = max.max(d);
                }
                // a real change: some sample moved clearly, or many moved a little (video noise stays under both)
                if !fresh && (max > 24 || sum > 80) {
                    self.unchanged_s[i] = 0.0;
                    changed += 1;
                }
                self.prev[i] = s;
            }
        }
        if !fresh {
            self.recent.push_back((now_s, changed));
        }
        while self.recent.front().map_or(false, |(t, _)| now_s - *t > 1.0) {
            self.recent.pop_front();
        }
        changed
    }

    /// Time passes: unchanged blocks age, dim factors move toward their targets (down slowly, back up quickly).
    pub fn advance(&mut self, dt_s: f64, cfg: &ModeCfg) {
        let dt = dt_s.max(0.0) as f32;
        let floor = cfg.floor();
        let mid = (1.0 + floor) / 2.0;
        let t1 = cfg.static_after_s as f32;
        let (t2, fade) = (t1 * 3.0, cfg.fade_s.max(0.5) as f32 * 7.5); // ~60 s fades at the default 8 s
        for i in 0..BLOCKS {
            self.unchanged_s[i] += dt;
            let u = self.unchanged_s[i];
            let target = if !cfg.enabled || !cfg.static_dim || !t1.is_finite() {
                1.0
            } else if u < t1 {
                1.0
            } else if u < t1 + fade {
                1.0 + (mid - 1.0) * ((u - t1) / fade)
            } else if u < t2 {
                mid
            } else if u < t2 + fade {
                mid + (floor - mid) * ((u - t2) / fade)
            } else {
                floor
            };
            let cur = self.dim[i];
            self.dim[i] = if target < cur { (cur - dt * (1.0 - floor) / fade.max(1.0)).max(target) } else { (cur + dt * 0.5).min(target) };
        }
    }

    pub fn map(&self) -> &[f32] {
        &self.dim
    }

    /// Share (0..1) of blocks that currently have any dimming.
    pub fn dimmed_share(&self) -> f32 {
        self.dim.iter().filter(|d| **d < 0.995).count() as f32 / BLOCKS as f32
    }

    /// Share of blocks that changed during the last second (drives "meaningful content change").
    pub fn recent_change_share(&self) -> f32 {
        let c: usize = self.recent.iter().map(|(_, n)| *n).max().unwrap_or(0);
        // blocks changing in successive frames are mostly the same blocks: the largest burst is the honest measure
        c as f32 / BLOCKS as f32
    }

    pub fn reset(&mut self) {
        *self = StaticTracker::default();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleState {
    Active,
    Dimming,
    Blank,
}

/// The whole-display idle policy. Idle = neither input NOR meaningful content change.
#[derive(Debug, Clone)]
pub struct Idle {
    last_input: f64,
    last_content: f64,
    pub focus_mode: bool,
}

impl Idle {
    pub fn new(now_s: f64) -> Idle {
        Idle { last_input: now_s, last_content: now_s, focus_mode: false }
    }
    pub fn input(&mut self, now_s: f64) {
        self.last_input = now_s;
    }
    pub fn content_changed(&mut self, now_s: f64) {
        self.last_content = now_s;
    }
    /// Seconds with neither input nor content change.
    pub fn idle_s(&self, now_s: f64) -> f64 {
        (now_s - self.last_input.max(self.last_content)).max(0.0)
    }
    /// The brightness factor (1 = untouched, 0 = blank) and state. Any activity snaps back to 1 at once.
    pub fn factor(&self, now_s: f64, cfg: &ModeCfg) -> (IdleState, f32) {
        if !cfg.enabled || self.focus_mode {
            return (IdleState::Active, 1.0);
        }
        let idle = self.idle_s(now_s);
        if idle >= cfg.idle_blank_after_s {
            return (IdleState::Blank, 0.0);
        }
        if idle <= cfg.idle_dim_after_s {
            return (IdleState::Active, 1.0);
        }
        let k = ((idle - cfg.idle_dim_after_s) / cfg.fade_s.max(0.001)).clamp(0.0, 1.0) as f32;
        (IdleState::Dimming, 1.0 + (cfg.idle_dim_to - 1.0) * k)
    }
}

/// Everything the compositor keeps for the monitors' burn-in protection.
pub struct ScreenProtect {
    pub cfg: BurnInCfg,
    /// true while the renderer is the anchored GAME view
    pub game: bool,
    pub idle: Idle,
    trackers: Vec<StaticTracker>,
    last_adv: Option<f64>,
    phase_s: f64,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// Orbit shift for the monitors (both eyes).
    pub shift: (i32, i32),
    /// Idle factor: 1 normal, down to 0 blank.
    pub idle_factor: f32,
    pub idle_state: IdleState,
    /// Per slot dim maps (GX x GY, row major); empty when nothing is dimmed.
    pub dimmaps: Vec<Option<Vec<f32>>>,
    /// Any dimming at all is active (drives the subtle indicator).
    pub dimming_active: bool,
}

impl ScreenProtect {
    pub fn new(now_s: f64) -> ScreenProtect {
        ScreenProtect { cfg: BurnInCfg::default(), game: false, idle: Idle::new(now_s), trackers: vec![], last_adv: None, phase_s: 135.0, enabled: true }
    }

    pub fn active_cfg(&self) -> ModeCfg {
        if !self.enabled {
            return ModeCfg::off();
        }
        if self.game { self.cfg.game.clone() } else { self.cfg.work.clone() }
    }

    pub fn tracker(&mut self, slot: usize) -> &mut StaticTracker {
        while self.trackers.len() <= slot {
            self.trackers.push(StaticTracker::new());
        }
        &mut self.trackers[slot]
    }

    /// A new captured frame for `slot`.
    pub fn frame(&mut self, slot: usize, w: u32, h: u32, bgra: &[u8], now_s: f64) {
        let share = {
            let t = self.tracker(slot);
            t.observe(w, h, bgra, now_s);
            t.recent_change_share()
        };
        if share >= self.active_cfg().content_fraction.max(1.0 / BLOCKS as f32) {
            self.idle.content_changed(now_s);
        }
    }

    /// Once per displayed frame.
    pub fn tick(&mut self, now_s: f64, slots: usize) -> Frame {
        let cfg = self.active_cfg();
        let dt = self.last_adv.map_or(0.0, |p| now_s - p);
        self.last_adv = Some(now_s);
        let mut dimmaps = Vec::with_capacity(slots);
        for s in 0..slots {
            let t = self.tracker(s);
            t.advance(dt, &cfg);
            dimmaps.push(if cfg.enabled && cfg.static_dim && t.dimmed_share() > 0.0 { Some(t.map().to_vec()) } else { None });
        }
        let (idle_state, idle_factor) = self.idle.factor(now_s, &cfg);
        let dimming_active = idle_state != IdleState::Active || dimmaps.iter().any(|m| m.is_some());
        Frame { shift: orbit_shift(&cfg, now_s, self.phase_s), idle_factor, idle_state, dimmaps, dimming_active }
    }

    pub fn dimmed_share(&self) -> f32 {
        self.trackers.iter().map(|t| t.dimmed_share()).fold(0.0, f32::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, v: u8) -> Vec<u8> {
        vec![v; (w * h * 4) as usize]
    }

    /// A frame with a bright square in block (bx, by) and grey elsewhere.
    fn with_square(w: u32, h: u32, bx: usize, by: usize, v: u8) -> Vec<u8> {
        let mut f = solid(w, h, 60);
        let (bw, bh) = (w as usize / GX, h as usize / GY);
        for y in by * bh..(by + 1) * bh {
            for x in bx * bw..(bx + 1) * bw {
                let o = (y * w as usize + x) * 4;
                f[o..o + 3].copy_from_slice(&[v, v, v]);
            }
        }
        f
    }

    const W: u32 = 640;
    const H: u32 = 360;

    #[test]
    fn orbit_is_radius_three_slow_and_returns() {
        let c = ModeCfg::work();
        assert_eq!(orbit_shift(&c, 0.0, 0.0), (0, 0));
        assert_eq!(orbit_shift(&c, 90.0, 0.0), (3, 0));
        assert_eq!(orbit_shift(&c, 90.0 * 9.0, 0.0), (0, 0));
        for t in 0..3000 {
            let (x, y) = orbit_shift(&c, t as f64, 135.0);
            assert!(x.abs() <= 3 && y.abs() <= 3);
        }
        // a different phase from the overlay's own orbit
        assert_ne!(orbit_shift(&c, 0.0, 135.0), orbit_shift(&c, 0.0, 0.0));
        // a smaller radius scales the same path; disabled / zero radius never moves
        assert_eq!(orbit_shift(&ModeCfg { orbit_radius_px: 1, ..ModeCfg::work() }, 90.0, 0.0), (1, 0));
        assert_eq!(orbit_shift(&ModeCfg::off(), 90.0, 0.0), (0, 0));
        assert_eq!(orbit_shift(&ModeCfg { orbit_radius_px: 0, ..ModeCfg::work() }, 90.0, 0.0), (0, 0));
        // few jumps in ten minutes
        let mut last = orbit_shift(&c, 0.0, 0.0);
        let mut jumps = 0;
        for s in 1..600 {
            let cur = orbit_shift(&c, s as f64, 0.0);
            jumps += (cur != last) as i32;
            last = cur;
        }
        assert!(jumps <= 7);
    }

    #[test]
    fn defaults_are_gentler_in_work_than_in_game() {
        let (w, g) = (ModeCfg::work(), ModeCfg::game());
        assert_eq!((w.idle_dim_after_s, w.idle_blank_after_s, w.static_floor), (600.0, 1800.0, 0.75));
        assert_eq!((g.idle_dim_after_s, g.idle_blank_after_s, g.static_floor), (300.0, 900.0, 0.60));
        assert_eq!((w.orbit_radius_px, g.orbit_radius_px), (3, 3));
    }

    #[test]
    fn a_static_block_dims_in_two_stages_a_moving_block_never_does() {
        let cfg = ModeCfg::work();
        let mut t = StaticTracker::new();
        let mut now = 0.0;
        // first frame: nothing known yet
        t.observe(W, H, &with_square(W, H, 5, 5, 200), now);
        // a block that keeps flickering (video) while the rest is static
        for step in 0..4000 {
            now += 1.0;
            t.advance(1.0, &cfg);
            let v = if step % 2 == 0 { 60 } else { 230 };
            t.observe(W, H, &with_square(W, H, 20, 10, v), now);
        }
        let m = t.map();
        let idx = |bx: usize, by: usize| by * GX + bx;
        assert_eq!(m[idx(20, 10)], 1.0, "a changing block is never dimmed");
        let floor = cfg.static_floor;
        assert!((m[idx(0, 0)] - floor).abs() < 1e-3, "after 30+ minutes static it sits at the floor: {}", m[idx(0, 0)]);
        // stage one: between 10 min and 30 min it holds the midpoint
        let mut t = StaticTracker::new();
        t.observe(W, H, &solid(W, H, 60), 0.0);
        for _ in 0..900 {
            t.advance(1.0, &cfg);
        }
        let mid = (1.0 + floor) / 2.0;
        assert!((t.map()[0] - mid).abs() < 1e-3, "{}", t.map()[0]);
        // never below the floor, floor clamped at 0.4
        let mut t = StaticTracker::new();
        t.observe(W, H, &solid(W, H, 60), 0.0);
        let c = ModeCfg { static_floor: 0.1, ..ModeCfg::work() };
        for _ in 0..5000 {
            t.advance(1.0, &c);
        }
        assert!((t.map()[0] - 0.4).abs() < 1e-3);
    }

    #[test]
    fn a_change_brings_the_block_back_smoothly_and_neighbours_stay_dim() {
        let cfg = ModeCfg::work();
        let mut t = StaticTracker::new();
        t.observe(W, H, &solid(W, H, 60), 0.0);
        for _ in 0..2500 {
            t.advance(1.0, &cfg);
        }
        let i = 7 * GX + 7;
        assert!(t.map()[i] < 0.8);
        t.observe(W, H, &with_square(W, H, 7, 7, 230), 2500.0);
        // not instant: it recovers over a couple of seconds
        t.advance(0.1, &cfg);
        assert!(t.map()[i] > 0.76 && t.map()[i] < 1.0);
        for _ in 0..30 {
            t.advance(0.1, &cfg);
        }
        assert_eq!(t.map()[i], 1.0);
        assert!(t.map()[i + 1] < 0.8, "the neighbouring block did not change");
    }

    #[test]
    fn disabled_static_dimming_and_a_size_change_reset_everything() {
        let mut t = StaticTracker::new();
        t.observe(W, H, &solid(W, H, 60), 0.0);
        for _ in 0..2500 {
            t.advance(1.0, &ModeCfg { static_dim: false, ..ModeCfg::work() });
        }
        assert!(t.map().iter().all(|d| *d == 1.0) && t.dimmed_share() == 0.0);
        for _ in 0..2500 {
            t.advance(1.0, &ModeCfg::work());
        }
        assert!(t.dimmed_share() > 0.99);
        t.observe(W / 2, H / 2, &solid(W / 2, H / 2, 60), 3000.0); // the source changed size
        assert_eq!(t.dimmed_share(), 0.0);
        // tiny pictures are ignored, not crashed on
        assert_eq!(t.observe(8, 8, &solid(8, 8, 1), 1.0), 0);
        assert_eq!(t.observe(0, 0, &[], 1.0), 0);
        assert_eq!(t.observe(W, H, &[0; 10], 1.0), 0);
    }

    #[test]
    fn a_ticking_clock_is_not_a_meaningful_change_but_a_video_is() {
        let cfg = ModeCfg::work();
        let mut p = ScreenProtect::new(0.0);
        p.frame(0, W, H, &solid(W, H, 60), 0.0);
        // one block changes every second (a clock): activity never registers
        for s in 1..=1200u32 {
            let v = if s % 2 == 0 { 60 } else { 200 };
            p.frame(0, W, H, &with_square(W, H, 30, 1, v), s as f64);
        }
        assert_eq!(p.idle.factor(1200.0, &cfg).0, IdleState::Dimming, "only a clock changed: the display is idle");
        // a large part of the picture changes: meaningful, wakes at once
        for s in 0..5 {
            let mut f = solid(W, H, 60);
            for px in f.chunks_mut(4).take(W as usize * 200) {
                px[..3].copy_from_slice(&[(50 * s + 20) as u8; 3]);
            }
            p.frame(0, W, H, &f, 1200.0 + s as f64 * 0.1);
        }
        assert_eq!(p.idle.factor(1200.5, &cfg), (IdleState::Active, 1.0));
    }

    #[test]
    fn idle_needs_neither_input_nor_content_and_wakes_instantly() {
        let cfg = ModeCfg::work();
        let mut i = Idle::new(0.0);
        assert_eq!(i.factor(599.0, &cfg), (IdleState::Active, 1.0));
        let (s, f) = i.factor(604.0, &cfg);
        assert!(s == IdleState::Dimming && f < 1.0 && f > cfg.idle_dim_to, "{f}");
        let (st, f) = i.factor(608.0, &cfg);
        assert!(st == IdleState::Dimming && (f - cfg.idle_dim_to).abs() < 1e-5);
        assert_eq!(i.factor(1799.0, &cfg).0, IdleState::Dimming);
        assert_eq!(i.factor(1800.0, &cfg), (IdleState::Blank, 0.0));
        // input alone resets it; so does content change alone
        i.input(1801.0);
        assert_eq!(i.factor(1801.0, &cfg), (IdleState::Active, 1.0));
        assert_eq!(i.factor(1801.0 + 599.0, &cfg).0, IdleState::Active);
        assert_eq!(i.factor(1801.0 + 601.0, &cfg).0, IdleState::Dimming);
        i.content_changed(2500.0);
        assert_eq!(i.factor(2500.0 + 300.0, &cfg).0, IdleState::Active);
        // input a minute ago AND no content change: still counting from the later of the two
        let mut j = Idle::new(0.0);
        j.input(500.0);
        assert_eq!(j.factor(1000.0, &cfg).0, IdleState::Active);
        assert_eq!(j.factor(1101.0, &cfg).0, IdleState::Dimming);
        // monotonic fade
        let mut last = 1.0;
        for s in 600..620 {
            let (_, f) = Idle::new(0.0).factor(s as f64, &cfg);
            assert!(f <= last + 1e-6);
            last = f;
        }
    }

    #[test]
    fn focus_mode_pauses_idle_but_not_the_orbit() {
        let cfg = ModeCfg::work();
        let mut p = ScreenProtect::new(0.0);
        p.idle.focus_mode = true;
        let f = p.tick(5000.0, 1);
        assert_eq!((f.idle_state, f.idle_factor), (IdleState::Active, 1.0));
        assert_ne!(orbit_shift(&cfg, 5000.0, 135.0), (99, 99));
        assert_eq!(f.shift, orbit_shift(&cfg, 5000.0, 135.0), "the orbit keeps running");
        p.idle.focus_mode = false;
        assert_eq!(p.tick(5001.0, 1).idle_state, IdleState::Blank);
    }

    #[test]
    fn per_mode_configuration_selects_the_right_values() {
        let mut p = ScreenProtect::new(0.0);
        p.cfg.game.idle_dim_after_s = 10.0;
        p.cfg.game.idle_blank_after_s = 20.0;
        assert_eq!(p.tick(15.0, 1).idle_state, IdleState::Active, "WORK is gentler");
        p.game = true;
        assert_eq!(p.tick(15.0, 1).idle_state, IdleState::Dimming);
        assert_eq!(p.tick(25.0, 1).idle_state, IdleState::Blank);
        p.enabled = false;
        let f = p.tick(30.0, 1);
        assert_eq!((f.idle_state, f.shift, f.dimming_active), (IdleState::Active, (0, 0), false), "globally off");
    }

    #[test]
    fn the_indicator_flag_follows_any_dimming() {
        let mut p = ScreenProtect::new(0.0);
        p.frame(0, W, H, &solid(W, H, 60), 0.0);
        assert!(!p.tick(1.0, 1).dimming_active);
        let mut f = p.tick(1.0, 1);
        for s in 2..1200 {
            f = p.tick(s as f64 * 1.0, 1); // static picture, no input: static dimming, then idle
        }
        assert!(f.dimming_active && f.dimmaps[0].is_some());
        p.idle.input(1200.0);
        p.frame(0, W, H, &with_square(W, H, 3, 3, 230), 1200.0);
        assert!(p.dimmed_share() > 0.0);
    }
}
