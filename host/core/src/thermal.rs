//! Thermal policy, host side: turns the firmware's thermal events and the polled temperature into what the
//! user sees and what the host does (indicator, notices, refresh cap, anchor permission). Pure and testable;
//! the daemon applies the decisions. The firmware owns brightness (it caps it itself); the host never
//! double-dims, it only reduces its own load and tells the user.

use glasses_proto::ThermalLevel;
use serde::Deserialize;
use std::collections::VecDeque;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThermalCfg {
    /// false: observe and report only, never cap anything (lab work).
    pub enabled: bool,
    /// GAME refresh cap while the firmware has reduced the brightness.
    pub reduced_refresh_cap_hz: u16,
    /// GAME refresh cap at critical, and while the display is off.
    pub critical_refresh_cap_hz: u16,
    /// Seconds between temperature polls.
    pub poll_s: u64,
    /// Seconds of temperature history kept for status/graphs.
    pub history_s: u64,
    /// Temperature (C) above which a host with no firmware events yet (just reconnected) assumes the glasses
    /// are already limited. Must match the firmware limit (default 45 C).
    pub limit_c: f32,
}

impl Default for ThermalCfg {
    fn default() -> Self {
        ThermalCfg { enabled: true, reduced_refresh_cap_hz: 90, critical_refresh_cap_hz: 60, poll_s: 5, history_s: 600, limit_c: 45.0 }
    }
}

/// What the host should do right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub level: ThermalLevel,
    /// Refresh ceiling for the current thermal state (None = no cap).
    pub refresh_cap_hz: Option<u16>,
    /// The 3DoF anchor may not run while it is hot.
    pub anchor_allowed: bool,
    /// Persistent one-line indicator (None = nothing to show).
    pub indicator: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ThermalPolicy {
    cfg: ThermalCfg,
    level: ThermalLevel,
    cap_permille: u16,
    temp_x10: Option<i16>,
    /// True when the level was inferred from the temperature, not reported by the firmware.
    assumed: bool,
    history: VecDeque<(u64, i16)>,
}

impl ThermalPolicy {
    pub fn new(cfg: ThermalCfg) -> ThermalPolicy {
        ThermalPolicy { cfg, level: ThermalLevel::Clear, cap_permille: 1000, temp_x10: None, assumed: false, history: VecDeque::new() }
    }

    pub fn level(&self) -> ThermalLevel {
        self.level
    }
    pub fn cap_permille(&self) -> u16 {
        self.cap_permille
    }
    pub fn temp_c(&self) -> Option<f32> {
        self.temp_x10.map(|t| t as f32 / 10.0)
    }
    pub fn history(&self) -> impl Iterator<Item = &(u64, i16)> {
        self.history.iter()
    }

    /// A new connection: the device may have changed state while we were away. Forget the level (the firmware
    /// re-sends events as its state changes) but keep the history.
    pub fn reconnected(&mut self) {
        self.level = ThermalLevel::Clear;
        self.cap_permille = 1000;
        self.assumed = false;
    }

    pub fn decision(&self) -> Decision {
        let (refresh_cap_hz, anchor_allowed) = if !self.cfg.enabled {
            (None, true)
        } else {
            match self.level {
                ThermalLevel::Clear => (None, true),
                ThermalLevel::Reduced => (Some(self.cfg.reduced_refresh_cap_hz), true),
                ThermalLevel::Critical | ThermalLevel::Shutdown => (Some(self.cfg.critical_refresh_cap_hz), false),
            }
        };
        let indicator = match self.level {
            ThermalLevel::Clear => None,
            ThermalLevel::Reduced | ThermalLevel::Critical => Some(format!("Warm: brightness limited to {}%", self.cap_permille / 10)),
            ThermalLevel::Shutdown => Some("Too hot: display off until it cools".to_string()),
        };
        Decision { level: self.level, refresh_cap_hz, anchor_allowed, indicator }
    }

    /// The firmware reported a thermal event. Returns the user notice for a level change (not for every
    /// brightness step inside a level).
    pub fn on_event(&mut self, level: ThermalLevel, cap_permille: u16, temp_x10: i16, now_s: u64) -> Option<String> {
        self.record(temp_x10, now_s);
        let before = self.level;
        self.level = level;
        self.cap_permille = cap_permille;
        self.assumed = false;
        notice(before, level, cap_permille, &self.cfg)
    }

    /// A polled temperature. Also covers a host that reconnected to glasses that are already hot and gets no
    /// event because the firmware is already at its minimum brightness.
    pub fn on_temp(&mut self, temp_x10: i16, now_s: u64) -> Option<String> {
        self.record(temp_x10, now_s);
        if self.level == ThermalLevel::Clear && (temp_x10 as f32) / 10.0 > self.cfg.limit_c {
            self.level = ThermalLevel::Reduced;
            self.assumed = true;
            return Some("Glasses are warm: the firmware limits the brightness".to_string());
        }
        None
    }

    fn record(&mut self, temp_x10: i16, now_s: u64) {
        self.temp_x10 = Some(temp_x10);
        if self.history.back().map_or(true, |(t, _)| now_s > *t) {
            self.history.push_back((now_s, temp_x10));
        }
        while self.history.front().map_or(false, |(t, _)| now_s.saturating_sub(*t) > self.cfg.history_s) {
            self.history.pop_front();
        }
    }

