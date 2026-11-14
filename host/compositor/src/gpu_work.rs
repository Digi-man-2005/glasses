//! GPU side of WORK mode: Lanczos-3 resampling of captured sources into virtual monitors
//! (or an exact 1:1 copy, no filtering at all), and the alpha overlay composite with
//! disparity, burn-in shift and dimming. Draws into the eye textures owned by `Renderer`,
//! which then applies offsets and optics as for any other content.

use crate::geometry::{Eye, EyeSize};
use crate::gpu::Renderer;
use crate::layer::Layer;
use crate::monitors::{Mapping, Placement};
use bytemuck::{Pod, Zeroable};

pub const MAX_SLOTS: usize = 3;
const UNIFORM_SLOT: u64 = 256;
const UNIFORM_SLOTS: u64 = 64;
const EYE_FORMAT: wgpu::TextureFormat = crate::gpu::FRAME_FORMAT;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ResampleU {
    crop: [i32; 4],
    dst: [i32; 2],
    axis: i32,
    pad: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlitU {
    rect: [f32; 4],
    dst: [f32; 2],
    src_off: [i32; 2],
    shift: [i32; 2],
    dim: f32,
    pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct AnchorU {
    r0: [f32; 4],
    r1: [f32; 4],
    r2: [f32; 4],
    centre_f: [f32; 4],
    plane: [f32; 4],
    dst: [f32; 2],
    dim: f32,
    pad: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct MonitorDraw {
    /// Which uploaded source slot feeds this monitor.
    pub slot: usize,
    pub placement: Placement,
}

#[derive(Debug, Clone, Copy)]
pub struct OverlayDraw {
    /// Burn-in orbit shift, applied to both eyes.
    pub shift: (i32, i32),
    /// Total left/right disparity in pixels (positive = nearer).
    pub disparity_px: i16,
    pub dim: f32,
}

#[derive(Debug, Clone, Default)]
pub struct WorkPlan {
    pub monitors: Vec<MonitorDraw>,
    /// 3DoF anchor: draw the first monitor reprojected by this orientation instead of at its
    /// fixed rectangle. The overlay stays head-locked on top.
    pub anchor: Option<crate::anchor::AnchorParams>,
    pub overlay: Option<OverlayDraw>,
}

#[derive(Clone, Copy)]
enum Job {
    Blit,
    Anchor,
    Overlay,
}

struct Tex {
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    w: u32,
    h: u32,
}

fn make_tex(device: &wgpu::Device, w: u32, h: u32, format: wgpu::TextureFormat, render: bool, label: &str) -> Tex {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | if render { wgpu::TextureUsages::RENDER_ATTACHMENT } else { wgpu::TextureUsages::empty() },
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    Tex { tex, view, w: w.max(1), h: h.max(1) }
}

pub struct WorkRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    eye: EyeSize,
    resample: wgpu::RenderPipeline,
    blit: wgpu::RenderPipeline,
    overlay: wgpu::RenderPipeline,
    anchor: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    cursor: std::cell::Cell<u64>,
    sources: [Option<Tex>; MAX_SLOTS],
    scaled: [Option<Tex>; MAX_SLOTS],
    tmp: [Option<Tex>; MAX_SLOTS],
    overlay_tex: Option<Tex>,
}

impl WorkRenderer {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, eye: EyeSize) -> WorkRenderer {
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("work bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: None }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("work pl"), bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
        let mk = |label: &str, module: &wgpu::ShaderModule, vs: &str, fs: &str, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                vertex: wgpu::VertexState { module, entry_point: Some(vs), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState { module, entry_point: Some(fs), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: EYE_FORMAT, blend, write_mask: wgpu::ColorWrites::ALL })] }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let rs = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("resample"), source: wgpu::ShaderSource::Wgsl(include_str!("resample.wgsl").into()) });
        let bs = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("blit"), source: wgpu::ShaderSource::Wgsl(include_str!("blit.wgsl").into()) });
        let over = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
        };
        let resample = mk("resample", &rs, "vs", "fs", None);
        let blit = mk("blit", &bs, "vs", "fs_exact", None);
        let overlay = mk("overlay", &bs, "vs", "fs_overlay", Some(over));
        let an = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("anchor"), source: wgpu::ShaderSource::Wgsl(include_str!("anchor.wgsl").into()) });
        let anchor = mk("anchor", &an, "vs", "fs", None);
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor { label: Some("work uniforms"), size: UNIFORM_SLOT * UNIFORM_SLOTS, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        WorkRenderer { device, queue, eye, resample, blit, overlay, anchor, bgl, uniforms, cursor: std::cell::Cell::new(0), sources: Default::default(), scaled: Default::default(), tmp: Default::default(), overlay_tex: None }
    }

    pub fn source_size(&self, slot: usize) -> Option<(u32, u32)> {
        self.sources.get(slot)?.as_ref().map(|t| (t.w, t.h))
    }

    pub fn clear_source(&mut self, slot: usize) {
        if slot < MAX_SLOTS {
            self.sources[slot] = None;
            self.scaled[slot] = None;
            self.tmp[slot] = None;
        }
    }

    /// Upload a captured frame (tightly packed BGRA8). Recreates the texture on a size change.
    pub fn upload_source(&mut self, slot: usize, w: u32, h: u32, bgra: &[u8]) {
        assert!(slot < MAX_SLOTS && bgra.len() >= (w * h * 4) as usize, "bad source upload");
        if self.sources[slot].as_ref().map(|t| (t.w, t.h)) != Some((w, h)) {
            self.sources[slot] = Some(make_tex(&self.device, w, h, wgpu::TextureFormat::Bgra8Unorm, false, "capture source"));
        }
        let t = self.sources[slot].as_ref().unwrap();
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &t.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            bgra,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }

    pub fn set_overlay(&mut self, l: &Layer) {
        if self.overlay_tex.as_ref().map(|t| (t.w, t.h)) != Some((l.w, l.h)) {
            self.overlay_tex = Some(make_tex(&self.device, l.w, l.h, wgpu::TextureFormat::Rgba8Unorm, false, "overlay"));
        }
        let t = self.overlay_tex.as_ref().unwrap();
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &t.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &l.rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(l.w * 4), rows_per_image: Some(l.h) },
            wgpu::Extent3d { width: l.w, height: l.h, depth_or_array_layers: 1 },
        );
    }

    pub fn clear_overlay(&mut self) {
        self.overlay_tex = None;
    }

    fn alloc<T: Pod>(&self, data: &T) -> u32 {
        let c = self.cursor.get();
        assert!(c < UNIFORM_SLOTS, "work uniform arena exhausted");
        let off = c * UNIFORM_SLOT;
        self.queue.write_buffer(&self.uniforms, off, bytemuck::bytes_of(data));
        self.cursor.set(c + 1);
        off as u32
    }

    fn bind(&self, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("work bind"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &self.uniforms, offset: 0, size: std::num::NonZeroU64::new(128) }) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(view) },
            ],
        })
    }

    fn pass(enc: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, clear: bool) -> wgpu::RenderPass<'static> {
        enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("work pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: if clear { wgpu::LoadOp::Clear(wgpu::Color::BLACK) } else { wgpu::LoadOp::Load }, store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        })
        .forget_lifetime()
    }

    /// Render the plan into both eye textures of `r`. Call `r.compose(..)` afterwards.
    pub fn draw(&mut self, r: &Renderer, plan: &WorkPlan) {
        self.cursor.set(0);
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("work") });
        // 1. each monitor's pixels at their exact destination size
        for m in &plan.monitors {
            let Some(src_view) = self.sources.get(m.slot).and_then(|s| s.as_ref()).map(|t| t.tex.create_view(&Default::default())) else { continue };
            let p = m.placement;
            let (dw, dh) = (p.dest.w, p.dest.h);
            if self.scaled[m.slot].as_ref().map(|t| (t.w, t.h)) != Some((dw, dh)) {
                self.scaled[m.slot] = Some(make_tex(&self.device, dw, dh, EYE_FORMAT, true, "monitor"));
            }
            match p.mapping {
                Mapping::OneToOne => {
                    let u = BlitU { rect: [0.0, 0.0, dw as f32, dh as f32], dst: [dw as f32, dh as f32], src_off: [p.crop.x, p.crop.y], shift: [0, 0], dim: 1.0, pad: 0.0 };
                    let off = self.alloc(&u);
                    let bind = self.bind(&src_view);
                    let target = &self.scaled[m.slot].as_ref().unwrap().view;
                    let mut pass = Self::pass(&mut enc, target, true);
                    pass.set_pipeline(&self.blit);
                    pass.set_bind_group(0, &bind, &[off]);
                    pass.draw(0..6, 0..1);
                }
                Mapping::Scaled => {
                    let (cw, ch) = (p.crop.w, p.crop.h);
                    if self.tmp[m.slot].as_ref().map(|t| (t.w, t.h)) != Some((dw, ch)) {
                        self.tmp[m.slot] = Some(make_tex(&self.device, dw, ch, EYE_FORMAT, true, "resample tmp"));
                    }
                    // horizontal: crop of the source -> (dw x ch)
                    let u0 = ResampleU { crop: [p.crop.x, p.crop.y, cw as i32, ch as i32], dst: [dw as i32, ch as i32], axis: 0, pad: 0 };
                    let o0 = self.alloc(&u0);
                    let b0 = self.bind(&src_view);
                    {
                        let target = &self.tmp[m.slot].as_ref().unwrap().view;
                        let mut pass = Self::pass(&mut enc, target, true);
                        pass.set_pipeline(&self.resample);
                        pass.set_bind_group(0, &b0, &[o0]);
                        pass.draw(0..3, 0..1);
                    }
                    // vertical: (dw x ch) -> (dw x dh)
                    let u1 = ResampleU { crop: [0, 0, dw as i32, ch as i32], dst: [dw as i32, dh as i32], axis: 1, pad: 0 };
                    let o1 = self.alloc(&u1);
                    let b1 = self.bind(&self.tmp[m.slot].as_ref().unwrap().view);
                    let target = &self.scaled[m.slot].as_ref().unwrap().view;
                    let mut pass = Self::pass(&mut enc, target, true);
                    pass.set_pipeline(&self.resample);
                    pass.set_bind_group(0, &b1, &[o1]);
                    pass.draw(0..3, 0..1);
                }
            }
        }
        // 2. both eyes: black, monitors at their rectangles, then the overlay on top
        let es = self.eye;
        for which in [Eye::Left, Eye::Right] {
            let view = r.eye_texture(which).create_view(&Default::default());
            let mut jobs: Vec<(u32, wgpu::BindGroup, Job)> = Vec::new();
            for (mi, m) in plan.monitors.iter().enumerate() {
                let Some(sc) = self.scaled[m.slot].as_ref().filter(|_| self.sources[m.slot].is_some()) else { continue };
                if let (0, Some(a)) = (mi, &plan.anchor) {
                    let rows = |r: [f32; 3]| [r[0], r[1], r[2], 0.0];
                    let u = AnchorU { r0: rows(a.rot[0]), r1: rows(a.rot[1]), r2: rows(a.rot[2]), centre_f: [a.centre[0], a.centre[1], a.focal_px, 0.0], plane: [a.plane_centre[0], a.plane_centre[1], a.tex[0] as f32, a.tex[1] as f32], dst: [es.w as f32, es.h as f32], dim: 1.0, pad: 0.0 };
                    let off = self.alloc(&u);
                    jobs.push((off, self.bind(&sc.view), Job::Anchor));
                    continue;
                }
                let d = m.placement.dest;
                let u = BlitU { rect: [d.x as f32, d.y as f32, d.w as f32, d.h as f32], dst: [es.w as f32, es.h as f32], src_off: [0, 0], shift: [0, 0], dim: 1.0, pad: 0.0 };
                let off = self.alloc(&u);
                jobs.push((off, self.bind(&sc.view), Job::Blit));
            }
            if let (Some(o), Some(tex)) = (&plan.overlay, &self.overlay_tex) {
                let disp = match which {
                    Eye::Left => (o.disparity_px as i32 + 1) / 2,
                    Eye::Right => -(o.disparity_px as i32 / 2),
                };
                let u = BlitU { rect: [0.0, 0.0, es.w as f32, es.h as f32], dst: [es.w as f32, es.h as f32], src_off: [0, 0], shift: [o.shift.0 + disp, o.shift.1], dim: o.dim, pad: 0.0 };
                let off = self.alloc(&u);
                let bind = self.bind(&tex.view);
                jobs.push((off, bind, Job::Overlay));
            }
            let mut pass = Self::pass(&mut enc, &view, true);
            for (off, bind, job) in &jobs {
                pass.set_pipeline(match job {
                    Job::Overlay => &self.overlay,
                    Job::Blit => &self.blit,
                    Job::Anchor => &self.anchor,
                });
                pass.set_bind_group(0, bind, &[*off]);
                pass.draw(0..6, 0..1);
            }
        }
        self.queue.submit([enc.finish()]);
    }
}
