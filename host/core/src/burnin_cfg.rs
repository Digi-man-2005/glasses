//! Burn-in protection settings for the virtual monitors, per mode (`[burn_in.work]` / `[burn_in.game]`).
//! The compositor applies them (`screen_burnin`); the daemon owns the configuration.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModeCfg {
    /// false: no orbit, no static dimming, no idle policy for this mode.
    pub enabled: bool,
    pub orbit_radius_px: i32,
    pub orbit_step_s: f64,
    pub static_dim: bool,
    /// A block unchanged for this long starts to fade (to the midpoint, then to the floor after 3x).
    pub static_after_s: f64,
    /// Lowest brightness factor static regions reach (never below 0.4).
    pub static_floor: f32,
    pub idle_dim_after_s: f64,
    pub idle_dim_to: f32,
    pub idle_blank_after_s: f64,
    pub fade_s: f64,
    /// Share of blocks that must change within a second to count as meaningful content change.
    pub content_fraction: f32,
}

impl ModeCfg {
    /// WORK: gentle, a trader's static screens must not be disrupted.
    pub fn work() -> ModeCfg {
        ModeCfg { enabled: true, orbit_radius_px: 3, orbit_step_s: 90.0, static_dim: true, static_after_s: 600.0, static_floor: 0.75, idle_dim_after_s: 600.0, idle_dim_to: 0.40, idle_blank_after_s: 1800.0, fade_s: 8.0, content_fraction: 0.02 }
    }
    /// GAME: the original, stronger defaults.
    pub fn game() -> ModeCfg {
        ModeCfg { static_floor: 0.60, idle_dim_after_s: 300.0, idle_blank_after_s: 900.0, ..ModeCfg::work() }
    }
    pub fn off() -> ModeCfg {
        ModeCfg { enabled: false, ..ModeCfg::work() }
    }
    pub fn floor(&self) -> f32 {
        self.static_floor.clamp(0.4, 1.0)
    }
}

impl Default for ModeCfg {
    fn default() -> Self {
        ModeCfg::work()
    }
}

/// `[burn_in]` as the daemon hands it to the compositor.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BurnInCfg {
    pub work: ModeCfg,
    pub game: ModeCfg,
}

impl Default for BurnInCfg {
    fn default() -> Self {
        BurnInCfg { work: ModeCfg::work(), game: ModeCfg::game() }
    }
}

