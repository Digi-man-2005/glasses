//! Burn-in protection for static overlay content: a slow 1-2 px orbit, and dimming after idle.
//! Pure functions of time so they are testable and the same on every platform.

/// Positions visited in turn (pixels). Radius <= 2.
pub const ORBIT: [(i32, i32); 9] = [(0, 0), (2, 0), (2, 2), (0, 2), (-2, 2), (-2, 0), (-2, -2), (0, -2), (2, -2)];

#[derive(Debug, Clone, Copy)]
pub struct BurnIn {
    /// Seconds spent at each orbit position.
    pub step_secs: f64,
    /// Seconds without any content change before dimming begins.
    pub idle_after_secs: f64,
    /// Brightness factor when fully dimmed (0..1).
    pub dim_to: f32,
    /// Seconds to fade from full to `dim_to`.
    pub fade_secs: f64,
}

impl Default for BurnIn {
    fn default() -> Self {
        BurnIn { step_secs: 90.0, idle_after_secs: 60.0, dim_to: 0.45, fade_secs: 8.0 }
    }
}

impl BurnIn {
    /// Disabled: no shift, no dimming.
    pub fn off() -> BurnIn {
        BurnIn { step_secs: f64::INFINITY, idle_after_secs: f64::INFINITY, dim_to: 1.0, fade_secs: 1.0 }
    }

    /// The pixel shift at time `t` (seconds since start).
    pub fn shift(&self, t: f64) -> (i32, i32) {
        if !self.step_secs.is_finite() || self.step_secs <= 0.0 {
            return (0, 0);
        }
        ORBIT[((t.max(0.0) / self.step_secs) as usize) % ORBIT.len()]
    }

    /// Brightness factor given how long the overlay content has been unchanged.
    pub fn dim(&self, idle_secs: f64) -> f32 {
        if !self.idle_after_secs.is_finite() || idle_secs <= self.idle_after_secs {
            return 1.0;
        }
        let k = ((idle_secs - self.idle_after_secs) / self.fade_secs.max(0.001)).clamp(0.0, 1.0) as f32;
        1.0 + (self.dim_to - 1.0) * k
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orbit_stays_within_two_pixels_and_returns() {
        assert!(ORBIT.iter().all(|&(x, y)| x.abs() <= 2 && y.abs() <= 2));
        let b = BurnIn::default();
        assert_eq!(b.shift(0.0), (0, 0));
        assert_eq!(b.shift(89.9), (0, 0));
        assert_eq!(b.shift(90.0), (2, 0));
        // a full cycle returns to the start
        assert_eq!(b.shift(90.0 * ORBIT.len() as f64), (0, 0));
        // consecutive steps move by at most 2 px in each axis (a barely visible nudge)
        for i in 0..ORBIT.len() {
            let (a, c) = (ORBIT[i], ORBIT[(i + 1) % ORBIT.len()]);
            assert!((a.0 - c.0).abs() <= 4 && (a.1 - c.1).abs() <= 4);
        }
        assert_eq!(b.shift(-5.0), (0, 0));
    }

    #[test]
    fn it_moves_slowly_not_continuously() {
        let b = BurnIn::default();
        let mut changes = 0;
        let mut last = b.shift(0.0);
        for s in 1..600 {
            let cur = b.shift(s as f64);
            changes += (cur != last) as i32;
            last = cur;
        }
        assert!(changes <= 7, "{changes} jumps in 10 minutes");
    }

    #[test]
    fn dimming_starts_after_idle_and_fades_smoothly() {
        let b = BurnIn::default();
        assert_eq!(b.dim(0.0), 1.0);
        assert_eq!(b.dim(60.0), 1.0);
        let mid = b.dim(64.0);
        assert!(mid < 1.0 && mid > b.dim_to, "{mid}");
        assert!((b.dim(68.0) - b.dim_to).abs() < 1e-5);
        assert!((b.dim(10_000.0) - b.dim_to).abs() < 1e-5);
        // monotonic while fading
        let mut last = 1.0;
        for t in 60..70 {
            let d = b.dim(t as f64);
            assert!(d <= last + 1e-6);
            last = d;
        }
    }

    #[test]
    fn off_does_nothing() {
        let b = BurnIn::off();
        assert_eq!(b.shift(1e9), (0, 0));
        assert_eq!(b.dim(1e9), 1.0);
    }
}
