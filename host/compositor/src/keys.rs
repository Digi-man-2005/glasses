//! Keyboard mapping for the compositor window (pattern switching and the calibration tool).

use glassesd::pattern::Pattern;
use winit::keyboard::{Key, NamedKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    NextPattern,
    PrevPattern,
    SetPattern(Option<Pattern>),
    StartCalibration,
    /// Move the selected eye's image by (dx, dy) pixels.
    Nudge(i16, i16),
    SwitchEye,
    ToggleAxis,
    Save,
    Cancel,
    ToggleOptics,
    Quit,
}

pub fn key_action(key: &Key, shift: bool, calibrating: bool) -> Option<KeyAction> {
    use KeyAction::*;
    if calibrating {
        let step = if shift { 10 } else { 1 };
        return match key {
            Key::Named(NamedKey::ArrowLeft) => Some(Nudge(-step, 0)),
            Key::Named(NamedKey::ArrowRight) => Some(Nudge(step, 0)),
            Key::Named(NamedKey::ArrowUp) => Some(Nudge(0, -step)),
            Key::Named(NamedKey::ArrowDown) => Some(Nudge(0, step)),
            Key::Named(NamedKey::Tab) => Some(SwitchEye),
            Key::Named(NamedKey::Enter) => Some(Save),
            Key::Named(NamedKey::Escape) => Some(Cancel),
            Key::Character(c) => match c.to_lowercase().as_str() {
                "v" => Some(ToggleAxis),
                "o" => Some(ToggleOptics),
                "q" => Some(Quit),
                _ => None,
            },
            _ => None,
        };
    }
    match key {
        Key::Named(NamedKey::ArrowRight) | Key::Named(NamedKey::Tab) if !shift => Some(NextPattern),
        Key::Named(NamedKey::ArrowLeft) => Some(PrevPattern),
        Key::Named(NamedKey::Tab) => Some(PrevPattern),
        Key::Named(NamedKey::Escape) => Some(SetPattern(None)),
        Key::Character(c) => match c.to_lowercase().as_str() {
            "p" => Some(NextPattern),
            "0" => Some(SetPattern(None)),
            "c" => Some(StartCalibration),
            "o" => Some(ToggleOptics),
            "q" => Some(Quit),
            d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => {
                let n = (d.as_bytes()[0] - b'1') as usize;
                Pattern::ALL.get(n).map(|p| SetPattern(Some(*p)))
            }
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyAction::*;

    fn ch(s: &str) -> Key {
        Key::Character(s.into())
    }

    #[test]
    fn digits_select_patterns_in_cycle_order() {
        assert_eq!(key_action(&ch("1"), false, false), Some(SetPattern(Some(Pattern::Crosshair))));
        assert_eq!(key_action(&ch("2"), false, false), Some(SetPattern(Some(Pattern::Vertical))));
        assert_eq!(key_action(&ch("7"), false, false), Some(SetPattern(Some(Pattern::Pacing))));
        assert_eq!(key_action(&ch("8"), false, false), None);
        assert_eq!(key_action(&ch("9"), false, false), None);
        assert_eq!(key_action(&ch("0"), false, false), Some(SetPattern(None)));
    }

    #[test]
    fn pattern_navigation_keys() {
        assert_eq!(key_action(&ch("p"), false, false), Some(NextPattern));
        assert_eq!(key_action(&ch("P"), true, false), Some(NextPattern));
        assert_eq!(key_action(&Key::Named(NamedKey::ArrowRight), false, false), Some(NextPattern));
        assert_eq!(key_action(&Key::Named(NamedKey::ArrowLeft), false, false), Some(PrevPattern));
        assert_eq!(key_action(&Key::Named(NamedKey::Tab), false, false), Some(NextPattern));
        assert_eq!(key_action(&Key::Named(NamedKey::Tab), true, false), Some(PrevPattern));
        assert_eq!(key_action(&Key::Named(NamedKey::Escape), false, false), Some(SetPattern(None)));
        assert_eq!(key_action(&ch("c"), false, false), Some(StartCalibration));
    }

    #[test]
    fn calibration_keys_nudge_one_pixel_or_ten_with_shift() {
        let k = |n| Key::Named(n);
        assert_eq!(key_action(&k(NamedKey::ArrowLeft), false, true), Some(Nudge(-1, 0)));
        assert_eq!(key_action(&k(NamedKey::ArrowRight), false, true), Some(Nudge(1, 0)));
        assert_eq!(key_action(&k(NamedKey::ArrowUp), false, true), Some(Nudge(0, -1)));
        assert_eq!(key_action(&k(NamedKey::ArrowDown), true, true), Some(Nudge(0, 10)));
        assert_eq!(key_action(&k(NamedKey::Tab), false, true), Some(SwitchEye));
        assert_eq!(key_action(&k(NamedKey::Enter), false, true), Some(Save));
        assert_eq!(key_action(&k(NamedKey::Escape), false, true), Some(Cancel));
        assert_eq!(key_action(&ch("v"), false, true), Some(ToggleAxis));
    }

    #[test]
    fn calibration_mode_does_not_leak_pattern_keys() {
        // digits/P must not change the pattern in the middle of a calibration
        assert_eq!(key_action(&ch("1"), false, true), None);
        assert_eq!(key_action(&ch("p"), false, true), None);
        assert_eq!(key_action(&ch("c"), false, true), None);
    }

    #[test]
    fn unrelated_keys_do_nothing() {
        assert_eq!(key_action(&ch("z"), false, false), None);
        assert_eq!(key_action(&Key::Named(NamedKey::F5), false, false), None);
    }
}
