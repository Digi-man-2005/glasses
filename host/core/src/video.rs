//! Video-format sanity: forcing the bridge to a format the source is not sending
//! gives a broken picture, so the daemon refuses or warns.
//!
//! - forced SBS on a 2D source: the bridge splits the frame, each eye sees half the screen.
//! - forced 2D on an SBS source: both eyes get the whole side-by-side frame (a squashed double image).

use glasses_proto::{Detected, VideoFormat};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Mismatch {
    pub setting: VideoFormat,
    pub detected: Detected,
}

impl Mismatch {
    pub fn message(&self) -> String {
        match (self.setting, self.detected) {
            (VideoFormat::Sbs, Detected::TwoD) => "video format forced to side-by-side but the source is 2D: each eye will show only half of the picture".into(),
            (VideoFormat::TwoD, Detected::Sbs) => "video format forced to 2D but the source is side-by-side: both eyes will show the whole side-by-side frame".into(),
            (s, d) => format!("video format forced to {s:?} but the source is {d:?}"),
        }
    }
}

/// `None` when consistent. AUTO always follows the source; no signal is not a mismatch.
pub fn check(setting: Option<VideoFormat>, detected: Option<Detected>) -> Option<Mismatch> {
    match (setting?, detected?) {
        (VideoFormat::Sbs, d @ Detected::TwoD) => Some(Mismatch { setting: VideoFormat::Sbs, detected: d }),
        (VideoFormat::TwoD, d @ Detected::Sbs) => Some(Mismatch { setting: VideoFormat::TwoD, detected: d }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Detected as D;
    use VideoFormat as V;

    #[test]
    fn full_truth_table() {
        let settings = [None, Some(V::Auto), Some(V::TwoD), Some(V::Sbs)];
        let detected = [None, Some(D::None), Some(D::TwoD), Some(D::Sbs)];
        for s in settings {
            for d in detected {
                let want = matches!((s, d), (Some(V::Sbs), Some(D::TwoD)) | (Some(V::TwoD), Some(D::Sbs)));
                assert_eq!(check(s, d).is_some(), want, "{s:?} vs {d:?}");
            }
        }
    }

    #[test]
    fn auto_and_no_signal_never_warn() {
        assert!(check(Some(V::Auto), Some(D::TwoD)).is_none());
        assert!(check(Some(V::Auto), Some(D::Sbs)).is_none());
        assert!(check(Some(V::Sbs), Some(D::None)).is_none());
        assert!(check(Some(V::TwoD), Some(D::None)).is_none());
    }

    #[test]
    fn messages_explain_the_consequence() {
        assert!(check(Some(V::Sbs), Some(D::TwoD)).unwrap().message().contains("half"));
        assert!(check(Some(V::TwoD), Some(D::Sbs)).unwrap().message().contains("both eyes"));
    }
}
