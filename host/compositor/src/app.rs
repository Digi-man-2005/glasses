//! The compositor window: borderless full-screen on a chosen display, or a normal preview
//! window showing both eyes side by side. Follows glassesd over its local API.

use crate::client::{self, ClientEvent, ClientHandle};
use crate::frame::FrameStats;
use crate::geometry::{fit_rect, Eye, EyeSize, Layout};
use crate::gpu::{GpuContext, Presenter, Renderer};
use crate::keys::{key_action, KeyAction};
use crate::optics::Optics;
use crate::patterns::{self, Image, Params};
use glasses_proto::EyeOffsets;
use glassesd::daemon::{CalibView, CompositorCmd};
use glassesd::mode::RendererPath;
use glassesd::pattern::Pattern;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::ModifiersState;
use winit::window::{Fullscreen, Window, WindowId};

#[derive(Clone)]
pub struct Options {
    pub preview: bool,
    pub display: Option<String>,
    pub list_displays: bool,
    pub scale: f32,
    pub eye: Option<EyeSize>,
    pub optics: Option<std::path::PathBuf>,
    pub port: u16,
    pub token_file: Option<std::path::PathBuf>,
    pub no_daemon: bool,
    pub pattern: Option<Pattern>,
    pub exit_after: Option<Duration>,
    pub target_hz: Option<f32>,
}

#[derive(Debug)]
pub enum UserEvent {
    Client(ClientEvent),
}

#[derive(Clone)]
struct Content {
    renderer: RendererPath,
    pattern: Option<Pattern>,
    calibration: Option<CalibView>,
    offsets: EyeOffsets,
    software_offsets: bool,
    sbs: bool,
    connected: bool,
    fov_h_deg: f32,
    layout: glassesd::worklayout::WorkLayout,
    focus: usize,
}

impl Default for Content {
    fn default() -> Self {
        Content { renderer: RendererPath::Compositor, pattern: None, calibration: None, offsets: EyeOffsets::ZERO, software_offsets: true, sbs: true, connected: false, fov_h_deg: glassesd::fov::PRODUCTION_H_DEG, layout: glassesd::worklayout::WorkLayout::preset(glassesd::worklayout::Preset::Single), focus: 0 }
    }
}

struct Gfx {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    ctx: GpuContext,
    renderer: Renderer,
    presenter: Presenter,
}

pub struct App {
    opts: Options,
    proxy: winit::event_loop::EventLoopProxy<UserEvent>,
    client: Option<ClientHandle>,
    gfx: Option<Gfx>,
    eye: EyeSize,
    optics_loaded: Optics,
    optics_on: bool,
    content: Content,
    images: [Image; 2],
    images_dirty: bool,
    pacing_prev: Option<u64>,
    pacing_img: Option<Image>,
    stats: FrameStats,
    last_present: Option<Instant>,
    last_report: Instant,
    last_title: Instant,
    frame_no: u64,
    started: Instant,
    mods: ModifiersState,
    hidden: bool,
    pub exit_summary: Option<crate::frame::FrameReport>,
}

pub fn run(opts: Options) -> Result<(), String> {
    let event_loop = EventLoop::<UserEvent>::with_user_event().build().map_err(|e| e.to_string())?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = App::new(&opts, event_loop.create_proxy())?;
    event_loop.run_app(&mut app).map_err(|e| e.to_string())?;
    if let Some(r) = &app.exit_summary {
        println!("{}", serde_json::to_string(&json!({"frames": r.frames, "avg_ms": r.avg_ms, "p50_ms": r.p50_ms, "p99_ms": r.p99_ms, "max_ms": r.max_ms, "missed": r.missed, "fps": r.fps})).unwrap());
    }
    Ok(())
}

