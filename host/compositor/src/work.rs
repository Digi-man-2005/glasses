//! WORK-mode state: keeps the capture streams in step with the layout, hands out frames,
//! builds the monitor placements and the overlay, and measures capture-to-display latency.
//! No GPU here (the app uploads what `tick` returns), so it is fully testable.

use crate::capture::{permission_help, CaptureManager, Frame, Permission, SpecState};
use crate::frame::{FrameReport, FrameStats};
use crate::geometry::{EyeSize, Rect};
use crate::gpu_work::{MonitorDraw, OverlayDraw, WorkPlan};
use crate::layer::Layer;
use crate::monitors;
use crate::overlay_render::{self, Notice, Scene};
use crate::screen_burnin::{IdleState, ScreenProtect};
use glassesd::daemon::OverlaySnapshot;
use glassesd::fov::Projection;
use glassesd::worklayout::{SourceSpec, WorkLayout};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

pub use crate::burnin::BurnIn;

pub struct TickOut {
    /// New frames to upload, as (source slot, frame).
    pub uploads: Vec<(usize, Frame)>,
    pub plan: WorkPlan,
    /// A freshly rasterised overlay to upload (None = unchanged since the last tick).
    pub overlay: Option<Layer>,
    /// The overlay no longer exists (nothing to show): drop the texture.
    pub overlay_cleared: bool,
}

pub struct WorkState {
    eye: EyeSize,
    layout: WorkLayout,
    focus: usize,
    fov_h_deg: f32,
    overlay: OverlaySnapshot,
    capture: CaptureManager,
    /// Distinct assigned sources, one GPU slot each (at most 3).
    slots: Vec<SourceSpec>,
    sizes: Vec<Option<(u32, u32)>>,
    burn: BurnIn,
    /// Burn-in protection for the monitors (orbit, static-region dimming, idle policy).
    pub protect: ScreenProtect,
    last_dim_flag: bool,
    last_blank: bool,
    started: Instant,
    overlay_changed_at: Instant,
    overlay_dirty: bool,
    overlay_visible: bool,
    last_labels: Vec<String>,
    last_notice: Option<Notice>,
    latency: FrameStats,
    pending: Vec<Instant>,
    uploads_total: u64,
}

impl WorkState {
    pub fn new(eye: EyeSize, capture: CaptureManager, burn: BurnIn, now: Instant) -> WorkState {
        WorkState {
            eye,
            layout: WorkLayout::preset(glassesd::worklayout::Preset::Single),
            focus: 0,
            fov_h_deg: glassesd::fov::PRODUCTION_H_DEG,
            overlay: OverlaySnapshot { cards: vec![], toasts: vec![], focus: None },
            capture,
            slots: vec![],
            sizes: vec![],
            burn,
            protect: ScreenProtect::new(0.0),
            last_dim_flag: false,
            last_blank: false,
            started: now,
            overlay_changed_at: now,
            overlay_dirty: true,
            overlay_visible: false,
            last_labels: vec![],
            last_notice: None,
            latency: FrameStats::new(240, 60.0),
            pending: vec![],
            uploads_total: 0,
        }
    }

    pub fn set_eye(&mut self, eye: EyeSize) {
        self.eye = eye;
        self.overlay_dirty = true;
    }

    pub fn set_layout(&mut self, l: WorkLayout) {
        self.layout = l;
        self.focus = self.focus.min(self.layout.monitors.len().saturating_sub(1));
        self.assign_slots();
        self.overlay_dirty = true;
    }

    pub fn set_focus(&mut self, i: usize) {
        self.focus = i.min(self.layout.monitors.len().saturating_sub(1));
        self.overlay_dirty = true;
    }

    /// Input happened (ring, button, API): the display is not idle.
    pub fn activity(&mut self, now: Instant) {
        self.protect.idle.input((now - self.started).as_secs_f64());
        self.overlay_dirty |= self.last_dim_flag; // the marker may need to go
    }

