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
    /// WORK layout: next preset (single -> two -> three).
    NextLayout,
    FocusPrev,
    FocusNext,
    /// Toggle 1:1 pixel mapping for the focused monitor.
    ToggleScale,
    /// Pan a 1:1 crop of the focused monitor (source pixels).
    Pan(i32, i32),
    Quit,
}

/// `pattern_active`: a test pattern is on screen, so arrows cycle patterns; otherwise they pan.
pub fn key_action(key: &Key, shift: bool, calibrating: bool, pattern_active: bool) -> Option<KeyAction> {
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
    let pan = if shift { 160 } else { 40 };
    match key {
        Key::Named(NamedKey::ArrowRight) if !pattern_active => Some(Pan(pan, 0)),
        Key::Named(NamedKey::ArrowLeft) if !pattern_active => Some(Pan(-pan, 0)),
        Key::Named(NamedKey::ArrowDown) if !pattern_active => Some(Pan(0, pan)),
        Key::Named(NamedKey::ArrowUp) if !pattern_active => Some(Pan(0, -pan)),
        Key::Named(NamedKey::ArrowRight) | Key::Named(NamedKey::Tab) if !shift => Some(NextPattern),
        Key::Named(NamedKey::ArrowLeft) => Some(PrevPattern),
        Key::Named(NamedKey::Tab) => Some(PrevPattern),
        Key::Named(NamedKey::Escape) => Some(SetPattern(None)),
        Key::Character(c) => match c.to_lowercase().as_str() {
            "p" => Some(NextPattern),
            "0" => Some(SetPattern(None)),
            "c" => Some(StartCalibration),
            "o" => Some(ToggleOptics),
            "l" => Some(NextLayout),
            "[" => Some(FocusPrev),
            "]" => Some(FocusNext),
            "z" => Some(ToggleScale),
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
        assert_eq!(key_action(&ch("1"), false, false, true), Some(SetPattern(Some(Pattern::Crosshair))));
        assert_eq!(key_action(&ch("2"), false, false, true), Some(SetPattern(Some(Pattern::Vertical))));
        assert_eq!(key_action(&ch("7"), false, false, true), Some(SetPattern(Some(Pattern::Pacing))));
        assert_eq!(key_action(&ch("8"), false, false, true), None);
        assert_eq!(key_action(&ch("9"), false, false, true), None);
        assert_eq!(key_action(&ch("0"), false, false, true), Some(SetPattern(None)));
    }

    #[test]
    fn pattern_navigation_keys() {
        assert_eq!(key_action(&ch("p"), false, false, true), Some(NextPattern));
        assert_eq!(key_action(&ch("P"), true, false, true), Some(NextPattern));
        assert_eq!(key_action(&Key::Named(NamedKey::ArrowRight), false, false, true), Some(NextPattern));
        assert_eq!(key_action(&Key::Named(NamedKey::ArrowLeft), false, false, true), Some(PrevPattern));
        assert_eq!(key_action(&Key::Named(NamedKey::Tab), false, false, true), Some(NextPattern));
        assert_eq!(key_action(&Key::Named(NamedKey::Tab), true, false, true), Some(PrevPattern));
        assert_eq!(key_action(&Key::Named(NamedKey::Escape), false, false, true), Some(SetPattern(None)));
        assert_eq!(key_action(&ch("c"), false, false, true), Some(StartCalibration));
    }

    #[test]
    fn calibration_keys_nudge_one_pixel_or_ten_with_shift() {
        let k = |n| Key::Named(n);
        assert_eq!(key_action(&k(NamedKey::ArrowLeft), false, true, true), Some(Nudge(-1, 0)));
        assert_eq!(key_action(&k(NamedKey::ArrowRight), false, true, true), Some(Nudge(1, 0)));
        assert_eq!(key_action(&k(NamedKey::ArrowUp), false, true, true), Some(Nudge(0, -1)));
        assert_eq!(key_action(&k(NamedKey::ArrowDown), true, true, true), Some(Nudge(0, 10)));
        assert_eq!(key_action(&k(NamedKey::Tab), false, true, true), Some(SwitchEye));
        assert_eq!(key_action(&k(NamedKey::Enter), false, true, true), Some(Save));
        assert_eq!(key_action(&k(NamedKey::Escape), false, true, true), Some(Cancel));
        assert_eq!(key_action(&ch("v"), false, true, true), Some(ToggleAxis));
    }

    #[test]
    fn calibration_mode_does_not_leak_pattern_keys() {
        // digits/P must not change the pattern in the middle of a calibration
        assert_eq!(key_action(&ch("1"), false, true, true), None);
        assert_eq!(key_action(&ch("p"), false, true, true), None);
        assert_eq!(key_action(&ch("c"), false, true, true), None);
    }

    #[test]
    fn unrelated_keys_do_nothing() {
        assert_eq!(key_action(&ch("x"), false, false, true), None);
        assert_eq!(key_action(&Key::Named(NamedKey::F5), false, false, true), None);
    }

    #[test]
    fn work_mode_keys_layout_focus_scale_and_pan() {
        assert_eq!(key_action(&ch("l"), false, false, false), Some(NextLayout));
        assert_eq!(key_action(&ch("["), false, false, false), Some(FocusPrev));
        assert_eq!(key_action(&ch("]"), false, false, false), Some(FocusNext));
        assert_eq!(key_action(&ch("z"), false, false, false), Some(ToggleScale));
        // arrows pan when no pattern is showing, 4x with shift
        let k = |n| Key::Named(n);
        assert_eq!(key_action(&k(NamedKey::ArrowRight), false, false, false), Some(Pan(40, 0)));
        assert_eq!(key_action(&k(NamedKey::ArrowLeft), true, false, false), Some(Pan(-160, 0)));
        assert_eq!(key_action(&k(NamedKey::ArrowUp), false, false, false), Some(Pan(0, -40)));
        assert_eq!(key_action(&k(NamedKey::ArrowDown), false, false, false), Some(Pan(0, 40)));
        // with a pattern showing they cycle patterns instead
        assert_eq!(key_action(&k(NamedKey::ArrowRight), false, false, true), Some(NextPattern));
        assert_eq!(key_action(&k(NamedKey::ArrowLeft), false, false, true), Some(PrevPattern));
        // and none of this leaks into a calibration
        assert_eq!(key_action(&ch("l"), false, true, false), None);
        assert_eq!(key_action(&ch("z"), false, true, false), None);
    }
}
