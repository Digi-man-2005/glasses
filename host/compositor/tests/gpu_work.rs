//! GPU tests for WORK mode: the 1:1 mapping is exact, Lanczos matches the CPU reference, and
//! the overlay composite (alpha, disparity, burn-in shift, dimming) matches too. They need a GPU
//! or software adapter and SKIP with a message when there is none (GLASSES_REQUIRE_GPU=1 fails).

use glasses_compositor::geometry::{Eye, EyeSize, Layout, Rect};
use glasses_compositor::gpu::{GpuContext, Renderer};
use glasses_compositor::gpu_work::{MonitorDraw, OverlayDraw, WorkPlan, WorkRenderer};
use glasses_compositor::layer::Layer;
use glasses_compositor::monitors::{self, Mapping, Placement};
use glasses_compositor::optics::Optics;
use glasses_compositor::overlay_render::{self, Scene};
use glasses_compositor::patterns::{self, text_chart, Image};
use glasses_compositor::reference;
use glasses_proto::EyeOffsets;
use glassesd::fov::Projection;
use glassesd::overlay::{Card, CardStyle};
use glassesd::worklayout::{MonitorSpec, ScaleMode, SourceSpec};

const EYE: EyeSize = EyeSize { w: 640, h: 360 };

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

struct Rig {
    r: Renderer,
    w: WorkRenderer,
}

fn rig(c: &GpuContext) -> Rig {
    Rig { r: Renderer::new(c.device.clone(), c.queue.clone(), EYE, Layout::Sbs, Optics::default()), w: WorkRenderer::new(c.device.clone(), c.queue.clone(), EYE) }
}

fn bgra(img: &Image) -> Vec<u8> {
    img.rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect()
}

fn frame(rig: &mut Rig, plan: &WorkPlan) -> Image {
    rig.w.draw(&rig.r, plan);
    rig.r.compose(Layout::Sbs, &EyeOffsets::ZERO, true);
    rig.r.read_frame().unwrap()
}

fn half(f: &Image, x0: u32) -> Image {
    let mut o = Image::black(EYE.w, EYE.h);
    for y in 0..EYE.h {
        for x in 0..EYE.w {
            o.set(x as i32, y as i32, f.get(x0 + x, y));
        }
    }
    o
}

/// The left / right eye's half of the frame.
fn left(f: &Image) -> Image {
    half(f, 0)
}

fn right(f: &Image) -> Image {
    half(f, EYE.w)
}

fn max_diff(a: &Image, b: &Image) -> u8 {
    a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)).map(|(p, q)| (0..3).map(|k| p[k].abs_diff(q[k])).max().unwrap()).max().unwrap()
}

fn spec(scale: ScaleMode) -> MonitorSpec {
    MonitorSpec { source: SourceSpec::Display(0), yaw_deg: 0.0, width_deg: 30.0, scale, pan_x: 0, pan_y: 0 }
}

fn proj() -> Projection {
    Projection::new(36.0, EYE.w, EYE.h)
}

#[test]
fn one_to_one_copies_source_pixels_exactly_with_no_filtering() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let src = text_chart(500, 300); // smaller than the panel: native size, centred
    g.w.upload_source(0, 500, 300, &bgra(&src));
    let p = monitors::place(&spec(ScaleMode::OneToOne), &proj(), EYE, (500, 300)).unwrap();
    assert_eq!(p.mapping, Mapping::OneToOne);
    assert_eq!((p.dest.w, p.dest.h), (500, 300));
    let f = frame(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p }], overlay: None, anchor: None, ..Default::default() });
    let l = left(&f);
    for y in 0..300u32 {
        for x in 0..500u32 {
            assert_eq!(l.get((p.dest.x as u32) + x, (p.dest.y as u32) + y), src.get(x, y), "pixel ({x},{y}) must be bit-exact");
        }
    }
    // everything around it is pure black (unlit OLED = see-through)
    assert_eq!(l.get(0, 0), [0, 0, 0]);
    assert_eq!(l.get(EYE.w - 1, EYE.h - 1), [0, 0, 0]);
    assert!(left(&f) == right(&f), "monitors are identical in both eyes");
}

