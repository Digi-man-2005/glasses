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
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputCfg {
    pub work: ModeMappingCfg,
    pub game: ModeMappingCfg,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    work: [Action; 5],
    game: [Action; 5],
}

impl Mapping {
    pub fn from_cfg(cfg: &InputCfg) -> Mapping {
        use Action::*;
        let build = |d: [Action; 5], c: &ModeMappingCfg| {
            // order = RingKind discriminants
            [c.tap.unwrap_or(d[0]), c.double_tap.unwrap_or(d[1]), c.long_press.unwrap_or(d[2]), c.swipe_next.unwrap_or(d[3]), c.swipe_prev.unwrap_or(d[4])]
        };
        Mapping {
            //                       tap           double      long             next  prev
            work: build([SelectDismiss, ToggleMode, SummonAssistant, Next, Previous], &cfg.work),
            game: build([None, ToggleMode, Recentre, None, None], &cfg.game),
        }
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
}

impl InputRouter {
    pub fn new() -> Self {
        InputRouter { window_ms: 60, glasses_ring_connected: false, last: None }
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