    /// Focus mode: pause idle dim/blank (the orbit and static dimming keep working).
    pub fn set_focus_mode(&mut self, on: bool) {
        self.protect.idle.focus_mode = on;
        self.overlay_dirty = true;
    }

    pub fn set_burn_in(&mut self, cfg: crate::screen_burnin::BurnInCfg) {
        self.protect.cfg = cfg;
    }

    /// The anchored GAME view uses the GAME values, everything else the WORK values.
    pub fn set_game(&mut self, game: bool) {
        self.protect.game = game;
    }

    pub fn set_fov(&mut self, h_deg: f32) {
        self.fov_h_deg = h_deg;
    }

    pub fn set_overlay(&mut self, o: OverlaySnapshot) {
        self.overlay = o;
        self.overlay_dirty = true;
    }

    pub fn layout(&self) -> &WorkLayout {
        &self.layout
    }

    pub fn capture(&self) -> &CaptureManager {
        &self.capture
    }

    pub fn capture_mut(&mut self) -> &mut CaptureManager {
        &mut self.capture
    }

    fn assign_slots(&mut self) {
        let chosen = self.layout.chosen_sources();
        // keep existing slot numbers stable for specs that stay
        let mut slots: Vec<SourceSpec> = vec![];
        let mut sizes: Vec<Option<(u32, u32)>> = vec![];
        for s in &chosen {
            slots.push(s.clone());
            sizes.push(self.slots.iter().position(|o| o == s).and_then(|i| self.sizes[i]));
        }
        self.slots = slots;
        self.sizes = sizes;
    }

    fn slot_of(&self, s: &SourceSpec) -> Option<usize> {
        self.slots.iter().position(|o| o == s)
    }

    /// What to tell the user instead of a silent black monitor.
    fn notice(&self) -> Option<Notice> {
        if self.slots.is_empty() {
            return None;
        }
        if self.capture.permission() == Permission::Denied {
            let (title, body) = permission_help(self.capture.backend_name());
            return Some(Notice { title, body });
        }
        for s in &self.slots {
            if let Some(SpecState::Failed(m)) = self.capture.state(s) {
                return Some(Notice { title: format!("Cannot show {s}"), body: m.clone() });
            }
        }
        None
    }

