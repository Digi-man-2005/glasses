//! OS display control behind a trait. M1 ships a stub + a recording fake; the
//! macOS (CoreGraphics), Windows (DisplayConfig) and Linux (DRM/KMS) backends
//! are later milestones (TODO(platform)).

use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayInfo {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum DisplayError {
    #[error("glasses display not found")]
    NotFound,
    #[error("mode {0}x{1}@{2} not advertised by the glasses (EDID)")]
    Unsupported(u32, u32, u32),
    #[error("{0}")]
    Os(String),
}

pub trait DisplayController: Send + Sync {
    /// Find the glasses' display by EDID name.
    fn find(&self, edid_name: &str) -> Option<DisplayInfo>;
    /// Only modes the display advertises; never custom resolutions.
    fn modes(&self) -> Vec<DisplayMode>;
    fn set_mode(&self, mode: &DisplayMode) -> Result<(), DisplayError>;
}

pub trait AudioController: Send + Sync {
    fn set_profile(&self, p: crate::mode::AudioProfile);
}

/// Does nothing but log. Used when no platform backend exists yet.
pub struct StubDisplay;

impl DisplayController for StubDisplay {
    fn find(&self, _: &str) -> Option<DisplayInfo> {
        None
    }
    fn modes(&self) -> Vec<DisplayMode> {
        vec![]
    }
    fn set_mode(&self, m: &DisplayMode) -> Result<(), DisplayError> {
        tracing::info!(?m, "stub display: set_mode (TODO(platform): CoreGraphics / DisplayConfig / DRM)");
        Ok(())
    }
}

pub struct StubAudio;

impl AudioController for StubAudio {
    fn set_profile(&self, p: crate::mode::AudioProfile) {
        tracing::info!(?p, "stub audio: set_profile");
    }
}

/// Test double: records calls, optionally restricts the advertised modes.
pub struct FakeDisplay {
    pub advertised: Vec<DisplayMode>,
    pub calls: Mutex<Vec<DisplayMode>>,
}

impl FakeDisplay {
    pub fn new(advertised: Vec<DisplayMode>) -> Self {
        FakeDisplay { advertised, calls: Mutex::new(vec![]) }
    }
}

impl DisplayController for FakeDisplay {
    fn find(&self, name: &str) -> Option<DisplayInfo> {
        Some(DisplayInfo { name: name.into(), width: 1920, height: 1080, hz: 60 })
    }
    fn modes(&self) -> Vec<DisplayMode> {
        self.advertised.clone()
    }
    fn set_mode(&self, m: &DisplayMode) -> Result<(), DisplayError> {
        if !self.advertised.is_empty() && !self.advertised.contains(m) {
            return Err(DisplayError::Unsupported(m.width, m.height, m.hz));
        }
        self.calls.lock().unwrap().push(m.clone());
        Ok(())
    }
}

/// Display mode for a bridge format: SBS doubles the width.
pub fn mode_for(sbs: bool, panel_w: u32, panel_h: u32, hz: u32) -> DisplayMode {
    DisplayMode { width: if sbs { panel_w * 2 } else { panel_w }, height: panel_h, hz }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sbs_doubles_width() {
        assert_eq!(mode_for(true, 1920, 1080, 90), DisplayMode { width: 3840, height: 1080, hz: 90 });
        assert_eq!(mode_for(false, 1920, 1200, 60).width, 1920);
    }

    #[test]
    fn fake_refuses_unadvertised_modes() {
        let d = FakeDisplay::new(vec![mode_for(true, 1920, 1080, 90)]);
        assert!(d.set_mode(&mode_for(true, 1920, 1080, 90)).is_ok());
        assert!(matches!(d.set_mode(&mode_for(true, 1920, 1080, 75)), Err(DisplayError::Unsupported(..))));
    }
}
