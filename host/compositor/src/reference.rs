//! CPU reference compositor: the definition of "correct" output. The GPU path is tested
//! against this, and with identity optics this is a plain pixel copy.

use crate::geometry::{eye_clip, eye_viewport, frame_size, Eye, EyeSize, Layout, Rect};
use crate::optics::{EyeOptics, Optics};
use crate::patterns::Image;
use glasses_proto::EyeOffsets;

fn texel(img: &Image, x: i32, y: i32) -> [f32; 3] {
    let (x, y) = (x.clamp(0, img.w as i32 - 1) as u32, y.clamp(0, img.h as i32 - 1) as u32);
    let p = img.get(x, y);
    [p[0] as f32, p[1] as f32, p[2] as f32]
}

/// Bilinear sample at normalised `uv` (texel centres at (i+0.5)/size), clamp-to-edge.
fn sample(img: &Image, uv: [f32; 2]) -> [f32; 3] {
    let (fx, fy) = (uv[0] * img.w as f32 - 0.5, uv[1] * img.h as f32 - 0.5);
    let (x0, y0) = (fx.floor(), fy.floor());
    let (tx, ty) = (fx - x0, fy - y0);
    let (x0, y0) = (x0 as i32, y0 as i32);
    let (a, b, c, d) = (texel(img, x0, y0), texel(img, x0 + 1, y0), texel(img, x0, y0 + 1), texel(img, x0 + 1, y0 + 1));
    let mut o = [0.0; 3];
    for k in 0..3 {
        o[k] = (a[k] * (1.0 - tx) + b[k] * tx) * (1.0 - ty) + (c[k] * (1.0 - tx) + d[k] * tx) * ty;
    }
    o
}

/// One output pixel of an eye through the optics (`x`,`y` relative to the eye's viewport).
fn eye_pixel(src: &Image, optics: &EyeOptics, x: u32, y: u32, vw: u32, vh: u32) -> [u8; 3] {
    let (u, v) = ((x as f32 + 0.5) / vw as f32, (y as f32 + 0.5) / vh as f32);
    let uv = optics.source_uv(u, v);
    let mut out = [0u8; 3];
    for c in 0..3 {
        let cuv = optics.channel_uv(uv, c);
        let inside = (0.0..=1.0).contains(&cuv[0]) && (0.0..=1.0).contains(&cuv[1]);
        out[c] = if inside { sample(src, cuv)[c].round().clamp(0.0, 255.0) as u8 } else { 0 };
    }
    out
}

/// Compose the output frame. `left`/`right` are the eyes' rendered images (eye-sized).
/// In `TwoD` layout only `left` is used.
pub fn compose(layout: Layout, eye: EyeSize, left: &Image, right: &Image, offsets: &EyeOffsets, apply_offsets: bool, optics: &Optics) -> Image {
    let (fw, fh) = frame_size(layout, eye);
    let mut out = Image::black(fw, fh);
    let eyes: &[(Eye, &Image, &EyeOptics)] = match layout {
        Layout::Sbs => &[(Eye::Left, left, &optics.left), (Eye::Right, right, &optics.right)],
        Layout::TwoD => &[(Eye::Left, left, &optics.left)],
    };
    for &(which, src, opt) in eyes {
        let vp = eye_viewport(layout, eye, which, offsets, apply_offsets);
        let clip = eye_clip(layout, eye, which);
        let Some(vis) = vp.intersect(&clip) else { continue };
        let Some(vis) = vis.intersect(&Rect { x: 0, y: 0, w: fw, h: fh }) else { continue };
        for y in vis.y..vis.y + vis.h as i32 {
            for x in vis.x..vis.x + vis.w as i32 {
                let (lx, ly) = ((x - vp.x) as u32, (y - vp.y) as u32);
                let p = eye_pixel(src, opt, lx, ly, vp.w, vp.h);
                out.set(x, y, p);
            }
        }
    }
    out
}

// ───────────── WORK mode references ─────────────

fn lanczos3(x: f32) -> f32 {
    let ax = x.abs();
    if ax >= 3.0 {
        return 0.0;
    }
    if ax < 1e-6 {
        return 1.0;
    }
    let px = std::f32::consts::PI * ax;
    3.0 * px.sin() * (px / 3.0).sin() / (px * px)
}