    /// One frame of WORK-mode bookkeeping.
    pub fn tick(&mut self, now: Instant) -> TickOut {
        if self.slots.len() != self.layout.chosen_sources().len() {
            self.assign_slots();
        }
        let chosen: Vec<SourceSpec> = self.slots.clone();
        self.capture.sync(&chosen);

        let mut uploads = Vec::new();
        for (slot, spec) in self.slots.clone().iter().enumerate() {
            if let Some(f) = self.capture.take_frame(spec) {
                self.sizes[slot] = Some((f.w, f.h));
                self.protect.frame(slot, f.w, f.h, &f.bgra, (now - self.started).as_secs_f64());
                self.pending.push(f.captured_at);
                self.uploads_total += 1;
                uploads.push((slot, f));
            }
        }

        // the overlay must change when what is being captured (the indicator) or any notice changes
        let labels = self.capture.capturing_labels();
        let notice = self.notice();
        if labels != self.last_labels || notice != self.last_notice {
            self.last_labels = labels.clone();
            self.last_notice = notice.clone();
            self.overlay_dirty = true;
        }

        // burn-in protection: orbit shift, static-region dim maps, idle factor
        let now_s = (now - self.started).as_secs_f64();
        let prot = self.protect.tick(now_s, self.slots.len());
        let blank = prot.idle_state == IdleState::Blank;
        if blank != self.last_blank || prot.dimming_active != self.last_dim_flag {
            self.last_blank = blank;
            self.last_dim_flag = prot.dimming_active;
            self.overlay_dirty = true;
        }

        // placements
        let proj = Projection::new(self.fov_h_deg, self.eye.w, self.eye.h);
        let mut plan = WorkPlan::default();
        let mut focus_rect = None;
        for (i, m) in self.layout.monitors.iter().enumerate() {
            let Some(slot) = self.slot_of(&m.source) else { continue };
            let Some(size) = self.sizes[slot] else { continue };
            if let Some(p) = monitors::place(m, &proj, self.eye, size) {
                if i == self.focus {
                    focus_rect = Some(p.dest);
                }
                let mut p = p;
                p.dest.x += prot.shift.0; // the whole picture orbits together, the same in both eyes
                p.dest.y += prot.shift.1;
                plan.monitors.push(MonitorDraw { slot, placement: p });
                plan.dimmaps.push(prot.dimmaps.get(slot).cloned().flatten());
            }
        }
        plan.dim = if prot.idle_factor < 0.999 { Some(prot.idle_factor) } else { None };

        let mut overlay = None;
        let mut overlay_cleared = false;
        let anything = prot.dimming_active || !self.overlay.cards.is_empty() || !self.overlay.toasts.is_empty() || !labels.is_empty() || notice.is_some() || (self.layout.monitors.len() > 1 && focus_rect.is_some());
        if self.overlay_dirty {
            self.overlay_dirty = false;
            self.overlay_changed_at = now;
            if anything {
                let outline: Option<Rect> = if self.layout.monitors.len() > 1 { focus_rect } else { None };
                // blank display: only the capture indicator (and the quiet dim marker) stay, nothing else burns in
                let scene = if blank {
                    Scene { cards: &[], focus: None, toasts: &[], capturing: &labels, notice: None, outline: None, dim_indicator: true }
                } else {
                    Scene { cards: &self.overlay.cards, focus: self.overlay.focus.as_deref(), toasts: &self.overlay.toasts, capturing: &labels, notice: notice.as_ref(), outline, dim_indicator: prot.dimming_active }
                };
                overlay = Some(overlay_render::render(&scene, self.eye.w, self.eye.h));
                self.overlay_visible = true;
            } else if self.overlay_visible {
                overlay_cleared = true;
                self.overlay_visible = false;
            }
        }
        if self.overlay_visible {
            let t = (now - self.started).as_secs_f64();
            let idle = (now - self.overlay_changed_at).as_secs_f64();
            plan.overlay = Some(OverlayDraw { shift: self.burn.shift(t), disparity_px: self.layout.overlay_disparity_px, dim: self.burn.dim(idle) * if blank { 1.0 } else { prot.idle_factor } });
        }
        TickOut { uploads, plan, overlay, overlay_cleared }
    }

    /// Call right after the frame was presented: closes the latency measurement for every
    /// captured frame that went to the screen in it.
    pub fn frame_presented(&mut self, now: Instant) {
        for t in self.pending.drain(..) {
            self.latency.record((now.saturating_duration_since(t)).as_secs_f32() * 1000.0);
        }
    }

    pub fn latency(&self) -> Option<FrameReport> {
        self.latency.report()
    }

    /// `report_capture` payload for the daemon.
    pub fn report(&self) -> Value {
        let lat = self.latency().map(|r| json!({"capture_to_present_ms": {"avg": r.avg_ms, "p50": r.p50_ms, "p99": r.p99_ms, "max": r.max_ms}, "samples": r.frames, "frames_uploaded": self.uploads_total, "note": "from the frame arriving in the compositor to the moment it is handed to the display; excludes OS compositing and panel scan-out"}));
        let mut v = self.capture.report(lat);
        v["notice"] = self.notice().map(|n| json!({"title": n.title, "body": n.body})).unwrap_or(Value::Null);
        v["monitors"] = json!(self.layout.monitors.iter().enumerate().map(|(i, m)| json!({"index": i, "source": m.source.to_string(), "scale": m.scale, "focused": i == self.focus})).collect::<Vec<_>>());
        v
    }

