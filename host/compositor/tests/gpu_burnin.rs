//! GPU tests for the monitors' burn-in protection: the static-region dim map equals the CPU reference,
//! the idle (global) dim scales only the monitors, the whole-frame orbit is a pixel-exact, equal-in-both-eyes shift.
//! They SKIP with a message when there is no adapter (GLASSES_REQUIRE_GPU=1 fails instead).

use glasses_compositor::geometry::{EyeSize, Layout, Rect};
use glasses_compositor::gpu::{GpuContext, Renderer};
use glasses_compositor::gpu_work::{MonitorDraw, WorkPlan, WorkRenderer};
use glasses_compositor::monitors::{Mapping, Placement};
use glasses_compositor::optics::Optics;
use glasses_compositor::patterns::{text_chart, Image};
use glasses_compositor::screen_burnin::{BLOCKS, GX, GY};
use glasses_proto::EyeOffsets;

const EYE: EyeSize = EyeSize { w: 640, h: 360 };

fn ctx() -> Option<GpuContext> {
    match GpuContext::new_offscreen() {
        Ok(c) => Some(c),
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

struct Rig {
    r: Renderer,
    w: WorkRenderer,
}

fn rig(c: &GpuContext, src: &Image) -> Rig {
    let mut g = Rig { r: Renderer::new(c.device.clone(), c.queue.clone(), EYE, Layout::Sbs, Optics::default()), w: WorkRenderer::new(c.device.clone(), c.queue.clone(), EYE) };
    g.w.upload_source(0, src.w, src.h, &bgra(src));
    g
}

fn place(dest: Rect, src: &Image) -> Placement {
    Placement { dest, crop: Rect { x: 0, y: 0, w: src.w, h: src.h }, mapping: if (dest.w, dest.h) == (src.w, src.h) { Mapping::OneToOne } else { Mapping::Scaled } }
}

fn eyes(g: &mut Rig, plan: &WorkPlan) -> (Image, Image) {
    g.w.draw(&g.r, plan);
    g.r.compose(Layout::Sbs, &EyeOffsets::ZERO, true);
    let f = g.r.read_frame().unwrap();
    let mut l = Image::black(EYE.w, EYE.h);
    let mut r = Image::black(EYE.w, EYE.h);
    for y in 0..EYE.h {
        for x in 0..EYE.w {
            l.set(x as i32, y as i32, f.get(x, y));
            r.set(x as i32, y as i32, f.get(EYE.w + x, y));
        }
    }
    (l, r)
}

fn full() -> Rect {
    Rect { x: 0, y: 0, w: EYE.w, h: EYE.h }
}

/// CPU reference of the dim shader: bilinear interpolation of the coarse map at the pixel centre.
fn cpu_dimmed(src: &Image, map: &[f32]) -> Image {
    let cell = |x: i32, y: i32| map[(y.clamp(0, GY as i32 - 1) as usize) * GX + x.clamp(0, GX as i32 - 1) as usize];
    let mut out = Image::black(src.w, src.h);
    for y in 0..src.h {
        for x in 0..src.w {
            let qx = (x as f32 + 0.5) / src.w as f32 * GX as f32 - 0.5;
            let qy = (y as f32 + 0.5) / src.h as f32 * GY as f32 - 0.5;
            let (bx, by) = (qx.floor(), qy.floor());
            let (fx, fy) = (qx - bx, qy - by);
            let (bx, by) = (bx as i32, by as i32);
            let k = (cell(bx, by) * (1.0 - fx) + cell(bx + 1, by) * fx) * (1.0 - fy) + (cell(bx, by + 1) * (1.0 - fx) + cell(bx + 1, by + 1) * fx) * fy;
            let p = src.get(x, y);
            out.set(x as i32, y as i32, [(p[0] as f32 * k).round() as u8, (p[1] as f32 * k).round() as u8, (p[2] as f32 * k).round() as u8]);
        }
    }
    out
}

fn max_diff(a: &Image, b: &Image) -> u8 {
    a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)).map(|(p, q)| (0..3).map(|k| p[k].abs_diff(q[k])).max().unwrap()).max().unwrap()
}