/// One axis of the separable Lanczos-3 resample (same maths as `resample.wgsl`).
fn resample_axis(line: &dyn Fn(i32) -> [f32; 3], n_in: i32, n_out: i32, o: i32) -> [f32; 3] {
    let scale = n_in as f32 / n_out as f32;
    let ks = scale.max(1.0);
    let centre = (o as f32 + 0.5) * scale - 0.5;
    let radius = (3.0 * ks).min(48.0);
    let (first, last) = ((centre - radius).ceil() as i32, (centre + radius).floor() as i32);
    let (mut acc, mut wsum) = ([0.0f32; 3], 0.0f32);
    for i in first..=last {
        let w = lanczos3((i as f32 - centre) / ks);
        let p = line(i.clamp(0, n_in - 1));
        for k in 0..3 {
            acc[k] += p[k] * w;
        }
        wsum += w;
    }
    [acc[0] / wsum, acc[1] / wsum, acc[2] / wsum]
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Lanczos-3 resample `crop` of `src` to `dw` x `dh` (horizontal pass, round to 8 bit, vertical pass).
pub fn lanczos_resample(src: &Image, crop: Rect, dw: u32, dh: u32) -> Image {
    let (cw, ch) = (crop.w as i32, crop.h as i32);
    let px = |x: i32, y: i32| {
        let p = src.get((crop.x + x) as u32, (crop.y + y) as u32);
        [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0]
    };
    let mut tmp = Image::black(dw, ch as u32);
    for y in 0..ch {
        for x in 0..dw as i32 {
            let v = resample_axis(&|i| px(i, y), cw, dw as i32, x);
            tmp.set(x, y, [to_u8(v[0]), to_u8(v[1]), to_u8(v[2])]);
        }
    }
    let mut out = Image::black(dw, dh);
    for y in 0..dh as i32 {
        for x in 0..dw as i32 {
            let v = resample_axis(
                &|i| {
                    let p = tmp.get(x as u32, i as u32);
                    [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0]
                },
                ch,
                dh as i32,
                y,
            );
            out.set(x, y, [to_u8(v[0]), to_u8(v[1]), to_u8(v[2])]);
        }
    }
    out
}

/// Source-over of a premultiplied overlay layer shifted by `shift`, scaled by `dim`.
pub fn composite_overlay(base: &mut Image, layer: &crate::layer::Layer, shift: (i32, i32), dim: f32) {
    for y in 0..base.h as i32 {
        for x in 0..base.w as i32 {
            let (lx, ly) = (x - shift.0, y - shift.1);
            if lx < 0 || ly < 0 || lx >= layer.w as i32 || ly >= layer.h as i32 {
                continue;
            }
            let s = layer.get(lx as u32, ly as u32);
            let d = base.get(x as u32, y as u32);
            let a = s[3] as f32 / 255.0;
            let mut o = [0u8; 3];
            for k in 0..3 {
                o[k] = to_u8(s[k] as f32 / 255.0 * dim + d[k] as f32 / 255.0 * (1.0 - a));
            }
            base.set(x, y, o);
        }
    }
}

/// Exact crop copy (the 1:1 mapping).
pub fn blit_exact(src: &Image, crop: Rect) -> Image {
    let mut out = Image::black(crop.w, crop.h);
    for y in 0..crop.h {
        for x in 0..crop.w {
            let p = src.get(crop.x as u32 + x, crop.y as u32 + y);
            out.set(x as i32, y as i32, p);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patterns::{crosshair, text_chart};

    const E: EyeSize = EyeSize { w: 320, h: 180 };

    fn eyes() -> (Image, Image) {
        (crosshair(E.w, E.h, Eye::Left, None), crosshair(E.w, E.h, Eye::Right, None))
    }

    #[test]
    fn identity_optics_is_a_plain_copy_into_each_half() {
        let (l, r) = eyes();
        let out = compose(Layout::Sbs, E, &l, &r, &EyeOffsets::ZERO, true, &Optics::default());
        assert_eq!((out.w, out.h), (640, 180));
        for y in 0..E.h {
            for x in 0..E.w {
                assert_eq!(out.get(x, y), l.get(x, y), "left ({x},{y})");
                assert_eq!(out.get(E.w + x, y), r.get(x, y), "right ({x},{y})");
            }
        }
    }

    #[test]
    fn identity_keeps_text_pixel_exact() {
        let t = text_chart(E.w, E.h);
        let out = compose(Layout::TwoD, E, &t, &t, &EyeOffsets::ZERO, true, &Optics::default());
        assert!(out == t, "identity must not touch a single pixel of text");
    }

    #[test]
    fn offsets_shift_each_eye_and_leave_black_behind() {
        let (l, r) = eyes();
        let o = EyeOffsets { left_x: 5, left_y: -3, right_x: -7, right_y: 2 };
        let out = compose(Layout::Sbs, E, &l, &r, &o, true, &Optics::default());
        // left eye pixel (x,y) lands at (x+5, y-3)
        assert_eq!(out.get(100 + 5, 60 - 3), l.get(100, 60));
        // right eye pixel lands at E.w + x - 7, y + 2
        assert_eq!(out.get(E.w + 100 - 7, 60 + 2), r.get(100, 60));
        // vacated columns/rows are black (OLED = transparent)
        assert_eq!(out.get(0, 90), [0, 0, 0]);
        assert_eq!(out.get(50, E.h - 1), [0, 0, 0]);
        // right eye never bleeds into the left half
        for y in 0..E.h {
            assert_eq!(out.get(E.w - 1, y), l_at(&l, E.w - 1, y, 5, -3), "left edge col");
        }
    }

    fn l_at(l: &Image, x: u32, y: u32, dx: i32, dy: i32) -> [u8; 3] {
        let (sx, sy) = (x as i32 - dx, y as i32 - dy);
        if sx < 0 || sy < 0 || sx >= l.w as i32 || sy >= l.h as i32 { [0, 0, 0] } else { l.get(sx as u32, sy as u32) }
    }

    #[test]
    fn offsets_ignored_when_hardware_applies_them() {
        let (l, r) = eyes();
        let o = EyeOffsets { left_x: 5, left_y: 5, right_x: 5, right_y: 5 };
        let a = compose(Layout::Sbs, E, &l, &r, &o, false, &Optics::default());
        let b = compose(Layout::Sbs, E, &l, &r, &EyeOffsets::ZERO, true, &Optics::default());
        assert!(a == b);
    }

    #[test]
    fn warp_visibly_changes_the_image_but_keeps_the_centre() {
        let (l, r) = eyes();
        let id = compose(Layout::Sbs, E, &l, &r, &EyeOffsets::ZERO, true, &Optics::default());
        let w = compose(Layout::Sbs, E, &l, &r, &EyeOffsets::ZERO, true, &Optics::test_warp(0.25));
        let diff: u64 = id.rgba.iter().zip(&w.rgba).map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64).sum();
        let mean = diff as f64 / id.rgba.len() as f64;
        assert!(mean > 3.0, "warp should be clearly visible, mean abs diff {mean}");
        // centre crosshair lines stay put (warp is zero at the centre)
        assert_eq!(w.get(E.w / 2 - 1, E.h / 2), id.get(E.w / 2 - 1, E.h / 2));
    }

    #[test]
    fn channel_scale_fringes_only_away_from_the_centre() {
        let (l, r) = eyes();
        let mut o = Optics::default();
        o.left.channel_scale = [1.05, 1.0, 0.95];
        let out = compose(Layout::Sbs, E, &l, &r, &EyeOffsets::ZERO, true, &o);
        let id = compose(Layout::Sbs, E, &l, &r, &EyeOffsets::ZERO, true, &Optics::default());
        // far-left vertical grid line differs in R/B channels, green is untouched
        let mut r_changed = false;
        for y in 0..E.h {
            for x in 0..E.w {
                assert_eq!(out.get(x, y)[1], id.get(x, y)[1], "green must not move");
                r_changed |= out.get(x, y)[0] != id.get(x, y)[0];
            }
        }
        assert!(r_changed);
        // right eye (identity) is unchanged
        for y in 0..E.h {
            assert_eq!(out.get(E.w + 10, y), id.get(E.w + 10, y));
        }
    }

    #[test]
    fn twod_layout_uses_one_image_and_ignores_offsets() {
        let (l, r) = eyes();
        let o = EyeOffsets { left_x: 9, left_y: 9, right_x: -9, right_y: -9 };
        let out = compose(Layout::TwoD, E, &l, &r, &o, true, &Optics::default());
        assert!(out == l);
    }

    #[test]
    fn lanczos_identity_when_sizes_match_and_flat_colour_stays_flat() {
        let src = text_chart(64, 48);
        let same = lanczos_resample(&src, Rect { x: 0, y: 0, w: 64, h: 48 }, 64, 48);
        assert!(same == src, "equal size must be an exact copy (kernel is 1 at 0 and 0 at integers)");
        let mut flat = Image::black(40, 40);
        flat.fill_rect(Rect { x: 0, y: 0, w: 40, h: 40 }, [200, 100, 50]);
        let small = lanczos_resample(&flat, Rect { x: 0, y: 0, w: 40, h: 40 }, 13, 17);
        assert!(small.rgba.chunks_exact(4).all(|p| p[..3] == [200, 100, 50]), "weights are normalised");
    }

    #[test]
    fn lanczos_downscale_low_passes_a_pixel_checker_to_grey() {
        let mut c = Image::black(64, 64);
        for y in 0..64 {
            for x in 0..64 {
                if (x + y) % 2 == 0 {
                    c.set(x, y, [255, 255, 255]);
                }
            }
        }
        let half = lanczos_resample(&c, Rect { x: 0, y: 0, w: 64, h: 64 }, 32, 32);
        for y in 8..24 {
            for x in 8..24 {
                let v = half.get(x, y)[0] as i32;
                assert!((v - 127).abs() < 24, "({x},{y}) = {v}: aliasing instead of averaging");
            }
        }
    }

    #[test]
    fn overlay_composite_matches_the_premultiplied_over_operator() {
        let mut base = Image::black(4, 4);
        base.fill_rect(Rect { x: 0, y: 0, w: 4, h: 4 }, [100, 100, 100]);
        let mut l = crate::layer::Layer::transparent(4, 4);
        l.over(1, 1, [255, 255, 255], 128); // premultiplied 128
        composite_overlay(&mut base, &l, (0, 0), 1.0);
        assert_eq!(base.get(1, 1), [178, 178, 178]); // 128 + 100*(1-0.502)
        assert_eq!(base.get(0, 0), [100, 100, 100]);
        // shift moves it, dim darkens it
        let mut b2 = Image::black(4, 4);
        composite_overlay(&mut b2, &l, (1, 0), 0.5);
        assert_eq!(b2.get(2, 1)[0], 64);
        assert_eq!(b2.get(1, 1)[0], 0);
    }
}
