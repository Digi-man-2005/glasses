//! wgpu renderer. The eye images are uploaded as textures; each eye is drawn through its
//! optics mesh into a frame texture laid out as side-by-side (or 2D). A separate presenter
//! blits that frame onto the window surface. Output matches `reference::compose`.

use crate::geometry::{eye_clip, eye_viewport, frame_size, Eye, EyeSize, Layout, Rect};
use crate::optics::{EyeOptics, Optics};
use crate::patterns::Image;
use bytemuck::{Pod, Zeroable};
use glasses_proto::EyeOffsets;
use wgpu::util::DeviceExt;

pub const FRAME_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub struct GpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl GpuContext {
    pub fn adapter_summary(&self) -> String {
        let i = self.adapter.get_info();
        format!("{} ({:?}, {:?})", i.name, i.backend, i.device_type)
    }

    /// Headless context (tests, screenshots). Tries a real adapter, then a software one.
    pub fn new_offscreen() -> Result<GpuContext, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        Self::from_instance(instance, None)
    }

    /// Context able to present to `surface`'s adapter requirements.
    pub fn from_instance(instance: wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<GpuContext, String> {
        let mut last = String::new();
        for fallback in [false, true] {
            let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: fallback,
                compatible_surface: surface,
                ..Default::default()
            }));
            match adapter {
                Ok(adapter) => {
                    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("glasses"), ..Default::default() })).map_err(|e| format!("request_device: {e}"))?;
                    return Ok(GpuContext { instance, adapter, device, queue });
                }
                Err(e) => last = e.to_string(),
            }
        }
        Err(format!("no GPU or software adapter available: {last}"))
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    rect: [f32; 4],
    target: [f32; 2],
    srgb: f32,
    pad: f32,
    scale: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    p: [f32; 2],
    uv: [f32; 2],
}

struct EyeGpu {
    tex: wgpu::Texture,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    verts: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    eye_size: EyeSize,
    pipeline: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    eyes: [EyeGpu; 2],
    optics: Optics,
    frame: wgpu::Texture,
    frame_layout: Layout,
}

fn mesh_buffers(device: &wgpu::Device, o: &EyeOptics) -> (wgpu::Buffer, wgpu::Buffer, u32) {
    let mut v = Vec::with_capacity((o.cols * o.rows) as usize);
    for j in 0..o.rows {
        for i in 0..o.cols {
            v.push(Vertex { p: [i as f32 / (o.cols - 1) as f32, j as f32 / (o.rows - 1) as f32], uv: o.uv[(j * o.cols + i) as usize] });
        }
    }
    let mut idx: Vec<u32> = Vec::new();
    for j in 0..o.rows - 1 {
        for i in 0..o.cols - 1 {
            let (a, b, c, d) = (j * o.cols + i, j * o.cols + i + 1, (j + 1) * o.cols + i, (j + 1) * o.cols + i + 1);
            idx.extend_from_slice(&[a, b, c, b, d, c]); // same split as EyeOptics::source_uv
        }
    }
    let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh verts"), contents: bytemuck::cast_slice(&v), usage: wgpu::BufferUsages::VERTEX });
    let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh indices"), contents: bytemuck::cast_slice(&idx), usage: wgpu::BufferUsages::INDEX });
    (vb, ib, idx.len() as u32)
}

