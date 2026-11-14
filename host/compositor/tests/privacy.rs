//! Capture privacy, enforced as tests:
//!  1. no code path of the compositor writes captured pixels (or anything about them) to disk: debug, screenshot and
//!     crash paths included. Disk writes exist in exactly two reviewed places and neither can see captured frames;
//!  2. logs never contain window titles or card/toast text, even at TRACE.

use glasses_compositor::capture::fake::{FakeBackend, FakeControl};
use glasses_compositor::capture::{CaptureManager, ExcludeCtx};
use glasses_compositor::geometry::EyeSize;
use glasses_compositor::work::{BurnIn, WorkState};
use glassesd::daemon::OverlaySnapshot;
use glassesd::overlay::{Card, CardStyle};
use glassesd::worklayout::{Preset, SourceSpec, WorkLayout};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()) {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().map_or(false, |x| x == "rs") {
            out.push(p);
        }
    }
}

/// The non-test code of a file (everything before the first `#[cfg(test)]`).
fn production_code(p: &Path) -> String {
    let s = std::fs::read_to_string(p).unwrap();
    s.split("#[cfg(test)]").next().unwrap().to_string()
}

const WRITE_APIS: [&str; 9] = ["File::create", "fs::write", "OpenOptions", "create_dir", "png::Encoder", "BufWriter", "fs::rename", "write_image_data", "tempfile"];

#[test]
fn only_two_reviewed_places_write_to_disk_and_neither_can_see_captured_frames() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![];
    rust_files(&src, &mut files);
    let mut writers: Vec<String> = files.iter().filter(|p| WRITE_APIS.iter().any(|w| production_code(p).contains(w))).map(|p| p.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/")).collect();
    writers.sort();
    assert_eq!(
        writers,
        ["capture/portal.rs", "main.rs"],
        "a new file writes to disk. Frames must stay in memory: review it, and if it is not about captured pixels add it here"
    );
    // 1. capture/portal.rs: restore tokens only; it has no access to frames (it does not even import them)
    let portal = production_code(&src.join("capture/portal.rs"));
    for banned in ["Frame", "FrameSlot", "bgra", "SourceInfo"] {
        assert!(!portal.contains(banned), "portal.rs (restore tokens) must not touch {banned}");
    }
    // 2. main.rs: the headless --screenshot and optics-gen-test paths. The screenshot code renders from the FAKE backend
    //    (synthetic frames) only: neither main.rs nor shot.rs may construct a real capture backend.
    for f in ["main.rs", "shot.rs"] {
        let code = production_code(&src.join(f));
        assert!(!code.contains("platform_backend"), "{f} must never use the real capture backend");
    }
    assert!(production_code(&src.join("shot.rs")).contains("FakeBackend"));
    // 3. the live app never reads the composed picture back (that is the only way to turn pixels into a file)
    assert!(!production_code(&src.join("app.rs")).contains("read_frame"), "the running app must not read frames back");
    assert!(!production_code(&src.join("work.rs")).contains("read_frame"));
    // 4. no crash/panic hook that could dump state to disk
    for p in &files {
        let code = production_code(p);
        assert!(!code.contains("set_hook"), "{}: a panic hook could write captured state to disk", p.display());
        assert!(!code.contains("backtrace::"), "{}", p.display());
    }
    // 5. the Linux backend (not compiled here) is held to the same rule as the others
    let linux = production_code(&src.join("capture/linux.rs"));
    assert!(!linux.contains("std::fs") && !linux.contains("File::"), "capture/linux.rs must not write files: frames stay in memory");
}

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);
impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
    type Writer = Buf;
    fn make_writer(&'a self) -> Buf {
        self.clone()
    }
}

fn logs() -> &'static Buf {
    static B: OnceLock<Buf> = OnceLock::new();
    B.get_or_init(|| {
        let b = Buf::default();
        let _ = tracing_subscriber::fmt().with_env_filter(glassesd::privacy_directives(tracing_subscriber::EnvFilter::new("trace"))).with_ansi(false).with_writer(b.clone()).try_init();
        b
    })
}

#[test]
fn window_titles_and_overlay_text_never_reach_the_logs() {
    let b = logs();
    let (backend, ctl) = FakeBackend::manual();
    let now = Instant::now();
    let mut m = CaptureManager::new(Box::new(backend), ExcludeCtx { own_pid: 4242, glasses_displays: vec![FakeControl::display_native_id(1)] });
    m.refresh_every = Duration::ZERO;
    let mut s = WorkState::new(EyeSize { w: 640, h: 360 }, m, BurnIn::default(), now);
    let mut l = WorkLayout::preset(Preset::Three);
    l.monitors[0].source = SourceSpec::Window("notes.rs".into()); // a window of the fake desktop: its title is "notes.rs - Editor"
    l.monitors[1].source = SourceSpec::Window("SECRET-MISSING-WINDOW".into()); // cannot be found: the failure path
    l.monitors[2].source = SourceSpec::Window("Terminal".into());
    s.set_layout(l);
    let card = |id: &str, body: &str| Card { id: id.into(), style: CardStyle::Card, title: "SECRET-CARD-TITLE".into(), body: body.into(), image_b64: None, ttl_ms: None, expires_at: None };
    s.set_overlay(OverlaySnapshot { cards: vec![card("a", "SECRET-CARD-BODY")], toasts: vec![glassesd::overlay::Toast { id: "t".into(), text: "SECRET-TOAST".into(), expires_at: 0 }], focus: Some("a".into()) });
    let _ = s.tick(now); // starts the streams
    for k in 0..5 {
        ctl.push_frame(0, 64, 36, [k * 40, 10, 10]);
        let _ = s.tick(now + Duration::from_millis(k as u64 * 16));
    }
    // permission failure path and a listing failure
    ctl.set_permission(glasses_compositor::capture::Permission::Denied);
    let _ = s.tick(now + Duration::from_secs(1));
    ctl.set_permission(glasses_compositor::capture::Permission::Granted);
    ctl.fail_listing("backend exploded while listing notes.rs - Editor");
    let _ = s.tick(now + Duration::from_secs(2));
    let _ = s.report();
    let log = String::from_utf8_lossy(&b.0.lock().unwrap()).into_owned();
    for secret in ["notes.rs", "Terminal", "SECRET-MISSING-WINDOW", "SECRET-CARD-TITLE", "SECRET-CARD-BODY", "SECRET-TOAST"] {
        assert!(!log.contains(secret), "the logs contain {secret:?}:\n{}", log.lines().filter(|x| x.contains(secret)).take(3).collect::<Vec<_>>().join("\n"));
    }
}
