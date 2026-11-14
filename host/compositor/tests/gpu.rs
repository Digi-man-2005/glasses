//! Offscreen GPU tests: render to a texture, read it back, compare with the CPU reference.
//! They need a GPU or software adapter. Without one they SKIP (printing why) so CI stays
//! green on bare runners; set GLASSES_REQUIRE_GPU=1 to make a missing adapter a failure.

use glasses_compositor::geometry::{Eye, EyeSize, Layout, Rect};
use glasses_compositor::gpu::{GpuContext, Renderer};
use glasses_compositor::optics::Optics;
use glasses_compositor::patterns::{self, crosshair, text_chart, Image};
use glasses_compositor::reference;
use glasses_proto::EyeOffsets;

const E: EyeSize = EyeSize { w: 320, h: 180 };

fn gpu() -> Option<GpuContext> {
    match GpuContext::new_offscreen() {
        Ok(c) => {
            eprintln!("GPU adapter: {}", c.adapter_summary());
            Some(c)
        }
        Err(e) => {
            if std::env::var("GLASSES_REQUIRE_GPU").is_ok() {
                panic!("GLASSES_REQUIRE_GPU is set but: {e}");
            }
            eprintln!("SKIPPED (no adapter): {e}");
            None
        }
    }
}

fn renderer(c: &GpuContext, layout: Layout, optics: Optics) -> Renderer {
    Renderer::new(c.device.clone(), c.queue.clone(), E, layout, optics)
}

fn eyes() -> (Image, Image) {
    // text on the left, grid on the right: exercises both fine detail and lines
    (text_chart(E.w, E.h), crosshair(E.w, E.h, Eye::Right, None))
}

/// (max abs channel difference, fraction of pixels within `tol`)
fn diff(a: &Image, b: &Image, tol: u8) -> (u8, f64) {
    assert_eq!((a.w, a.h), (b.w, b.h));
    let mut max = 0u8;
    let mut ok = 0usize;
    for (pa, pb) in a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)) {
        let d = (0..3).map(|k| pa[k].abs_diff(pb[k])).max().unwrap();
        max = max.max(d);
        ok += (d <= tol) as usize;
    }
    (max, ok as f64 / (a.w * a.h) as f64)
}

fn run(r: &mut Renderer, layout: Layout, o: &EyeOffsets, apply: bool, l: &Image, rr: &Image) -> Image {
    r.upload_eye(Eye::Left, l, None);
    r.upload_eye(Eye::Right, rr, None);
    r.compose(layout, o, apply);
    r.read_frame().unwrap()
}

#[test]
fn identity_sbs_is_pixel_exact_against_the_reference() {
    let Some(c) = gpu() else { return };
    let mut r = renderer(&c, Layout::Sbs, Optics::default());
    let (l, rr) = eyes();
    let got = run(&mut r, Layout::Sbs, &EyeOffsets::ZERO, true, &l, &rr);
    let want = reference::compose(Layout::Sbs, E, &l, &rr, &EyeOffsets::ZERO, true, &Optics::default());
    let (max, frac) = diff(&got, &want, 0);
    assert_eq!(max, 0, "identity must be bit exact; {:.4}% of pixels differ", (1.0 - frac) * 100.0);
    // and exact against the source images themselves: text is not blurred
    for y in 0..E.h {
        for x in 0..E.w {
            assert_eq!(got.get(x, y), l.get(x, y));
            assert_eq!(got.get(E.w + x, y), rr.get(x, y));
        }
    }
}

#[test]
fn offsets_move_each_eye_exactly_like_the_reference() {
    let Some(c) = gpu() else { return };
    let mut r = renderer(&c, Layout::Sbs, Optics::default());
    let (l, rr) = eyes();
    for o in [
        EyeOffsets { left_x: 5, left_y: -3, right_x: -7, right_y: 2 },
        EyeOffsets { left_x: -200, left_y: 200, right_x: 200, right_y: -200 },
        EyeOffsets { left_x: 1, left_y: 0, right_x: 0, right_y: 1 },
    ] {
        let got = run(&mut r, Layout::Sbs, &o, true, &l, &rr);
        let want = reference::compose(Layout::Sbs, E, &l, &rr, &o, true, &Optics::default());
        assert_eq!(diff(&got, &want, 0).0, 0, "offsets {o:?}");
    }
    // changing the offset changes the output immediately (next compose), and back again
    let a = run(&mut r, Layout::Sbs, &EyeOffsets::ZERO, true, &l, &rr);
    let b = run(&mut r, Layout::Sbs, &EyeOffsets { left_x: 4, ..EyeOffsets::ZERO }, true, &l, &rr);
    let c2 = run(&mut r, Layout::Sbs, &EyeOffsets::ZERO, true, &l, &rr);
    assert!(a != b && a == c2);
    // only the left half changed
    for y in 0..E.h {
        for x in E.w..2 * E.w {
            assert_eq!(a.get(x, y), b.get(x, y));
        }
    }
}

#[test]
fn offsets_are_not_applied_when_the_bridge_does_it() {
    let Some(c) = gpu() else { return };
    let mut r = renderer(&c, Layout::Sbs, Optics::default());
    let (l, rr) = eyes();
    let o = EyeOffsets { left_x: 9, left_y: 9, right_x: -9, right_y: -9 };
    let got = run(&mut r, Layout::Sbs, &o, false, &l, &rr);
    let want = reference::compose(Layout::Sbs, E, &l, &rr, &EyeOffsets::ZERO, true, &Optics::default());
    assert_eq!(diff(&got, &want, 0).0, 0);
}