fn frame_texture(device: &wgpu::Device, w: u32, h: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("frame"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FRAME_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

impl Renderer {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, eye_size: EyeSize, layout: Layout, optics: Optics) -> Renderer {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("eye shader"), source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()) });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("eye bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("eye pl"), bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
        let vbl = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Vertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2] };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("eye pipeline"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[Some(vbl)] },
            fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: FRAME_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })] }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { label: Some("eye sampler"), address_mode_u: wgpu::AddressMode::ClampToEdge, address_mode_v: wgpu::AddressMode::ClampToEdge, mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        let make_eye = |o: &EyeOptics| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("eye image"),
                size: wgpu::Extent3d { width: eye_size.w, height: eye_size.h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FRAME_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("eye uniforms"), size: std::mem::size_of::<Uniforms>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            let view = tex.create_view(&Default::default());
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("eye bind"),
                layout: &bgl,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) }, wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) }],
            });
            let (verts, indices, index_count) = mesh_buffers(&device, o);
            EyeGpu { tex, uniform, bind, verts, indices, index_count }
        };
        let eyes = [make_eye(&optics.left), make_eye(&optics.right)];
        let (fw, fh) = frame_size(layout, eye_size);
        let frame = frame_texture(&device, fw, fh);
        Renderer { device, queue, eye_size, pipeline, bgl, sampler, eyes, optics, frame, frame_layout: layout }
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn eye_size(&self) -> EyeSize {
        self.eye_size
    }

    /// The eye's image texture (WORK content is rendered into it; patterns are uploaded to it).
    pub fn eye_texture(&self, eye: Eye) -> &wgpu::Texture {
        &self.eyes[eye as usize].tex
    }

    pub fn optics(&self) -> &Optics {
        &self.optics
    }

    /// Replace the optics (rebuilds the mesh buffers and rebinds).
    pub fn set_optics(&mut self, optics: Optics) {
        for (i, o) in [&optics.left, &optics.right].into_iter().enumerate() {
            let (v, ix, n) = mesh_buffers(&self.device, o);
            self.eyes[i].verts = v;
            self.eyes[i].indices = ix;
            self.eyes[i].index_count = n;
        }
        self.optics = optics;
    }

    pub fn frame_view(&self) -> wgpu::TextureView {
        self.frame.create_view(&Default::default())
    }

    pub fn frame_size(&self) -> (u32, u32) {
        frame_size(self.frame_layout, self.eye_size)
    }

    /// Upload an eye image; with `dirty` only that rectangle is copied.
    pub fn upload_eye(&self, eye: Eye, img: &Image, dirty: Option<Rect>) {
        assert_eq!((img.w, img.h), (self.eye_size.w, self.eye_size.h), "eye image size mismatch");
        let r = dirty.and_then(|d| d.intersect(&Rect { x: 0, y: 0, w: img.w, h: img.h })).unwrap_or(Rect { x: 0, y: 0, w: img.w, h: img.h });
        let tex = &self.eyes[eye as usize].tex;
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d { x: r.x as u32, y: r.y as u32, z: 0 }, aspect: wgpu::TextureAspect::All },
            &img.rgba,
            wgpu::TexelCopyBufferLayout { offset: ((r.y as u32 * img.w + r.x as u32) * 4) as u64, bytes_per_row: Some(img.w * 4), rows_per_image: Some(img.h) },
            wgpu::Extent3d { width: r.w, height: r.h, depth_or_array_layers: 1 },
        );
    }

    /// Compose the frame texture. `apply_offsets` = the compositor (not the bridge) shifts the eyes.
    pub fn compose(&mut self, layout: Layout, offsets: &EyeOffsets, apply_offsets: bool) {
        if layout != self.frame_layout {
            let (fw, fh) = frame_size(layout, self.eye_size);
            self.frame = frame_texture(&self.device, fw, fh);
            self.frame_layout = layout;
        }
        let (fw, fh) = frame_size(layout, self.eye_size);
        let used: &[Eye] = match layout {
            Layout::Sbs => &[Eye::Left, Eye::Right],
            Layout::TwoD => &[Eye::Left],
        };
        let mut scissors: Vec<Option<Rect>> = Vec::new();
        for &which in used {
            let vp = eye_viewport(layout, self.eye_size, which, offsets, apply_offsets);
            let o = if which == Eye::Left { &self.optics.left } else { &self.optics.right };
            let u = Uniforms { rect: [vp.x as f32, vp.y as f32, vp.w as f32, vp.h as f32], target: [fw as f32, fh as f32], srgb: 0.0, pad: 0.0, scale: [o.channel_scale[0], o.channel_scale[1], o.channel_scale[2], 1.0] };
            self.queue.write_buffer(&self.eyes[which as usize].uniform, 0, bytemuck::bytes_of(&u));
            scissors.push(vp.intersect(&eye_clip(layout, self.eye_size, which)).and_then(|r| r.intersect(&Rect { x: 0, y: 0, w: fw, h: fh })));
        }
        let view = self.frame.create_view(&Default::default());
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("compose") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("compose pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            for (k, &which) in used.iter().enumerate() {
                let Some(s) = scissors[k] else { continue };
                let eye = &self.eyes[which as usize];
                pass.set_scissor_rect(s.x as u32, s.y as u32, s.w, s.h);
                pass.set_bind_group(0, &eye.bind, &[]);
                pass.set_vertex_buffer(0, eye.verts.slice(..));
                pass.set_index_buffer(eye.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..eye.index_count, 0, 0..1);
            }
        }
        self.queue.submit([enc.finish()]);
    }

    /// Read the composed frame back (tests, screenshots).
    pub fn read_frame(&self) -> Result<Image, String> {
        let (w, h) = self.frame_size();
        let padded = (w * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("readback"), size: (padded * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &self.frame, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("poll: {e}"))?;
        rx.recv().map_err(|e| e.to_string())?.map_err(|e| format!("map: {e}"))?;
        let data = slice.get_mapped_range().map_err(|e| format!("mapped range: {e}"))?;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h {
            let s = (row * padded) as usize;
            rgba.extend_from_slice(&data[s..s + (w * 4) as usize]);
        }
        drop(data);
        buf.unmap();
        Ok(Image { w, h, rgba })
    }

    pub fn bgl(&self) -> &wgpu::BindGroupLayout {
        &self.bgl
    }

    pub fn sampler(&self) -> &wgpu::Sampler {
        &self.sampler
    }
}