impl App {
    fn new(opts: &Options, proxy: winit::event_loop::EventLoopProxy<UserEvent>) -> Result<App, String> {
        let optics_loaded = match &opts.optics {
            Some(p) => Optics::load(p).map_err(|e| e.to_string())?,
            None => Optics::default(),
        };
        if !optics_loaded.is_identity() {
            tracing::info!("optics correction loaded from {:?}", opts.optics);
        }
        let eye = opts.eye.unwrap_or(EyeSize { w: 1920, h: 1080 });
        let mut content = Content::default();
        content.pattern = opts.pattern;
        let client = (!opts.no_daemon).then(|| {
            let p = proxy.clone();
            client::spawn(opts.port, opts.token_file.clone().unwrap_or_else(client::token_path), move |e| {
                let _ = p.send_event(UserEvent::Client(e));
            })
        });
        Ok(App {
            opts: opts.clone(),
            proxy,
            client,
            gfx: None,
            eye,
            optics_on: true,
            optics_loaded,
            content,
            images: [Image::black(eye.w, eye.h), Image::black(eye.w, eye.h)],
            images_dirty: true,
            pacing_prev: None,
            pacing_img: None,
            stats: FrameStats::new(240, opts.target_hz.unwrap_or(60.0)),
            last_present: None,
            last_report: Instant::now(),
            last_title: Instant::now(),
            frame_no: 0,
            started: Instant::now(),
            mods: ModifiersState::empty(),
            hidden: false,
            exit_summary: None,
        })
    }

    fn optics(&self) -> Optics {
        if self.optics_on { self.optics_loaded.clone() } else { Optics::default() }
    }

    fn layout(&self) -> Layout {
        if self.content.sbs { Layout::Sbs } else { Layout::TwoD }
    }

    fn pick_monitor(&self, el: &ActiveEventLoop) -> Option<winit::monitor::MonitorHandle> {
        let monitors: Vec<_> = el.available_monitors().collect();
        for (i, m) in monitors.iter().enumerate() {
            tracing::info!("display {i}: {:?} {}x{} @ {:.2} Hz at {:?}", m.name(), m.size().width, m.size().height, m.refresh_rate_millihertz().unwrap_or(0) as f32 / 1000.0, m.position());
        }
        match &self.opts.display {
            Some(sel) => sel.parse::<usize>().ok().and_then(|i| monitors.get(i).cloned()).or_else(|| monitors.iter().find(|m| m.name().map(|n| n.to_lowercase().contains(&sel.to_lowercase())).unwrap_or(false)).cloned()),
            None => el.primary_monitor().or_else(|| monitors.first().cloned()),
        }
    }

