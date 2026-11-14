//! Screen capture behind a trait. Privacy rules enforced here, once, for every platform:
//!
//! - only sources the user assigned to a virtual monitor are ever captured (no assignment,
//!   no capture, no OS permission prompt);
//! - the glasses' own display and the compositor's own windows are never captured
//!   (that would be a feedback loop);
//! - frames live in memory only: nothing in this module writes to disk (a test enforces it).

pub mod fake;
pub mod pixels;
pub mod portal;
mod resolve;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(all(target_os = "linux", feature = "linux-capture"))]
mod linux;

pub use resolve::{apply_exclusions, resolve, ExcludeCtx, ExcludeReason, ResolveError};

use glassesd::worklayout::SourceSpec;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceKind {
    Display,
    Window,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInfo {
    /// Backend-native id (CGDirectDisplayID / CGWindowID on macOS, a monitor or window handle on Windows).
    pub native_id: u64,
    pub kind: SourceKind,
    /// Position in the backend's list of this kind (displays: 0 = primary).
    pub index: usize,
    pub title: String,
    pub app: String,
    pub owner_pid: u32,
    /// Size in pixels.
    pub width: u32,
    pub height: u32,
    pub excluded: Option<ExcludeReason>,
}

impl SourceInfo {
    pub fn label(&self) -> String {
        match self.kind {
            SourceKind::Display => format!("display:{}", self.index),
            SourceKind::Window => format!("window:{}", if self.title.is_empty() { &self.app } else { &self.title }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Granted,
    Denied,
    /// The platform has no such permission, or it cannot be queried.
    Unknown,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum CaptureError {
    #[error("screen capture permission is missing")]
    PermissionDenied,
    #[error("{0}")]
    NotFound(String),
    #[error("screen capture is not supported here: {0}")]
    Unsupported(String),
    #[error("capture failed: {0}")]
    Backend(String),
}

/// One captured frame, tightly packed BGRA8, in memory only.
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
    /// When the frame reached us (used for the capture-to-display latency measurement).
    pub captured_at: Instant,
    pub seq: u64,
}

#[derive(Default)]
struct SlotInner {
    latest: Option<Frame>,
}

/// Holds the newest frame only: a slow consumer drops frames instead of building a queue.
#[derive(Clone, Default)]
pub struct FrameSlot {
    inner: Arc<Mutex<SlotInner>>,
    received: Arc<AtomicU64>,
}

impl FrameSlot {
    pub fn new() -> FrameSlot {
        FrameSlot::default()
    }

    pub fn put(&self, f: Frame) {
        self.received.fetch_add(1, Ordering::Relaxed);
        self.inner.lock().unwrap().latest = Some(f);
    }

    pub fn take(&self) -> Option<Frame> {
        self.inner.lock().unwrap().latest.take()
    }

    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }
}

pub trait CaptureStream: Send {
    fn stop(&mut self);
    /// A stream that starts asynchronously (the Linux portal asks the user first) reports a problem here instead of at
    /// `start`: polled by the manager every tick; `Some` marks the source as failed.
    fn failure(&mut self) -> Option<String> {
        None
    }
}

pub trait CaptureBackend: Send {
    fn name(&self) -> &'static str;
    /// Never prompts the user.
    fn permission(&self) -> Permission;
    fn list_sources(&mut self) -> Result<Vec<SourceInfo>, CaptureError>;
    fn start(&mut self, src: &SourceInfo, slot: FrameSlot) -> Result<Box<dyn CaptureStream>, CaptureError>;
    /// Where the glasses' display is on the desktop (x, y, w, h): for backends that cannot exclude it from a list
    /// (the Linux portal picker) and must check after the user has chosen.
    fn note_glasses_display(&mut self, _x: i32, _y: i32, _w: u32, _h: u32) {}
}

/// The capture backend for this platform.
pub fn platform_backend(own_pid: u32) -> Box<dyn CaptureBackend> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::MacBackend::new(own_pid))
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(windows::WindowsBackend::new(own_pid))
    }
    #[cfg(all(target_os = "linux", feature = "linux-capture"))]
    {
        let _ = own_pid;
        Box::new(linux::PortalBackend::new())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", all(target_os = "linux", feature = "linux-capture"))))]
    {
        let _ = own_pid;
        Box::new(Unsupported)
    }
}

/// Linux (M6) and anything else: a clear error rather than a black screen.
#[allow(dead_code)]
pub struct Unsupported;

impl CaptureBackend for Unsupported {
    fn name(&self) -> &'static str {
        "unsupported"
    }
    fn permission(&self) -> Permission {
        Permission::Unknown
    }
    fn list_sources(&mut self) -> Result<Vec<SourceInfo>, CaptureError> {
        Err(CaptureError::Unsupported("no capture backend on this platform yet (on Linux build with `--features linux-capture`); use --fake-capture to try the layout".into()))
    }
    fn start(&mut self, _: &SourceInfo, _: FrameSlot) -> Result<Box<dyn CaptureStream>, CaptureError> {
        Err(CaptureError::Unsupported("no capture backend on this platform yet".into()))
    }
}

