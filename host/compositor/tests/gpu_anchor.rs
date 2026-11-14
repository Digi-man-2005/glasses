//! GPU tests for the 3DoF anchor: identity equals the unanchored picture, the reprojection matches
//! the CPU reference for yaw/pitch/roll, a feature moves by the expected pixels, outside the screen
//! is black, and the head-locked overlay (CAPTURING indicator) is still drawn on top.
//! They SKIP with a message when there is no adapter (GLASSES_REQUIRE_GPU=1 fails instead).

use glasses_compositor::anchor::{self, AnchorParams};
use glasses_compositor::geometry::{EyeSize, Layout, Rect};
use glasses_compositor::gpu::{GpuContext, Renderer};
use glasses_compositor::gpu_work::{MonitorDraw, OverlayDraw, WorkPlan, WorkRenderer};
use glasses_compositor::layer::Layer;
use glasses_compositor::monitors::{Mapping, Placement};
use glasses_compositor::optics::Optics;
use glasses_compositor::overlay_render::{self, Notice, Scene};
use glasses_compositor::patterns::{text_chart, Image};
use glasses_compositor::reference;
use glasses_proto::EyeOffsets;
use glassesd::imu::Quat;

const EYE: EyeSize = EyeSize { w: 640, h: 360 };
const FOV: f32 = 36.0;

fn ctx() -> Option<GpuContext> {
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

fn bgra(img: &Image) -> Vec<u8> {
    img.rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect()
}

fn full() -> Rect {
    Rect { x: 0, y: 0, w: EYE.w, h: EYE.h }
}

struct Rig {
    r: Renderer,
    w: WorkRenderer,
}

fn rig(c: &GpuContext, src: &Image) -> Rig {
    let mut g = Rig { r: Renderer::new(c.device.clone(), c.queue.clone(), EYE, Layout::Sbs, Optics::default()), w: WorkRenderer::new(c.device.clone(), c.queue.clone(), EYE) };
    g.w.upload_source(0, src.w, src.h, &bgra(src));
    g
}

fn plan(dest: Rect, anchor: Option<AnchorParams>, overlay: Option<OverlayDraw>, src: &Image) -> WorkPlan {
    let p = Placement { dest, crop: Rect { x: 0, y: 0, w: src.w, h: src.h }, mapping: if (dest.w, dest.h) == (src.w, src.h) { Mapping::OneToOne } else { Mapping::Scaled } };
    WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p }], overlay, anchor, ..Default::default() }
}

fn left_eye(g: &mut Rig, plan: &WorkPlan) -> Image {
    g.w.draw(&g.r, plan);
    g.r.compose(Layout::Sbs, &EyeOffsets::ZERO, true);
    let f = g.r.read_frame().unwrap();
    let mut o = Image::black(EYE.w, EYE.h);
    for y in 0..EYE.h {
        for x in 0..EYE.w {
            o.set(x as i32, y as i32, f.get(x, y));
        }
    }
    o
}

fn pitch(deg: f32) -> Quat {
    let h = (deg.to_radians() / 2.0).sin_cos();
    Quat { w: h.1, x: h.0, y: 0.0, z: 0.0 }
}

fn roll(deg: f32) -> Quat {
    let h = (deg.to_radians() / 2.0).sin_cos();
    Quat { w: h.1, x: 0.0, y: 0.0, z: h.0 }
}

/// CPU reference of the shader: project, then bilinear sample the screen texture.
fn reference_frame(p: &AnchorParams, tex: &Image) -> Image {
    let mut out = Image::black(EYE.w, EYE.h);
    let at = |x: i32, y: i32| tex.get(x.clamp(0, tex.w as i32 - 1) as u32, y.clamp(0, tex.h as i32 - 1) as u32);
    for y in 0..EYE.h {
        for x in 0..EYE.w {
            let Some((u, v)) = anchor::project(p, x as f32 + 0.5, y as f32 + 0.5) else { continue };
            let (px, py) = (u - 0.5, v - 0.5);
            let (bx, by) = (px.floor(), py.floor());
            let (fx, fy) = (px - bx, py - by);
            let (bx, by) = (bx as i32, by as i32);
            let mut c = [0u8; 3];
            for k in 0..3 {
                let top = at(bx, by)[k] as f32 * (1.0 - fx) + at(bx + 1, by)[k] as f32 * fx;
                let bot = at(bx, by + 1)[k] as f32 * (1.0 - fx) + at(bx + 1, by + 1)[k] as f32 * fx;
                c[k] = (top * (1.0 - fy) + bot * fy).round() as u8;
            }
            out.set(x as i32, y as i32, c);
        }
    }
    out
}

fn mismatches(a: &Image, b: &Image, tol: u8) -> usize {
    a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)).filter(|(p, q)| (0..3).map(|k| p[k].abs_diff(q[k])).max().unwrap() > tol).count()
}

#[test]
fn identity_orientation_equals_the_unanchored_picture() {
    let Some(c) = ctx() else { return };
    let src = text_chart(EYE.w, EYE.h);
    let mut g = rig(&c, &src);
    let plain = left_eye(&mut g, &plan(full(), None, None, &src));
    let anchored = left_eye(&mut g, &plan(full(), Some(anchor::params(Quat::IDENTITY, EYE, FOV, full())), None, &src));
    assert_eq!(mismatches(&plain, &anchored, 1), 0, "identity must not change a single pixel (beyond 1 level)");
}

