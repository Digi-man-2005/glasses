//! Headless renders of WORK mode (README screenshots, tests): the same WorkState, WorkRenderer
//! and overlay as the window, fed with the fake capture backend instead of a real display.
//! Frames exist only in memory; the output image is the composed eye pair.

use crate::capture::fake::{demo_frame, FakeBackend};
use crate::capture::{CaptureManager, ExcludeCtx};
use crate::geometry::{EyeSize, Layout};
use crate::gpu::{GpuContext, Renderer};
use crate::gpu_work::WorkRenderer;
use crate::optics::Optics;
use crate::patterns::Image;
use crate::work::{BurnIn, WorkState};
use glasses_proto::EyeOffsets;
use glassesd::daemon::OverlaySnapshot;
use glassesd::overlay::{Card, CardStyle, Toast};
use glassesd::worklayout::{Preset, ScaleMode, SourceSpec, WorkLayout};
use std::time::Instant;

pub struct ShotOpts {
    pub eye: EyeSize,
    pub preset: Preset,
    /// One per monitor (missing = none).
    pub sources: Vec<SourceSpec>,
    pub one_to_one: bool,
    pub demo_cards: bool,
    pub fov_h_deg: f32,
    pub optics: Optics,
    pub focus: usize,
    /// Fake-desktop animation time (moves the cursor).
    pub t: f32,
    /// Simulate a missing Screen Recording permission (shows the on-screen notice).
    pub permission_denied: bool,
}

impl Default for ShotOpts {
    fn default() -> Self {
        ShotOpts { eye: EyeSize { w: 1920, h: 1080 }, preset: Preset::Single, sources: vec![SourceSpec::Display(0)], one_to_one: false, demo_cards: false, fov_h_deg: glassesd::fov::PRODUCTION_H_DEG, optics: Optics::default(), focus: 0, t: 1.0, permission_denied: false }
    }
}

pub fn demo_overlay() -> OverlaySnapshot {
    let card = |id: &str, title: &str, body: &str| Card { id: id.into(), style: CardStyle::Card, title: title.into(), body: body.into(), image_b64: None, ttl_ms: None, expires_at: None };
    OverlaySnapshot {
        cards: vec![
            card("c1", "Build finished", "All **93 tests** pass.\n\n- `cargo test` ok\n- *clippy* clean\n- firmware builds"),
            Card { id: "tick".into(), style: CardStyle::Strip, title: String::new(), body: "AAPL 191.20 ▲ 0.8%   MSFT 402.10 ▼ 0.3%   NVDA 131.55 ▲ 2.1%   BTC 67,210 ▼ 1.2%".into(), image_b64: None, ttl_ms: None, expires_at: None },
            card("c2", "Assistant", "The slow query is the join on `orders`.\n\nAdd an index: `CREATE INDEX ON orders (user_id);`"),
        ],
        toasts: vec![Toast { id: "t1".into(), text: "Copied to clipboard".into(), expires_at: 0 }],
        focus: Some("c2".into()),
    }
}

/// Render one composed frame (left eye | right eye) of the WORK scene.
pub fn render_work(c: &GpuContext, o: &ShotOpts) -> Result<Image, String> {
    let (backend, ctl) = FakeBackend::manual();
    // a simulated missing permission is shown with the macOS wording
    let backend = if o.permission_denied { backend.named("macos") } else { backend };
    let now = Instant::now();
    let mut state = WorkState::new(o.eye, CaptureManager::new(Box::new(backend), ExcludeCtx { own_pid: 1, glasses_displays: vec![] }), BurnIn::off(), now);
    if o.permission_denied {
        ctl.set_permission(crate::capture::Permission::Denied);
    }
    state.set_fov(o.fov_h_deg);
    let mut layout = WorkLayout::preset(o.preset);
    for (m, s) in layout.monitors.iter_mut().zip(&o.sources) {
        m.source = s.clone();
    }
    if o.one_to_one {
        layout.monitors.iter_mut().for_each(|m| m.scale = ScaleMode::OneToOne);
    }
    state.set_layout(layout);
    state.set_focus(o.focus);
    if o.demo_cards {
        state.set_overlay(demo_overlay());
    }
    let first = state.tick(now); // starts the chosen streams (and nothing else) and builds the overlay
    let mut cache: Vec<Option<Image>> = vec![None; 8];
    for n in 0..8 {
        let Some(info) = ctl.started_info(n) else { break };
        let img = demo_frame(&info, o.t, &mut cache[n]);
        ctl.push_image(n, &img);
    }
    let out = state.tick(now);

    let mut r = Renderer::new(c.device.clone(), c.queue.clone(), o.eye, Layout::Sbs, o.optics.clone());
    let mut w = WorkRenderer::new(c.device.clone(), c.queue.clone(), o.eye);
    for (slot, f) in &out.uploads {
        w.upload_source(*slot, f.w, f.h, &f.bgra);
    }
    // the second tick reports an unchanged overlay as None: use the one built on the first
    if let Some(l) = out.overlay.as_ref().or(first.overlay.as_ref()) {
        w.set_overlay(l);
    }
    w.draw(&r, &out.plan);
    r.compose(Layout::Sbs, &EyeOffsets::ZERO, true);
    r.read_frame()
}
