//! Mode manager state machine: OFF -> WORK <-> GAME (and back to OFF).
//! Pure: produces an ordered step plan; the daemon executes it (<2 s, reversible).

use glasses_proto::{Mode, VideoFormat};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RendererPath {
    /// Compositor draws virtual monitors + overlay (WORK).
    Compositor,
    /// Compositor out of the video path; game renders straight to the display (0 ms).
    Passthrough,
    /// Capture + 3DoF reprojection (< 8 ms budget).
    Anchored,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioProfile {
    Off,
    Speech,
    Game,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bundle {
    pub refresh_hz: u16,
    /// Prefer a variable-refresh display mode covering `refresh_hz` when the display has one.
    pub vrr: bool,
    pub dimming: u16,
    pub brightness: u16,
    pub video_format: VideoFormat,
    pub renderer: RendererPath,
    pub imu: bool,
    pub audio: AudioProfile,
}

impl Bundle {
    pub fn work() -> Bundle {
        Bundle { refresh_hz: 60, vrr: false, dimming: 0, brightness: 700, video_format: VideoFormat::Sbs, renderer: RendererPath::Compositor, imu: false, audio: AudioProfile::Speech }
    }
    pub fn game() -> Bundle {
        Bundle { refresh_hz: 90, vrr: false, dimming: 800, brightness: 900, video_format: VideoFormat::Auto, renderer: RendererPath::Passthrough, imu: false, audio: AudioProfile::Game }
    }
    pub fn off() -> Bundle {
        Bundle { refresh_hz: 60, vrr: false, dimming: 0, brightness: 0, video_format: VideoFormat::Auto, renderer: RendererPath::Off, imu: false, audio: AudioProfile::Off }
    }
}

/// TOML overlay: only the keys present replace that mode's own defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BundleCfg {
    pub refresh_hz: Option<u16>,
    pub vrr: Option<bool>,
    pub dimming: Option<u16>,
    pub brightness: Option<u16>,
    pub video_format: Option<VideoFormat>,
    pub renderer: Option<RendererPath>,
    pub imu: Option<bool>,
    pub audio: Option<AudioProfile>,
}

impl BundleCfg {
    pub fn apply(&self, mut b: Bundle) -> Bundle {
        b.refresh_hz = self.refresh_hz.unwrap_or(b.refresh_hz);
        b.vrr = self.vrr.unwrap_or(b.vrr);
        b.dimming = self.dimming.unwrap_or(b.dimming).min(1000);
        b.brightness = self.brightness.unwrap_or(b.brightness).min(1000);
        b.video_format = self.video_format.unwrap_or(b.video_format);
        b.renderer = self.renderer.unwrap_or(b.renderer);
        b.imu = self.imu.unwrap_or(b.imu);
        b.audio = self.audio.unwrap_or(b.audio);
        b
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModesCfg {
    pub work: BundleCfg,
    pub game: BundleCfg,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    PanelPower(bool),
    DeviceMode(Mode),
    VideoFormat(VideoFormat),
    Refresh { hz: u16, vrr: bool },
    /// Put the display back to the mode it had before the glasses were used.
    RestoreDisplay,
    Dimming(u16),
    Brightness(u16),
    Renderer(RendererPath),
    Imu(bool),
    Audio(AudioProfile),
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ModeError {
    #[error("cannot switch from {0:?} to {1:?} (allowed: OFF->WORK, WORK<->GAME, any->OFF)")]
    Invalid(Mode, Mode),
    #[error("no previous mode to revert to")]
    NothingToRevert,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub from: Mode,
    pub to: Mode,
    pub steps: Vec<Step>,
}

pub struct ModeManager {
    current: Mode,
    previous: Option<Mode>,
    work: Bundle,
    game: Bundle,
}

impl ModeManager {
    pub fn new(cfg: ModesCfg) -> Self {
        ModeManager { current: Mode::Off, previous: None, work: cfg.work.apply(Bundle::work()), game: cfg.game.apply(Bundle::game()) }
    }

    pub fn current(&self) -> Mode {
        self.current
    }

    pub fn bundle(&self, mode: Mode) -> Bundle {
        match mode {
            Mode::Off => Bundle::off(),
            Mode::Work => self.work.clone(),
            Mode::Game => self.game.clone(),
        }
    }

    pub fn allowed(from: Mode, to: Mode) -> bool {
        use Mode::*;
        matches!((from, to), (Off, Work) | (Work, Game) | (Game, Work) | (Work, Off) | (Game, Off)) || from == to
    }

    /// Plan a switch without changing state. Same-mode requests yield an empty plan.
    pub fn begin(&self, to: Mode) -> Result<Transition, ModeError> {
        if !Self::allowed(self.current, to) {
            return Err(ModeError::Invalid(self.current, to));
        }
        if to == self.current {
            return Ok(Transition { from: self.current, to, steps: vec![] });
        }
        Ok(Transition { from: self.current, to, steps: self.steps_for(to) })
    }

    pub fn steps_for(&self, to: Mode) -> Vec<Step> {
        let b = self.bundle(to);
        if to == Mode::Off {
            return vec![Step::Imu(false), Step::Renderer(RendererPath::Off), Step::Audio(AudioProfile::Off), Step::DeviceMode(Mode::Off), Step::PanelPower(false), Step::RestoreDisplay];
        }
        vec![
            Step::PanelPower(true),
            Step::DeviceMode(to),
            Step::VideoFormat(b.video_format),
            Step::Refresh { hz: b.refresh_hz, vrr: b.vrr },
            Step::Dimming(b.dimming),
            Step::Brightness(b.brightness),
            Step::Renderer(b.renderer),
            Step::Imu(b.imu),
            Step::Audio(b.audio),
        ]
    }

    pub fn commit(&mut self, t: &Transition) {
        if t.to != self.current {
            self.previous = Some(self.current);
            self.current = t.to;
        }
    }

    /// Plan the way back to the previous mode. Reverting from WORK after OFF->WORK
    /// would be OFF, which is allowed.
    pub fn revert(&self) -> Result<Transition, ModeError> {
        let p = self.previous.ok_or(ModeError::NothingToRevert)?;
        self.begin(p)
    }

    /// Sets the state without a plan (initial sync with a device that is already
    /// in a known mode).
    pub fn force(&mut self, m: Mode) {
        self.current = m;
        self.previous = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mgr() -> ModeManager {
        ModeManager::new(ModesCfg::default())
    }

    fn go(m: &mut ModeManager, to: Mode) -> Transition {
        let t = m.begin(to).unwrap();
        m.commit(&t);
        t
    }

    #[test]
    fn starts_off() {
        assert_eq!(mgr().current(), Mode::Off);
    }

    #[test]
    fn allowed_transitions_table() {
        use Mode::*;
        let ok = [(Off, Work), (Work, Game), (Game, Work), (Work, Off), (Game, Off), (Off, Off), (Work, Work), (Game, Game)];
        for a in [Off, Work, Game] {
            for b in [Off, Work, Game] {
                assert_eq!(ModeManager::allowed(a, b), ok.contains(&(a, b)), "{a:?}->{b:?}");
            }
        }
    }

    #[test]
    fn off_to_game_is_rejected_without_changing_state() {
        let m = mgr();
        assert_eq!(m.begin(Mode::Game), Err(ModeError::Invalid(Mode::Off, Mode::Game)));
        assert_eq!(m.current(), Mode::Off);
    }

    #[test]
    fn work_game_bundles_differ_and_apply_everything() {
        let mut m = mgr();
        let w = go(&mut m, Mode::Work);
        let g = go(&mut m, Mode::Game);
        assert!(w.steps.contains(&Step::Renderer(RendererPath::Compositor)));
        assert!(w.steps.contains(&Step::VideoFormat(VideoFormat::Sbs)));
        assert!(g.steps.contains(&Step::Renderer(RendererPath::Passthrough)), "game default path leaves the video path");
        assert!(g.steps.contains(&Step::Dimming(800)));
        for t in [&w, &g] {
            for want in ["PanelPower", "DeviceMode", "VideoFormat", "Refresh", "Dimming", "Brightness", "Renderer", "Imu", "Audio"] {
                assert!(t.steps.iter().any(|s| format!("{s:?}").starts_with(want)), "missing {want}");
            }
        }
    }

    #[test]
    fn same_mode_is_a_noop_and_idempotent() {
        let mut m = mgr();
        go(&mut m, Mode::Work);
        let t = m.begin(Mode::Work).unwrap();
        assert!(t.steps.is_empty());
        m.commit(&t);
        assert_eq!(m.current(), Mode::Work);
        assert!(m.revert().is_ok_and(|t| t.to == Mode::Off), "no-op must not overwrite previous");
    }

    #[test]
    fn switch_is_reversible() {
        let mut m = mgr();
        go(&mut m, Mode::Work);
        go(&mut m, Mode::Game);
        let back = m.revert().unwrap();
        assert_eq!(back.to, Mode::Work);
        m.commit(&back);
        assert_eq!(m.current(), Mode::Work);
        // and forward again
        assert_eq!(m.revert().unwrap().to, Mode::Game);
    }

    #[test]
    fn uncommitted_transition_leaves_state_for_rollback() {
        let mut m = mgr();
        go(&mut m, Mode::Work);
        let _failed = m.begin(Mode::Game).unwrap(); // executor failed: never committed
        assert_eq!(m.current(), Mode::Work);
    }

    #[test]
    fn off_turns_panel_off_last() {
        let mut m = mgr();
        go(&mut m, Mode::Work);
        let t = go(&mut m, Mode::Off);
        assert_eq!(t.steps.last(), Some(&Step::RestoreDisplay), "leaving the glasses puts the user's display mode back");
        assert!(t.steps.contains(&Step::PanelPower(false)));
        assert!(t.steps.contains(&Step::Imu(false)));
    }

    #[test]
    fn revert_without_history_errors() {
        assert_eq!(mgr().revert(), Err(ModeError::NothingToRevert));
    }

    #[test]
    fn bundle_toml_partial_override() {
        let cfg: ModesCfg = toml::from_str("[game]\ndimming = 950\nrefresh_hz = 120").unwrap();
        let m = ModeManager::new(cfg);
        assert_eq!(m.bundle(Mode::Game).dimming, 950);
        assert_eq!(m.bundle(Mode::Game).refresh_hz, 120);
        assert_eq!(m.bundle(Mode::Game).renderer, RendererPath::Passthrough, "unset keys keep GAME defaults");
        assert_eq!(m.bundle(Mode::Work), Bundle::work());
    }
}
