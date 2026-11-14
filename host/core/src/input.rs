//! Input events, configurable action mapping, and the host-side ownership rule.

use glasses_proto::{Mode, RingKind};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Forwarded by the glasses firmware over the control link (preferred).
    Glasses,
    /// The ring seen as a host HID device.
    HostHid,
    /// Injected through the local API (existing ring stack calls in).
    Api,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputEvent {
    pub kind: RingKind,
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    None,
    SelectDismiss,
    ToggleMode,
    Next,
    Previous,
    SummonAssistant,
    Recentre,
    /// Next WORK layout preset (single -> two -> three).
    NextLayout,
    /// Pause/resume idle dim and blank (burn-in protection); the pixel orbit keeps running.
    ToggleFocusMode,
}

/// Sources of input events. Implementations push into the daemon's channel.
pub trait InputSource: Send {
    fn name(&self) -> &'static str;
    /// Run until the source ends. Must not panic when hardware is missing.
    fn run(self: Box<Self>, out: mpsc::UnboundedSender<InputEvent>) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
}

/// A source fed from a channel. Used for API injection and tests.
pub struct ChannelSource {
    pub rx: mpsc::UnboundedReceiver<InputEvent>,
    pub label: &'static str,
}

impl InputSource for ChannelSource {
    fn name(&self) -> &'static str {
        self.label
    }
    fn run(mut self: Box<Self>, out: mpsc::UnboundedSender<InputEvent>) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(async move {
            while let Some(e) = self.rx.recv().await {
                if out.send(e).is_err() {
                    break;
                }
            }
        })
    }
}

/// TODO(hid): the ring as a host HID device needs a HID library (hidapi on
/// macOS/Windows/Linux). Not added without approval; this stub reports and exits.
pub struct HidRingSource;

impl InputSource for HidRingSource {
    fn name(&self) -> &'static str {
        "host-hid-ring"
    }
    fn run(self: Box<Self>, _out: mpsc::UnboundedSender<InputEvent>) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(async {
            tracing::info!("host HID ring source not implemented yet (TODO(hid)); relying on glasses-forwarded events");
        })
    }
}

/// Per-mode override table from TOML, e.g. `[input.work] tap = "select_dismiss"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModeMappingCfg {
    pub tap: Option<Action>,
    pub double_tap: Option<Action>,
    pub long_press: Option<Action>,
    pub swipe_next: Option<Action>,
    pub swipe_prev: Option<Action>,
    /// Release after a long press, and the immediate press-down / press-up edges (unbound by default).
    pub long_release: Option<Action>,
    pub press_down: Option<Action>,
    pub press_up: Option<Action>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputCfg {
    pub work: ModeMappingCfg,
    pub game: ModeMappingCfg,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    work: [Action; 8],
    game: [Action; 8],
}

impl Mapping {
    pub fn from_cfg(cfg: &InputCfg) -> Mapping {
        use Action::*;
        let build = |d: [Action; 5], c: &ModeMappingCfg| {
            // order = RingKind discriminants
            [
                c.tap.unwrap_or(d[0]),
                c.double_tap.unwrap_or(d[1]),
                c.long_press.unwrap_or(d[2]),
                c.swipe_next.unwrap_or(d[3]),
                c.swipe_prev.unwrap_or(d[4]),
                c.long_release.unwrap_or(None),
                c.press_down.unwrap_or(None),
                c.press_up.unwrap_or(None),
            ]
        };
        Mapping {
            //                       tap           double      long             next  prev
            work: build([SelectDismiss, ToggleMode, SummonAssistant, Next, Previous], &cfg.work),
            game: build([None, ToggleMode, Recentre, None, None], &cfg.game),
        }
    }

    /// The immediate-press rule: a single-press binding runs on PRESS_DOWN when nothing is bound to
    /// double press or long press in this mode (those need classification). Same rule as the firmware.
    pub fn tap_is_immediate(&self, mode: Mode) -> bool {
        self.action(mode, RingKind::Tap) != Action::None && self.action(mode, RingKind::DoubleTap) == Action::None && self.action(mode, RingKind::LongPress) == Action::None
    }