/// Blits the composed frame onto a window surface, fitting it (letterboxed) and
/// converting to the surface format.
pub struct Presenter {
    pipeline: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    nearest: wgpu::Sampler,
    linear: wgpu::Sampler,
    uniform: wgpu::Buffer,
    srgb: bool,
}

impl Presenter {
    pub fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat) -> Presenter {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("present shader"), source: wgpu::ShaderSource::Wgsl(include_str!("present.wgsl").into()) });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("present bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("present pl"), bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present pipeline"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: surface_format, blend: None, write_mask: wgpu::ColorWrites::ALL })] }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let mk = |f| device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: f, min_filter: f, address_mode_u: wgpu::AddressMode::ClampToEdge, address_mode_v: wgpu::AddressMode::ClampToEdge, ..Default::default() });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("present uniform"), size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        Presenter { pipeline, bgl, nearest: mk(wgpu::FilterMode::Nearest), linear: mk(wgpu::FilterMode::Linear), uniform, srgb: surface_format.is_srgb() }
    }

    /// Draw `frame` into `target` inside `dest` (pixels). `smooth` picks bilinear (preview scaling)
    /// over nearest (1:1 full-screen).
    pub fn present(&self, device: &wgpu::Device, queue: &wgpu::Queue, enc: &mut wgpu::CommandEncoder, frame: &wgpu::TextureView, target: &wgpu::TextureView, dest: Rect, smooth: bool) {
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&[if self.srgb { 1.0f32 } else { 0.0 }, 0.0, 0.0, 0.0]));
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("present bind"),
            layout: &self.bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: self.uniform.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(frame) }, wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(if smooth { &self.linear } else { &self.nearest }) }],
        });
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("present pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_viewport(dest.x as f32, dest.y as f32, dest.w as f32, dest.h as f32, 0.0, 1.0);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
    }
}
