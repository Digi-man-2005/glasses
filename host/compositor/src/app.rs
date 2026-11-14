//! The compositor window: borderless full-screen on a chosen display, or a normal preview
//! window showing both eyes side by side. Follows glassesd over its local API.

use crate::burnin::BurnIn;
use crate::capture::{self, CaptureManager, ExcludeCtx};
use crate::client::{self, ClientEvent, ClientHandle};
use crate::frame::FrameStats;
use crate::geometry::{fit_rect, Eye, EyeSize, Layout};
use crate::gpu::{GpuContext, Presenter, Renderer};
use crate::gpu_work::WorkRenderer;
use crate::keys::{key_action, KeyAction};
use crate::optics::Optics;
use crate::patterns::{self, Image, Params};
use crate::work::WorkState;
use glasses_proto::EyeOffsets;
use glassesd::daemon::{CalibView, CompositorCmd};
use glassesd::mode::RendererPath;
use glassesd::pattern::Pattern;
use glassesd::worklayout::{Preset, ScaleMode, SourceSpec, WorkLayout};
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
    /// Synthetic displays/windows instead of real capture (demos, tests, Linux until M6).
    pub fake_capture: bool,
    /// Without a daemon: show this source on monitor 0 (with --preset / --one-to-one).
    pub source: Option<SourceSpec>,
    pub preset: Option<Preset>,
    pub one_to_one: bool,
    pub no_burn_in: bool,
    /// Override the panel horizontal FOV (degrees) when running without a daemon.
    pub fov_h_deg: Option<f32>,
    pub request_permission: bool,
    pub open_permission_settings: bool,
    /// Allowance for panel scan-out added to the prediction horizon, ms (a guess to tune on hardware).
    pub anchor_scanout_ms: f32,
    /// Short head-motion prediction to scan-out in the anchored view.
    pub anchor_predict: bool,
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
    work: WorkRenderer,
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
    state: WorkState,
    work_mode: bool,
    /// When the latest overlay update arrived (for the card-update latency).
    card_pending: Option<Instant>,
    card_latency: FrameStats,
    last_capture_report: Instant,
    orient: crate::anchor::OrientCell,
    /// Daemon-arrival time of the orientation the current frame was drawn with.
    anchor_sample_us: Option<u64>,
    anchor_stats: crate::anchor::AnchorStats,
    last_anchor_report: Instant,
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
        if let Some(h) = opts.fov_h_deg {
            content.fov_h_deg = h;
        }
        if opts.no_daemon {
            // local layout from the command line (the daemon owns this when connected)
            let mut l = WorkLayout::preset(opts.preset.unwrap_or(Preset::Single));
            if let Some(src) = &opts.source {
                l.monitors[0].source = src.clone();
            }
            if opts.one_to_one {
                l.monitors.iter_mut().for_each(|m| m.scale = ScaleMode::OneToOne);
            }
            content.layout = l;
        }
        let backend: Box<dyn capture::CaptureBackend> = if opts.fake_capture { Box::new(capture::fake::FakeBackend::live().0) } else { capture::platform_backend(std::process::id()) };
        let now = Instant::now();
        let mut state = WorkState::new(eye, CaptureManager::new(backend, ExcludeCtx { own_pid: std::process::id(), glasses_displays: vec![] }), if opts.no_burn_in { BurnIn::off() } else { BurnIn::default() }, now);
        state.protect.enabled = !opts.no_burn_in;
        state.set_fov(content.fov_h_deg);
        state.set_layout(content.layout.clone());
        let orient = crate::anchor::OrientCell::default();
        let client = (!opts.no_daemon).then(|| {
            let p = proxy.clone();
            client::spawn(opts.port, opts.token_file.clone().unwrap_or_else(client::token_path), orient.clone(), move |e| {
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
            state,
            work_mode: false,
            card_pending: None,
            card_latency: FrameStats::new(120, 60.0),
            last_capture_report: now,
            orient,
            anchor_sample_us: None,
            anchor_stats: crate::anchor::AnchorStats::new(),
            last_anchor_report: now,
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
            // the display we draw on is the glasses' display: it must never be captured
            let (p, sz) = (m.position(), m.size());
            self.state.capture_mut().note_glasses_display(p.x, p.y, sz.width, sz.height);
            if let Some(id) = native_display_id(&m) {
                tracing::info!(display_id = id, "this display is excluded from capture (feedback loop)");
                self.state.capture_mut().exclude_ctx_mut().glasses_displays.push(id);
            }
            hz = hz.or(m.refresh_rate_millihertz().map(|mh| mh as f32 / 1000.0));
            attrs = attrs.with_decorations(false).with_fullscreen(Some(Fullscreen::Borderless(Some(m))));
        }
        if let Some(h) = hz {
            self.stats.set_target_hz(h);
        }
        let window = Arc::new(el.create_window(attrs).map_err(|e| e.to_string())?);
        protect_window_from_capture(&window);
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
        let work = WorkRenderer::new(ctx.device.clone(), ctx.queue.clone(), self.eye);
        let presenter = Presenter::new(&ctx.device, format);
        tracing::info!("surface {:?} {}x{} Fifo (vsync)", format, config.width, config.height);
        Ok(Gfx { window, surface, config, ctx, renderer, work, presenter })
    }

    fn rebuild_renderer(&mut self) {
        let (eye, layout, optics) = (self.eye, self.layout(), self.optics());
        if let Some(g) = &mut self.gfx {
            g.renderer = Renderer::new(g.ctx.device.clone(), g.ctx.queue.clone(), eye, layout, optics);
            g.work = WorkRenderer::new(g.ctx.device.clone(), g.ctx.queue.clone(), eye);
        }
        self.state.set_eye(eye);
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
                self.state.set_fov(self.opts.fov_h_deg.unwrap_or(self.content.fov_h_deg));
                self.state.set_layout(self.content.layout.clone());
                self.state.set_focus(self.content.focus);
                self.state.set_overlay(state.overlay);
                self.state.set_burn_in(state.burn_in);
                self.state.set_focus_mode(state.focus_mode);
                self.state.set_game(self.content.renderer == RendererPath::Anchored);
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
                self.state.set_game(path == RendererPath::Anchored); // the anchored GAME view uses the GAME burn-in values
                self.images_dirty = true;
            }
            CompositorCmd::BurnIn(cfg) => self.state.set_burn_in(cfg),
            CompositorCmd::FocusMode { on } => self.state.set_focus_mode(on),
            CompositorCmd::Activity => self.state.activity(Instant::now()),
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
                self.content.fov_h_deg = self.opts.fov_h_deg.unwrap_or(h_deg);
                self.state.set_fov(self.content.fov_h_deg);
            }
            CompositorCmd::Layout(l) => {
                self.content.focus = self.content.focus.min(l.monitors.len().saturating_sub(1));
                self.content.layout = l.clone();
                self.state.set_layout(l);
            }
            CompositorCmd::FocusMonitor { index } => {
                self.content.focus = index as usize;
                self.state.set_focus(index as usize);
            }
            CompositorCmd::Overlay(o) => {
                self.card_pending = Some(Instant::now());
                self.state.set_overlay(o);
            }
            CompositorCmd::Recentre | CompositorCmd::Orientation(_) => {}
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

    // ─────────── WORK mode ───────────

    fn work_frame(&mut self, now: Instant) {
        let mut out = self.state.tick(now);
        let anchored = self.content.renderer == RendererPath::Anchored;
        let Some(g) = &mut self.gfx else { return };
        for (slot, f) in &out.uploads {
            g.work.upload_source(*slot, f.w, f.h, &f.bgra);
        }
        if let Some(l) = &out.overlay {
            g.work.set_overlay(l);
        }
        if out.overlay_cleared {
            g.work.clear_overlay();
        }
        if anchored {
            // The newest orientation at the last possible moment: after the uploads, right before the
            // draw is built and submitted, predicted forward to when this frame will be scanned out.
            let interval = 1.0 / self.stats.target_hz().max(1.0);
            let remaining = (interval - now.elapsed().as_secs_f32()).clamp(0.0, interval);
            let to_scanout = remaining + self.opts.anchor_scanout_ms.max(0.0) / 1000.0;
            let (latest, prev) = self.orient.latest();
            let at = Instant::now();
            let q = crate::anchor::orientation_for_draw(latest, prev, at, to_scanout, self.opts.anchor_predict);
            self.anchor_stats.frames += 1;
            match (q, out.plan.monitors.first()) {
                (Some(q), Some(m)) => {
                    out.plan.anchor = Some(crate::anchor::params(q, self.eye, self.content.fov_h_deg, m.placement.dest));
                    if let Some(l) = latest {
                        self.anchor_sample_us = Some(l.t_us);
                        let age = at.saturating_duration_since(l.seen).as_secs_f32();
                        let predicted = self.opts.anchor_predict && prev.is_some() && age <= crate::anchor::STALE_S;
                        let ahead = if predicted { (age + to_scanout).min(crate::anchor::MAX_PREDICT_S) * 1000.0 } else { 0.0 };
                        self.anchor_stats.predicted_ms.record(ahead);
                    }
                }
                (None, Some(m)) => {
                    // no orientation yet: show the screen where WORK would
                    self.anchor_stats.frames_without_orientation += 1;
                    out.plan.anchor = Some(crate::anchor::params(glassesd::imu::Quat::IDENTITY, self.eye, self.content.fov_h_deg, m.placement.dest));
                    self.anchor_sample_us = None;
                }
                _ => {}
            }
        } else {
            self.anchor_sample_us = None;
        }
        g.work.draw(&g.renderer, &out.plan);
    }

    /// Anchored mode: head-motion latency of the frame just handed to the display, and a report
    /// to the daemon once a second.
    fn anchor_frame_done(&mut self) {
        if self.content.renderer != RendererPath::Anchored {
            return;
        }
        if let Some(t) = self.anchor_sample_us.take() {
            self.anchor_stats.head_motion.record(crate::anchor::now_unix_us().saturating_sub(t) as f32 / 1000.0);
        }
        if self.last_anchor_report.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_anchor_report = Instant::now();
        let lat = |r: Option<crate::anchor::LatReport>| r.map(|r| json!({"p50": r.p50_ms, "p95": r.p95_ms, "max": r.max_ms, "n": r.n}));
        let head = lat(self.anchor_stats.head_motion.report());
        if let Some(h) = &head {
            let (p95, max) = (h["p95"].as_f64().unwrap_or(0.0), h["max"].as_f64().unwrap_or(0.0));
            if p95 >= glassesd::daemon::HEAD_MOTION_BUDGET_MS as f64 {
                tracing::warn!("head-motion latency p95 {p95:.1} ms is over the {} ms budget (max {max:.1} ms)", glassesd::daemon::HEAD_MOTION_BUDGET_MS);
            } else {
                tracing::info!("head-motion latency p95 {p95:.1} ms (budget {} ms), max {max:.1} ms", glassesd::daemon::HEAD_MOTION_BUDGET_MS);
            }
        }
        let content = self.state.latency().map(|r| json!({"p50": r.p50_ms, "p99": r.p99_ms, "max": r.max_ms, "avg": r.avg_ms, "note": "captured frame arriving in the compositor -> handed to the display; excludes OS capture delivery and panel scan-out"}));
        if let Some(c) = &self.client {
            c.call("report_anchor", json!({
                "head_motion_ms": head,
                "content_ms": content,
                "predicted_ahead_ms": lat(self.anchor_stats.predicted_ms.report()),
                "transport_ms": lat(self.orient.link_stats().0),
                "sample_interval_ms": lat(self.orient.link_stats().1),
                "frames": self.anchor_stats.frames,
                "frames_without_orientation": self.anchor_stats.frames_without_orientation,
                "predict": self.opts.anchor_predict,
                "scanout_allowance_ms": self.opts.anchor_scanout_ms,
                "note": "head_motion_ms: orientation sample received by the daemon -> frame handed to the display (software only; sensor and panel scan-out excluded). It includes up to one sample interval of waiting for the next sample (sample_interval_ms) and the daemon->compositor hop (transport_ms).",
            }));
        }
    }

    /// Acquire the next swapchain image (None = skip this frame).
    fn acquire(g: &mut Gfx) -> Option<wgpu::SurfaceTexture> {
        match g.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => Some(f),
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                g.surface.configure(&g.ctx.device, &g.config);
                Some(f)
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => None,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                g.surface.configure(&g.ctx.device, &g.config);
                None
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                tracing::error!("surface validation error");
                None
            }
        }
    }

    fn report_capture(&self) {
        let Some(c) = &self.client else { return };
        let mut v = self.state.report();
        if let Some(r) = self.card_latency.report() {
            v["card_update_ms"] = json!({"avg": r.avg_ms, "p50": r.p50_ms, "p99": r.p99_ms, "max": r.max_ms, "samples": r.frames, "note": "overlay update received -> frame handed to the display"});
        }
        c.call("report_capture", v);
        if let Some(l) = self.state.latency() {
            tracing::info!("capture-to-present latency: avg {:.1} ms, p99 {:.1} ms, max {:.1} ms ({} frames)", l.avg_ms, l.p99_ms, l.max_ms, l.frames);
        }
    }

    /// Without a daemon the layout is edited locally; with one, the daemon owns it.
    fn local_layout_edit(&mut self, f: impl FnOnce(&mut WorkLayout)) {
        let mut l = self.content.layout.clone();
        f(&mut l);
        l.preset = l.preset.filter(|p| *p == Preset::from_count(l.monitors.len()));
        self.content.layout = l.clone();
        self.state.set_layout(l);
    }

    // ─────────── input ───────────

    fn on_key(&mut self, el: &ActiveEventLoop, key: &winit::keyboard::Key) {
        self.state.activity(Instant::now()); // a person is at the keyboard
        let calibrating = self.content.calibration.is_some();
        let Some(a) = key_action(key, self.mods.shift_key(), calibrating, self.content.pattern.is_some()) else { return };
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
            KeyAction::NextLayout => {
                if self.client.is_some() {
                    call(&self.client, "next_layout", json!({}));
                } else {
                    let cur = self.content.layout.preset.unwrap_or_else(|| Preset::from_count(self.content.layout.monitors.len()));
                    let next = self.content.layout.with_preset_keeping_assignments(cur.next());
                    self.content.layout = next.clone();
                    self.state.set_layout(next);
                }
            }
            KeyAction::FocusPrev | KeyAction::FocusNext => {
                let n = self.content.layout.monitors.len().max(1);
                let cur = self.content.focus;
                let next = if a == KeyAction::FocusNext { (cur + 1) % n } else { (cur + n - 1) % n };
                if self.client.is_some() {
                    call(&self.client, "set_focus", json!({"monitor": next}));
                } else {
                    self.content.focus = next;
                    self.state.set_focus(next);
                }
            }
            KeyAction::ToggleScale => {
                let i = self.content.focus;
                let mode = match self.content.layout.monitors.get(i).map(|m| m.scale) {
                    Some(ScaleMode::OneToOne) => ScaleMode::Fit,
                    _ => ScaleMode::OneToOne,
                };
                tracing::info!(monitor = i, ?mode, "scale mode");
                if self.client.is_some() {
                    call(&self.client, "set_scale_mode", json!({"monitor": i, "mode": mode}));
                } else {
                    self.local_layout_edit(|l| {
                        if let Some(m) = l.monitors.get_mut(i) {
                            m.scale = mode;
                        }
                    });
                }
            }
            KeyAction::Pan(dx, dy) => {
                let i = self.content.focus;
                if self.client.is_some() {
                    call(&self.client, "pan_monitor", json!({"monitor": i, "dx": dx, "dy": dy}));
                } else {
                    self.local_layout_edit(|l| {
                        if let Some(m) = l.monitors.get_mut(i) {
                            m.pan_x += dx;
                            m.pan_y += dy;
                        }
                    });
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
        self.work_mode = !self.stepped_out() && self.content.calibration.is_none() && self.content.pattern.is_none();
        // Anchored: take the swapchain image BEFORE sampling the orientation, so any wait for the
        // display (vsync) happens before the newest sample is read, not between sample and present.
        let mut early: Option<wgpu::SurfaceTexture> = None;
        if self.work_mode && self.content.renderer == RendererPath::Anchored {
            early = match self.gfx.as_mut().and_then(Self::acquire) {
                Some(f) => Some(f),
                None => return,
            };
        }
        if self.work_mode {
            self.work_frame(now);
        } else {
            self.refresh_images();
        }
        let (layout, offsets, software) = (self.layout(), self.content.offsets.clone(), self.content.software_offsets);
        let preview = self.opts.preview;
        let Some(g) = &mut self.gfx else { return };
        g.renderer.compose(layout, &offsets, software);
        let frame = match early.take().or_else(|| Self::acquire(g)) {
            Some(f) => f,
            None => return,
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
        self.anchor_frame_done();
        let shown = Instant::now();
        self.state.frame_presented(shown);
        if let Some(t) = self.card_pending.take() {
            self.card_latency.record((shown - t).as_secs_f32() * 1000.0);
        }

        if self.last_report.elapsed() >= Duration::from_secs(2) {
            self.last_report = Instant::now();
            if let Some(r) = self.stats.report() {
                tracing::info!("frame stats: avg {:.2} ms, p99 {:.2} ms, max {:.2} ms, missed {} of {} ({:.1} fps)", r.avg_ms, r.p99_ms, r.max_ms, r.missed, r.frames, r.fps);
                if let Some(c) = &self.client {
                    c.call("report_frame_stats", json!({"frames": r.frames, "avg_ms": r.avg_ms, "p50_ms": r.p50_ms, "p99_ms": r.p99_ms, "max_ms": r.max_ms, "missed": r.missed, "fps": r.fps, "target_hz": self.stats.target_hz(), "window": if preview { "preview" } else { "fullscreen" }}));
                }
            }
        }
        if self.last_capture_report.elapsed() >= Duration::from_secs(2) {
            self.last_capture_report = Instant::now();
            self.report_capture();
            if let Some(c) = &self.client {
                c.call("report_burn_in", self.state.burn_in_report(Instant::now()));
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
                    if let Some(KeyAction::Nudge(..)) = key_action(&key, self.mods.shift_key(), true, false) {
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

/// The OS display id of a winit monitor, in the capture backend's id space.
fn native_display_id(m: &winit::monitor::MonitorHandle) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::MonitorHandleExtMacOS;
        Some(m.native_id() as u64)
    }
    #[cfg(target_os = "windows")]
    {
        use winit::platform::windows::MonitorHandleExtWindows;
        Some(m.hmonitor() as usize as u64)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = m;
        None
    }
}

/// Windows Graphics Capture cannot exclude windows from a display capture, so our own window
/// opts out of capture (otherwise a captured display would contain the preview of itself).
/// macOS excludes our windows in the capture filter instead.
fn protect_window_from_capture(window: &Window) {
    #[cfg(target_os = "windows")]
    {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(h) = window.window_handle() {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                if let Err(e) = capture::exclude_hwnd_from_capture(w.hwnd.get()) {
                    tracing::warn!("could not exclude the compositor window from capture: {e}");
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
    }
}