#[test]
fn the_static_dim_map_matches_the_cpu_reference() {
    let Some(c) = ctx() else { return };
    let src = text_chart(EYE.w, EYE.h);
    let mut g = rig(&c, &src);
    // a map with a gradient and a hole: every kind of value between 0.6 and 1.0
    let map: Vec<f32> = (0..BLOCKS).map(|i| 0.6 + 0.4 * ((i % GX) as f32 / (GX - 1) as f32) * if (i / GX) % 5 == 0 { 0.0 } else { 1.0 }).collect();
    let plan = WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: place(full(), &src) }], dimmaps: vec![Some(map.clone())], ..Default::default() };
    let (l, r) = eyes(&mut g, &plan);
    let want = cpu_dimmed(&src, &map);
    assert!(max_diff(&l, &want) <= 2, "left eye differs from the CPU reference by {}", max_diff(&l, &want));
    assert!(l == r, "both eyes get the same dimming");
    // a uniform 1.0 map changes nothing
    let ones = vec![1.0f32; BLOCKS];
    let plan = WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: place(full(), &src) }], dimmaps: vec![Some(ones)], ..Default::default() };
    let (l1, _) = eyes(&mut g, &plan);
    let plain = WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: place(full(), &src) }], ..Default::default() };
    let (l0, _) = eyes(&mut g, &plain);
    assert!(max_diff(&l1, &l0) <= 1);
}

#[test]
fn the_idle_dim_scales_the_monitors_and_zero_is_black() {
    let Some(c) = ctx() else { return };
    let src = text_chart(EYE.w, EYE.h);
    let mut g = rig(&c, &src);
    let mk = |dim: Option<f32>| WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: place(full(), &src) }], dim, ..Default::default() };
    let (full_l, _) = eyes(&mut g, &mk(None));
    let (half_l, _) = eyes(&mut g, &mk(Some(0.5)));
    let mut want = Image::black(EYE.w, EYE.h);
    for y in 0..EYE.h {
        for x in 0..EYE.w {
            let p = full_l.get(x, y);
            want.set(x as i32, y as i32, [(p[0] as f32 * 0.5).round() as u8, (p[1] as f32 * 0.5).round() as u8, (p[2] as f32 * 0.5).round() as u8]);
        }
    }
    assert!(max_diff(&half_l, &want) <= 1);
    let (black, _) = eyes(&mut g, &mk(Some(0.0)));
    assert!(black.rgba.chunks_exact(4).all(|p| p[..3] == [0, 0, 0]));
    // 1:1 and scaled monitors both honour it
    let small = Rect { x: 100, y: 60, w: 320, h: 180 };
    let (s_full, _) = eyes(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: place(small, &src) }], ..Default::default() });
    let (s_half, _) = eyes(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: place(small, &src) }], dim: Some(0.5), ..Default::default() });
    let p = s_full.get(200, 100);
    let q = s_half.get(200, 100);
    assert!(q[0].abs_diff((p[0] as f32 * 0.5).round() as u8) <= 1);
}

#[test]
fn the_orbit_is_a_pixel_exact_shift_equal_in_both_eyes() {
    let Some(c) = ctx() else { return };
    let src = text_chart(500, 300); // smaller than the panel: native size
    let mut g = rig(&c, &src);
    for (sx, sy) in [(0, 0), (3, 0), (3, 3), (-3, 3), (-3, -3), (0, -3)] {
        let dest = Rect { x: 70 + sx, y: 30 + sy, w: 500, h: 300 };
        let (l, r) = eyes(&mut g, &WorkPlan { monitors: vec![MonitorDraw { slot: 0, placement: place(dest, &src) }], ..Default::default() });
        for y in 0..300u32 {
            for x in 0..500u32 {
                assert_eq!(l.get((70 + sx) as u32 + x, (30 + sy) as u32 + y), src.get(x, y), "shift ({sx},{sy}) pixel ({x},{y}) must be bit-exact");
            }
        }
        assert!(l == r, "the same shift in both eyes: stereo alignment is untouched");
    }
}