#[test]
fn one_to_one_crop_and_pan_of_a_larger_source_are_exact() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let src = text_chart(1600, 900); // bigger than the panel
    g.w.upload_source(0, 1600, 900, &bgra(&src));
    let mut m = spec(ScaleMode::OneToOne);
    m.pan_x = 37;
    m.pan_y = -21;
    let p = monitors::place(&m, &proj(), EYE, (1600, 900)).unwrap();
    assert!(p.crop.w < 1600 && p.crop.h < 900, "cropped, not scaled");
    let f = frame(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p }], overlay: None, anchor: None, ..Default::default() });
    let l = left(&f);
    let want = reference::blit_exact(&src, p.crop);
    for y in 0..p.dest.h {
        for x in 0..p.dest.w {
            assert_eq!(l.get(p.dest.x as u32 + x, p.dest.y as u32 + y), want.get(x, y));
        }
    }
}

fn compare_region(l: &Image, p: &Placement, want: &Image, tol: u8) -> (usize, u8) {
    let (mut bad, mut worst) = (0usize, 0u8);
    for y in 0..p.dest.h {
        for x in 0..p.dest.w {
            let (a, b) = (l.get(p.dest.x as u32 + x, p.dest.y as u32 + y), want.get(x, y));
            let d = (0..3).map(|k| a[k].abs_diff(b[k])).max().unwrap();
            worst = worst.max(d);
            bad += (d > tol) as usize;
        }
    }
    (bad, worst)
}

#[test]
fn lanczos_downscale_matches_the_cpu_reference() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let src = text_chart(1280, 720); // text content: the hard case for a resampler
    g.w.upload_source(0, 1280, 720, &bgra(&src));
    let p = monitors::place(&spec(ScaleMode::Fit), &proj(), EYE, (1280, 720)).unwrap();
    assert_eq!(p.mapping, Mapping::Scaled);
    assert!(p.dest.w < 1280, "this is a downscale");
    let f = frame(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p }], overlay: None, anchor: None, ..Default::default() });
    let want = reference::lanczos_resample(&src, p.crop, p.dest.w, p.dest.h);
    let (bad, worst) = compare_region(&left(&f), &p, &want, 2);
    let total = (p.dest.w * p.dest.h) as usize;
    assert!(bad * 1000 < total, "{bad} of {total} pixels differ by more than 2 levels (worst {worst})");
}

#[test]
fn lanczos_upscale_matches_the_cpu_reference_too() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let src = text_chart(200, 112);
    g.w.upload_source(0, 200, 112, &bgra(&src));
    let p = monitors::place(&spec(ScaleMode::Fit), &proj(), EYE, (200, 112)).unwrap();
    assert!(p.dest.w > 200, "this is an upscale");
    let f = frame(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p }], overlay: None, anchor: None, ..Default::default() });
    let want = reference::lanczos_resample(&src, p.crop, p.dest.w, p.dest.h);
    let (bad, worst) = compare_region(&left(&f), &p, &want, 2);
    assert!(bad * 1000 < (p.dest.w * p.dest.h) as usize, "{bad} pixels off (worst {worst})");
}

#[test]
fn downscaling_does_not_alias_a_pixel_checker() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let mut chk = Image::black(1280, 720);
    for y in 0..720 {
        for x in 0..1280 {
            if (x + y) % 2 == 0 {
                chk.set(x, y, [255, 255, 255]);
            }
        }
    }
    g.w.upload_source(0, 1280, 720, &bgra(&chk));
    let p = monitors::place(&spec(ScaleMode::Fit), &proj(), EYE, (1280, 720)).unwrap();
    let f = frame(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p }], overlay: None, anchor: None, ..Default::default() });
    let l = left(&f);
    for y in (p.dest.y + 20)..(p.dest.y + p.dest.h as i32 - 20) {
        for x in (p.dest.x + 20)..(p.dest.x + p.dest.w as i32 - 20) {
            let v = l.get(x as u32, y as u32)[0] as i32;
            assert!((v - 127).abs() < 30, "({x},{y}) = {v}: expected a smooth grey average, not aliasing");
        }
    }
}

