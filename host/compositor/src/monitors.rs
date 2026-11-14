//! Where a virtual monitor lands on an eye's panel and which part of its source is shown.
//! Pure integer-pixel maths so edges and text stay crisp; the GPU and CPU paths share it.

use crate::geometry::{EyeSize, Rect};
use glassesd::fov::Projection;
use glassesd::worklayout::{MonitorSpec, ScaleMode};

/// How the source is mapped to the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mapping {
    /// One source pixel per panel pixel. No resampling at all.
    OneToOne,
    /// Scaled with a resampling filter (Lanczos by default).
    Scaled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// Where it lands on the eye panel (integer pixels; may be clipped by the panel edge).
    pub dest: Rect,
    /// The part of the source shown, in source pixels.
    pub crop: Rect,
    pub mapping: Mapping,
}

/// Panel pixels reserved for a monitor: its angular rectangle, and the panel height.
fn allotted(spec: &MonitorSpec, proj: &Projection) -> (i32, i32, i32) {
    let x0 = proj.x(spec.yaw_deg - spec.width_deg / 2.0).round() as i32;
    let x1 = proj.x(spec.yaw_deg + spec.width_deg / 2.0).round() as i32;
    (x0, x1, (x1 - x0).max(1))
}

/// Place one monitor. `src` is the source's size in pixels; `None` when there is nothing to show.
pub fn place(spec: &MonitorSpec, proj: &Projection, eye: EyeSize, src: (u32, u32)) -> Option<Placement> {
    let (sw, sh) = (src.0 as i32, src.1 as i32);
    if sw <= 0 || sh <= 0 || eye.w == 0 || eye.h == 0 {
        return None;
    }
    let (x0, _x1, aw) = allotted(spec, proj);
    let cx = x0 + aw / 2;
    let cy = eye.h as i32 / 2;
    match spec.scale {
        ScaleMode::Fit => {
            // fill the angular width, keep the aspect ratio, never taller than the panel
            let mut dw = aw;
            let mut dh = ((dw as i64 * sh as i64 + sw as i64 / 2) / sw as i64) as i32;
            if dh > eye.h as i32 {
                dh = eye.h as i32;
                dw = ((dh as i64 * sw as i64 + sh as i64 / 2) / sh as i64) as i32;
            }
            let (dw, dh) = (dw.max(1), dh.max(1));
            Some(Placement { dest: Rect { x: cx - dw / 2, y: cy - dh / 2, w: dw as u32, h: dh as u32 }, crop: Rect { x: 0, y: 0, w: sw as u32, h: sh as u32 }, mapping: Mapping::Scaled })
        }
        ScaleMode::OneToOne => {
            // native pixels: show min(source, room) and crop the rest around the pan offset
            let vw = sw.min(aw);
            let vh = sh.min(eye.h as i32);
            let max_pan_x = (sw - vw) / 2;
            let max_pan_y = (sh - vh) / 2;
            let px = spec.pan_x.clamp(-max_pan_x, max_pan_x);
            let py = spec.pan_y.clamp(-max_pan_y, max_pan_y);
            let crop = Rect { x: (sw - vw) / 2 + px, y: (sh - vh) / 2 + py, w: vw as u32, h: vh as u32 };
            Some(Placement { dest: Rect { x: cx - vw / 2, y: cy - vh / 2, w: vw as u32, h: vh as u32 }, crop, mapping: Mapping::OneToOne })
        }
    }
}

