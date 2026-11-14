//! Frame-time statistics for pacing diagnostics. The window is vsynced (Fifo), so
//! pacing here means *measuring* and logging, not sleeping.

use std::collections::VecDeque;

#[derive(Debug, Clone, PartialEq)]
pub struct FrameReport {
    pub frames: usize,
    pub avg_ms: f32,
    pub p50_ms: f32,
    pub p99_ms: f32,
    pub max_ms: f32,
    /// Frames that took more than 1.5x the target interval (a missed vsync).
    pub missed: usize,
    pub fps: f32,
}

pub struct FrameStats {
    window: usize,
    times: VecDeque<f32>,
    target_ms: f32,
}

impl FrameStats {
    pub fn new(window: usize, target_hz: f32) -> Self {
        FrameStats { window: window.max(1), times: VecDeque::new(), target_ms: 1000.0 / target_hz.max(1.0) }
    }

    pub fn set_target_hz(&mut self, hz: f32) {
        self.target_ms = 1000.0 / hz.max(1.0);
    }

    pub fn target_hz(&self) -> f32 {
        1000.0 / self.target_ms
    }

    pub fn record(&mut self, ms: f32) {
        if self.times.len() == self.window {
            self.times.pop_front();
        }
        self.times.push_back(ms);
    }

    pub fn len(&self) -> usize {
        self.times.len()
    }

    pub fn is_empty(&self) -> bool {
        self.times.is_empty()
    }

    pub fn report(&self) -> Option<FrameReport> {
        if self.times.is_empty() {
            return None;
        }
        let mut v: Vec<f32> = self.times.iter().copied().collect();
        v.sort_by(|a, b| a.total_cmp(b));
        let n = v.len();
        let pct = |p: f32| v[(((n - 1) as f32) * p).round() as usize];
        let sum: f32 = v.iter().sum();
        Some(FrameReport {
            frames: n,
            avg_ms: sum / n as f32,
            p50_ms: pct(0.5),
            p99_ms: pct(0.99),
            max_ms: v[n - 1],
            missed: v.iter().filter(|&&t| t > self.target_ms * 1.5).count(),
            fps: 1000.0 / (sum / n as f32),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_has_no_report() {
        assert!(FrameStats::new(10, 60.0).report().is_none());
    }

    #[test]
    fn steady_60hz() {
        let mut s = FrameStats::new(120, 60.0);
        for _ in 0..120 {
            s.record(16.67);
        }
        let r = s.report().unwrap();
        assert_eq!(r.missed, 0);
        assert!((r.fps - 60.0).abs() < 0.1);
        assert!((r.p99_ms - 16.67).abs() < 1e-3);
    }

    #[test]
    fn counts_missed_vsyncs_and_tail() {
        let mut s = FrameStats::new(100, 90.0); // 11.1 ms target
        for i in 0..100 {
            s.record(if i % 50 == 0 { 40.0 } else { 11.1 });
        }
        let r = s.report().unwrap();
        assert_eq!(r.missed, 2);
        assert_eq!(r.max_ms, 40.0);
        assert!((r.p50_ms - 11.1).abs() < 1e-3);
        assert!(r.p99_ms >= 11.1);
    }

    #[test]
    fn window_slides() {
        let mut s = FrameStats::new(3, 60.0);
        for t in [100.0, 1.0, 1.0, 1.0] {
            s.record(t);
        }
        assert_eq!(s.len(), 3);
        assert_eq!(s.report().unwrap().max_ms, 1.0);
    }

    #[test]
    fn retargeting_changes_what_counts_as_missed() {
        let mut s = FrameStats::new(10, 120.0);
        for _ in 0..10 {
            s.record(16.0);
        }
        assert_eq!(s.report().unwrap().missed, 10);
        s.set_target_hz(60.0);
        assert_eq!(s.report().unwrap().missed, 0);
    }
}
