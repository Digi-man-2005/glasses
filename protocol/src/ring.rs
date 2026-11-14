//! Ring GATT protocol v1 (see `protocol/ring.md`): event packet, config, version, and the reference
//! gesture recogniser. The C code in `common/ring_core/` implements the same bytes and the same
//! state machine; `protocol/ring_vectors.json` (generated from this module) keeps them identical.

use crate::msg::RingKind;
use serde::{Deserialize, Serialize};

pub const PROTO_MAJOR: u8 = 1;
pub const PROTO_MINOR: u8 = 0;

/// Ring service UUID base: `F10D00NN-3967-461D-8691-AF2A818251BC`.
pub const UUID_BASE_TAIL: &str = "3967-461d-8691-af2a818251bc";
pub fn uuid(nn: u8) -> String {
    format!("f10d00{nn:02x}-{UUID_BASE_TAIL}")
}
pub const UUID_SERVICE: u8 = 0x01;
pub const UUID_EVENT: u8 = 0x02;
pub const UUID_CONFIG: u8 = 0x03;
pub const UUID_VERSION: u8 = 0x04;
pub const UUID_CONTROL: u8 = 0x05;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum RingEv {
    PressDown = 0,
    PressUp = 1,
    Press = 2,
    DoublePress = 3,
    LongPressStart = 4,
    LongPressRelease = 5,
    SwipeUp = 6,
    SwipeDown = 7,
}

pub const ALL_EVENTS: [RingEv; 8] = [RingEv::PressDown, RingEv::PressUp, RingEv::Press, RingEv::DoublePress, RingEv::LongPressStart, RingEv::LongPressRelease, RingEv::SwipeUp, RingEv::SwipeDown];