#[test]
fn twod_layout_matches() {
    let Some(c) = gpu() else { return };
    let mut r = renderer(&c, Layout::Sbs, Optics::default());
    let (l, rr) = eyes();
    let got = run(&mut r, Layout::TwoD, &EyeOffsets { left_x: 5, left_y: 5, right_x: 0, right_y: 0 }, true, &l, &rr);
    assert_eq!((got.w, got.h), (E.w, E.h));
    assert!(got == l, "2D output is the left image untouched (the bridge duplicates it)");
    // and switching back to SBS works on the same renderer
    let sbs = run(&mut r, Layout::Sbs, &EyeOffsets::ZERO, true, &l, &rr);
    assert_eq!(sbs.w, 2 * E.w);
}

#[test]
fn warp_mesh_matches_the_reference_and_is_clearly_visible() {
    let Some(c) = gpu() else { return };
    let optics = Optics::test_warp(0.25);
    let mut r = renderer(&c, Layout::Sbs, optics.clone());
    let (l, rr) = eyes();
    let got = run(&mut r, Layout::Sbs, &EyeOffsets::ZERO, true, &l, &rr);
    let want = reference::compose(Layout::Sbs, E, &l, &rr, &EyeOffsets::ZERO, true, &optics);
    let (max, frac) = diff(&got, &want, 4);
    assert!(frac > 0.995, "only {:.3}% of pixels within 4 levels of the reference (max diff {max})", frac * 100.0);
    let id = reference::compose(Layout::Sbs, E, &l, &rr, &EyeOffsets::ZERO, true, &Optics::default());
    let (_, same) = diff(&got, &id, 8);
    assert!(same < 0.9, "warp must visibly change the image ({:.1}% unchanged)", same * 100.0);
}

#[test]
fn per_channel_scale_matches_the_reference() {
    let Some(c) = gpu() else { return };
    let mut optics = Optics::default();
    optics.left.channel_scale = [1.04, 1.0, 0.96];
    optics.right.channel_scale = [0.97, 1.0, 1.03];
    let mut r = renderer(&c, Layout::Sbs, optics.clone());
    let (l, rr) = eyes();
    let got = run(&mut r, Layout::Sbs, &EyeOffsets::ZERO, true, &l, &rr);
    let want = reference::compose(Layout::Sbs, E, &l, &rr, &EyeOffsets::ZERO, true, &optics);
    let (max, frac) = diff(&got, &want, 4);
    assert!(frac > 0.995, "{:.3}% within tolerance (max {max})", frac * 100.0);
}

#[test]
fn switching_optics_at_runtime_and_back_is_exact_identity() {
    let Some(c) = gpu() else { return };
    let mut r = renderer(&c, Layout::Sbs, Optics::default());
    let (l, rr) = eyes();
    let id1 = run(&mut r, Layout::Sbs, &EyeOffsets::ZERO, true, &l, &rr);
    r.set_optics(Optics::test_warp(0.25));
    let warped = run(&mut r, Layout::Sbs, &EyeOffsets::ZERO, true, &l, &rr);
    assert!(warped != id1);
    r.set_optics(Optics::default());
    let id2 = run(&mut r, Layout::Sbs, &EyeOffsets::ZERO, true, &l, &rr);
    assert!(id1 == id2);
}

#[test]
fn partial_uploads_equal_full_uploads_for_the_pacing_pattern() {
    // The pacing pattern assumes a real panel size: at tiny sizes its counter overlaps the bar band.
    const P: EyeSize = EyeSize { w: 960, h: 540 };
    let Some(c) = gpu() else { return };
    let mut r = Renderer::new(c.device.clone(), c.queue.clone(), P, Layout::TwoD, Optics::default());
    let mut img = Image::black(P.w, P.h);
    patterns::pacing_draw(&mut img, 0, None);
    r.upload_eye(Eye::Left, &img, None);
    let mut prev = 0u64;
    for f in [1u64, 2, 3, 40, 41, 100] {
        let dirty: Rect = patterns::pacing_draw(&mut img, f, Some(prev));
        prev = f;
        r.upload_eye(Eye::Left, &img, Some(dirty)); // only the dirty rect
        r.compose(Layout::TwoD, &EyeOffsets::ZERO, true);
        let got = r.read_frame().unwrap();
        let mut full = Image::black(P.w, P.h);
        patterns::pacing_draw(&mut full, f, None);
        assert!(got == full, "frame {f}: partial upload differs from a full redraw");
    }
}

#[test]
fn every_pattern_renders_through_the_gpu_unchanged() {
    let Some(c) = gpu() else { return };
    let mut r = renderer(&c, Layout::Sbs, Optics::default());
    for p in glassesd::pattern::Pattern::ALL {
        let l = patterns::render(p, E.w, E.h, patterns::Params { eye: Eye::Left, frame: 7 });
        let rr = patterns::render(p, E.w, E.h, patterns::Params { eye: Eye::Right, frame: 7 });
        let got = run(&mut r, Layout::Sbs, &EyeOffsets::ZERO, true, &l, &rr);
        for y in 0..E.h {
            for x in (0..E.w).step_by(3) {
                assert_eq!(got.get(x, y), l.get(x, y), "{p:?} left ({x},{y})");
                assert_eq!(got.get(E.w + x, y), rr.get(x, y), "{p:?} right ({x},{y})");
            }
        }
    }
}

