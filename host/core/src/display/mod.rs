//! OS display control behind a trait, with a simulated display for tests and demos.
//!
//! Safety rules (see `manager`):
//! - only a display identified as the glasses' is ever touched (never the user's own screen),
//! - only modes the display advertises (EDID); never custom resolutions,
//! - the original mode is recorded before the first change and always restored: on normal exit,
//!   panic, crash and kill -9 (guard process) and, if even that fails, by a journal at next start.

pub mod manager;
pub mod os;
pub mod linux;
pub mod sim;

pub use manager::{Applied, DisplayManager, DisplayPolicy, GuardMode, Journal};
pub use sim::{SimConfig, SimDisplay};

use serde::{Deserialize, Serialize};
use std::sync::Mutex;

/// A display mode. `vrr` is the supported refresh range for variable-refresh modes (then `hz`
/// is the top of the range).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vrr: Option<(u32, u32)>,
    /// A scaled (Retina) mode: width/height are logical points, pixels are doubled. Matters for
    /// restore: a display can have a HiDPI and a non-HiDPI mode of the same logical size.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidpi: bool,
}

impl DisplayMode {
    pub fn fixed(width: u32, height: u32, hz: u32) -> DisplayMode {
        DisplayMode { width, height, hz, vrr: None, hidpi: false }
    }
    pub fn vrr(width: u32, height: u32, min_hz: u32, max_hz: u32) -> DisplayMode {
        DisplayMode { width, height, hz: max_hz, vrr: Some((min_hz, max_hz)), hidpi: false }
    }
    /// `1920x1080@120`, `1920x1080@48-120vrr`, `1470x956@60hidpi`.
    pub fn label(&self) -> String {
        let hi = if self.hidpi { "hidpi" } else { "" };
        match self.vrr {
            Some((a, b)) => format!("{}x{}@{a}-{b}vrr{hi}", self.width, self.height),
            None => format!("{}x{}@{}{hi}", self.width, self.height, self.hz),
        }
    }
    pub fn parse(s: &str) -> Option<DisplayMode> {
        let (s, hidpi) = match s.strip_suffix("hidpi") {
            Some(r) => (r, true),
            None => (s, false),
        };
        let mut m = DisplayMode::parse_plain(s)?;
        m.hidpi = hidpi;
        Some(m)
    }
    fn parse_plain(s: &str) -> Option<DisplayMode> {
        let (res, rate) = s.split_once('@')?;
        let (w, h) = res.split_once('x')?;
        let (width, height) = (w.parse().ok()?, h.parse().ok()?);
        if let Some(r) = rate.strip_suffix("vrr") {
            let (a, b) = r.split_once('-')?;
            return Some(DisplayMode::vrr(width, height, a.parse().ok()?, b.parse().ok()?));
        }
        Some(DisplayMode::fixed(width, height, rate.parse().ok()?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    /// Backend-specific, stable for the life of the display ("sim:1", "cg:69733376").
    pub id: String,
    /// Matched against the configured EDID name.
    pub name: String,
    pub builtin: bool,
    pub current: DisplayMode,
}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum DisplayError {
    #[error("display {0} not found")]
    NotFound(String),
    #[error("no advertised mode {wanted} (closest on offer: {closest})")]
    NotAdvertised { wanted: String, closest: String },
    #[error("refused: {0}")]
    Refused(String),
    #[error("the display did not take the mode: asked for {wanted}, it is on {got}")]
    NotHonored { wanted: String, got: String },
    #[error("{0}")]
    Os(String),
    #[error("not supported on this platform: {0}")]
    Unsupported(String),
}

/// A source of display control. Implementations must make changes temporary / app-scoped
/// where the OS allows it.
pub trait DisplayBackend: Send + Sync {
    fn name(&self) -> &'static str;
    /// A string `open_backend` can use to reconstruct this backend in another process (the guard).
    fn spec(&self) -> String;
    fn list(&self) -> Result<Vec<DisplayInfo>, DisplayError>;
    fn modes(&self, id: &str) -> Result<Vec<DisplayMode>, DisplayError>;
    fn current(&self, id: &str) -> Result<DisplayMode, DisplayError>;
    fn set_mode(&self, id: &str, mode: &DisplayMode) -> Result<(), DisplayError>;
    /// false: this backend can only list (a desktop with no tool to change modes); the manager then says so
    /// instead of trying and failing.
    fn can_set(&self) -> bool {
        true
    }
}

/// Rebuild a backend from its `spec()` (used by the guard process and journal recovery).
pub fn open_backend(spec: &str) -> Result<Box<dyn DisplayBackend>, DisplayError> {
    if let Some(path) = spec.strip_prefix("sim:") {
        return Ok(Box::new(SimDisplay::file(path)));
    }
    if spec == "os" {
        return Ok(os::platform_backend());
    }
    Err(DisplayError::Unsupported(format!("unknown display backend {spec:?}")))
}

/// What the compositor/daemon wants the display to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    /// Prefer a variable-refresh mode covering `hz` if the display has one.
    pub vrr: bool,
}

/// Pick an advertised mode: same resolution only, exact refresh (or a VRR mode covering it when
/// asked), else the highest refresh not above the request. Never invents a mode.
pub fn choose_mode(modes: &[DisplayMode], want: &Wanted) -> Result<DisplayMode, DisplayError> {
    let same_res: Vec<&DisplayMode> = modes.iter().filter(|m| m.width == want.width && m.height == want.height).collect();
    if want.vrr {
        if let Some(m) = same_res.iter().find(|m| m.vrr.map(|(a, b)| a <= want.hz && want.hz <= b).unwrap_or(false)) {
            return Ok((*m).clone());
        }
    }
    if let Some(m) = same_res.iter().find(|m| m.vrr.is_none() && m.hz == want.hz) {
        return Ok((*m).clone());
    }
    if let Some(m) = same_res.iter().filter(|m| m.vrr.is_none() && m.hz < want.hz).max_by_key(|m| m.hz) {
        return Ok((*m).clone());
    }
    let wanted = format!("{}x{}@{}", want.width, want.height, want.hz);
    let closest = same_res.iter().map(|m| m.label()).collect::<Vec<_>>().join(", ");
    Err(DisplayError::NotAdvertised { wanted, closest: if closest.is_empty() { "none at that resolution".into() } else { closest } })
}

/// Display mode for a bridge format: side-by-side doubles the width.
pub fn mode_for(sbs: bool, panel_w: u32, panel_h: u32, hz: u32) -> DisplayMode {
    DisplayMode::fixed(if sbs { panel_w * 2 } else { panel_w }, panel_h, hz)
}

pub trait AudioController: Send + Sync {
    fn set_profile(&self, p: crate::mode::AudioProfile);
}

pub struct StubAudio;

impl AudioController for StubAudio {
    fn set_profile(&self, p: crate::mode::AudioProfile) {
        tracing::info!(?p, "stub audio: set_profile");
    }
}

/// Has no displays: the daemon changes nothing.
pub struct StubDisplay;

impl DisplayBackend for StubDisplay {
    fn name(&self) -> &'static str {
        "stub"
    }
    fn spec(&self) -> String {
        "stub".into()
    }
    fn list(&self) -> Result<Vec<DisplayInfo>, DisplayError> {
        Ok(vec![])
    }
    fn modes(&self, id: &str) -> Result<Vec<DisplayMode>, DisplayError> {
        Err(DisplayError::NotFound(id.into()))
    }
    fn current(&self, id: &str) -> Result<DisplayMode, DisplayError> {
        Err(DisplayError::NotFound(id.into()))
    }
    fn set_mode(&self, id: &str, _: &DisplayMode) -> Result<(), DisplayError> {
        Err(DisplayError::NotFound(id.into()))
    }
}

/// Test double for daemon tests: an in-memory simulated glasses display (plus a built-in one)
/// that records every mode it was asked to set.
pub struct FakeDisplay {
    sim: SimDisplay,
    pub calls: Mutex<Vec<DisplayMode>>,
}

impl FakeDisplay {
    /// `_advertised` is accepted for compatibility; the simulated glasses display advertises its usual modes.
    pub fn new(_advertised: Vec<DisplayMode>) -> FakeDisplay {
        FakeDisplay { sim: SimDisplay::memory(SimConfig::default()), calls: Mutex::new(vec![]) }
    }