    fn create_gfx(&mut self, el: &ActiveEventLoop) -> Result<Gfx, String> {
        let mut attrs = Window::default_attributes().with_title("glasses compositor");
        let mut hz = self.opts.target_hz;
        if self.opts.preview {
            let (fw, fh) = crate::geometry::frame_size(self.layout(), self.eye);
            let s = self.opts.scale.max(0.05) as f64;
            attrs = attrs.with_title("glasses preview (left eye | right eye)").with_inner_size(LogicalSize::new(fw as f64 * s, fh as f64 * s));
        } else {
            let m = self.pick_monitor(el).ok_or("no display found")?;
            tracing::info!("full-screen on display {:?} ({}x{})", m.name(), m.size().width, m.size().height);
            hz = hz.or(m.refresh_rate_millihertz().map(|mh| mh as f32 / 1000.0));
            attrs = attrs.with_decorations(false).with_fullscreen(Some(Fullscreen::Borderless(Some(m))));
        }
        if let Some(h) = hz {
            self.stats.set_target_hz(h);
        }
        let window = Arc::new(el.create_window(attrs).map_err(|e| e.to_string())?);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(Box::new(el.owned_display_handle())));
        let surface = instance.create_surface(window.clone()).map_err(|e| e.to_string())?;
        let ctx = GpuContext::from_instance(instance, Some(&surface))?;
        tracing::info!("GPU: {}", ctx.adapter_summary());
        let caps = surface.get_capabilities(&ctx.adapter);
        // prefer a non-sRGB format: eye pixels are already display-encoded values, copied as-is
        let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).or_else(|| caps.formats.first().copied()).ok_or("surface reports no formats")?;
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo, // vsync
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: vec![],
        };
        surface.configure(&ctx.device, &config);
        let renderer = Renderer::new(ctx.device.clone(), ctx.queue.clone(), self.eye, self.layout(), self.optics());
        let presenter = Presenter::new(&ctx.device, format);
        tracing::info!("surface {:?} {}x{} Fifo (vsync)", format, config.width, config.height);
        Ok(Gfx { window, surface, config, ctx, renderer, presenter })
    }

    fn rebuild_renderer(&mut self) {
        let (eye, layout, optics) = (self.eye, self.layout(), self.optics());
        if let Some(g) = &mut self.gfx {
            g.renderer = Renderer::new(g.ctx.device.clone(), g.ctx.queue.clone(), eye, layout, optics);
        }
        self.images = [Image::black(eye.w, eye.h), Image::black(eye.w, eye.h)];
        self.images_dirty = true;
        self.pacing_prev = None;
        self.pacing_img = None;
    }

    // ─────────── daemon events ───────────

    fn on_client(&mut self, e: ClientEvent) {
        match e {
            ClientEvent::Connected { state, panel } => {
                tracing::info!("connected to glassesd (renderer {:?}, pattern {:?})", state.renderer, state.pattern);
                self.content = Content { renderer: state.renderer, pattern: state.pattern, calibration: state.calibration, offsets: state.offsets, software_offsets: state.software_offsets, sbs: state.output_sbs, connected: true, fov_h_deg: state.fov_h_deg, layout: state.layout, focus: state.focus };
                if let Some(p) = panel {
                    if p != self.eye && self.opts.eye.is_none() {
                        self.eye = p;
                        self.rebuild_renderer();
                    }
                }
                self.images_dirty = true;
            }
            ClientEvent::Cmd(c) => self.apply(*c),
            ClientEvent::Disconnected => {
                tracing::warn!("lost connection to glassesd; keeping the last state");
                self.content.connected = false;
            }
            ClientEvent::Failed { method, message } => tracing::warn!("glassesd refused {method}: {message}"),
        }
    }

    fn apply(&mut self, c: CompositorCmd) {
        match c {
            CompositorCmd::Renderer { path } => {
                self.content.renderer = path;
                self.images_dirty = true;
            }
            CompositorCmd::Offsets { offsets, software } => {
                self.content.offsets = offsets;
                self.content.software_offsets = software;
            }
            CompositorCmd::Pattern { pattern } => {
                self.content.pattern = pattern;
                self.images_dirty = true;
            }
            CompositorCmd::Calibration { view } => {
                self.content.calibration = view;
                self.images_dirty = true;
            }
            CompositorCmd::OutputSbs { sbs } => {
                if sbs != self.content.sbs {
                    self.content.sbs = sbs;
                    self.images_dirty = true;
                }
            }
            CompositorCmd::Fov { h_deg, .. } => {
                self.content.fov_h_deg = h_deg;
                self.images_dirty = true;
            }
            CompositorCmd::Layout(l) => {
                self.content.focus = self.content.focus.min(l.monitors.len().saturating_sub(1));
                self.content.layout = l;
                self.images_dirty = true;
            }
            CompositorCmd::FocusMonitor { index } => {
                self.content.focus = index as usize;
                self.images_dirty = true;
            }
            CompositorCmd::Overlay(_) | CompositorCmd::Recentre | CompositorCmd::Orientation(_) => {}
        }
    }

    // ─────────── content → eye images ───────────

    fn stepped_out(&self) -> bool {
        matches!(self.content.renderer, RendererPath::Passthrough | RendererPath::Off)
    }

    fn refresh_images(&mut self) {
        let (w, h) = (self.eye.w, self.eye.h);
        let pacing = self.content.pattern == Some(Pattern::Pacing) && self.content.calibration.is_none() && !self.stepped_out();
        if !self.images_dirty && !pacing {
            return;
        }
        if self.stepped_out() {
            if self.opts.preview {
                let n = patterns::stepped_out_notice(w, h, &format!("renderer: {:?}", self.content.renderer));
                self.images = [n.clone(), n];
            } else {
                self.images = [Image::black(w, h), Image::black(w, h)];
            }
            self.upload_all();
        } else if let Some(v) = &self.content.calibration {
            self.images = patterns::calibration_images(v, w, h);
            self.upload_all();
        } else if let Some(p) = self.content.pattern {
            if p == Pattern::Pacing {
                let dirty = if self.images_dirty || self.pacing_img.is_none() {
                    let mut img = Image::black(w, h);
                    patterns::pacing_draw(&mut img, self.frame_no, None);
                    self.pacing_img = Some(img);
                    None
                } else {
                    let prev = self.pacing_prev;
                    Some(patterns::pacing_draw(self.pacing_img.as_mut().unwrap(), self.frame_no, prev))
                };
                self.pacing_prev = Some(self.frame_no);
                if let (Some(g), Some(img)) = (&self.gfx, &self.pacing_img) {
                    g.renderer.upload_eye(Eye::Left, img, dirty);
                    g.renderer.upload_eye(Eye::Right, img, dirty);
                }
            } else {
                self.images = [patterns::render(p, w, h, Params { eye: Eye::Left, frame: self.frame_no }), patterns::render(p, w, h, Params { eye: Eye::Right, frame: self.frame_no })];
                self.pacing_img = None;
                self.upload_all();
            }
        } else {
            // WORK with nothing to show yet (virtual monitors arrive in M3): pure black = see-through
            self.images = if self.opts.preview { let n = patterns::stepped_out_notice(w, h, "no content yet: press 1-7 for test patterns"); [n.clone(), n] } else { [Image::black(w, h), Image::black(w, h)] };
            self.upload_all();
        }
        if !pacing {
            self.pacing_prev = None;
        }
        self.images_dirty = false;
    }

    fn upload_all(&self) {
        if let Some(g) = &self.gfx {
            g.renderer.upload_eye(Eye::Left, &self.images[0], None);
            g.renderer.upload_eye(Eye::Right, &self.images[1], None);
        }
    }

    // ─────────── input ───────────

    fn on_key(&mut self, el: &ActiveEventLoop, key: &winit::keyboard::Key) {
        let calibrating = self.content.calibration.is_some();
        let Some(a) = key_action(key, self.mods.shift_key(), calibrating) else { return };
        let call = |c: &Option<ClientHandle>, m: &str, p: serde_json::Value| {
            if let Some(c) = c {
                c.call(m, p)
            }
        };
        match a {
            KeyAction::Quit => el.exit(),
            KeyAction::ToggleOptics => {
                self.optics_on = !self.optics_on;
                tracing::info!("optical correction {}", if self.optics_on { "ON" } else { "OFF (identity)" });
                let o = self.optics();
                if let Some(g) = &mut self.gfx {
                    g.renderer.set_optics(o);
                }
            }
            KeyAction::SetPattern(p) => {
                if self.client.is_some() {
                    call(&self.client, "set_pattern", json!({"name": p.map(|p| p.name()).unwrap_or("off")}));
                } else {
                    self.content.pattern = p;
                    self.images_dirty = true;
                }
            }
            KeyAction::NextPattern | KeyAction::PrevPattern => {
                let cur = self.content.pattern;
                let next = match (cur, a) {
                    (None, KeyAction::NextPattern) => Pattern::ALL[0],
                    (None, _) => Pattern::ALL[Pattern::ALL.len() - 1],
                    (Some(p), KeyAction::NextPattern) => p.next(),
                    (Some(p), _) => p.prev(),
                };
                if self.client.is_some() {
                    call(&self.client, "set_pattern", json!({"name": next.name()}));
                } else {
                    self.content.pattern = Some(next);
                    self.images_dirty = true;
                }
            }
            KeyAction::StartCalibration => call(&self.client, "start_calibration", json!({})),
            KeyAction::Nudge(dx, dy) => {
                if let Some(v) = &self.content.calibration {
                    let eye = serde_json::to_value(v.eye).unwrap();
                    call(&self.client, "calibration_nudge", json!({"eye": eye, "dx": dx, "dy": dy}));
                }
            }
            KeyAction::SwitchEye => call(&self.client, "calibration_control", json!({"action": "switch_eye"})),
            KeyAction::ToggleAxis => call(&self.client, "calibration_control", json!({"action": "toggle_axis"})),
            KeyAction::Save => call(&self.client, "finish_calibration", json!({"save": true})),
            KeyAction::Cancel => call(&self.client, "finish_calibration", json!({"save": false})),
        }
    }

    // ─────────── frame ───────────

    fn redraw(&mut self, el: &ActiveEventLoop) {
        if let Some(limit) = self.opts.exit_after {
            if self.started.elapsed() >= limit {
                self.exit_summary = self.stats.report();
                el.exit();
                return;
            }
        }
        let now = Instant::now();
        if let Some(prev) = self.last_present.replace(now) {
            self.stats.record((now - prev).as_secs_f32() * 1000.0);
        }
        // fullscreen: leave the video path entirely when the compositor is not needed
        if !self.opts.preview {
            let hide = self.stepped_out();
            if hide != self.hidden {
                self.hidden = hide;
                if let Some(g) = &self.gfx {
                    g.window.set_visible(!hide);
                }
            }
            if hide {
                return;
            }
        }
        self.refresh_images();
        let (layout, offsets, software) = (self.layout(), self.content.offsets.clone(), self.content.software_offsets);
        let preview = self.opts.preview;
        let Some(g) = &mut self.gfx else { return };
        g.renderer.compose(layout, &offsets, software);
        let frame = match g.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                g.surface.configure(&g.ctx.device, &g.config);
                f
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                g.surface.configure(&g.ctx.device, &g.config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                tracing::error!("surface validation error");
                return;
            }
        };
        let view = frame.texture.create_view(&Default::default());
        let src = g.renderer.frame_size();
        let dest = fit_rect(src, (g.config.width, g.config.height));
        let smooth = preview || (g.config.width, g.config.height) != src;
        let mut enc = g.ctx.device.create_command_encoder(&Default::default());
        g.presenter.present(&g.ctx.device, &g.ctx.queue, &mut enc, &g.renderer.frame_view(), &view, dest, smooth);
        g.ctx.queue.submit([enc.finish()]);
        g.window.pre_present_notify();
        g.ctx.queue.present(frame);
        self.frame_no += 1;

        if self.last_report.elapsed() >= Duration::from_secs(2) {
            self.last_report = Instant::now();
            if let Some(r) = self.stats.report() {
                tracing::info!("frame stats: avg {:.2} ms, p99 {:.2} ms, max {:.2} ms, missed {} of {} ({:.1} fps)", r.avg_ms, r.p99_ms, r.max_ms, r.missed, r.frames, r.fps);
                if let Some(c) = &self.client {
                    c.call("report_frame_stats", json!({"frames": r.frames, "avg_ms": r.avg_ms, "p50_ms": r.p50_ms, "p99_ms": r.p99_ms, "max_ms": r.max_ms, "missed": r.missed, "fps": r.fps, "target_hz": self.stats.target_hz(), "window": if preview { "preview" } else { "fullscreen" }}));
                }
            }
        }
        if preview && self.last_title.elapsed() >= Duration::from_millis(500) {
            self.last_title = Instant::now();
            if let (Some(r), Some(g)) = (self.stats.report(), &self.gfx) {
                let c = &self.content;
                let o = &c.offsets;
                g.window.set_title(&format!(
                    "glasses preview | {:.1} fps p99 {:.1} ms missed {} | pattern: {} | offsets L({:+},{:+}) R({:+},{:+}){} | optics {} | {}",
                    r.fps,
                    r.p99_ms,
                    r.missed,
                    c.pattern.map(|p| p.name()).unwrap_or("none"),
                    o.left_x,
                    o.left_y,
                    o.right_x,
                    o.right_y,
                    if c.software_offsets { "" } else { " (bridge applies)" },
                    if self.optics_on && !self.optics_loaded.is_identity() { "ON" } else { "identity" },
                    if c.connected { "daemon: connected" } else if self.client.is_some() { "daemon: waiting" } else { "no daemon" },
                ));
            }
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        if self.opts.list_displays {
            let _ = self.pick_monitor(el);
            el.exit();
            return;
        }
        match self.create_gfx(el) {
            Ok(g) => {
                g.window.request_redraw();
                self.gfx = Some(g);
            }
            Err(e) => {
                tracing::error!("cannot start the renderer: {e}");
                el.exit();
            }
        }
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::Client(e) => self.on_client(e),
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, ev: WindowEvent) {
        match ev {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(s) => {
                if let Some(g) = &mut self.gfx {
                    g.config.width = s.width.max(1);
                    g.config.height = s.height.max(1);
                    g.surface.configure(&g.ctx.device, &g.config);
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed && !event.repeat => {
                let key = event.logical_key.clone();
                self.on_key(el, &key);
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                // key repeat: only nudges repeat (hold an arrow to move)
                let key = event.logical_key.clone();
                if self.content.calibration.is_some() {
                    if let Some(KeyAction::Nudge(..)) = key_action(&key, self.mods.shift_key(), true) {
                        self.on_key(el, &key);
                    }
                }
            }
            WindowEvent::RedrawRequested => self.redraw(el),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _el: &ActiveEventLoop) {
        if let Some(g) = &self.gfx {
            g.window.request_redraw();
        }
        let _ = &self.proxy;
    }
}