    pub fn action(&self, mode: Mode, kind: RingKind) -> Action {
        match mode {
            Mode::Work => self.work[kind as usize],
            Mode::Game => self.game[kind as usize],
            // OFF: only wake gesture does anything (OFF -> WORK)
            Mode::Off if kind == RingKind::DoubleTap => Action::ToggleMode,
            Mode::Off => Action::None,
        }
    }
}

impl Default for Mapping {
    fn default() -> Self {
        Mapping::from_cfg(&InputCfg::default())
    }
}

/// Ownership rule, host side: never act on one physical gesture twice.
pub struct InputRouter {
    pub window_ms: u64,
    /// True while the glasses report the ring as paired to them; the host HID
    /// path is then ignored entirely.
    pub glasses_ring_connected: bool,
    last: Option<(RingKind, u64)>,
    /// The single-press action already ran on press-down; the classified press that follows is dropped.
    tap_fired_on_down: bool,
}

impl InputRouter {
    pub fn new() -> Self {
        InputRouter { window_ms: 60, glasses_ring_connected: false, last: None, tap_fired_on_down: false }
    }

    /// Apply the immediate-press rule to an accepted event. Returns the kind to map, or None when the
    /// event must be dropped (the classified press after an immediate action).
    pub fn resolve(&mut self, kind: RingKind, tap_is_immediate: bool) -> Option<RingKind> {
        match kind {
            RingKind::PressDown if tap_is_immediate => {
                self.tap_fired_on_down = true;
                Some(RingKind::Tap)
            }
            RingKind::Tap if std::mem::take(&mut self.tap_fired_on_down) => None,
            RingKind::DoubleTap | RingKind::LongPress => {
                self.tap_fired_on_down = false;
                Some(kind)
            }
            k => Some(k),
        }
    }

    /// Should this event be acted on?
    pub fn accept(&mut self, ev: &InputEvent, now_ms: u64) -> bool {
        match ev.source {
            Source::Api => return true, // explicit injection is never a duplicate
            Source::HostHid if self.glasses_ring_connected => return false,
            _ => {}
        }
        if let Some((k, t)) = self.last {
            if k == ev.kind && now_ms.saturating_sub(t) < self.window_ms {
                return false;
            }
        }
        self.last = Some((ev.kind, now_ms));
        true
    }
}

