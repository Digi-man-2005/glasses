//! The platform-independent parts of Linux screen capture through the xdg-desktop-portal: refusing a source that is the
//! glasses' own display (a feedback loop), and remembering the portal's restore tokens so the picker is not shown every time.
//! Pure and tested everywhere; the D-Bus / PipeWire glue is `linux.rs` (feature `linux-capture`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub type RectI = (i32, i32, u32, u32); // x, y, w, h

fn intersection(a: RectI, b: RectI) -> u64 {
    let (ax1, ay1, ax2, ay2) = (a.0 as i64, a.1 as i64, a.0 as i64 + a.2 as i64, a.1 as i64 + a.3 as i64);
    let (bx1, by1, bx2, by2) = (b.0 as i64, b.1 as i64, b.0 as i64 + b.2 as i64, b.1 as i64 + b.3 as i64);
    let w = (ax2.min(bx2) - ax1.max(bx1)).max(0);
    let h = (ay2.min(by2) - ay1.max(by1)).max(0);
    (w * h) as u64
}

/// True when a portal stream (position and size on the desktop) is, or substantially contains, the glasses' display.
/// A picked monitor is the glasses' display when it covers at least 90 % of it and is not much larger than it.
pub fn is_glasses_display(pos: Option<(i32, i32)>, size: Option<(i32, i32)>, glasses: &[RectI]) -> bool {
    let (Some(p), Some(s)) = (pos, size) else { return false };
    if s.0 <= 0 || s.1 <= 0 {
        return false;
    }
    let src: RectI = (p.0, p.1, s.0 as u32, s.1 as u32);
    glasses.iter().any(|g| {
        let area_g = g.2 as u64 * g.3 as u64;
        if area_g == 0 {
            return false;
        }
        let covered = intersection(src, *g) as f64 / area_g as f64;
        let area_s = src.2 as u64 * src.3 as u64;
        covered >= 0.9 && (area_s as f64) <= area_g as f64 * 1.2
    })
}

/// Restore tokens (one per source assignment) so the portal can reuse the user's earlier choice without asking again.
#[derive(Debug, Clone)]
pub struct TokenStore {
    path: Option<PathBuf>,
}

impl TokenStore {
    pub fn new(path: Option<PathBuf>) -> TokenStore {
        TokenStore { path }
    }

    fn load(&self) -> BTreeMap<String, String> {
        self.path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.load().remove(key)
    }

    pub fn set(&self, key: &str, token: &str) {
        let Some(p) = &self.path else { return };
        let mut m = self.load();
        m.insert(key.to_string(), token.to_string());
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = p.with_extension("tmp");
        if std::fs::write(&tmp, serde_json::to_string_pretty(&m).unwrap_or_default()).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            }
            let _ = std::fs::rename(&tmp, p);
        }
    }

    pub fn forget(&self, key: &str) {
        let Some(p) = &self.path else { return };
        let mut m = self.load();
        if m.remove(key).is_some() {
            let _ = std::fs::write(p, serde_json::to_string_pretty(&m).unwrap_or_default());
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLASSES: RectI = (1920, 0, 3840, 1080);

    #[test]
    fn the_glasses_own_display_is_recognised_whatever_the_shape_of_the_answer() {
        // exactly it
        assert!(is_glasses_display(Some((1920, 0)), Some((3840, 1080)), &[GLASSES]));
        // slightly different size (scaling rounding), same place
        assert!(is_glasses_display(Some((1920, 0)), Some((3830, 1080)), &[GLASSES]));
        // another monitor next to it is not
        assert!(!is_glasses_display(Some((0, 0)), Some((1920, 1080)), &[GLASSES]));
        // a huge combined desktop that merely contains it is not "the glasses' display" (the user picked everything)
        assert!(!is_glasses_display(Some((0, 0)), Some((5760, 1080)), &[GLASSES]));
        // unknown geometry or no glasses known: nothing to refuse
        assert!(!is_glasses_display(None, Some((3840, 1080)), &[GLASSES]));
        assert!(!is_glasses_display(Some((1920, 0)), None, &[GLASSES]));
        assert!(!is_glasses_display(Some((1920, 0)), Some((3840, 1080)), &[]));
        assert!(!is_glasses_display(Some((1920, 0)), Some((0, 0)), &[GLASSES]));
        // either of several glasses displays
        assert!(is_glasses_display(Some((0, 0)), Some((1920, 1080)), &[GLASSES, (0, 0, 1920, 1080)]));
    }

    #[test]
    fn tokens_are_stored_per_source_privately_and_forgotten_on_request() {
        let dir = std::env::temp_dir().join(format!("glasses-portal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = TokenStore::new(Some(dir.join("portal_tokens.json")));
        assert_eq!(s.get("display:0"), None);
        s.set("display:0", "tok-a");
        s.set("window:chart", "tok-b");
        assert_eq!(s.get("display:0").as_deref(), Some("tok-a"));
        assert_eq!(s.get("window:chart").as_deref(), Some("tok-b"));
        s.set("display:0", "tok-c");
        assert_eq!(s.get("display:0").as_deref(), Some("tok-c"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(s.path().unwrap()).unwrap().permissions().mode() & 0o777, 0o600);
        }
        s.forget("display:0");
        assert_eq!(s.get("display:0"), None);
        assert_eq!(s.get("window:chart").as_deref(), Some("tok-b"));
        // no path: nothing is ever written, nothing breaks
        let none = TokenStore::new(None);
        none.set("x", "y");
        assert_eq!(none.get("x"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_token_file_is_treated_as_empty() {
        let dir = std::env::temp_dir().join(format!("glasses-portal2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.json");
        std::fs::write(&p, "{ not json").unwrap();
        let s = TokenStore::new(Some(p));
        assert_eq!(s.get("a"), None);
        s.set("a", "b");
        assert_eq!(s.get("a").as_deref(), Some("b"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