/// Ask the OS for screen-capture permission (this may show the system prompt). Only ever
/// called on explicit request (`--request-permission`), never automatically.
pub fn request_permission() -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        Ok(macos::request_permission())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("this platform has no screen-capture permission prompt".into())
    }
}

/// Open the OS settings page where capture permission is granted.
pub fn open_permission_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture").status().map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("nothing to open: this platform does not gate screen capture".into())
    }
}

#[cfg(target_os = "windows")]
pub use windows::exclude_hwnd_from_capture;

/// What the user needs to do when capture permission is missing.
pub fn permission_help(backend: &str) -> (String, String) {
    if backend == "macos" {
        (
            "Screen Recording permission is off".to_string(),
            "macOS blocks screen capture until you allow it.\n\n- Open **System Settings → Privacy & Security → Screen & System Audio Recording**\n- Turn on the app that started the compositor (Terminal, iTerm, VS Code, ...)\n- Quit and reopen that app, then start the compositor again\n\nShortcut: run `glasses-compositor --open-permission-settings`.".to_string(),
        )
    } else {
        ("Screen capture permission is not granted".to_string(), "The operating system refused screen capture for this app. Check its privacy settings.".to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecState {
    Active,
    /// Why it is not capturing (shown to the user, never silent).
    Failed(String),
}

struct Active {
    info: SourceInfo,
    slot: FrameSlot,
    stream: Box<dyn CaptureStream>,
}

pub struct CaptureManager {
    backend: Box<dyn CaptureBackend>,
    ctx: ExcludeCtx,
    active: HashMap<SourceSpec, Active>,
    states: HashMap<SourceSpec, SpecState>,
    sources: Vec<SourceInfo>,
    listed_at: Option<Instant>,
    permission: Permission,
    list_error: Option<String>,
    /// Sources whose stream failed after starting (user cancelled the picker, chose the glasses' display): do not
    /// restart them (and re-open a dialog) before this has passed.
    backoff: HashMap<SourceSpec, Instant>,
    /// Re-list at most this often (windows come and go).
    pub refresh_every: Duration,
}

impl CaptureManager {
    pub fn new(backend: Box<dyn CaptureBackend>, ctx: ExcludeCtx) -> CaptureManager {
        CaptureManager { backend, ctx, active: HashMap::new(), states: HashMap::new(), sources: Vec::new(), listed_at: None, permission: Permission::Unknown, list_error: None, backoff: HashMap::new(), refresh_every: Duration::from_secs(2) }
    }

    pub fn backend_name(&self) -> &'static str {
        self.backend.name()
    }

    pub fn permission(&self) -> Permission {
        self.permission
    }

    /// Tell the backend where the glasses' display is on the desktop (for backends that can only check after the user chose).
    pub fn note_glasses_display(&mut self, x: i32, y: i32, w: u32, h: u32) {
        self.backend.note_glasses_display(x, y, w, h);
    }

    pub fn exclude_ctx_mut(&mut self) -> &mut ExcludeCtx {
        &mut self.ctx
    }

    pub fn state(&self, spec: &SourceSpec) -> Option<&SpecState> {
        self.states.get(spec)
    }

    pub fn is_capturing(&self) -> bool {
        !self.active.is_empty()
    }

    /// Labels of what is being captured right now (for the on-screen indicator).
    pub fn capturing_labels(&self) -> Vec<String> {
        let mut v: Vec<String> = self.active.values().map(|a| a.info.label()).collect();
        v.sort();
        v
    }

    pub fn active_info(&self, spec: &SourceSpec) -> Option<&SourceInfo> {
        self.active.get(spec).map(|a| &a.info)
    }

    pub fn take_frame(&self, spec: &SourceSpec) -> Option<Frame> {
        self.active.get(spec)?.slot.take()
    }

    fn stop_all(&mut self) {
        for (_, mut a) in self.active.drain() {
            a.stream.stop();
        }
    }

    /// Make the running streams match `chosen`. With nothing chosen this does nothing at all:
    /// no listing, no permission check, no capture.
    pub fn sync(&mut self, chosen: &[SourceSpec]) {
        // stop streams that are no longer wanted
        let gone: Vec<SourceSpec> = self.active.keys().filter(|k| !chosen.contains(k)).cloned().collect();
        for k in gone {
            if let Some(mut a) = self.active.remove(&k) {
                a.stream.stop();
            }
        }
        self.states.retain(|k, _| chosen.contains(k));
        self.backoff.retain(|k, _| chosen.contains(k));
        if chosen.is_empty() {
            return;
        }
        // streams that start asynchronously can fail later (the user closed the picker, picked the glasses' display)
        let failed: Vec<(SourceSpec, String)> = self.active.iter_mut().filter_map(|(k, a)| a.stream.failure().map(|m| (k.clone(), m))).collect();
        for (k, msg) in failed {
            if let Some(mut a) = self.active.remove(&k) {
                a.stream.stop();
            }
            self.states.insert(k.clone(), SpecState::Failed(msg));
            self.backoff.insert(k, Instant::now());
        }
        self.permission = self.backend.permission();
        if self.permission == Permission::Denied {
            self.stop_all();
            for s in chosen {
                self.states.insert(s.clone(), SpecState::Failed("screen capture permission is missing".into()));
            }
            return;
        }
        let stale = self.listed_at.map(|t| t.elapsed() >= self.refresh_every).unwrap_or(true);
        let unresolved = chosen.iter().any(|s| !self.active.contains_key(s));
        if stale || (unresolved && self.sources.is_empty()) {
            match self.backend.list_sources() {
                Ok(list) => {
                    self.sources = apply_exclusions(list, &self.ctx);
                    self.list_error = None;
                }
                Err(CaptureError::PermissionDenied) => {
                    self.permission = Permission::Denied;
                    self.stop_all();
                    for s in chosen {
                        self.states.insert(s.clone(), SpecState::Failed("screen capture permission is missing".into()));
                    }
                    return;
                }
                Err(e) => {
                    self.list_error = Some(e.to_string());
                    for s in chosen {
                        if !self.active.contains_key(s) {
                            self.states.insert(s.clone(), SpecState::Failed(e.to_string()));
                        }
                    }
                    self.listed_at = Some(Instant::now());
                    return;
                }
            }
            self.listed_at = Some(Instant::now());
        }
        for spec in chosen {
            match resolve(spec, &self.sources) {
                Ok(info) => {
                    if self.active.get(spec).map(|a| a.info.native_id == info.native_id && a.info.kind == info.kind).unwrap_or(false) {
                        self.states.insert(spec.clone(), SpecState::Active);
                        continue;
                    }
                    if let Some(mut old) = self.active.remove(spec) {
                        old.stream.stop();
                    }
                    if self.backoff.get(spec).map_or(false, |t| t.elapsed() < Duration::from_secs(60)) {
                        continue; // it just failed: keep the explanation on screen instead of opening the dialog again
                    }
                    let slot = FrameSlot::new();
                    match self.backend.start(&info, slot.clone()) {
                        Ok(stream) => {
                            self.active.insert(spec.clone(), Active { info: info.clone(), slot, stream });
                            self.states.insert(spec.clone(), SpecState::Active);
                        }
                        Err(CaptureError::PermissionDenied) => {
                            self.permission = Permission::Denied;
                            self.states.insert(spec.clone(), SpecState::Failed("screen capture permission is missing".into()));
                        }
                        Err(e) => {
                            self.states.insert(spec.clone(), SpecState::Failed(e.to_string()));
                        }
                    }
                }
                Err(e) => {
                    // a source that vanished (window closed) stops capturing until it is back
                    if let Some(mut old) = self.active.remove(spec) {
                        old.stream.stop();
                    }
                    self.states.insert(spec.clone(), SpecState::Failed(e.to_string()));
                }
            }
        }
    }

    /// Status for `get_status.capture` (no pixel data, only names and sizes).
    pub fn report(&self, latency: Option<Value>) -> Value {
        let perm = match self.permission {
            Permission::Granted => "granted",
            Permission::Denied => "denied",
            Permission::Unknown => "unknown",
        };
        let sources: Vec<Value> = self.sources.iter().map(|s| json!({"label": s.label(), "kind": if s.kind == SourceKind::Display { "display" } else { "window" }, "title": s.title, "app": s.app, "width": s.width, "height": s.height, "excluded": s.excluded.map(|e| e.to_string())})).collect();
        let active: Vec<Value> = self.active.iter().map(|(spec, a)| json!({"spec": spec.to_string(), "label": a.info.label(), "width": a.info.width, "height": a.info.height, "frames": a.slot.received()})).collect();
        let failures: Vec<Value> = self.states.iter().filter_map(|(k, v)| if let SpecState::Failed(m) = v { Some(json!({"spec": k.to_string(), "message": m})) } else { None }).collect();
        let message = if self.permission == Permission::Denied { Some(permission_help(self.backend.name()).0) } else { self.list_error.clone() };
        json!({"backend": self.backend.name(), "permission": perm, "message": message, "sources": sources, "active": active, "failures": failures, "latency": latency})
    }
}

impl Drop for CaptureManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Starts(Arc<AtomicUsize>);
    struct Failing(bool);

    impl CaptureStream for Failing {
        fn stop(&mut self) {}
        fn failure(&mut self) -> Option<String> {
            self.0.then(|| "you chose the glasses' own display".to_string())
        }
    }

    impl CaptureBackend for Starts {
        fn name(&self) -> &'static str {
            "test"
        }
        fn permission(&self) -> Permission {
            Permission::Unknown
        }
        fn list_sources(&mut self) -> Result<Vec<SourceInfo>, CaptureError> {
            Ok(vec![SourceInfo { native_id: 1, kind: SourceKind::Display, index: 0, title: "Screen".into(), app: String::new(), owner_pid: 0, width: 10, height: 10, excluded: None }])
        }
        fn start(&mut self, _: &SourceInfo, _: FrameSlot) -> Result<Box<dyn CaptureStream>, CaptureError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Failing(true)))
        }
    }

    #[test]
    fn a_stream_that_fails_after_starting_is_explained_and_not_restarted_in_a_loop() {
        let starts = Arc::new(AtomicUsize::new(0));
        let mut m = CaptureManager::new(Box::new(Starts(starts.clone())), ExcludeCtx { own_pid: 1, glasses_displays: vec![] });
        m.refresh_every = Duration::ZERO;
        let chosen = [SourceSpec::Display(0)];
        m.sync(&chosen);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        m.sync(&chosen); // the failure is noticed here
        assert!(matches!(m.state(&chosen[0]), Some(SpecState::Failed(msg)) if msg.contains("glasses' own display")));
        for _ in 0..20 {
            m.sync(&chosen);
        }
        assert_eq!(starts.load(Ordering::SeqCst), 1, "no new dialog every frame");
        assert!(matches!(m.state(&chosen[0]), Some(SpecState::Failed(_))), "the explanation stays");
        // choosing something else and coming back clears the backoff
        m.sync(&[]);
        m.sync(&chosen);
        assert_eq!(starts.load(Ordering::SeqCst), 2);
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeBackend, FakeControl};
    use super::*;

    fn mgr() -> (CaptureManager, FakeControl) {
        let (b, c) = FakeBackend::manual();
        (CaptureManager::new(Box::new(b), ExcludeCtx { own_pid: 4242, glasses_displays: vec![] }), c)
    }

    #[test]
    fn nothing_chosen_means_nothing_happens_at_all() {
        let (mut m, c) = mgr();
        m.sync(&[]);
        assert_eq!(c.counts(), (0, 0, 0), "no listing, no permission query, no stream");
        assert!(!m.is_capturing() && m.capturing_labels().is_empty());
        assert_eq!(c.permission_queries(), 0, "an unconfigured layout must not even ask the OS about permission");
    }

    #[test]
    fn only_chosen_sources_are_started_and_frames_flow() {
        let (mut m, c) = mgr();
        let spec = SourceSpec::Display(0);
        m.sync(&[spec.clone()]);
        assert_eq!(c.counts().1, 1, "exactly one stream started");
        assert_eq!(m.capturing_labels(), vec!["display:0".to_string()]);
        assert_eq!(m.state(&spec), Some(&SpecState::Active));
        assert!(m.take_frame(&spec).is_none(), "no frame yet");
        c.push_frame(0, 64, 36, [10, 20, 30]);
        let f = m.take_frame(&spec).unwrap();
        assert_eq!((f.w, f.h), (64, 36));
        assert_eq!(&f.bgra[..4], &[30, 20, 10, 255], "BGRA order");
        assert!(m.take_frame(&spec).is_none(), "a frame is delivered once");
        // syncing again with the same choice does not restart anything
        m.sync(&[spec]);
        assert_eq!(c.counts().1, 1);
    }

    #[test]
    fn newest_frame_wins_and_slow_consumers_drop_frames() {
        let (mut m, c) = mgr();
        let spec = SourceSpec::Display(0);
        m.sync(&[spec.clone()]);
        c.push_frame(0, 8, 8, [1, 1, 1]);
        c.push_frame(0, 8, 8, [2, 2, 2]);
        c.push_frame(0, 8, 8, [3, 3, 3]);
        let f = m.take_frame(&spec).unwrap();
        assert_eq!(f.bgra[0], 3, "only the newest frame is kept");
        assert!(m.take_frame(&spec).is_none());
    }

    #[test]
    fn changing_the_choice_stops_what_is_no_longer_wanted() {
        let (mut m, c) = mgr();
        m.sync(&[SourceSpec::Display(0)]);
        m.sync(&[SourceSpec::Window("Editor".into())]);
        assert_eq!(c.counts().2, 1, "the display stream was stopped");
        assert_eq!(m.capturing_labels(), vec!["window:notes.rs - Editor".to_string()]);
        m.sync(&[]);
        assert_eq!(c.counts().2, 2);
        assert!(!m.is_capturing());
    }

    #[test]
    fn the_glasses_display_is_never_captured() {
        let (b, c) = FakeBackend::manual();
        let glasses = FakeControl::display_native_id(1);
        let mut m = CaptureManager::new(Box::new(b), ExcludeCtx { own_pid: 4242, glasses_displays: vec![glasses] });
        let spec = SourceSpec::Display(1);
        m.sync(&[spec.clone()]);
        assert_eq!(c.counts().1, 0, "no stream was started for the glasses' display");
        let Some(SpecState::Failed(msg)) = m.state(&spec) else { panic!("expected a refusal") };
        assert!(msg.contains("glasses"), "{msg}");
        // the listing still shows it, marked excluded, so the user sees why
        let r = m.report(None);
        assert!(r["sources"].as_array().unwrap().iter().any(|s| s["label"] == "display:1" && !s["excluded"].is_null()));
        // other displays still work
        m.sync(&[SourceSpec::Display(0)]);
        assert_eq!(c.counts().1, 1);
    }

    #[test]
    fn the_compositors_own_windows_are_never_captured() {
        let (mut m, c) = mgr();
        let spec = SourceSpec::Window("Glasses Preview".into());
        m.sync(&[spec.clone()]);
        assert_eq!(c.counts().1, 0);
        let Some(SpecState::Failed(msg)) = m.state(&spec) else { panic!() };
        assert!(msg.contains("compositor"), "{msg}");
    }

    #[test]
    fn missing_permission_starts_nothing_and_says_what_to_do() {
        let (mut m, c) = mgr();
        c.set_permission(Permission::Denied);
        let spec = SourceSpec::Display(0);
        m.sync(&[spec.clone()]);
        assert_eq!(c.counts().1, 0, "no stream when permission is missing");
        assert_eq!(m.permission(), Permission::Denied);
        let r = m.report(None);
        assert_eq!(r["permission"], "denied");
        assert!(r["message"].as_str().unwrap().contains("permission"));
        assert_eq!(r["failures"].as_array().unwrap().len(), 1);
        // once granted, the same call recovers on its own
        c.set_permission(Permission::Granted);
        m.sync(&[spec.clone()]);
        assert_eq!(m.state(&spec), Some(&SpecState::Active));
    }

    #[test]
    fn a_window_that_closes_stops_and_comes_back_when_it_reappears() {
        let (mut m, c) = mgr();
        m.refresh_every = Duration::ZERO;
        let spec = SourceSpec::Window("editor".into());
        m.sync(&[spec.clone()]);
        assert_eq!(m.state(&spec), Some(&SpecState::Active), "matched case-insensitively");
        c.set_window_open("Editor", false);
        m.sync(&[spec.clone()]);
        assert!(matches!(m.state(&spec), Some(SpecState::Failed(_))));
        assert!(!m.is_capturing());
        c.set_window_open("Editor", true);
        m.sync(&[spec.clone()]);
        assert_eq!(m.state(&spec), Some(&SpecState::Active));
        assert_eq!(c.counts().1, 2, "restarted for the new window");
    }

    #[test]
    fn unknown_sources_fail_with_a_readable_reason() {
        let (mut m, c) = mgr();
        m.sync(&[SourceSpec::Display(7), SourceSpec::Window("nonexistent app".into())]);
        assert_eq!(c.counts().1, 0);
        let Some(SpecState::Failed(a)) = m.state(&SourceSpec::Display(7)) else { panic!() };
        assert!(a.contains("display 7"), "{a}");
        let Some(SpecState::Failed(b)) = m.state(&SourceSpec::Window("nonexistent app".into())) else { panic!() };
        assert!(b.contains("nonexistent app"), "{b}");
    }

    #[test]
    fn listing_errors_are_reported_not_swallowed() {
        let (mut m, c) = mgr();
        c.fail_listing("listing exploded");
        m.sync(&[SourceSpec::Display(0)]);
        let Some(SpecState::Failed(msg)) = m.state(&SourceSpec::Display(0)) else { panic!() };
        assert!(msg.contains("exploded"));
        assert!(m.report(None)["message"].as_str().unwrap().contains("exploded"));
    }

    #[test]
    fn dropping_the_manager_stops_every_stream() {
        let (b, c) = FakeBackend::manual();
        {
            let mut m = CaptureManager::new(Box::new(b), ExcludeCtx { own_pid: 1, glasses_displays: vec![] });
            m.sync(&[SourceSpec::Display(0), SourceSpec::Window("Editor".into())]);
            assert_eq!(c.counts().1, 2);
        }
        assert_eq!(c.counts().2, 2, "streams are stopped on drop (capture indicator off, OS recording indicator off)");
    }

    #[test]
    fn report_never_contains_pixels_only_names_and_sizes() {
        let (mut m, c) = mgr();
        m.sync(&[SourceSpec::Display(0)]);
        c.push_frame(0, 16, 16, [9, 9, 9]);
        let s = m.report(None).to_string();
        assert!(s.contains("\"frames\":1") || s.contains("\"frames\": 1"));
        assert!(s.len() < 4000, "status is small: {} bytes", s.len());
    }

    /// Privacy invariant: capture code must never write frames (or anything) to disk.
    #[test]
    fn capture_code_never_touches_the_filesystem() {
        for (name, src) in [("mod.rs", include_str!("mod.rs")), ("fake.rs", include_str!("fake.rs")), ("resolve.rs", include_str!("resolve.rs")), ("macos.rs", include_str!("macos.rs")), ("windows.rs", include_str!("windows.rs"))] {
            // look only at the code above the test module
            let code = src.split("#[cfg(test)]").next().unwrap();
            for banned in ["std::fs", "File::create", "fs::write", "OpenOptions", "save_as_image", "tempfile", "png::Encoder"] {
                assert!(!code.contains(banned), "capture/{name} must not use {banned}: frames stay in memory");
            }
        }
    }
}
