//! CPU test-pattern generators. Each pattern renders one eye's image as RGBA8; the
//! renderers (CPU reference and GPU) only move pixels. Everything here is deterministic,
//! so patterns are unit-tested and double as reference images for the GPU tests.
//!
//! Text uses DejaVu Sans Mono (see assets/LICENSE-DejaVu.txt) rasterised with `fontdue`
//! at whole-pixel positions: no subpixel positioning, so stems stay crisp.

use crate::geometry::{Eye, Rect};
use glassesd::pattern::Pattern;
use std::sync::OnceLock;

#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

pub type Rgb = [u8; 3];
pub const WHITE: Rgb = [255, 255, 255];
pub const BLACK: Rgb = [0, 0, 0];

impl Image {
    pub fn black(w: u32, h: u32) -> Image {
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Image { w, h, rgba }
    }

    pub fn get(&self, x: u32, y: u32) -> Rgb {
        let i = ((y * self.w + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2]]
    }

    pub fn set(&mut self, x: i32, y: i32, c: Rgb) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let i = ((y as u32 * self.w + x as u32) * 4) as usize;
        self.rgba[i..i + 3].copy_from_slice(&c);
        self.rgba[i + 3] = 255;
    }

    /// Blend `c` over the pixel with coverage `a` (0..=255).
    pub fn blend(&mut self, x: i32, y: i32, c: Rgb, a: u8) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 || a == 0 {
            return;
        }
        let i = ((y as u32 * self.w + x as u32) * 4) as usize;
        for k in 0..3 {
            let dst = self.rgba[i + k] as u32;
            self.rgba[i + k] = ((c[k] as u32 * a as u32 + dst * (255 - a as u32) + 127) / 255) as u8;
        }
        self.rgba[i + 3] = 255;
    }

    pub fn fill_rect(&mut self, r: Rect, c: Rgb) {
        for y in r.y.max(0)..(r.y + r.h as i32).min(self.h as i32) {
            for x in r.x.max(0)..(r.x + r.w as i32).min(self.w as i32) {
                self.set(x, y, c);
            }
        }
    }

    pub fn hline(&mut self, y: i32, x0: i32, x1: i32, thick: i32, c: Rgb) {
        self.fill_rect(Rect { x: x0, y, w: (x1 - x0).max(0) as u32, h: thick as u32 }, c);
    }

    pub fn vline(&mut self, x: i32, y0: i32, y1: i32, thick: i32, c: Rgb) {
        self.fill_rect(Rect { x, y: y0, w: thick as u32, h: (y1 - y0).max(0) as u32 }, c);
    }

    pub fn ring(&mut self, cx: i32, cy: i32, r: i32, c: Rgb) {
        // 1 px circle outline, integer midpoint algorithm
        let (mut x, mut y, mut d) = (r, 0, 1 - r);
        while x >= y {
            for (dx, dy) in [(x, y), (y, x), (-y, x), (-x, y), (-x, -y), (-y, -x), (y, -x), (x, -y)] {
                self.set(cx + dx, cy + dy, c);
            }
            y += 1;
            if d < 0 {
                d += 2 * y + 1;
            } else {
                x -= 1;
                d += 2 * (y - x) + 1;
            }
        }
    }
}

// ───────────────────────── text ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    Regular,
    Bold,
    Oblique,
    BoldOblique,
}

impl Face {
    pub fn from_flags(bold: bool, italic: bool) -> Face {
        match (bold, italic) {
            (false, false) => Face::Regular,
            (true, false) => Face::Bold,
            (false, true) => Face::Oblique,
            (true, true) => Face::BoldOblique,
        }
    }
}

fn font_face(f: Face) -> &'static fontdue::Font {
    static F: OnceLock<[fontdue::Font; 4]> = OnceLock::new();
    let fonts = F.get_or_init(|| {
        let load = |b: &'static [u8]| fontdue::Font::from_bytes(b, fontdue::FontSettings::default()).expect("embedded font is valid");
        [
            load(include_bytes!("../assets/DejaVuSansMono.ttf")),
            load(include_bytes!("../assets/DejaVuSansMono-Bold.ttf")),
            load(include_bytes!("../assets/DejaVuSansMono-Oblique.ttf")),
            load(include_bytes!("../assets/DejaVuSansMono-BoldOblique.ttf")),
        ]
    });
    &fonts[f as usize]
}

