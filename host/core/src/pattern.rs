//! Test patterns the compositor can show (alignment, colour, text, pacing...).
//! Names and cycling order live here so the daemon, CLI, ring and compositor agree.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pattern {
    /// Per-eye crosshair + grid (horizontal/vertical alignment).
    Crosshair,
    /// Dedicated vertical-alignment check (vertical error causes headaches fastest).
    Vertical,
    Colorbars,
    /// Text-sharpness chart, code-sized fonts 9-16 px.
    Text,
    Checker,
    /// Solid black: unlit OLED pixels should look transparent.
    Black,
    /// Frame counter + moving bar for judging vsync pacing.
    Pacing,
}

impl Pattern {
    pub const ALL: [Pattern; 7] = [Pattern::Crosshair, Pattern::Vertical, Pattern::Colorbars, Pattern::Text, Pattern::Checker, Pattern::Black, Pattern::Pacing];

    pub fn name(self) -> &'static str {
        match self {
            Pattern::Crosshair => "crosshair",
            Pattern::Vertical => "vertical",
            Pattern::Colorbars => "colorbars",
            Pattern::Text => "text",
            Pattern::Checker => "checker",
            Pattern::Black => "black",
            Pattern::Pacing => "pacing",
        }
    }

    pub fn parse(s: &str) -> Option<Pattern> {
        Pattern::ALL.into_iter().find(|p| p.name() == s)
    }

    fn index(self) -> usize {
        Pattern::ALL.iter().position(|&p| p == self).unwrap()
    }

    pub fn next(self) -> Pattern {
        Pattern::ALL[(self.index() + 1) % Pattern::ALL.len()]
    }

    pub fn prev(self) -> Pattern {
        Pattern::ALL[(self.index() + Pattern::ALL.len() - 1) % Pattern::ALL.len()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_roundtrip_and_are_unique() {
        for p in Pattern::ALL {
            assert_eq!(Pattern::parse(p.name()), Some(p));
        }
        assert_eq!(Pattern::parse("nope"), None);
        let mut n: Vec<_> = Pattern::ALL.iter().map(|p| p.name()).collect();
        n.sort();
        n.dedup();
        assert_eq!(n.len(), Pattern::ALL.len());
    }

    #[test]
    fn cycling_wraps_both_ways() {
        let mut p = Pattern::Crosshair;
        for _ in 0..Pattern::ALL.len() {
            p = p.next();
        }
        assert_eq!(p, Pattern::Crosshair);
        assert_eq!(Pattern::Crosshair.prev(), Pattern::Pacing);
        for p in Pattern::ALL {
            assert_eq!(p.next().prev(), p);
        }
    }

    #[test]
    fn serde_names_match_cli_names() {
        for p in Pattern::ALL {
            assert_eq!(serde_json::to_value(p).unwrap(), serde_json::json!(p.name()));
        }
    }
}