#[test]
fn preset_monitors_land_side_by_side_each_with_its_own_source() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let layout = glassesd::worklayout::WorkLayout::preset(glassesd::worklayout::Preset::Three);
    let colours = [[255u8, 0, 0], [0, 255, 0], [0, 0, 255]];
    let mut draws = Vec::new();
    for (i, m) in layout.monitors.iter().enumerate() {
        let mut flat = Image::black(320, 180);
        flat.fill_rect(Rect { x: 0, y: 0, w: 320, h: 180 }, colours[i]);
        g.w.upload_source(i, 320, 180, &bgra(&flat));
        draws.push(MonitorDraw { slot: i, placement: monitors::place(m, &proj(), EYE, (320, 180)).unwrap() });
    }
    let f = frame(&mut g, &WorkPlan { monitors: draws.clone(), overlay: None, anchor: None, ..Default::default() });
    let l = left(&f);
    let cy = EYE.h / 2;
    for (i, d) in draws.iter().enumerate() {
        let mid = (d.placement.dest.x + d.placement.dest.w as i32 / 2) as u32;
        assert_eq!(l.get(mid, cy), colours[i], "monitor {i} shows its own source at its own place");
    }
    // the gap between the first two monitors is black
    let d0 = draws[0].placement.dest;
    let gap = (d0.x + d0.w as i32) as u32;
    assert!(gap < draws[1].placement.dest.x as u32, "there is a gap");
    assert_eq!(l.get(gap, cy), [0, 0, 0]);
}

fn overlay_layer() -> Layer {
    let cards = [Card { id: "a".into(), style: CardStyle::Card, title: "Answer".into(), body: "The result is **42**.\n\n- one\n- two".into(), image_b64: None, ttl_ms: None, expires_at: None }];
    overlay_render::render(&Scene { cards: &cards, focus: Some("a"), toasts: &[], capturing: &["display:0".to_string()], notice: None, outline: None, dim_indicator: false }, EYE.w, EYE.h)
}

#[test]
fn overlay_composite_matches_the_reference_for_alpha_disparity_shift_and_dim() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let src = text_chart(640, 360);
    g.w.upload_source(0, 640, 360, &bgra(&src));
    let p = monitors::place(&spec(ScaleMode::Fit), &proj(), EYE, (640, 360)).unwrap();
    let layer = overlay_layer();
    g.w.set_overlay(&layer);
    let od = OverlayDraw { shift: (1, -2), disparity_px: 3, dim: 0.6 };
    let f = frame(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p }], overlay: Some(od), anchor: None, ..Default::default() });

    let mon = reference::lanczos_resample(&src, p.crop, p.dest.w, p.dest.h);
    let mut base = Image::black(EYE.w, EYE.h);
    for y in 0..p.dest.h {
        for x in 0..p.dest.w {
            base.set(p.dest.x + x as i32, p.dest.y + y as i32, mon.get(x, y));
        }
    }
    // left eye shifted by +2 (nearer), right by -1: (3+1)/2 and -(3/2); both plus the burn-in shift
    let mut want_l = base.clone();
    reference::composite_overlay(&mut want_l, &layer, (1 + 2, -2), 0.6);
    let mut want_r = base.clone();
    reference::composite_overlay(&mut want_r, &layer, (1 - 1, -2), 0.6);
    let mut bad = 0usize;
    for (got, want) in [(left(&f), want_l), (right(&f), want_r)] {
        for (a, b) in got.rgba.chunks_exact(4).zip(want.rgba.chunks_exact(4)) {
            bad += ((0..3).map(|k| a[k].abs_diff(b[k])).max().unwrap() > 3) as usize;
        }
    }
    assert!(bad < 40, "{bad} pixels differ from the reference by more than 3 levels");
    assert!(left(&f) != right(&f), "disparity makes the two eyes differ");
}

#[test]
fn overlay_disparity_moves_the_two_eyes_in_opposite_directions() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let mut l = Layer::transparent(EYE.w, EYE.h);
    l.fill_rect(Rect { x: 100, y: 100, w: 20, h: 20 }, [255, 255, 255], 255);
    g.w.set_overlay(&l);
    let f = frame(&mut g, &WorkPlan { monitors: vec![], overlay: Some(OverlayDraw { shift: (0, 0), disparity_px: 4, dim: 1.0 }), anchor: None, ..Default::default() });
    // nearer than the screen: the left eye's image shifts right, the right eye's shifts left
    assert_eq!(left(&f).get(102, 110), [255, 255, 255]);
    assert_eq!(left(&f).get(101, 110), [0, 0, 0]);
    assert_eq!(right(&f).get(98, 110), [255, 255, 255]);
    assert_eq!(right(&f).get(121, 110), [0, 0, 0]);
    // zero disparity: identical eyes
    let f0 = frame(&mut g, &WorkPlan { monitors: vec![], overlay: Some(OverlayDraw { shift: (0, 0), disparity_px: 0, dim: 1.0 }), anchor: None, ..Default::default() });
    assert!(left(&f0) == right(&f0));
}