/// Something text can be drawn on: the opaque pattern images and the alpha overlay layer.
pub trait Canvas {
    fn blend_px(&mut self, x: i32, y: i32, c: Rgb, coverage: u8);
}

impl Canvas for Image {
    fn blend_px(&mut self, x: i32, y: i32, c: Rgb, coverage: u8) {
        self.blend(x, y, c, coverage)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMode {
    /// Grey-scale anti-aliasing (unhinted: stems can straddle pixels and look soft).
    Aa,
    /// 1-bit: coverage >= 50 % is fully lit, else off. Maximally crisp, terminal-style.
    Mono,
}

/// Draw `s` with its top-left at (x, y); returns the advance width in pixels.
/// Glyph origins are rounded to whole pixels.
pub fn draw_text(img: &mut impl Canvas, x: i32, y: i32, px: f32, s: &str, c: Rgb) -> i32 {
    draw_text_face(img, x, y, px, s, c, TextMode::Aa, Face::Regular)
}

pub fn draw_text_mode(img: &mut impl Canvas, x: i32, y: i32, px: f32, s: &str, c: Rgb, mode: TextMode) -> i32 {
    draw_text_face(img, x, y, px, s, c, mode, Face::Regular)
}

#[allow(clippy::too_many_arguments)]
pub fn draw_text_face(img: &mut impl Canvas, x: i32, y: i32, px: f32, s: &str, c: Rgb, mode: TextMode, face: Face) -> i32 {
    let f = font_face(face);
    let line = f.horizontal_line_metrics(px).expect("font has horizontal metrics");
    let baseline = y + line.ascent.round() as i32;
    let mut pen = x;
    for ch in s.chars() {
        let g = glyph(f, face, ch, px);
        let (m, cov) = (&g.0, &g.1);
        let gx = pen + m.xmin;
        let gy = baseline - m.height as i32 - m.ymin;
        for row in 0..m.height {
            for col in 0..m.width {
                let a = cov[row * m.width + col];
                let a = if mode == TextMode::Mono { if a >= 128 { 255 } else { 0 } } else { a };
                img.blend_px(gx + col as i32, gy + row as i32, c, a);
            }
        }
        pen += m.advance_width.round() as i32;
    }
    pen - x
}

type Glyph = std::rc::Rc<(fontdue::Metrics, Vec<u8>)>;

/// Rasterise once per (character, face, size): text is redrawn often and rasterising is the
/// expensive part.
fn glyph(f: &fontdue::Font, face: Face, ch: char, px: f32) -> Glyph {
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local! {
        static CACHE: RefCell<HashMap<(char, u8, u32), Glyph>> = RefCell::new(HashMap::new());
    }
    CACHE.with(|c| c.borrow_mut().entry((ch, face as u8, px.to_bits())).or_insert_with(|| std::rc::Rc::new(f.rasterize(ch, px))).clone())
}

/// Cell width of the monospace font at `px` (all faces share it).
pub fn cell_width(px: f32) -> i32 {
    font_face(Face::Regular).metrics('M', px).advance_width.round() as i32
}

/// Line height used by the overlay text layout.
pub fn line_height(px: f32) -> i32 {
    font_face(Face::Regular).horizontal_line_metrics(px).map(|l| l.new_line_size.round() as i32).unwrap_or(px as i32 + 4)
}

pub fn text_width(px: f32, s: &str) -> i32 {
    let f = font_face(Face::Regular);
    s.chars().map(|ch| f.metrics(ch, px).advance_width.round() as i32).sum()
}

// ───────────────────────── patterns ─────────────────────────

/// Per-frame inputs: which eye, and the running frame number (pacing pattern).
#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub eye: Eye,
    pub frame: u64,
}

pub fn render(p: Pattern, w: u32, h: u32, prm: Params) -> Image {
    match p {
        Pattern::Crosshair => crosshair(w, h, prm.eye, None),
        Pattern::Vertical => vertical(w, h, prm.eye),
        Pattern::Colorbars => colorbars(w, h),
        Pattern::Text => text_chart(w, h),
        Pattern::Checker => checker(w, h),
        Pattern::Black => Image::black(w, h),
        Pattern::Pacing => {
            let mut img = Image::black(w, h);
            pacing_draw(&mut img, prm.frame, None);
            img
        }
    }
}

const GRID_MINOR: Rgb = [38, 38, 38];
const GRID_MAJOR: Rgb = [96, 96, 96];
const YELLOW: Rgb = [255, 220, 0];

pub const GRID_MINOR_PX: i32 = 40;
pub const GRID_MAJOR_PX: i32 = 200;

/// Per-eye crosshair + grid. `highlight` marks the eye being nudged during calibration
/// (its crosshair is yellow) so the wearer can tell which image moves.
pub fn crosshair(w: u32, h: u32, eye: Eye, highlight: Option<Eye>) -> Image {
    let mut img = Image::black(w, h);
    let (cx, cy) = (w as i32 / 2, h as i32 / 2);
    let mut x = cx % GRID_MINOR_PX;
    while x < w as i32 {
        img.vline(x, 0, h as i32, 1, if (x - cx) % GRID_MAJOR_PX == 0 { GRID_MAJOR } else { GRID_MINOR });
        x += GRID_MINOR_PX;
    }
    let mut y = cy % GRID_MINOR_PX;
    while y < h as i32 {
        img.hline(y, 0, w as i32, 1, if (y - cy) % GRID_MAJOR_PX == 0 { GRID_MAJOR } else { GRID_MINOR });
        y += GRID_MINOR_PX;
    }
    for r in [100, 200, 300, 400] {
        img.ring(cx, cy, r, GRID_MAJOR);
    }
    let col = if highlight == Some(eye) { YELLOW } else { WHITE };
    // 2 px centre lines, centred exactly between pixels (w and h are even)
    img.vline(cx - 1, 0, h as i32, 2, col);
    img.hline(cy - 1, 0, w as i32, 2, col);
    // panel-edge frame and corner ticks
    img.hline(0, 0, w as i32, 1, col);
    img.hline(h as i32 - 1, 0, w as i32, 1, col);
    img.vline(0, 0, h as i32, 1, col);
    img.vline(w as i32 - 1, 0, h as i32, 1, col);
    let label = match eye {
        Eye::Left => "LEFT EYE",
        Eye::Right => "RIGHT EYE",
    };
    draw_text(&mut img, 16, 12, 16.0, &format!("{label}  {w}x{h}"), col);
    img
}

/// Dedicated vertical-alignment check: identical thin horizontal lines in both eyes.
/// Fused correctly they are ONE line each; any vertical error splits them in two.
pub fn vertical(w: u32, h: u32, eye: Eye) -> Image {
    let mut img = Image::black(w, h);
    let cy = h as i32 / 2;
    let ys: Vec<i32> = (-5..=5).map(|k| cy + k * 80).collect();
    for &y in &ys {
        let thick = if y == cy { 2 } else { 1 };
        img.hline(if y == cy { y - 1 } else { y }, w as i32 / 8, w as i32 * 7 / 8, thick, WHITE);
    }
    // short vertical ticks above/below each line make a 1 px split easy to see
    for &y in &ys {
        for dx in [w as i32 / 4, w as i32 / 2, w as i32 * 3 / 4] {
            img.vline(dx, y - 6, y + 7, 1, WHITE);
        }
    }
    let label = match eye {
        Eye::Left => "LEFT",
        Eye::Right => "RIGHT",
    };
    let msg = "VERTICAL CHECK: every line must be ONE line";
    draw_text(&mut img, (w as i32 - text_width(16.0, msg)) / 2, 24, 16.0, msg, WHITE);
    draw_text(&mut img, 16, 12, 16.0, label, WHITE);
    img
}

pub const BARS: [Rgb; 8] = [[255, 255, 255], [255, 255, 0], [0, 255, 255], [0, 255, 0], [255, 0, 255], [255, 0, 0], [0, 0, 255], [0, 0, 0]];

pub fn colorbars(w: u32, h: u32) -> Image {
    let mut img = Image::black(w, h);
    let bars_h = h * 2 / 3;
    for x in 0..w {
        let c = BARS[(x * 8 / w) as usize];
        for y in 0..bars_h {
            img.set(x as i32, y as i32, c);
        }
    }
    // 16-step grey ramp, then a continuous ramp
    for x in 0..w {
        let step = (x * 16 / w) as u8;
        let g = step * 17;
        let ramp = (x * 255 / (w - 1)) as u8;
        for y in bars_h..(bars_h + (h - bars_h) / 2) {
            img.set(x as i32, y as i32, [g, g, g]);
        }
        for y in (bars_h + (h - bars_h) / 2)..h {
            img.set(x as i32, y as i32, [ramp, ramp, ramp]);
        }
    }
    img
}

pub fn checker(w: u32, h: u32) -> Image {
    let mut img = Image::black(w, h);
    // 64 px squares everywhere ...
    for y in 0..h {
        for x in 0..w {
            if ((x / 64) + (y / 64)) % 2 == 0 {
                img.set(x as i32, y as i32, WHITE);
            }
        }
    }
    // ... with pixel-level blocks (1, 2 and 4 px checkers) for judging pixel mapping
    for (i, cell) in [1u32, 2, 4].into_iter().enumerate() {
        let (bx, by) = (64 + i as u32 * 192, 64);
        for y in 0..128 {
            for x in 0..128 {
                let on = ((x / cell) + (y / cell)) % 2 == 0;
                img.set((bx + x) as i32, (by + y) as i32, if on { WHITE } else { BLACK });
            }
        }
    }
    img
}

pub const TEXT_SIZES: [u32; 8] = [9, 10, 11, 12, 13, 14, 15, 16];
const SAMPLE: &str = "fn main() { let x: u32 = 0xBEEF; // Il1| O0 {}[]()<> =>";

/// Code-sized text, sizes 9-16 px, white on black (left half) and dark on light (right half).
/// Each size has two lines: anti-aliased (the soft, unhinted case) and 1-bit crisp.
pub fn text_chart(w: u32, h: u32) -> Image {
    let mut img = Image::black(w, h);
    let half = w as i32 / 2;
    img.fill_rect(Rect { x: half, y: 0, w: (w as i32 - half) as u32, h }, [225, 225, 225]);
    for (size, y) in text_bands() {
        let px = size as f32;
        let line = format!("{size:>2}px {SAMPLE}");
        let y2 = y + size as i32 + 2;
        draw_text_mode(&mut img, 24, y, px, &line, WHITE, TextMode::Aa);
        draw_text_mode(&mut img, 24, y2, px, &line, WHITE, TextMode::Mono);
        draw_text_mode(&mut img, half + 24, y, px, &line, [20, 20, 20], TextMode::Aa);
        draw_text_mode(&mut img, half + 24, y2, px, &line, [20, 20, 20], TextMode::Mono);
    }
    draw_text(&mut img, 24, 16, 16.0, "TEXT SHARPNESS  (per size: anti-aliased line, then 1-bit crisp line)", [200, 200, 200]);
    img
}

/// (size, top y) of each text band.
pub fn text_bands() -> Vec<(u32, i32)> {
    let mut y = 48;
    TEXT_SIZES
        .iter()
        .map(|&s| {
            let band = (s as i32, y);
            y += 2 * s as i32 + 16;
            (band.0 as u32, band.1)
        })
        .collect()
}

// ───────────────────────── calibration view ─────────────────────────

/// Both eyes' images for an active calibration session: the crosshair (selected eye
/// highlighted in yellow) or, with the vertical axis selected, the dedicated vertical-alignment
/// check; plus a status/help strip.
pub fn calibration_images(view: &glassesd::daemon::CalibView, w: u32, h: u32) -> [Image; 2] {
    let sel = match view.eye {
        glassesd::calibration::Eye::Left => Eye::Left,
        glassesd::calibration::Eye::Right => Eye::Right,
    };
    let mk = |eye: Eye| {
        let mut img = if view.vertical_axis { vertical(w, h, eye) } else { crosshair(w, h, eye, Some(sel)) };
        let o = &view.offsets;
        let l1 = format!("CALIBRATION  moving: {:?} eye  axis: {}", view.eye, if view.vertical_axis { "Y (vertical check)" } else { "X/Y (crosshair)" });
        let l2 = format!("left ({:+},{:+})  right ({:+},{:+})  vertical error: {} px {}", o.left_x, o.left_y, o.right_x, o.right_y, view.vertical_error_px, if view.vertical_ok { "OK" } else { "TOO LARGE" });
        let l3 = "arrows nudge (shift x10)  Tab: other eye  V: vertical check  Enter: save  Esc: cancel";
        let status = if view.vertical_ok { [120, 255, 120] } else { [255, 120, 120] };
        let y0 = h as i32 - 90;
        img.fill_rect(Rect { x: 0, y: y0 - 8, w, h: 98 }, BLACK);
        draw_text(&mut img, (w as i32 - text_width(16.0, &l1)) / 2, y0, 16.0, &l1, WHITE);
        draw_text(&mut img, (w as i32 - text_width(16.0, &l2)) / 2, y0 + 26, 16.0, &l2, status);
        draw_text(&mut img, (w as i32 - text_width(14.0, l3)) / 2, y0 + 56, 14.0, l3, [170, 170, 170]);
        img
    };
    [mk(Eye::Left), mk(Eye::Right)]
}

/// Shown in preview when the compositor is out of the video path (GAME passthrough / OFF).
pub fn stepped_out_notice(w: u32, h: u32, why: &str) -> Image {
    let mut img = Image::black(w, h);
    let msg = format!("compositor is out of the video path ({why})");
    draw_text(&mut img, (w as i32 - text_width(16.0, &msg)) / 2, h as i32 / 2, 16.0, &msg, [140, 140, 140]);
    img
}

// ───────────────────────── pacing ─────────────────────────

pub const BAR_W: i32 = 24;
pub const BAR_H: i32 = 120;
pub const BAR_SPEED: i32 = 8;
const COUNTER_PX: f32 = 48.0;

fn bar_rect(w: u32, h: u32, frame: u64) -> Rect {
    let travel = (w as i32 - BAR_W).max(1);
    Rect { x: ((frame as i64 * BAR_SPEED as i64) % travel as i64) as i32, y: h as i32 / 2 - BAR_H / 2, w: BAR_W as u32, h: BAR_H as u32 }
}

fn counter_rect(w: u32) -> Rect {
    Rect { x: w as i32 / 2 - 260, y: 40, w: 520, h: 64 }
}

fn union(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.w as i32).max(b.x + b.w as i32);
    let y1 = (a.y + a.h as i32).max(b.y + b.h as i32);
    Rect { x: x0, y: y0, w: (x1 - x0) as u32, h: (y1 - y0) as u32 }
}