    pub fn sim(&self) -> &SimDisplay {
        &self.sim
    }
}

impl DisplayBackend for FakeDisplay {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn spec(&self) -> String {
        self.sim.spec()
    }
    fn list(&self) -> Result<Vec<DisplayInfo>, DisplayError> {
        self.sim.list()
    }
    fn modes(&self, id: &str) -> Result<Vec<DisplayMode>, DisplayError> {
        self.sim.modes(id)
    }
    fn current(&self, id: &str) -> Result<DisplayMode, DisplayError> {
        self.sim.current(id)
    }
    fn set_mode(&self, id: &str, m: &DisplayMode) -> Result<(), DisplayError> {
        self.sim.set_mode(id, m)?;
        self.calls.lock().unwrap().push(m.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(w: u32, h: u32, hz: u32) -> DisplayMode {
        DisplayMode::fixed(w, h, hz)
    }

    fn want(w: u32, h: u32, hz: u32, vrr: bool) -> Wanted {
        Wanted { width: w, height: h, hz, vrr }
    }

    #[test]
    fn labels_parse_and_roundtrip() {
        for s in ["1920x1080@60", "3840x1080@120", "1920x1080@48-120vrr", "1470x956@60hidpi"] {
            assert_eq!(DisplayMode::parse(s).unwrap().label(), s);
        }
        assert_eq!(DisplayMode::parse("1x2@3"), Some(m(1, 2, 3)));
        assert!(DisplayMode::parse("1470x956@60hidpi").unwrap().hidpi);
        assert_ne!(DisplayMode::parse("1470x956@60"), DisplayMode::parse("1470x956@60hidpi"), "HiDPI and plain modes of one size are different modes");
        for bad in ["", "1920x1080", "1920@60", "axb@c", "1920x1080@60vrr"] {
            assert_eq!(DisplayMode::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn exact_mode_wins() {
        let modes = vec![m(1920, 1080, 60), m(1920, 1080, 90), m(1920, 1080, 120), m(3840, 1080, 120)];
        assert_eq!(choose_mode(&modes, &want(1920, 1080, 90, false)).unwrap(), m(1920, 1080, 90));
        assert_eq!(choose_mode(&modes, &want(3840, 1080, 120, false)).unwrap(), m(3840, 1080, 120));
    }

    #[test]
    fn missing_refresh_falls_back_to_the_highest_lower_one_never_higher() {
        let modes = vec![m(1920, 1080, 60), m(1920, 1080, 90), m(1920, 1080, 144)];
        assert_eq!(choose_mode(&modes, &want(1920, 1080, 120, false)).unwrap(), m(1920, 1080, 90));
        assert_eq!(choose_mode(&modes, &want(1920, 1080, 75, false)).unwrap(), m(1920, 1080, 60));
        // nothing at or below 30: error rather than a faster mode
        assert!(choose_mode(&modes, &want(1920, 1080, 30, false)).is_err());
    }

    #[test]
    fn resolution_must_match_exactly_and_nothing_is_invented() {
        let modes = vec![m(1920, 1080, 60)];
        let e = choose_mode(&modes, &want(2560, 1440, 60, false)).unwrap_err();
        assert!(matches!(e, DisplayError::NotAdvertised { .. }));
        assert!(e.to_string().contains("none at that resolution"));
        let e = choose_mode(&modes, &want(1920, 1080, 20, false)).unwrap_err();
        assert!(e.to_string().contains("1920x1080@60"), "{e}");
    }

    #[test]
    fn vrr_is_chosen_only_when_asked_and_covering() {
        let modes = vec![m(1920, 1080, 60), m(1920, 1080, 120), DisplayMode::vrr(1920, 1080, 48, 120)];
        assert_eq!(choose_mode(&modes, &want(1920, 1080, 90, true)).unwrap(), DisplayMode::vrr(1920, 1080, 48, 120));
        // not asked: a fixed mode, never VRR
        assert_eq!(choose_mode(&modes, &want(1920, 1080, 120, false)).unwrap(), m(1920, 1080, 120));
        // asked but the range does not cover it: fixed fallback
        assert_eq!(choose_mode(&modes, &want(1920, 1080, 30, true)).unwrap_err().to_string().contains("closest"), true);
        let no_vrr = vec![m(1920, 1080, 60), m(1920, 1080, 90)];
        assert_eq!(choose_mode(&no_vrr, &want(1920, 1080, 90, true)).unwrap(), m(1920, 1080, 90));
    }

    #[test]
    fn sbs_doubles_the_width() {
        assert_eq!(mode_for(true, 1920, 1080, 90), m(3840, 1080, 90));
        assert_eq!(mode_for(false, 1920, 1200, 60).width, 1920);
    }

    #[test]
    fn backends_reopen_from_their_spec() {
        assert!(open_backend("sim:/nonexistent/dir/state.json").is_ok());
        assert!(open_backend("nonsense").is_err());
        assert_eq!(StubDisplay.list().unwrap(), vec![]);
    }
}