    /// Burn-in status for the daemon (`report_burn_in`).
    pub fn burn_in_report(&self, now: Instant) -> Value {
        let now_s = (now - self.started).as_secs_f64();
        let cfg = self.protect.active_cfg();
        let (state, factor) = self.protect.idle.factor(now_s, &cfg);
        let (ox, oy) = crate::screen_burnin::orbit_shift(&cfg, now_s, 135.0);
        json!({
            "enabled": cfg.enabled, "mode": if self.protect.game { "game" } else { "work" },
            "orbit_px": [ox, oy], "idle": state, "idle_factor": factor, "idle_s": self.protect.idle.idle_s(now_s),
            "static_dimmed_pct": (self.protect.dimmed_share() * 100.0).round(), "focus_mode": self.protect.idle.focus_mode,
        })
    }

    /// Seconds the overlay has been unchanged (drives idle dimming).
    pub fn overlay_idle(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.overlay_changed_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::fake::{FakeBackend, FakeControl};
    use crate::capture::ExcludeCtx;
    use crate::monitors::Mapping;
    use glassesd::overlay::{Card, CardStyle};
    use glassesd::worklayout::{Preset, ScaleMode};

    const EYE: EyeSize = EyeSize { w: 960, h: 540 };

    fn state() -> (WorkState, FakeControl, Instant) {
        let (b, c) = FakeBackend::manual();
        let now = Instant::now();
        let mut m = CaptureManager::new(Box::new(b), ExcludeCtx { own_pid: 4242, glasses_displays: vec![FakeControl::display_native_id(1)] });
        m.refresh_every = Duration::ZERO;
        (WorkState::new(EYE, m, BurnIn::default(), now), c, now)
    }

    fn layout_with(preset: Preset, sources: &[SourceSpec]) -> WorkLayout {
        let mut l = WorkLayout::preset(preset);
        for (m, s) in l.monitors.iter_mut().zip(sources) {
            m.source = s.clone();
        }
        l
    }

    fn card(id: &str, body: &str) -> Card {
        Card { id: id.into(), style: CardStyle::Card, title: "T".into(), body: body.into(), image_b64: None, ttl_ms: None, expires_at: None }
    }

    fn started_with_frame() -> (WorkState, FakeControl, Instant) {
        let (mut s, c, now) = state();
        s.set_layout(layout_with(Preset::Single, &[SourceSpec::Display(0)]));
        s.tick(now);
        c.push_frame(0, 640, 360, [60, 60, 60]);
        let out = s.tick(now);
        assert_eq!(out.plan.monitors.len(), 1, "the monitor is placed once a frame has arrived");
        (s, c, now)
    }

    #[test]
    fn the_monitors_orbit_and_the_overlay_marker_is_off_while_nothing_is_dimmed() {
        let (mut s, _c, now) = started_with_frame();
        let at = |s: &mut WorkState, secs: u64| s.tick(now + Duration::from_secs(secs));
        let base = at(&mut s, 1).plan.monitors[0].placement.dest;
        let cfg = crate::screen_burnin::ModeCfg::work();
        for secs in [1u64, 100, 200, 300] {
            let out = at(&mut s, secs);
            let want = crate::screen_burnin::orbit_shift(&cfg, secs as f64, 135.0);
            let first = crate::screen_burnin::orbit_shift(&cfg, 1.0, 135.0);
            let d = out.plan.monitors[0].placement.dest;
            assert_eq!((d.x - base.x, d.y - base.y), (want.0 - first.0, want.1 - first.1), "t={secs}");
        }
        assert!(at(&mut s, 2).plan.dim.is_none() && at(&mut s, 2).plan.dimmaps[0].is_none());
    }

    #[test]
    fn a_static_picture_dims_in_stages_and_the_marker_appears() {
        let (mut s, _c, now) = started_with_frame();
        // no input for a long time, picture never changes (no further frames): static dimming first (10 min)
        let a = s.tick(now + Duration::from_secs(300));
        assert!(a.plan.dimmaps[0].is_none());
        let b = s.tick(now + Duration::from_secs(700));
        let map = b.plan.dimmaps[0].as_ref().expect("static dimming has started");
        assert!(map.iter().all(|d| *d < 1.0 && *d >= 0.87), "first stage ~ midpoint: {}", map[0]);
        let c2 = s.tick(now + Duration::from_secs(2500));
        assert!(c2.plan.dimmaps[0].as_ref().unwrap().iter().all(|d| (*d - 0.75).abs() < 0.01), "WORK floor is 75%");
        assert!(c2.overlay.is_some() || b.overlay.is_some(), "the quiet marker was drawn when dimming began");
    }

    #[test]
    fn idle_needs_no_input_and_no_content_change_and_focus_mode_pauses_it() {
        let (mut s, c, now) = started_with_frame();
        let secs = |n: u64| now + Duration::from_secs(n);
        assert!(s.tick(secs(500)).plan.dim.is_none());
        let dimmed = s.tick(secs(615)).plan.dim.expect("dim after 10 min idle in WORK");
        assert!(dimmed < 1.0 && dimmed > 0.3);
        // input wakes it at once
        s.activity(secs(616));
        assert!(s.tick(secs(616)).plan.dim.is_none());
        // 10 more minutes without input, but the picture changes a lot: still not idle
        let mut t = 616;
        for k in 0..20u8 {
            t += 40;
            c.push_frame(0, 640, 360, [k.wrapping_mul(37), 10, 200u8.wrapping_sub(k * 9)]);
            s.tick(secs(t));
        }
        assert!(s.tick(secs(t)).plan.dim.is_none(), "content change keeps it awake");
        // idle again, then focus mode pauses idle but not static dimming/orbit
        let idle_at = t + 700;
        assert!(s.tick(secs(idle_at)).plan.dim.is_some());
        s.set_focus_mode(true);
        let out = s.tick(secs(idle_at + 1));
        assert!(out.plan.dim.is_none(), "focus mode: no idle dim");
        s.set_focus_mode(false);
        // blank after 30 minutes
        let blank = s.tick(secs(idle_at + 2000));
        assert_eq!(blank.plan.dim, Some(0.0));
    }

    #[test]
    fn a_blank_display_keeps_only_the_capture_indicator() {
        let (mut s, _c, now) = started_with_frame();
        s.set_overlay(OverlaySnapshot { cards: vec![card("a", "hello")], toasts: vec![], focus: None });
        let normal = s.tick(now + Duration::from_secs(1)).overlay.expect("overlay");
        let card_px = |l: &Layer| (0..l.h).step_by(4).any(|y| (l.w / 2..l.w).any(|x| l.get(x, y)[3] > 0 && y > 64));
        assert!(card_px(&normal), "the card is drawn normally");
        let blank = s.tick(now + Duration::from_secs(1900));
        assert_eq!(blank.plan.dim, Some(0.0));
        let l = blank.overlay.expect("the overlay is re-rendered for the blank state");
        assert!(!card_px(&l), "no card burns in while blank");
        let indicator = (0..60).any(|y| (0..200).any(|x| l.get(x, y)[3] > 0));
        assert!(indicator, "the CAPTURING indicator stays: capture continues even when the picture is blank");
        // activity brings everything back
        s.activity(now + Duration::from_secs(1901));
        let back = s.tick(now + Duration::from_secs(1901));
        assert!(back.plan.dim.is_none() && card_px(&back.overlay.expect("overlay re-rendered")));
    }

    #[test]
    fn game_uses_its_own_stronger_values_and_off_disables_everything() {
        let (mut s, _c, now) = started_with_frame();
        s.set_game(true);
        assert!(s.tick(now + Duration::from_secs(320)).plan.dim.is_some(), "GAME dims after 5 minutes");
        s.set_game(false);
        s.activity(now + Duration::from_secs(321));
        assert!(s.tick(now + Duration::from_secs(322)).plan.dim.is_none());
        s.protect.enabled = false;
        let out = s.tick(now + Duration::from_secs(5000));
        assert!(out.plan.dim.is_none() && out.plan.dimmaps[0].is_none());
        let d = out.plan.monitors[0].placement.dest;
        let d0 = s.tick(now + Duration::from_secs(5001)).plan.monitors[0].placement.dest;
        assert_eq!((d.x, d.y), (d0.x, d0.y), "no orbit when off");
    }

    #[test]
    fn an_empty_layout_captures_nothing_and_draws_nothing() {
        let (mut s, c, now) = state();
        let out = s.tick(now);
        assert!(out.uploads.is_empty() && out.plan.monitors.is_empty() && out.plan.overlay.is_none() && out.overlay.is_none());
        assert_eq!(c.counts(), (0, 0, 0), "no listing, no streams");
        assert_eq!(c.permission_queries(), 0);
        assert!(!s.capture().is_capturing());
    }

    #[test]
    fn assigning_a_source_captures_it_and_places_a_monitor_when_a_frame_arrives() {
        let (mut s, c, now) = state();
        s.set_layout(layout_with(Preset::Single, &[SourceSpec::Display(0)]));
        let out = s.tick(now);
        assert_eq!(c.counts().1, 1, "the chosen display is captured");
        assert!(out.plan.monitors.is_empty(), "no frame yet: nothing to place");
        // the capture indicator is already up (a stream is live)
        assert!(out.overlay.is_some());
        c.push_frame(0, 1920, 1080, [10, 20, 30]);
        let out = s.tick(now);
        assert_eq!(out.uploads.len(), 1);
        assert_eq!((out.uploads[0].1.w, out.uploads[0].1.h), (1920, 1080));
        assert_eq!(out.plan.monitors.len(), 1);
        assert_eq!(out.plan.monitors[0].placement.mapping, Mapping::Scaled);
        // the monitor stays on screen on later ticks even without a new frame (size is remembered)
        let out = s.tick(now);
        assert!(out.uploads.is_empty() && out.plan.monitors.len() == 1);
    }

    #[test]
    fn one_source_on_two_monitors_is_captured_once_and_shared() {
        let (mut s, c, now) = state();
        s.set_layout(layout_with(Preset::Two, &[SourceSpec::Display(0), SourceSpec::Display(0)]));
        s.tick(now);
        assert_eq!(c.counts().1, 1);
        c.push_frame(0, 800, 450, [1, 2, 3]);
        let out = s.tick(now);
        assert_eq!(out.uploads.len(), 1, "one upload feeds both monitors");
        assert_eq!(out.plan.monitors.len(), 2);
        assert_eq!(out.plan.monitors[0].slot, out.plan.monitors[1].slot);
    }

    #[test]
    fn layout_presets_switch_live_and_keep_sources_flowing() {
        let (mut s, c, now) = state();
        s.set_layout(layout_with(Preset::Single, &[SourceSpec::Display(0)]));
        s.tick(now);
        c.push_frame(0, 800, 450, [1, 2, 3]);
        s.tick(now);
        let l = s.layout().with_preset_keeping_assignments(Preset::Three);
        s.set_layout(l);
        let out = s.tick(now);
        assert_eq!(c.counts().1, 1, "switching preset does not restart the capture");
        assert_eq!(out.plan.monitors.len(), 1, "only the assigned monitor shows content");
        let centre_before = out.plan.monitors[0].placement.dest;
        assert!(centre_before.x < 480, "monitor 0 of the three-preset is the left one");
    }

    #[test]
    fn removing_the_assignment_stops_capture_and_the_indicator_goes_away() {
        let (mut s, c, now) = state();
        s.set_layout(layout_with(Preset::Single, &[SourceSpec::Display(0)]));
        s.tick(now);
        c.push_frame(0, 400, 300, [5, 5, 5]);
        s.tick(now);
        assert!(s.capture().is_capturing());
        s.set_layout(layout_with(Preset::Single, &[]));
        let out = s.tick(now);
        assert!(!s.capture().is_capturing());
        assert_eq!(c.counts().2, 1, "stream stopped");
        assert!(out.overlay_cleared, "nothing left to show: overlay dropped");
        assert!(out.plan.monitors.is_empty() && out.plan.overlay.is_none());
    }

    #[test]
    fn the_capture_indicator_is_always_in_the_overlay_while_capturing() {
        let (mut s, _c, now) = state();
        s.set_layout(layout_with(Preset::Single, &[SourceSpec::Display(0)]));
        let out = s.tick(now);
        let layer = out.overlay.expect("overlay with the indicator");
        // red dot + label top-left
        let lit = (0..80).flat_map(|y| (0..400).map(move |x| (x, y))).filter(|&(x, y)| layer.get(x, y)[3] > 0).count();
        assert!(lit > 1000, "indicator pixels: {lit}");
        assert_eq!(s.report()["active"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn missing_permission_shows_a_notice_and_never_a_silent_black_monitor() {
        let (mut s, c, now) = state();
        c.set_permission(Permission::Denied);
        s.set_layout(layout_with(Preset::Single, &[SourceSpec::Display(0)]));
        let out = s.tick(now);
        assert_eq!(c.counts().1, 0, "nothing captured");
        assert!(out.plan.monitors.is_empty());
        let layer = out.overlay.expect("the notice is drawn");
        assert!(!layer.is_empty());
        let r = s.report();
        assert_eq!(r["permission"], "denied");
        assert!(r["notice"]["title"].as_str().unwrap().contains("permission"));
        // no capture indicator: we are not capturing anything
        assert!(r["active"].as_array().unwrap().is_empty());
        // granting recovers by itself
        c.set_permission(Permission::Granted);
        s.tick(now);
        assert!(s.capture().is_capturing());
        assert!(s.report()["notice"].is_null());
    }

    #[test]
    fn an_unavailable_source_is_explained_on_screen() {
        let (mut s, _c, now) = state();
        s.set_layout(layout_with(Preset::Single, &[SourceSpec::Window("no such app".into())]));
        s.tick(now);
        let n = s.report()["notice"].clone();
        assert!(n["title"].as_str().unwrap().contains("no such app"), "{n}");
        assert!(n["body"].as_str().unwrap().contains("no such app"));
    }

    #[test]
    fn the_glasses_display_is_refused_with_an_on_screen_reason() {
        let (mut s, c, now) = state();
        s.set_layout(layout_with(Preset::Single, &[SourceSpec::Display(1)]));
        s.tick(now);
        assert_eq!(c.counts().1, 0);
        assert!(s.report()["notice"]["body"].as_str().unwrap().contains("glasses"));
    }

    #[test]
    fn focus_outline_only_appears_with_several_monitors() {
        let (mut s, c, now) = state();
        s.set_layout(layout_with(Preset::Single, &[SourceSpec::Display(0)]));
        s.tick(now);
        c.push_frame(0, 800, 450, [9, 9, 9]);
        s.tick(now);
        s.set_focus(0);
        let single = s.tick(now).overlay.unwrap();
        let l = s.layout().with_preset_keeping_assignments(Preset::Two);
        s.set_layout(l);
        s.set_focus(0);
        let two = s.tick(now).overlay.unwrap();
        assert!(single != two, "outline drawn only in multi-monitor layouts");
        s.set_focus(1);
        // monitor 1 has no source, so it has no placement and therefore no outline
        let moved = s.tick(now).overlay.unwrap();
        assert!(moved != two, "focus change re-rasterises the overlay");
    }

    #[test]
    fn cards_flow_into_the_overlay_and_updates_are_immediate() {
        let (mut s, _c, now) = state();
        // the fonts load once per process (slow in a debug build): do that before timing anything
        let _warm = overlay_render::render(&Scene { cards: &[card("w", "warm up")], focus: None, toasts: &[], capturing: &[], notice: None, outline: None, dim_indicator: false }, 320, 200);
        s.set_overlay(OverlaySnapshot { cards: vec![card("a", "hello **world**")], toasts: vec![], focus: Some("a".into()) });
        let t0 = Instant::now();
        let out = s.tick(now);
        let layer = out.overlay.expect("rasterised on the very next tick");
        assert!(!layer.is_empty());
        assert!(t0.elapsed() < Duration::from_millis(50), "card raster took {:?}", t0.elapsed());
        assert!(s.tick(now).overlay.is_none(), "unchanged overlay is not re-rasterised");
        s.set_overlay(OverlaySnapshot { cards: vec![card("a", "changed")], toasts: vec![], focus: Some("a".into()) });
        assert!(s.tick(now).overlay.is_some());
        s.set_overlay(OverlaySnapshot { cards: vec![], toasts: vec![], focus: None });
        let gone = s.tick(now);
        assert!(gone.overlay_cleared && gone.plan.overlay.is_none());
    }

    #[test]
    fn burn_in_protection_shifts_slowly_and_dims_static_overlay_after_idle() {
        let (mut s, _c, now) = state();
        s.set_overlay(OverlaySnapshot { cards: vec![card("a", "static")], toasts: vec![], focus: None });
        let first = s.tick(now);
        let o0 = first.plan.overlay.unwrap();
        assert_eq!((o0.shift, o0.dim), ((0, 0), 1.0));
        // a minute and a half later the overlay has moved one orbit step and is dimming
        let later = now + Duration::from_secs(95);
        let o1 = s.tick(later).plan.overlay.unwrap();
        assert_eq!(o1.shift, (2, 0), "orbit step after 90 s");
        assert!(o1.dim < 1.0 && o1.dim >= 0.45, "dimmed after idle: {}", o1.dim);
        // new content undims at once
        s.set_overlay(OverlaySnapshot { cards: vec![card("a", "fresh")], toasts: vec![], focus: None });
        let o2 = s.tick(later).plan.overlay.unwrap();
        assert_eq!(o2.dim, 1.0);
        // disparity comes from the layout
        assert_eq!(o2.disparity_px, 2);
    }

    #[test]
    fn latency_is_measured_from_arrival_to_presentation() {
        let (mut s, c, now) = state();
        s.set_layout(layout_with(Preset::Single, &[SourceSpec::Display(0)]));
        s.tick(now);
        assert!(s.latency().is_none() && s.report()["latency"].is_null());
        c.push_frame(0, 400, 300, [1, 1, 1]);
        std::thread::sleep(Duration::from_millis(12));
        s.tick(now);
        s.frame_presented(Instant::now());
        let l = s.latency().unwrap();
        assert_eq!(l.frames, 1);
        assert!(l.avg_ms >= 10.0 && l.avg_ms < 500.0, "{}", l.avg_ms);
        let rep = s.report();
        assert!(rep["latency"]["capture_to_present_ms"]["p99"].as_f64().unwrap() >= 10.0);
        assert_eq!(rep["latency"]["frames_uploaded"], 1);
        assert!(rep["latency"]["note"].as_str().unwrap().contains("excludes"));
        // a presented frame with no new capture adds no sample
        s.frame_presented(Instant::now());
        assert_eq!(s.latency().unwrap().frames, 1);
    }

    #[test]
    fn one_to_one_and_pan_change_the_placement() {
        let (mut s, c, now) = state();
        let mut l = layout_with(Preset::Single, &[SourceSpec::Display(0)]);
        l.monitors[0].scale = ScaleMode::OneToOne;
        s.set_layout(l);
        s.tick(now);
        c.push_frame(0, 1920, 1080, [1, 1, 1]);
        let p = s.tick(now).plan.monitors[0].placement;
        assert_eq!(p.mapping, Mapping::OneToOne);
        assert_eq!(p.crop.w, p.dest.w, "1:1 crops rather than scales");
        let mut l2 = s.layout().clone();
        l2.monitors[0].pan_x = 50;
        s.set_layout(l2);
        let q = s.tick(now).plan.monitors[0].placement;
        assert_eq!(q.crop.x, p.crop.x + 50);
    }
}
