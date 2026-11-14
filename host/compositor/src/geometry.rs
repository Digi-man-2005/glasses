//! Where each eye's image lands in the output frame. Pure integer maths shared by the
//! CPU reference renderer and the GPU path, so both agree by construction.

use glasses_proto::EyeOffsets;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eye {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// 2*W x H frame: left half = left eye, right half = right eye.
    Sbs,
    /// W x H frame that the bridge duplicates to both eyes.
    TwoD,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w as i32).min(o.x + o.w as i32);
        let y1 = (self.y + self.h as i32).min(o.y + o.h as i32);
        (x1 > x0 && y1 > y0).then(|| Rect { x: x0, y: y0, w: (x1 - x0) as u32, h: (y1 - y0) as u32 })
    }
}

/// Per-eye panel resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EyeSize {
    pub w: u32,
    pub h: u32,
}

pub fn frame_size(layout: Layout, eye: EyeSize) -> (u32, u32) {
    match layout {
        Layout::Sbs => (eye.w * 2, eye.h),
        Layout::TwoD => (eye.w, eye.h),
    }
}

/// The region of the output frame that belongs to `which` (content is clipped to it).
pub fn eye_clip(layout: Layout, eye: EyeSize, which: Eye) -> Rect {
    match (layout, which) {
        (Layout::Sbs, Eye::Right) => Rect { x: eye.w as i32, y: 0, w: eye.w, h: eye.h },
        _ => Rect { x: 0, y: 0, w: eye.w, h: eye.h },
    }
}

/// Where the eye's image is drawn: its clip rect shifted by the calibration offset.
/// In 2D output the bridge duplicates the frame, so software offsets cannot differ per
/// eye and are ignored (they stay in the bridge/firmware).
pub fn eye_viewport(layout: Layout, eye: EyeSize, which: Eye, offsets: &EyeOffsets, apply: bool) -> Rect {
    let mut r = eye_clip(layout, eye, which);
    if apply && layout == Layout::Sbs {
        let (dx, dy) = match which {
            Eye::Left => (offsets.left_x, offsets.left_y),
            Eye::Right => (offsets.right_x, offsets.right_y),
        };
        r.x += dx as i32;
        r.y += dy as i32;
    }
    r
}

/// Largest rectangle with the source's aspect ratio that fits in `dst`, centred (letterbox).
pub fn fit_rect(src: (u32, u32), dst: (u32, u32)) -> Rect {
    if src == dst || src.0 == 0 || src.1 == 0 || dst.0 == 0 || dst.1 == 0 {
        return Rect { x: 0, y: 0, w: dst.0, h: dst.1 };
    }
    let scale = (dst.0 as f64 / src.0 as f64).min(dst.1 as f64 / src.1 as f64);
    let (w, h) = (((src.0 as f64 * scale).round() as u32).max(1).min(dst.0), ((src.1 as f64 * scale).round() as u32).max(1).min(dst.1));
    Rect { x: ((dst.0 - w) / 2) as i32, y: ((dst.1 - h) / 2) as i32, w, h }
}

#[cfg(test)]
mod tests {
    use super::*;

    const E: EyeSize = EyeSize { w: 1920, h: 1080 };

    #[test]
    fn frame_sizes() {
        assert_eq!(frame_size(Layout::Sbs, E), (3840, 1080));
        assert_eq!(frame_size(Layout::TwoD, E), (1920, 1080));
    }

    #[test]
    fn halves_do_not_overlap_and_cover_the_frame() {
        let l = eye_clip(Layout::Sbs, E, Eye::Left);
        let r = eye_clip(Layout::Sbs, E, Eye::Right);
        assert_eq!((l.x, l.w, r.x, r.w), (0, 1920, 1920, 1920));
        assert!(l.intersect(&r).is_none());
    }

    #[test]
    fn offsets_shift_each_eye_independently() {
        let o = EyeOffsets { left_x: 3, left_y: -2, right_x: -4, right_y: 5 };
        let l = eye_viewport(Layout::Sbs, E, Eye::Left, &o, true);
        let r = eye_viewport(Layout::Sbs, E, Eye::Right, &o, true);
        assert_eq!((l.x, l.y), (3, -2));
        assert_eq!((r.x, r.y), (1920 - 4, 5));
    }

    #[test]
    fn offsets_not_applied_when_hardware_does_it_or_in_2d() {
        let o = EyeOffsets { left_x: 3, left_y: 3, right_x: 3, right_y: 3 };
        assert_eq!(eye_viewport(Layout::Sbs, E, Eye::Left, &o, false), eye_clip(Layout::Sbs, E, Eye::Left));
        assert_eq!(eye_viewport(Layout::TwoD, E, Eye::Right, &o, true), eye_clip(Layout::TwoD, E, Eye::Right));
    }

    #[test]
    fn shifted_image_is_clipped_to_its_own_half() {
        // right eye shifted far left must not bleed into the left eye's half
        let o = EyeOffsets { left_x: 0, left_y: 0, right_x: -200, right_y: 0 };
        let vp = eye_viewport(Layout::Sbs, E, Eye::Right, &o, true);
        let visible = vp.intersect(&eye_clip(Layout::Sbs, E, Eye::Right)).unwrap();
        assert_eq!(visible.x, 1920);
        assert_eq!(visible.w, 1920 - 200);
    }

    #[test]
    fn rect_intersection_edge_cases() {
        let a = Rect { x: 0, y: 0, w: 10, h: 10 };
        assert!(a.intersect(&Rect { x: 10, y: 0, w: 5, h: 5 }).is_none());
        assert_eq!(a.intersect(&Rect { x: -5, y: -5, w: 10, h: 10 }), Some(Rect { x: 0, y: 0, w: 5, h: 5 }));
    }

    #[test]
    fn fit_rect_letterboxes_and_centres() {
        assert_eq!(fit_rect((3840, 1080), (3840, 1080)), Rect { x: 0, y: 0, w: 3840, h: 1080 });
        // wider than the source aspect: pillarbox
        assert_eq!(fit_rect((200, 100), (500, 100)), Rect { x: 150, y: 0, w: 200, h: 100 });
        // taller than the source aspect: letterbox
        assert_eq!(fit_rect((200, 100), (200, 300)), Rect { x: 0, y: 100, w: 200, h: 100 });
        // scaled down by half
        assert_eq!(fit_rect((3840, 1080), (1920, 540)), Rect { x: 0, y: 0, w: 1920, h: 540 });
        // degenerate inputs do not panic
        assert_eq!(fit_rect((0, 0), (10, 10)).w, 10);
        let r = fit_rect((3840, 1080), (1, 1));
        assert!(r.w >= 1 && r.h >= 1);
    }
}