/// The pan the compositor will actually use (the daemon stores the requested value).
pub fn clamped_pan(spec: &MonitorSpec, proj: &Projection, eye: EyeSize, src: (u32, u32)) -> (i32, i32) {
    let (_, _, aw) = allotted(spec, proj);
    let (sw, sh) = (src.0 as i32, src.1 as i32);
    let mx = (sw - sw.min(aw)) / 2;
    let my = (sh - sh.min(eye.h as i32)) / 2;
    (spec.pan_x.clamp(-mx, mx), spec.pan_y.clamp(-my, my))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassesd::worklayout::{Preset, SourceSpec, WorkLayout};

    const EYE: EyeSize = EyeSize { w: 1920, h: 1080 };

    fn proj() -> Projection {
        Projection::new(36.0, EYE.w, EYE.h)
    }

    fn mon(yaw: f32, width: f32, scale: ScaleMode) -> MonitorSpec {
        MonitorSpec { source: SourceSpec::Display(0), yaw_deg: yaw, width_deg: width, scale, pan_x: 0, pan_y: 0 }
    }

    #[test]
    fn fit_fills_the_angular_width_keeps_aspect_and_centres() {
        let p = place(&mon(0.0, 30.0, ScaleMode::Fit), &proj(), EYE, (2560, 1600)).unwrap();
        // 30 deg of a 36 deg panel: tan(15)/tan(18) of the width
        let want_w = (2.0 * 960.0 * (15f32.to_radians().tan() / 18f32.to_radians().tan())).round() as i32;
        assert!((p.dest.w as i32 - want_w).abs() <= 2, "{} vs {}", p.dest.w, want_w);
        assert_eq!(p.mapping, Mapping::Scaled);
        assert_eq!(p.crop, Rect { x: 0, y: 0, w: 2560, h: 1600 });
        // aspect 16:10 preserved to within a pixel
        assert!((p.dest.w as f32 / p.dest.h as f32 - 1.6).abs() < 0.01);
        // centred on the panel
        assert!((p.dest.x + p.dest.w as i32 / 2 - 960).abs() <= 1);
        assert!((p.dest.y + p.dest.h as i32 / 2 - 540).abs() <= 1);
    }

    #[test]
    fn fit_never_exceeds_the_panel_height() {
        // an extremely tall source would overflow: it is scaled down to the panel height instead
        let p = place(&mon(0.0, 30.0, ScaleMode::Fit), &proj(), EYE, (600, 2400)).unwrap();
        assert!(p.dest.h <= EYE.h);
        assert!((p.dest.w as f32 / p.dest.h as f32 - 0.25).abs() < 0.01);
    }

    #[test]
    fn side_monitors_are_offset_and_never_overlap_in_every_preset() {
        for preset in Preset::ALL {
            let l = WorkLayout::preset(preset);
            let mut rects: Vec<Rect> = l.monitors.iter().map(|m| place(m, &proj(), EYE, (1920, 1080)).unwrap().dest).collect();
            rects.sort_by_key(|r| r.x);
            for w in rects.windows(2) {
                assert!(w[0].x + w[0].w as i32 <= w[1].x, "{preset:?}: {:?} overlaps {:?}", w[0], w[1]);
            }
            // everything inside the panel (the layout is within the central 35 of a 36 deg panel)
            for r in &rects {
                assert!(r.x >= 0 && r.x + r.w as i32 <= EYE.w as i32, "{preset:?} leaves the panel: {r:?}");
            }
        }
    }

    #[test]
    fn three_preset_has_a_large_centre() {
        let l = WorkLayout::preset(Preset::Three);
        let r: Vec<Rect> = l.monitors.iter().map(|m| place(m, &proj(), EYE, (1920, 1080)).unwrap().dest).collect();
        assert!(r[1].w > r[0].w && r[1].w > r[2].w);
        assert!((r[0].w as i32 - r[2].w as i32).abs() <= 2, "sides are symmetric");
    }

    #[test]
    fn one_to_one_is_native_pixels_with_no_scaling() {
        // a 1280x720 source fits the allotted room: shown at exactly 1280x720
        let p = place(&mon(0.0, 30.0, ScaleMode::OneToOne), &proj(), EYE, (1280, 720)).unwrap();
        assert_eq!((p.dest.w, p.dest.h), (1280, 720));
        assert_eq!((p.crop.w, p.crop.h), (1280, 720));
        assert_eq!(p.mapping, Mapping::OneToOne);
        assert_eq!(p.crop.x, 0);
        assert!((p.dest.x + 640 - 960).abs() <= 1, "centred");
    }

    #[test]
    fn one_to_one_crops_a_large_source_around_the_centre_and_pans() {
        let big = (2940, 1912); // a retina main display
        let p = place(&mon(0.0, 30.0, ScaleMode::OneToOne), &proj(), EYE, big).unwrap();
        assert_eq!(p.dest.h, 1080, "limited by the panel height");
        assert!(p.dest.w <= 1920);
        assert_eq!(p.crop.w, p.dest.w, "still 1:1: crop size equals dest size");
        assert_eq!(p.crop.h, p.dest.h);
        assert_eq!(p.crop.x, (2940 - p.crop.w as i32) / 2, "centred crop");
        // panning moves the crop but stays inside the source
        let mut m = mon(0.0, 30.0, ScaleMode::OneToOne);
        m.pan_x = 100;
        m.pan_y = -50;
        let q = place(&m, &proj(), EYE, big).unwrap();
        assert_eq!(q.crop.x, p.crop.x + 100);
        assert_eq!(q.crop.y, p.crop.y - 50);
        m.pan_x = 100_000;
        m.pan_y = -100_000;
        let far = place(&m, &proj(), EYE, big).unwrap();
        assert_eq!(far.crop.x + far.crop.w as i32, 2940, "clamped to the right edge");
        assert_eq!(far.crop.y, 0, "clamped to the top edge");
        assert_eq!(clamped_pan(&m, &proj(), EYE, big), ((2940 - p.crop.w as i32) / 2, -((1912 - 1080) / 2)));
    }

    #[test]
    fn one_to_one_in_a_narrow_side_monitor_shows_a_crop_not_a_shrunk_image() {
        let l = WorkLayout::preset(Preset::Three);
        let mut m = l.monitors[0].clone();
        m.scale = ScaleMode::OneToOne;
        let p = place(&m, &proj(), EYE, (1920, 1080)).unwrap();
        assert!(p.dest.w < 1920 / 2, "narrow monitor");
        assert_eq!(p.crop.w, p.dest.w, "1:1 crops instead of scaling");
        assert_eq!(p.mapping, Mapping::OneToOne);
    }

    #[test]
    fn degenerate_inputs_do_not_panic() {
        assert!(place(&mon(0.0, 30.0, ScaleMode::Fit), &proj(), EYE, (0, 0)).is_none());
        assert!(place(&mon(0.0, 30.0, ScaleMode::OneToOne), &proj(), EYE, (1, 1)).is_some());
        let p = place(&mon(0.0, 30.0, ScaleMode::Fit), &proj(), EYE, (1, 100_000)).unwrap();
        assert!(p.dest.w >= 1 && p.dest.h >= 1);
    }

    #[test]
    fn placement_uses_integer_pixels_so_edges_are_crisp() {
        // every coordinate is already an integer by construction; check a few odd angles don't
        // produce zero-size or negative-size rects
        for yaw in [-13.0, -8.75, 0.0, 3.3, 13.0] {
            for w in [5.0, 8.5, 17.0, 30.0] {
                let p = place(&mon(yaw, w, ScaleMode::Fit), &proj(), EYE, (1920, 1200)).unwrap();
                assert!(p.dest.w >= 1 && p.dest.h >= 1);
            }
        }
    }
}