#[test]
fn dimming_scales_overlay_brightness_but_not_the_monitors_beneath() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let mut flat = Image::black(640, 360);
    flat.fill_rect(Rect { x: 0, y: 0, w: 640, h: 360 }, [200, 200, 200]);
    g.w.upload_source(0, 640, 360, &bgra(&flat));
    let p = monitors::place(&spec(ScaleMode::OneToOne), &proj(), EYE, (640, 360)).unwrap();
    let mut l = Layer::transparent(EYE.w, EYE.h);
    l.fill_rect(Rect { x: 0, y: 0, w: 50, h: 50 }, [200, 200, 200], 255);
    g.w.set_overlay(&l);
    let at = |dim: f32, g: &mut Rig| {
        let f = frame(g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p }], overlay: Some(OverlayDraw { shift: (0, 0), disparity_px: 0, dim }), anchor: None, ..Default::default() });
        (left(&f).get(10, 10)[0], left(&f).get((p.dest.x + 100) as u32, (p.dest.y + 100) as u32)[0])
    };
    let (ov_full, mon_full) = at(1.0, &mut g);
    let (ov_dim, mon_dim) = at(0.5, &mut g);
    assert_eq!(ov_full, 200);
    assert!((ov_dim as i32 - 100).abs() <= 2, "overlay dimmed to half: {ov_dim}");
    assert_eq!(mon_full, 200);
    assert_eq!(mon_dim, 200, "burn-in dimming applies to static overlay UI, not to the monitors");
}

#[test]
fn new_frames_and_size_changes_show_up_immediately() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let solid = |w: u32, h: u32, c: [u8; 3]| {
        let mut i = Image::black(w, h);
        i.fill_rect(Rect { x: 0, y: 0, w, h }, c);
        i
    };
    let place = |s: (u32, u32)| monitors::place(&spec(ScaleMode::OneToOne), &proj(), EYE, s).unwrap();
    g.w.upload_source(0, 200, 100, &bgra(&solid(200, 100, [255, 0, 0])));
    let p1: Placement = place((200, 100));
    let f1 = frame(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p1 }], overlay: None, anchor: None, ..Default::default() });
    assert_eq!(left(&f1).get(320, 180), [255, 0, 0]);
    g.w.upload_source(0, 200, 100, &bgra(&solid(200, 100, [0, 255, 0])));
    let f2 = frame(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p1 }], overlay: None, anchor: None, ..Default::default() });
    assert_eq!(left(&f2).get(320, 180), [0, 255, 0], "a new frame replaces the old one");
    // the source changes resolution (window resized): texture is recreated, no crash
    g.w.upload_source(0, 300, 150, &bgra(&solid(300, 150, [0, 0, 255])));
    assert_eq!(g.w.source_size(0), Some((300, 150)));
    let p2 = place((300, 150));
    let f3 = frame(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p2 }], overlay: None, anchor: None, ..Default::default() });
    assert_eq!(left(&f3).get(320, 180), [0, 0, 255]);
    // a source that is gone draws nothing (black), it does not crash
    g.w.clear_source(0);
    let f4 = frame(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p2 }], overlay: None, anchor: None, ..Default::default() });
    assert_eq!(left(&f4).get(320, 180), [0, 0, 0]);
}

#[test]
fn work_content_goes_through_offsets_like_everything_else() {
    let Some(c) = ctx() else { return };
    let mut g = rig(&c);
    let src = patterns::crosshair(200, 112, Eye::Left, None);
    g.w.upload_source(0, 200, 112, &bgra(&src));
    let p = monitors::place(&spec(ScaleMode::OneToOne), &proj(), EYE, (200, 112)).unwrap();
    g.w.draw(&g.r, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: p }], overlay: None, anchor: None, ..Default::default() });
    g.r.compose(Layout::Sbs, &EyeOffsets { left_x: 7, left_y: 3, right_x: 0, right_y: 0 }, true);
    let f = g.r.read_frame().unwrap();
    let (l, r) = (left(&f), right(&f));
    // the crosshair centre line (2 px wide at 100 of 200) moved by the left eye's offset
    assert_eq!(l.get(p.dest.x as u32 + 7 + 100, p.dest.y as u32 + 3 + 20), [255, 255, 255]);
    assert_eq!(r.get(p.dest.x as u32 + 100, p.dest.y as u32 + 20), [255, 255, 255]);
    assert!(max_diff(&l, &r) > 0, "offset applied to one eye only");
}