impl RingEv {
    pub fn from_u8(v: u8) -> Option<RingEv> {
        ALL_EVENTS.get(v as usize).copied()
    }
    pub fn name(self) -> &'static str {
        match self {
            RingEv::PressDown => "press_down",
            RingEv::PressUp => "press_up",
            RingEv::Press => "press",
            RingEv::DoublePress => "double_press",
            RingEv::LongPressStart => "long_press_start",
            RingEv::LongPressRelease => "long_press_release",
            RingEv::SwipeUp => "swipe_up",
            RingEv::SwipeDown => "swipe_down",
        }
    }
    /// The glasses' RING_EVENT kind this ring event becomes (spec §6, ring.md §7).
    pub fn to_glasses(self) -> RingKind {
        match self {
            RingEv::Press => RingKind::Tap,
            RingEv::DoublePress => RingKind::DoubleTap,
            RingEv::LongPressStart => RingKind::LongPress,
            RingEv::SwipeUp => RingKind::SwipeNext,
            RingEv::SwipeDown => RingKind::SwipePrev,
            RingEv::LongPressRelease => RingKind::LongRelease,
            RingEv::PressDown => RingKind::PressDown,
            RingEv::PressUp => RingKind::PressUp,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventPacket {
    pub seq: u8,
    pub kind: RingEv,
    pub ts_ms: u32,
    pub arg: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RingError {
    #[error("event packet must be 8 bytes, got {0}")]
    BadLength(usize),
    #[error("unknown ring event kind {0}")]
    BadKind(u8),
    #[error("config value out of range: {0}")]
    BadConfig(&'static str),
}

impl EventPacket {
    pub fn encode(&self) -> [u8; 8] {
        let t = self.ts_ms.to_le_bytes();
        [self.seq, self.kind as u8, t[0], t[1], t[2], t[3], self.arg, 0]
    }
    /// The reserved byte is ignored on receive (forward compatibility).
    pub fn decode(b: &[u8]) -> Result<EventPacket, RingError> {
        if b.len() != 8 {
            return Err(RingError::BadLength(b.len()));
        }
        let kind = RingEv::from_u8(b[1]).ok_or(RingError::BadKind(b[1]))?;
        Ok(EventPacket { seq: b[0], kind, ts_ms: u32::from_le_bytes([b[2], b[3], b[4], b[5]]), arg: b[6] })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingConfig {
    pub double_ms: u16,
    pub long_ms: u16,
    pub swipe_min_speed: u8,
    pub debounce_ms: u8,
    pub flags: u8,
}

impl Default for RingConfig {
    fn default() -> Self {
        RingConfig { double_ms: 300, long_ms: 600, swipe_min_speed: 20, debounce_ms: 20, flags: 1 }
    }
}

impl RingConfig {
    pub fn validate(&self) -> Result<(), RingError> {
        if !(100..=800).contains(&self.double_ms) {
            return Err(RingError::BadConfig("double_ms 100..=800"));
        }
        if !(300..=2000).contains(&self.long_ms) {
            return Err(RingError::BadConfig("long_ms 300..=2000"));
        }
        if !(5..=50).contains(&self.debounce_ms) {
            return Err(RingError::BadConfig("debounce_ms 5..=50"));
        }
        if self.long_ms <= self.double_ms {
            return Err(RingError::BadConfig("long_ms must exceed double_ms"));
        }
        Ok(())
    }
    pub fn encode(&self) -> [u8; 7] {
        let (d, l) = (self.double_ms.to_le_bytes(), self.long_ms.to_le_bytes());
        [d[0], d[1], l[0], l[1], self.swipe_min_speed, self.debounce_ms, self.flags]
    }
    pub fn decode(b: &[u8]) -> Result<RingConfig, RingError> {
        if b.len() != 7 {
            return Err(RingError::BadLength(b.len()));
        }
        let c = RingConfig { double_ms: u16::from_le_bytes([b[0], b[1]]), long_ms: u16::from_le_bytes([b[2], b[3]]), swipe_min_speed: b[4], debounce_ms: b[5], flags: b[6] };
        c.validate()?;
        Ok(c)
    }
}

pub fn version_bytes() -> [u8; 2] {
    [PROTO_MAJOR, PROTO_MINOR]
}

/// Compatible if the major matches (minor versions only add).
pub fn version_compatible(b: &[u8]) -> bool {
    b.len() >= 2 && b[0] == PROTO_MAJOR
}

// ───────────── reference gesture recogniser (mirrors common/ring_core/rc_gesture.c) ─────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum St {
    Idle,
    Down,
    LongHeld,
    Wait2,
    Down2,
}

pub struct Gesture {
    pub cfg: RingConfig,
    st: St,
    t: u32,
    level: bool,
    raw: bool,
    raw_t: u32,
}

impl Gesture {
    pub fn new(cfg: RingConfig) -> Gesture {
        Gesture { cfg, st: St::Idle, t: 0, level: false, raw: false, raw_t: 0 }
    }

    /// Feed the raw button level at time `now` (call at >= 100 Hz). Events come out in order.
    pub fn update(&mut self, now: u32, pressed: bool) -> Vec<RingEv> {
        let mut out = vec![];
        if pressed != self.raw {
            self.raw = pressed;
            self.raw_t = now;
        }
        if self.raw != self.level && now.wrapping_sub(self.raw_t) >= self.cfg.debounce_ms as u32 {
            self.level = self.raw;
            if self.level {
                out.push(RingEv::PressDown);
            } else {
                out.push(RingEv::PressUp);
                if self.st == St::LongHeld {
                    out.push(RingEv::LongPressRelease);
                }
            }
        }
        let down = self.level;
        let (long, dbl) = (self.cfg.long_ms as u32, self.cfg.double_ms as u32);
        match self.st {
            St::Idle => {
                if down {
                    self.st = St::Down;
                    self.t = now;
                }
            }
            St::Down => {
                if !down {
                    self.st = St::Wait2;
                    self.t = now;
                } else if now.wrapping_sub(self.t) >= long {
                    self.st = St::LongHeld;
                    out.push(RingEv::LongPressStart);
                }
            }
            St::LongHeld => {
                if !down {
                    self.st = St::Idle;
                }
            }
            St::Wait2 => {
                if down {
                    self.st = St::Down2;
                    self.t = now;
                } else if now.wrapping_sub(self.t) >= dbl {
                    self.st = St::Idle;
                    out.push(RingEv::Press);
                }
            }
            St::Down2 => {
                if !down {
                    self.st = St::Idle;
                    out.push(RingEv::DoublePress);
                } else if now.wrapping_sub(self.t) >= long {
                    self.st = St::LongHeld;
                    out.push(RingEv::LongPressStart);
                }
            }
        }
        out
    }

    /// A swipe from the ring's touch sensor; below `swipe_min_speed` it is ignored.
    pub fn swipe(&self, up: bool, speed: u8) -> Option<(RingEv, u8)> {
        (speed >= self.cfg.swipe_min_speed).then_some((if up { RingEv::SwipeUp } else { RingEv::SwipeDown }, speed))
    }
}

/// A scripted button timeline: (time_ms, pressed) edges, run through the recogniser polled every
/// `step_ms` until `until_ms`. Returns (time, event) pairs. Used for the shared vectors.
pub fn run_timeline(cfg: RingConfig, edges: &[(u32, bool)], step_ms: u32, until_ms: u32) -> Vec<(u32, RingEv)> {
    let mut g = Gesture::new(cfg);
    let mut level = false;
    let mut out = vec![];
    let mut t = 0;
    while t <= until_ms {
        for (et, lv) in edges {
            if *et == t {
                level = *lv;
            }
        }
        for e in g.update(t, level) {
            out.push((t, e));
        }
        t += step_ms;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_roundtrip_and_layout() {
        for (i, k) in ALL_EVENTS.iter().enumerate() {
            let p = EventPacket { seq: i as u8 * 31, kind: *k, ts_ms: 0xA1B2C3D4, arg: if matches!(k, RingEv::SwipeUp | RingEv::SwipeDown) { 77 } else { 0 } };
            let b = p.encode();
            assert_eq!(b[1], i as u8);
            assert_eq!(&b[2..6], &[0xD4, 0xC3, 0xB2, 0xA1], "little endian timestamp");
            assert_eq!(EventPacket::decode(&b).unwrap(), p);
        }
        assert_eq!(EventPacket::decode(&[0; 7]), Err(RingError::BadLength(7)));
        assert_eq!(EventPacket::decode(&[0, 99, 0, 0, 0, 0, 0, 0]), Err(RingError::BadKind(99)));
        // the reserved byte is ignored
        assert!(EventPacket::decode(&[1, 2, 0, 0, 0, 0, 0, 0xFF]).is_ok());
    }

    #[test]
    fn config_defaults_and_ranges() {
        let c = RingConfig::default();
        assert_eq!(c.encode(), [0x2C, 0x01, 0x58, 0x02, 20, 20, 1]);
        assert_eq!(RingConfig::decode(&c.encode()).unwrap(), c);
        let mut bad = c;
        bad.double_ms = 99;
        assert!(RingConfig::decode(&bad.encode()).is_err());
        bad = c;
        bad.long_ms = 250;
        assert!(RingConfig::decode(&bad.encode()).is_err());
        bad = c;
        bad.long_ms = 300;
        bad.double_ms = 400;
        assert!(RingConfig::decode(&bad.encode()).is_err(), "long must exceed double");
        assert!(RingConfig::decode(&[0; 6]).is_err());
    }

    #[test]
    fn uuids_are_distinct_and_well_formed() {
        assert_eq!(uuid(UUID_SERVICE), "f10d0001-3967-461d-8691-af2a818251bc");
        assert_ne!(uuid(UUID_EVENT), uuid(UUID_CONFIG));
    }

    #[test]
    fn version_rule() {
        assert!(version_compatible(&[1, 0]) && version_compatible(&[1, 7]));
        assert!(!version_compatible(&[2, 0]) && !version_compatible(&[1]));
    }

    fn ev_names(v: &[(u32, RingEv)]) -> Vec<&'static str> {
        v.iter().map(|(_, e)| e.name()).collect()
    }

    #[test]
    fn single_double_long_sequences() {
        let c = RingConfig::default();
        let single = run_timeline(c, &[(100, true), (200, false)], 10, 1000);
        assert_eq!(ev_names(&single), ["press_down", "press_up", "press"]);
        // the classified press arrives double_ms after the (debounced) release; the raw edges are immediate
        assert_eq!(single[0].0, 120);
        assert!(single[2].0 >= 220 + 300 && single[2].0 <= 240 + 300 + 10, "{:?}", single);
        let dbl = run_timeline(c, &[(100, true), (160, false), (250, true), (310, false)], 10, 1000);
        assert_eq!(ev_names(&dbl), ["press_down", "press_up", "press_down", "press_up", "double_press"]);
        let long = run_timeline(c, &[(100, true), (1000, false)], 10, 1500);
        assert_eq!(ev_names(&long), ["press_down", "long_press_start", "press_up", "long_press_release"]);
        assert!(long[1].0 >= 100 + 600 && long[1].0 <= 100 + 600 + 40, "long fires at the threshold: {:?}", long);
    }

    #[test]
    fn bounces_are_ignored_and_swipes_have_a_speed_floor() {
        let c = RingConfig::default();
        let bounce = run_timeline(c, &[(100, true), (105, false), (108, true), (112, false), (115, true), (300, false)], 1, 1200);
        assert_eq!(ev_names(&bounce), ["press_down", "press_up", "press"], "{:?}", bounce);
        let g = Gesture::new(c);
        assert_eq!(g.swipe(true, 100), Some((RingEv::SwipeUp, 100)));
        assert_eq!(g.swipe(false, 19), None);
    }

    #[test]
    fn every_ring_event_maps_to_a_distinct_glasses_kind() {
        let mut seen = std::collections::HashSet::new();
        for e in ALL_EVENTS {
            assert!(seen.insert(e.to_glasses() as u8));
        }
    }
}
