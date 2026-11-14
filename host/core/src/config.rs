//! glassesd configuration (TOML). Unknown keys are errors so typos surface.

use crate::imu::ImuConfig;
use crate::input::InputCfg;
use crate::mode::ModesCfg;
use glasses_proto::Mode;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApiCfg {
    pub port: u16,
    pub token_file: Option<PathBuf>,
}
impl Default for ApiCfg {
    fn default() -> Self {
        ApiCfg { port: 47810, token_file: None }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceCfg {
    /// Connect to the simulator at this address instead of USB.
    pub sim_addr: Option<String>,
    pub lease_ms: u16,
    pub keepalive_ms: u64,
    /// Mode entered after a device connects ("off" | "work").
    pub start_mode: Mode,
    /// Name matched against the display EDID to find the glasses' output.
    pub edid_name: String,
    /// USB identity of the control device. TODO(vid-pid): placeholders, must match firmware.
    pub usb_vid: u16,
    pub usb_pid: u16,
    /// How long a format mismatch may last (display mode changes take a moment to be
    /// detected) before the daemon warns.
    pub mismatch_grace_ms: u64,
}
impl Default for DeviceCfg {
    fn default() -> Self {
        DeviceCfg { sim_addr: None, lease_ms: 800, keepalive_ms: 200, start_mode: Mode::Work, edid_name: "GLASSES".into(), usb_vid: 0x303A, usb_pid: 0x4001, mismatch_grace_ms: 1500 }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ImuCfg {
    pub min_cutoff: Option<f32>,
    pub beta: Option<f32>,
    pub drift_deg_per_s: Option<f32>,
    pub drift_window_deg: Option<f32>,
}

impl ImuCfg {
    pub fn build(&self) -> ImuConfig {
        let d = ImuConfig::default();
        ImuConfig {
            min_cutoff: self.min_cutoff.unwrap_or(d.min_cutoff),
            beta: self.beta.unwrap_or(d.beta),
            drift_deg_per_s: self.drift_deg_per_s.unwrap_or(d.drift_deg_per_s),
            drift_window_deg: self.drift_window_deg.unwrap_or(d.drift_window_deg),
            ..d
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub api: ApiCfg,
    pub device: DeviceCfg,
    pub modes: ModesCfg,
    pub input: InputCfg,
    pub imu: ImuCfg,
    pub display: crate::fov::DisplayCfg,
    pub work: crate::worklayout::WorkCfg,
    pub thermal: crate::thermal::ThermalCfg,
    pub burn_in: crate::burnin_cfg::BurnInCfg,
    /// Override of the per-user config directory (calibration, token).
    pub config_dir: Option<PathBuf>,
}

impl Config {
    pub fn from_toml(s: &str) -> Result<Config, String> {
        let c: Config = toml::from_str(s).map_err(|e| e.to_string())?;
        c.work.initial_layout().map_err(|e| format!("[work]: {e}"))?;
        c.display.resolve(1920, 1080).map_err(|e| format!("[display]: {e}"))?;
        let d = &c.device;
        if d.lease_ms == 0 || d.lease_ms > glasses_proto::LEASE_MAX_MS {
            return Err(format!("[device] lease_ms = {} must be 1..={}: the firmware clamps longer leases, and a lease over 800 ms would break the 1 s STANDALONE takeover", d.lease_ms, glasses_proto::LEASE_MAX_MS));
        }
        if d.keepalive_ms == 0 || d.keepalive_ms * 2 > d.lease_ms as u64 {
            return Err(format!("[device] keepalive_ms = {} must be at most half of lease_ms = {} (a lost packet must not drop ownership)", d.keepalive_ms, d.lease_ms));
        }
        if c.device.start_mode == Mode::Game {
            return Err("device.start_mode = \"game\" is not allowed (OFF -> WORK -> GAME)".into());
        }
        Ok(c)
    }

    pub fn load(path: &Path) -> Result<Config, String> {
        match std::fs::read_to_string(path) {
            Ok(s) => Config::from_toml(&s).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.config_dir.clone().unwrap_or_else(default_config_dir)
    }
}

/// The per-user config directory. `GLASSES_CONFIG_DIR` overrides it: development runs and tests set it to a temporary
/// directory so nothing ever touches the real one.
pub fn default_config_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("GLASSES_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        home.unwrap_or_default().join("Library/Application Support/glasses")
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join("glasses")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| home.map(|h| h.join(".config"))).unwrap_or_default().join("glasses")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_is_defaults() {
        let c = Config::from_toml("").unwrap();
        assert_eq!(c.api.port, 47810);
        assert_eq!(c.device.start_mode, Mode::Work);
    }

    #[test]
    fn full_example_parses() {
        let c = Config::from_toml(
            r#"
            [api]
            port = 5000
            [device]
            sim_addr = "127.0.0.1:47800"
            start_mode = "off"
            [modes.game]
            dimming = 900
            [input.work]
            tap = "next"
            [imu]
            beta = 4.0
            "#,
        )
        .unwrap();
        assert_eq!(c.api.port, 5000);
        assert_eq!(c.device.start_mode, Mode::Off);
        assert_eq!(c.imu.build().beta, 4.0);
    }

    #[test]
    fn typos_and_bad_start_mode_are_errors() {
        assert!(Config::from_toml("[api]\nprt = 1").is_err());
        assert!(Config::from_toml("[device]\nstart_mode = \"game\"").is_err());
        assert!(Config::from_toml("[modes.work]\nrenderer = \"nope\"").is_err());
    }
}