#[test]
fn reprojection_matches_the_cpu_reference_for_yaw_pitch_roll_and_combined() {
    let Some(c) = ctx() else { return };
    let src = text_chart(EYE.w, EYE.h);
    let mut g = rig(&c, &src);
    let cases = [("yaw 4", Quat::from_yaw(4f32.to_radians())), ("pitch -3", pitch(-3.0)), ("roll 6", roll(6.0)), ("combined", Quat::from_yaw(2f32.to_radians()).mul(pitch(1.5)).mul(roll(-4.0)).normalized())];
    for (name, q) in cases {
        let p = anchor::params(q, EYE, FOV, full());
        let got = left_eye(&mut g, &plan(full(), Some(p), None, &src));
        let want = reference_frame(&p, &src);
        let bad = mismatches(&got, &want, 3);
        assert!(bad < 60, "{name}: {bad} pixels differ from the CPU reference by more than 3 levels");
    }
}

#[test]
fn a_feature_moves_by_exactly_focal_times_tan_of_the_head_turn() {
    let Some(c) = ctx() else { return };
    // a small white square at the centre of the screen
    let mut src = Image::black(EYE.w, EYE.h);
    for y in 175..185 {
        for x in 315..325 {
            src.set(x, y, [255, 255, 255]);
        }
    }
    let mut g = rig(&c, &src);
    let centroid = |img: &Image| {
        let (mut sx, mut n) = (0.0f32, 0.0f32);
        for y in 0..EYE.h {
            for x in 0..EYE.w {
                let v = img.get(x, y)[0] as f32 / 255.0;
                sx += v * (x as f32 + 0.5);
                n += v;
            }
        }
        sx / n
    };
    let f = (EYE.w as f32 / 2.0) / (FOV.to_radians() / 2.0).tan();
    let base = centroid(&left_eye(&mut g, &plan(full(), Some(anchor::params(Quat::IDENTITY, EYE, FOV, full())), None, &src)));
    assert!((base - 320.0).abs() < 0.2, "{base}");
    for deg in [1.0f32, 3.0, -2.5] {
        let got = centroid(&left_eye(&mut g, &plan(full(), Some(anchor::params(Quat::from_yaw(deg.to_radians()), EYE, FOV, full())), None, &src)));
        let want = 320.0 - f * deg.to_radians().tan(); // turning right moves the screen left
        assert!((got - want).abs() < 0.5, "yaw {deg}: centroid {got}, expected {want}");
    }
}

#[test]
fn outside_the_screen_is_black_and_a_far_turn_shows_nothing() {
    let Some(c) = ctx() else { return };
    let src = text_chart(EYE.w, EYE.h);
    let mut g = rig(&c, &src);
    let small = Rect { x: 220, y: 110, w: 200, h: 140 };
    let img = left_eye(&mut g, &plan(small, Some(anchor::params(Quat::IDENTITY, EYE, FOV, small)), None, &src));
    assert_eq!(img.get(10, 10), [0, 0, 0]);
    assert_eq!(img.get(EYE.w - 10, EYE.h - 10), [0, 0, 0]);
    assert_ne!(img.get(320, 180), [0, 0, 0], "the screen itself is drawn");
    let away = left_eye(&mut g, &plan(full(), Some(anchor::params(Quat::from_yaw(80f32.to_radians()), EYE, FOV, full())), None, &src));
    assert!(away.rgba.chunks_exact(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0), "looking 80 degrees away shows only black");
}

fn overlay() -> Layer {
    let n = Notice { title: "Anchor".into(), body: "Anchor adds ~20 ms input lag".into() };
    overlay_render::render(&Scene { cards: &[], focus: None, toasts: &[], capturing: &["display:0".to_string()], notice: Some(&n), outline: None, dim_indicator: false }, EYE.w, EYE.h)
}

#[test]
fn the_head_locked_overlay_and_capture_indicator_stay_on_top_of_the_anchored_screen() {
    let Some(c) = ctx() else { return };
    let src = text_chart(EYE.w, EYE.h);
    let mut g = rig(&c, &src);
    let layer = overlay();
    g.w.set_overlay(&layer);
    let q = Quat::from_yaw(3f32.to_radians());
    let p = anchor::params(q, EYE, FOV, full());
    let od = OverlayDraw { shift: (0, 0), disparity_px: 0, dim: 1.0 };
    let got = left_eye(&mut g, &plan(full(), Some(p), Some(od), &src));
    let mut want = reference_frame(&p, &src);
    reference::composite_overlay(&mut want, &layer, (0, 0), 1.0);
    assert!(mismatches(&got, &want, 4) < 80);
    // the overlay did not move with the head: same pixels as at identity
    let still = left_eye(&mut g, &plan(full(), Some(anchor::params(Quat::IDENTITY, EYE, FOV, full())), Some(od), &src));
    let mut diff_in_overlay = 0;
    for y in 0..EYE.h {
        for x in 0..EYE.w {
            if layer.get(x, y)[3] == 255 && got.get(x, y) != still.get(x, y) {
                diff_in_overlay += 1;
            }
        }
    }
    assert_eq!(diff_in_overlay, 0, "fully opaque overlay pixels are identical whatever the head does");
}