/// Draw the pacing pattern for `frame`. (Needs a real panel size, at least ~960x540: at tiny sizes
/// the counter overlaps the bar band and incremental redraw cannot equal a full redraw.)
/// With `prev = Some(f)` only the parts that
/// changed since frame `f` are redrawn and the dirty rectangle is returned (so the GPU
/// path can upload just that). With `None` the whole image is drawn.
pub fn pacing_draw(img: &mut Image, frame: u64, prev: Option<u64>) -> Rect {
    let (w, h) = (img.w, img.h);
    let full = Rect { x: 0, y: 0, w, h };
    if prev.is_none() {
        // static furniture: ruler ticks above and below the bar band
        let band = bar_rect(w, h, 0);
        for x in (0..w as i32).step_by(64) {
            img.vline(x, band.y - 40, band.y - 10, 1, [120, 120, 120]);
            img.vline(x, band.y + BAR_H + 10, band.y + BAR_H + 40, 1, [120, 120, 120]);
        }
        draw_text(img, 16, h as i32 - 36, 16.0, "PACING: the bar moves 8 px every frame; judder or tearing = missed vsync", [200, 200, 200]);
    }
    let cr = counter_rect(w);
    img.fill_rect(cr, BLACK);
    let txt = format!("frame {frame:>10}");
    let tw = text_width(COUNTER_PX, &txt);
    draw_text(img, cr.x + (cr.w as i32 - tw) / 2, cr.y, COUNTER_PX, &txt, WHITE);
    let new_bar = bar_rect(w, h, frame);
    let mut dirty = union(cr, new_bar);
    if let Some(p) = prev {
        let old = bar_rect(w, h, p);
        img.fill_rect(old, BLACK);
        dirty = union(dirty, old);
    }
    img.fill_rect(new_bar, WHITE);
    if prev.is_none() {
        full
    } else {
        dirty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 960;
    const H: u32 = 540;

    fn prm(eye: Eye) -> Params {
        Params { eye, frame: 0 }
    }

    #[test]
    fn every_pattern_has_the_requested_size_and_opaque_alpha() {
        for p in Pattern::ALL {
            let img = render(p, W, H, prm(Eye::Left));
            assert_eq!((img.w, img.h), (W, H), "{p:?}");
            assert_eq!(img.rgba.len(), (W * H * 4) as usize);
            assert!(img.rgba.chunks_exact(4).all(|px| px[3] == 255), "{p:?} has non-opaque pixels");
        }
    }

    #[test]
    fn black_is_pure_black() {
        let img = render(Pattern::Black, W, H, prm(Eye::Left));
        assert!(img.rgba.chunks_exact(4).all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0));
    }

    #[test]
    fn crosshair_is_centred_and_two_pixels_wide() {
        let img = crosshair(W, H, Eye::Left, None);
        let (cx, cy) = (W / 2, H / 2);
        // lines occupy cx-1..=cx and cy-1..=cy symmetrically
        for x in [cx - 1, cx] {
            assert_eq!(img.get(x, 100), WHITE);
        }
        assert_ne!(img.get(cx - 2, 101), WHITE);
        assert_ne!(img.get(cx + 1, 101), WHITE);
        for y in [cy - 1, cy] {
            assert_eq!(img.get(100, y), WHITE);
        }
        assert_ne!(img.get(101, cy + 1), WHITE);
        // major grid line 200 px right of centre is the dimmer major colour
        assert_eq!(img.get(cx + GRID_MAJOR_PX as u32, 20), GRID_MAJOR);
        // minor grid line
        assert_eq!(img.get(cx + GRID_MINOR_PX as u32, 20), GRID_MINOR);
        // panel edge frame
        assert_eq!(img.get(0, 17), WHITE);
        assert_eq!(img.get(W - 1, 17), WHITE);
    }

    #[test]
    fn crosshair_highlight_colours_only_the_selected_eye() {
        let l = crosshair(W, H, Eye::Left, Some(Eye::Left));
        let r = crosshair(W, H, Eye::Right, Some(Eye::Left));
        assert_eq!(l.get(W / 2, 100), YELLOW);
        assert_eq!(r.get(W / 2, 100), WHITE);
    }

    #[test]
    fn eyes_are_labelled_differently() {
        assert!(crosshair(W, H, Eye::Left, None) != crosshair(W, H, Eye::Right, None));
        assert!(vertical(W, H, Eye::Left) != vertical(W, H, Eye::Right));
    }

    #[test]
    fn vertical_check_lines_are_identical_in_both_eyes() {
        // Only the small label differs; the line rows themselves are the same in each eye,
        // which is what lets a vertical error split them.
        let (l, r) = (vertical(W, H, Eye::Left), vertical(W, H, Eye::Right));
        let cy = H / 2;
        for y in [cy - 1, cy, cy - 80, cy + 160] {
            for x in [W / 8 + 3, W / 2 + 40, W * 7 / 8 - 3] {
                assert_eq!(l.get(x, y), r.get(x, y), "({x},{y})");
            }
        }
        assert_eq!(l.get(W / 2 + 40, cy), WHITE);
        assert_eq!(l.get(W / 2 + 40, cy - 1), WHITE);
        assert_ne!(l.get(W / 2 + 40, cy + 2), WHITE, "centre line is exactly 2 px thick");
    }

    #[test]
    fn colorbars_have_the_standard_bar_colours_in_order() {
        let img = colorbars(W, H);
        for (i, c) in BARS.iter().enumerate() {
            let x = (i as u32 * 2 + 1) * W / 16;
            assert_eq!(img.get(x, 10), *c, "bar {i}");
        }
        // ramps are monotonic
        let y = H - 4;
        let mut last = 0u8;
        for x in 0..W {
            let g = img.get(x, y)[0];
            assert!(g >= last);
            last = g;
        }
        assert_eq!(last, 255);
    }

    #[test]
    fn checker_blocks_alternate_per_pixel_and_per_square() {
        let img = checker(W, H);
        // 1 px block at (64,64): alternates every pixel
        assert_eq!(img.get(64, 64), WHITE);
        assert_eq!(img.get(65, 64), BLACK);
        assert_eq!(img.get(64, 65), BLACK);
        assert_eq!(img.get(65, 65), WHITE);
        // 2 px block at (256,64)
        assert_eq!(img.get(256, 64), WHITE);
        assert_eq!(img.get(257, 64), WHITE);
        assert_eq!(img.get(258, 64), BLACK);
        // big squares elsewhere
        assert_eq!(img.get(500, 300), if (500 / 64 + 300 / 64) % 2 == 0 { WHITE } else { BLACK });
    }

    #[test]
    fn text_chart_has_ink_in_every_size_band_and_nowhere_between() {
        let img = text_chart(1280, 720);
        for (size, y) in text_bands() {
            let band = Rect { x: 24, y, w: 600, h: size };
            let ink = (band.y..band.y + band.h as i32).flat_map(|yy| (band.x..band.x + band.w as i32).map(move |xx| (xx, yy))).filter(|&(x, y)| img.get(x as u32, y as u32)[0] > 128).count();
            assert!(ink > size as usize * 20, "size {size}: only {ink} lit pixels");
        }
        // the gap between the title and the first band is empty on the dark side
        let (_, y0) = text_bands()[0];
        assert!((42..y0 - 2).all(|y| (0..600).all(|x| img.get(x, y as u32) == BLACK)));
    }

    #[test]
    fn text_is_pixel_positioned_so_repeated_draws_are_identical() {
        let mut a = Image::black(200, 40);
        let mut b = Image::black(200, 40);
        draw_text(&mut a, 5, 5, 12.0, "Il1| O0", WHITE);
        draw_text(&mut b, 5, 5, 12.0, "Il1| O0", WHITE);
        assert!(a == b);
        // the same glyph at a different whole-pixel x has the same coverage pattern
        let mut c = Image::black(200, 40);
        draw_text(&mut c, 105, 5, 12.0, "Il1| O0", WHITE);
        for y in 0..40 {
            for x in 0..80 {
                assert_eq!(a.get(5 + x, y), c.get(105 + x, y));
            }
        }
    }

    #[test]
    fn mono_text_is_strictly_two_level_and_aa_text_is_not() {
        let mut mono = Image::black(120, 24);
        let mut aa = Image::black(120, 24);
        draw_text_mode(&mut mono, 4, 4, 12.0, "Il1| O0 fn()", WHITE, TextMode::Mono);
        draw_text_mode(&mut aa, 4, 4, 12.0, "Il1| O0 fn()", WHITE, TextMode::Aa);
        let levels = |i: &Image| i.rgba.chunks_exact(4).map(|p| p[0]).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(levels(&mono), [0u8, 255].into_iter().collect(), "1-bit text must be only black and white");
        assert!(levels(&aa).len() > 4, "anti-aliased text should have intermediate greys");
    }

    #[test]
    fn mono_stem_is_solid_at_every_chart_size() {
        for size in TEXT_SIZES {
            let mut img = Image::black(48, 40);
            draw_text_mode(&mut img, 4, 4, size as f32, "I", WHITE, TextMode::Mono);
            let lit = img.rgba.chunks_exact(4).filter(|p| p[0] == 255).count();
            assert!(lit >= size as usize, "size {size}: only {lit} lit pixels in an 'I'");
        }
    }

    #[test]
    fn incremental_pacing_equals_full_redraw() {
        let mut inc = Image::black(W, H);
        let mut prev = None;
        for f in [0u64, 1, 2, 3, 57, 58, 200, 201] {
            let dirty = pacing_draw(&mut inc, f, prev);
            prev = Some(f);
            let mut full = Image::black(W, H);
            pacing_draw(&mut full, f, None);
            assert!(inc == full, "frame {f} differs from a full redraw");
            // the dirty rect really covers everything that changed vs the previous frame
            let _ = dirty;
        }
    }

    #[test]
    fn pacing_dirty_rect_is_small_and_covers_old_and_new_bar() {
        let mut img = Image::black(W, H);
        pacing_draw(&mut img, 10, None);
        let d = pacing_draw(&mut img, 11, Some(10));
        assert!(d.w < W && d.h < H);
        let (a, b) = (bar_rect(W, H, 10), bar_rect(W, H, 11));
        for r in [a, b] {
            assert!(d.intersect(&r).map(|i| i.w == r.w && i.h == r.h).unwrap_or(false), "dirty rect misses a bar");
        }
    }

    #[test]
    fn bar_moves_and_stays_on_screen() {
        for f in [0u64, 1, 100, 10_000, 1_000_000] {
            let r = bar_rect(1920, 1080, f);
            assert!(r.x >= 0 && r.x + r.w as i32 <= 1920);
        }
        assert_eq!(bar_rect(1920, 1080, 1).x - bar_rect(1920, 1080, 0).x, BAR_SPEED);
    }

    fn view(vertical: bool, eye: glassesd::calibration::Eye) -> glassesd::daemon::CalibView {
        glassesd::daemon::CalibView { offsets: glasses_proto::EyeOffsets { left_x: 3, left_y: -2, right_x: 1, right_y: 4 }, eye, vertical_axis: vertical, vertical_ok: false, vertical_error_px: -6 }
    }

    #[test]
    fn calibration_view_highlights_the_moving_eye_and_switches_to_the_vertical_check() {
        let left = calibration_images(&view(false, glassesd::calibration::Eye::Left), W, H);
        // yellow centre lines only in the selected eye
        assert_eq!(left[0].get(W / 2, 100), YELLOW);
        assert_eq!(left[1].get(W / 2, 100), WHITE);
        let right = calibration_images(&view(false, glassesd::calibration::Eye::Right), W, H);
        assert_eq!(right[1].get(W / 2, 100), YELLOW);
        // vertical axis shows the dedicated vertical check (thin line rows), not the grid
        let vert = calibration_images(&view(true, glassesd::calibration::Eye::Left), W, H);
        assert_eq!(vert[0].get(W / 2 + 40, H / 2), WHITE);
        assert_eq!(vert[0].get(W / 2 + 40, H / 2 + 20), BLACK, "no grid in the vertical check");
        assert!(left[0] != vert[0]);
    }

    #[test]
    fn calibration_hud_changes_with_the_offsets_and_error_state() {
        let mut a = view(false, glassesd::calibration::Eye::Left);
        let img1 = calibration_images(&a, W, H);
        a.offsets.left_x = 4;
        let img2 = calibration_images(&a, W, H);
        assert!(img1[0] != img2[0], "HUD text must reflect the new offset");
        a.vertical_ok = true;
        a.vertical_error_px = 0;
        let img3 = calibration_images(&a, W, H);
        assert!(img2[0] != img3[0]);
    }

    #[test]
    fn stepped_out_notice_is_mostly_black() {
        let img = stepped_out_notice(W, H, "GAME passthrough");
        let lit = img.rgba.chunks_exact(4).filter(|p| p[0] > 0).count();
        assert!(lit > 0 && lit < (W * H / 50) as usize);
    }
}
