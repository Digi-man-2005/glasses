//! Which captured sources may be used: exclusion rules and resolving a user's choice
//! (`display:N`, `window:text`) against the backend's list. Pure and fully tested.

use super::{SourceInfo, SourceKind};
use glassesd::worklayout::SourceSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExcludeReason {
    /// The glasses' own display: capturing it would feed the image back into itself.
    GlassesDisplay,
    /// A window of the compositor itself.
    OwnWindow,
}

impl std::fmt::Display for ExcludeReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExcludeReason::GlassesDisplay => write!(f, "the glasses' display (never captured: feedback loop)"),
            ExcludeReason::OwnWindow => write!(f, "a window of the compositor itself (never captured: feedback loop)"),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ExcludeCtx {
    pub own_pid: u32,
    /// Native ids of displays that belong to the glasses (the one the full-screen window is on,
    /// plus any matched by the display backend).
    pub glasses_displays: Vec<u64>,
}

pub fn apply_exclusions(mut list: Vec<SourceInfo>, ctx: &ExcludeCtx) -> Vec<SourceInfo> {
    for s in &mut list {
        s.excluded = match s.kind {
            SourceKind::Display if ctx.glasses_displays.contains(&s.native_id) => Some(ExcludeReason::GlassesDisplay),
            SourceKind::Window if s.owner_pid == ctx.own_pid && ctx.own_pid != 0 => Some(ExcludeReason::OwnWindow),
            _ => None,
        };
    }
    list
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error("display {0} does not exist (this machine has {1})")]
    NoDisplay(u32, usize),
    #[error("no window matching {0:?} (is it open?)")]
    NoWindow(String),
    #[error("{0} is {1}")]
    Excluded(String, ExcludeReason),
    #[error("no source assigned")]
    Nothing,
}

pub fn resolve<'a>(spec: &SourceSpec, list: &'a [SourceInfo]) -> Result<&'a SourceInfo, ResolveError> {
    match spec {
        SourceSpec::None => Err(ResolveError::Nothing),
        SourceSpec::Display(n) => {
            let displays: Vec<&SourceInfo> = list.iter().filter(|s| s.kind == SourceKind::Display).collect();
            let d = displays.iter().find(|s| s.index == *n as usize).ok_or(ResolveError::NoDisplay(*n, displays.len()))?;
            match d.excluded {
                Some(r) => Err(ResolveError::Excluded(format!("display {n}"), r)),
                None => Ok(d),
            }
        }
        SourceSpec::Window(text) => {
            let needle = text.to_lowercase();
            let matches = |s: &&SourceInfo| s.kind == SourceKind::Window && (s.title.to_lowercase().contains(&needle) || s.app.to_lowercase().contains(&needle));
            if let Some(w) = list.iter().filter(matches).find(|s| s.excluded.is_none()) {
                return Ok(w);
            }
            match list.iter().find(|s| matches(s) && s.excluded.is_some()) {
                Some(w) => Err(ResolveError::Excluded(format!("window {:?}", w.title), w.excluded.unwrap())),
                None => Err(ResolveError::NoWindow(text.clone())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disp(id: u64, index: usize) -> SourceInfo {
        SourceInfo { native_id: id, kind: SourceKind::Display, index, title: format!("Display {index}"), app: String::new(), owner_pid: 0, width: 1920, height: 1080, excluded: None }
    }

    fn win(id: u64, title: &str, app: &str, pid: u32) -> SourceInfo {
        SourceInfo { native_id: id, kind: SourceKind::Window, index: 0, title: title.into(), app: app.into(), owner_pid: pid, width: 800, height: 600, excluded: None }
    }

    #[test]
    fn display_resolution_is_by_index_and_reports_missing_displays() {
        let l = vec![disp(10, 0), disp(11, 1)];
        assert_eq!(resolve(&SourceSpec::Display(1), &l).unwrap().native_id, 11);
        assert_eq!(resolve(&SourceSpec::Display(5), &l), Err(ResolveError::NoDisplay(5, 2)));
        assert_eq!(resolve(&SourceSpec::None, &l), Err(ResolveError::Nothing));
    }

    #[test]
    fn window_matching_is_case_insensitive_on_title_or_app() {
        let l = vec![win(1, "notes.txt - Editor", "FakeEdit", 5), win(2, "Inbox", "Mail", 6)];
        assert_eq!(resolve(&SourceSpec::Window("EDITOR".into()), &l).unwrap().native_id, 1);
        assert_eq!(resolve(&SourceSpec::Window("mail".into()), &l).unwrap().native_id, 2, "matches the app name too");
        assert_eq!(resolve(&SourceSpec::Window("inbox".into()), &l).unwrap().native_id, 2);
        assert!(matches!(resolve(&SourceSpec::Window("calendar".into()), &l), Err(ResolveError::NoWindow(_))));
    }

    #[test]
    fn glasses_display_and_own_windows_are_excluded_and_explained() {
        let ctx = ExcludeCtx { own_pid: 99, glasses_displays: vec![11] };
        let l = apply_exclusions(vec![disp(10, 0), disp(11, 1), win(1, "Preview", "glasses-compositor", 99), win(2, "Real Editor", "Edit", 5)], &ctx);
        assert_eq!(l[0].excluded, None);
        assert_eq!(l[1].excluded, Some(ExcludeReason::GlassesDisplay));
        assert_eq!(l[2].excluded, Some(ExcludeReason::OwnWindow));
        let e = resolve(&SourceSpec::Display(1), &l).unwrap_err();
        assert!(e.to_string().contains("glasses"), "{e}");
        let e = resolve(&SourceSpec::Window("preview".into()), &l).unwrap_err();
        assert!(e.to_string().contains("compositor"), "{e}");
        assert!(resolve(&SourceSpec::Window("editor".into()), &l).is_ok());
    }

    #[test]
    fn an_excluded_window_does_not_hide_a_legitimate_match() {
        let ctx = ExcludeCtx { own_pid: 99, glasses_displays: vec![] };
        let l = apply_exclusions(vec![win(1, "Terminal (preview)", "glasses-compositor", 99), win(2, "Terminal", "Terminal", 5)], &ctx);
        assert_eq!(resolve(&SourceSpec::Window("terminal".into()), &l).unwrap().native_id, 2);
    }

    #[test]
    fn pid_zero_never_excludes_everything() {
        let ctx = ExcludeCtx { own_pid: 0, glasses_displays: vec![] };
        let l = apply_exclusions(vec![win(1, "x", "y", 0)], &ctx);
        assert_eq!(l[0].excluded, None, "an unknown own pid must not mark windows with pid 0 as ours");
    }
}