    pub fn assumed(&self) -> bool {
        self.assumed
    }
}

fn notice(before: ThermalLevel, now: ThermalLevel, cap: u16, cfg: &ThermalCfg) -> Option<String> {
    use ThermalLevel::*;
    if before == now {
        return None;
    }
    Some(match (before, now) {
        (_, Shutdown) => "Glasses too hot: display off until they cool down".to_string(),
        (Shutdown, _) => format!("Glasses cooling: display back on at {}% brightness", cap / 10),
        (Clear, Reduced) => format!("Glasses warm: brightness limited to {}%", cap / 10),
        (_, Critical) => format!("Glasses hot: brightness {}%, refresh {} Hz, 3DoF anchor off", cap / 10, cfg.critical_refresh_cap_hz),
        (Critical, Reduced) => format!("Glasses cooling: brightness {}%", cap / 10),
        (_, Clear) => "Glasses cooled down: back to normal".to_string(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ThermalLevel::*;

    fn p() -> ThermalPolicy {
        ThermalPolicy::new(ThermalCfg::default())
    }

    #[test]
    fn a_full_cycle_gives_one_notice_per_level_change() {
        let mut t = p();
        assert_eq!(t.decision().refresh_cap_hz, None);
        assert!(t.decision().anchor_allowed && t.decision().indicator.is_none());
        // heating: each brightness step is an event, only the first at a level speaks
        let n1 = t.on_event(Reduced, 900, 460, 10);
        assert_eq!(n1.as_deref(), Some("Glasses warm: brightness limited to 90%"));
        assert_eq!(t.on_event(Reduced, 800, 470, 15), None);
        assert_eq!(t.decision().refresh_cap_hz, Some(90));
        assert_eq!(t.decision().indicator.as_deref(), Some("Warm: brightness limited to 80%"), "the indicator tracks the cap");
        assert!(t.decision().anchor_allowed);
        let n2 = t.on_event(Critical, 300, 500, 20).unwrap();
        assert!(n2.contains("refresh 60 Hz") && n2.contains("anchor off"), "{n2}");
        assert_eq!((t.decision().refresh_cap_hz, t.decision().anchor_allowed), (Some(60), false));
        let n3 = t.on_event(Shutdown, 200, 560, 30).unwrap();
        assert!(n3.contains("display off"));
        assert_eq!(t.decision().indicator.as_deref(), Some("Too hot: display off until it cools"));
        assert!(!t.decision().anchor_allowed);
        // cooling
        assert!(t.on_event(Critical, 200, 400, 100).unwrap().contains("display back on at 20%"));
        assert_eq!(t.on_event(Critical, 300, 395, 105), None);
        assert!(t.on_event(Reduced, 400, 390, 110).unwrap().contains("cooling"));
        assert!(t.on_event(Clear, 1000, 380, 120).unwrap().contains("back to normal"));
        assert_eq!(t.decision().refresh_cap_hz, None);
        assert!(t.decision().indicator.is_none() && t.decision().anchor_allowed);
    }

    #[test]
    fn disabled_policy_reports_but_never_caps() {
        let mut t = ThermalPolicy::new(ThermalCfg { enabled: false, ..Default::default() });
        t.on_event(Critical, 200, 520, 1);
        let d = t.decision();
        assert_eq!((d.refresh_cap_hz, d.anchor_allowed), (None, true));
        assert!(d.indicator.is_some(), "the user is still told");
        assert_eq!(t.level(), Critical);
    }

    #[test]
    fn hot_glasses_after_a_reconnect_are_noticed_without_an_event() {
        let mut t = p();
        t.on_event(Critical, 200, 500, 1);
        t.reconnected();
        assert_eq!(t.level(), Clear);
        // 44.9 C: nothing to say
        assert_eq!(t.on_temp(449, 10), None);
        // 47 C and no event (the firmware is already at its minimum): assume limited
        assert!(t.on_temp(470, 15).unwrap().contains("warm"));
        assert!(t.assumed() && t.level() == Reduced);
        // the firmware's real report replaces the assumption
        t.on_event(Critical, 200, 470, 20);
        assert!(!t.assumed() && t.level() == Critical);
        // an already-limited policy does not repeat the assumption notice
        assert_eq!(t.on_temp(480, 25), None);
    }

    #[test]
    fn history_is_bounded_ordered_and_kept_across_reconnects() {
        let mut t = ThermalPolicy::new(ThermalCfg { history_s: 60, ..Default::default() });
        for s in 0..200u64 {
            t.on_temp(300 + (s % 10) as i16, s);
        }
        let h: Vec<(u64, i16)> = t.history().copied().collect();
        assert!(h.len() <= 61 && h.len() >= 59, "{}", h.len());
        assert!(h.windows(2).all(|w| w[0].0 < w[1].0));
        t.reconnected();
        assert_eq!(t.history().count(), h.len());
        // two samples in the same second keep only the first (no duplicates)
        let n = t.history().count();
        t.on_temp(311, 199);
        assert_eq!(t.history().count(), n);
        assert_eq!(t.temp_c(), Some(31.1));
    }
}
