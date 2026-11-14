//! An RGBA layer with real alpha (premultiplied), for the overlay. Text and shapes draw
//! onto it; the GPU composites it over the monitors.

use crate::geometry::Rect;
use crate::patterns::{Canvas, Rgb};

#[derive(Clone, PartialEq, Eq)]
pub struct Layer {
    pub w: u32,
    pub h: u32,
    /// Premultiplied RGBA8.
    pub rgba: Vec<u8>,
}

impl Layer {
    pub fn transparent(w: u32, h: u32) -> Layer {
        Layer { w, h, rgba: vec![0; (w * h * 4) as usize] }
    }

    pub fn get(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }

    pub fn is_empty(&self) -> bool {
        self.rgba.chunks_exact(4).all(|p| p[3] == 0)
    }

    /// Source-over blend of colour `c` with coverage `a` (0..=255).
    pub fn over(&mut self, x: i32, y: i32, c: Rgb, a: u8) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 || a == 0 {
            return;
        }
        let i = ((y as u32 * self.w + x as u32) * 4) as usize;
        let ia = 255 - a as u32;
        for k in 0..3 {
            let src = (c[k] as u32 * a as u32 + 127) / 255; // premultiply
            self.rgba[i + k] = (src + (self.rgba[i + k] as u32 * ia + 127) / 255).min(255) as u8;
        }
        self.rgba[i + 3] = (a as u32 + (self.rgba[i + 3] as u32 * ia + 127) / 255).min(255) as u8;
    }

    pub fn fill_rect(&mut self, r: Rect, c: Rgb, alpha: u8) {
        for y in r.y.max(0)..(r.y + r.h as i32).min(self.h as i32) {
            for x in r.x.max(0)..(r.x + r.w as i32).min(self.w as i32) {
                self.over(x, y, c, alpha);
            }
        }
    }

    /// Filled rounded rectangle with a 1 px border (anti-aliased corners).
    pub fn rounded_box(&mut self, r: Rect, radius: i32, fill: Rgb, fill_alpha: u8, border: Rgb, border_alpha: u8) {
        let rad = radius.max(0) as f32;
        let ri = radius.max(0) + 1;
        for y in r.y.max(0)..(r.y + r.h as i32).min(self.h as i32) {
            for x in r.x.max(0)..(r.x + r.w as i32).min(self.w as i32) {
                let (px, py) = (x - r.x, y - r.y);
                // fast path: well inside the box (away from the border and the corners) is plain fill
                let near_edge = px < 1 || py < 1 || px >= r.w as i32 - 1 || py >= r.h as i32 - 1;
                let in_corner = (px < ri || px >= r.w as i32 - ri) && (py < ri || py >= r.h as i32 - ri);
                if !near_edge && !in_corner {
                    self.over(x, y, fill, fill_alpha);
                    continue;
                }
                let cov = rounded_coverage(x - r.x, y - r.y, r.w as i32, r.h as i32, rad);
                if cov <= 0.0 {
                    continue;
                }
                let inner = rounded_coverage(x - r.x - 1, y - r.y - 1, r.w as i32 - 2, r.h as i32 - 2, (rad - 1.0).max(0.0));
                let fa = (fill_alpha as f32 * inner.clamp(0.0, 1.0) * cov).round() as u8;
                let ba = (border_alpha as f32 * (cov - inner.clamp(0.0, 1.0)).max(0.0)).round() as u8;
                self.over(x, y, fill, fa);
                self.over(x, y, border, ba);
            }
        }
    }

    /// Copy an opaque RGBA image in at (x, y).
    pub fn draw_rgba(&mut self, x: i32, y: i32, w: u32, h: u32, rgba: &[u8]) {
        for row in 0..h {
            for col in 0..w {
                let i = ((row * w + col) * 4) as usize;
                self.over(x + col as i32, y + row as i32, [rgba[i], rgba[i + 1], rgba[i + 2]], rgba[i + 3]);
            }
        }
    }
}

/// Coverage (0..1) of the pixel centre (px, py) inside a w x h rounded rect with radius `r`.
fn rounded_coverage(px: i32, py: i32, w: i32, h: i32, r: f32) -> f32 {
    if w <= 0 || h <= 0 || px < 0 || py < 0 || px >= w || py >= h {
        return 0.0;
    }
    let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
    let cx = fx.clamp(r, (w as f32 - r).max(r));
    let cy = fy.clamp(r, (h as f32 - r).max(r));
    let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
    (r - d + 0.5).clamp(0.0, 1.0).max(if r <= 0.0 { 1.0 } else { 0.0 })
}

impl Canvas for Layer {
    fn blend_px(&mut self, x: i32, y: i32, c: Rgb, coverage: u8) {
        self.over(x, y, c, coverage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn over_premultiplies_and_accumulates() {
        let mut l = Layer::transparent(4, 4);
        l.over(1, 1, [255, 0, 0], 255);
        assert_eq!(l.get(1, 1), [255, 0, 0, 255]);
        let mut l = Layer::transparent(4, 4);
        l.over(1, 1, [255, 255, 255], 128);
        assert_eq!(l.get(1, 1), [128, 128, 128, 128], "premultiplied");
        l.over(1, 1, [0, 0, 0], 128);
        let p = l.get(1, 1);
        assert!(p[3] > 190 && p[0] < 70, "{p:?}");
        // out of bounds and zero coverage are ignored
        l.over(-1, 0, [1, 2, 3], 255);
        l.over(9, 9, [1, 2, 3], 255);
        l.over(0, 0, [1, 2, 3], 0);
        assert_eq!(l.get(0, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn rounded_box_is_transparent_at_the_corner_and_filled_inside() {
        let mut l = Layer::transparent(40, 30);
        l.rounded_box(Rect { x: 2, y: 2, w: 36, h: 26 }, 8, [10, 20, 30], 200, [200, 200, 200], 255);
        assert_eq!(l.get(2, 2)[3], 0, "outer corner pixel is outside the rounded shape");
        let inside = l.get(20, 15);
        assert_eq!(inside[3], 200);
        let edge = l.get(20, 2);
        assert!(edge[0] > 150, "border row is bright: {edge:?}");
        assert!(l.get(20, 1)[3] == 0 && l.get(0, 15)[3] == 0, "nothing outside the box");
    }

    #[test]
    fn text_draws_onto_a_layer_with_alpha() {
        let mut l = Layer::transparent(120, 30);
        crate::patterns::draw_text(&mut l, 4, 4, 14.0, "Hi", [255, 255, 255]);
        assert!(!l.is_empty());
        assert_eq!(l.get(0, 0), [0, 0, 0, 0], "background stays transparent");
    }
}