impl Default for InputRouter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: RingKind, source: Source) -> InputEvent {
        InputEvent { kind, source }
    }

    #[test]
    fn default_hosted_mapping_matches_brief() {
        let m = Mapping::default();
        assert_eq!(m.action(Mode::Work, RingKind::Tap), Action::SelectDismiss);
        assert_eq!(m.action(Mode::Work, RingKind::DoubleTap), Action::ToggleMode);
        assert_eq!(m.action(Mode::Work, RingKind::SwipeNext), Action::Next);
        assert_eq!(m.action(Mode::Work, RingKind::SwipePrev), Action::Previous);
        assert_eq!(m.action(Mode::Work, RingKind::LongPress), Action::SummonAssistant);
        assert_eq!(m.action(Mode::Game, RingKind::LongPress), Action::Recentre);
        assert_eq!(m.action(Mode::Game, RingKind::DoubleTap), Action::ToggleMode);
        assert_eq!(m.action(Mode::Off, RingKind::Tap), Action::None);
        assert_eq!(m.action(Mode::Off, RingKind::DoubleTap), Action::ToggleMode);
    }

    #[test]
    fn immediate_press_rule_follows_the_bindings() {
        use Action::*;
        // WORK default: double press and long press are bound, so a press waits for classification
        let m = Mapping::default();
        assert!(!m.tap_is_immediate(Mode::Work));
        // GAME default: tap unbound -> never immediate
        assert!(!m.tap_is_immediate(Mode::Game));
        // tap bound, double and long unbound: immediate
        let cfg: InputCfg = toml::from_str("[work]\ntap = \"next\"\ndouble_tap = \"none\"\nlong_press = \"none\"").unwrap();
        let m = Mapping::from_cfg(&cfg);
        assert!(m.tap_is_immediate(Mode::Work) && m.action(Mode::Work, RingKind::Tap) == Next);
        // long press still bound: not immediate (it would fire as well)
        let cfg: InputCfg = toml::from_str("[work]\ndouble_tap = \"none\"").unwrap();
        assert!(!Mapping::from_cfg(&cfg).tap_is_immediate(Mode::Work));
        // the new kinds exist and are unbound by default
        let m = Mapping::default();
        for k in [RingKind::LongRelease, RingKind::PressDown, RingKind::PressUp] {
            assert_eq!(m.action(Mode::Work, k), None);
        }
        let cfg: InputCfg = toml::from_str("[game]\npress_down = \"recentre\"").unwrap();
        assert_eq!(Mapping::from_cfg(&cfg).action(Mode::Game, RingKind::PressDown), Recentre);
    }

    #[test]
    fn router_runs_the_press_once_and_drops_the_classified_press() {
        let mut r = InputRouter::new();
        // immediate: press-down becomes the tap, the classified press is swallowed, exactly once
        assert_eq!(r.resolve(RingKind::PressDown, true), Some(RingKind::Tap));
        assert_eq!(r.resolve(RingKind::PressUp, true), Some(RingKind::PressUp));
        assert_eq!(r.resolve(RingKind::Tap, true), None);
        assert_eq!(r.resolve(RingKind::Tap, true), Some(RingKind::Tap), "a later press without a press-down is not swallowed");
        // not immediate: nothing is rewritten, the classified press acts
        assert_eq!(r.resolve(RingKind::PressDown, false), Some(RingKind::PressDown));
        assert_eq!(r.resolve(RingKind::Tap, false), Some(RingKind::Tap));
        // a classification that replaces the press clears the pending swallow
        assert_eq!(r.resolve(RingKind::PressDown, true), Some(RingKind::Tap));
        assert_eq!(r.resolve(RingKind::DoubleTap, true), Some(RingKind::DoubleTap));
        assert_eq!(r.resolve(RingKind::Tap, true), Some(RingKind::Tap));
    }

    #[test]
    fn toml_overrides_merge_over_defaults() {
        let cfg: InputCfg = toml::from_str("[work]\ntap = \"next\"\n[game]\nswipe_next = \"recentre\"").unwrap();
        let m = Mapping::from_cfg(&cfg);
        assert_eq!(m.action(Mode::Work, RingKind::Tap), Action::Next);
        assert_eq!(m.action(Mode::Work, RingKind::LongPress), Action::SummonAssistant);
        assert_eq!(m.action(Mode::Game, RingKind::SwipeNext), Action::Recentre);
    }

    #[test]
    fn toml_rejects_unknown_actions_and_keys() {
        assert!(toml::from_str::<InputCfg>("[work]\ntap = \"explode\"").is_err());
        assert!(toml::from_str::<InputCfg>("[work]\ntapp = \"next\"").is_err());
    }

    #[test]
    fn same_gesture_from_two_sources_acts_once() {
        let mut r = InputRouter::new();
        assert!(r.accept(&ev(RingKind::Tap, Source::Glasses), 1000));
        assert!(!r.accept(&ev(RingKind::Tap, Source::HostHid), 1030));
        // outside the window it is a new gesture
        assert!(r.accept(&ev(RingKind::Tap, Source::HostHid), 1100));
        // different gesture is independent
        assert!(r.accept(&ev(RingKind::DoubleTap, Source::Glasses), 1110));
    }

    #[test]
    fn host_hid_ignored_while_ring_is_paired_to_glasses() {
        let mut r = InputRouter::new();
        r.glasses_ring_connected = true;
        assert!(!r.accept(&ev(RingKind::Tap, Source::HostHid), 0));
        r.glasses_ring_connected = false;
        assert!(r.accept(&ev(RingKind::Tap, Source::HostHid), 500));
    }

    #[test]
    fn api_injection_is_never_deduplicated() {
        let mut r = InputRouter::new();
        assert!(r.accept(&ev(RingKind::Tap, Source::Api), 0));
        assert!(r.accept(&ev(RingKind::Tap, Source::Api), 1));
        // and does not suppress a real event
        assert!(r.accept(&ev(RingKind::Tap, Source::Glasses), 2));
    }
}
