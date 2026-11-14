//! A capture backend that needs no permissions and no OS: synthetic displays and windows.
//! Used by the tests, by `--fake-capture` (demos, screenshots, Linux until M6), and in CI.
//! `manual()` produces frames only when told to (deterministic tests); `live()` animates.

use super::{CaptureBackend, CaptureError, CaptureStream, Frame, FrameSlot, Permission, SourceInfo, SourceKind};
use crate::patterns::{draw_text, Image};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
struct FakeWindow {
    info: SourceInfo,
    open: bool,
}

struct Started {
    slot: FrameSlot,
    info: SourceInfo,
}

struct State {
    permission: Permission,
    permission_queries: usize,
    list_calls: usize,
    starts: Vec<Started>,
    stops: usize,
    displays: Vec<SourceInfo>,
    windows: Vec<FakeWindow>,
    fail_listing: Option<String>,
}

#[derive(Clone)]
pub struct FakeControl {
    st: Arc<Mutex<State>>,
}

impl FakeControl {
    pub fn display_native_id(index: usize) -> u64 {
        1000 + index as u64
    }

    /// (list calls, streams started, streams stopped)
    pub fn counts(&self) -> (usize, usize, usize) {
        let s = self.st.lock().unwrap();
        (s.list_calls, s.starts.len(), s.stops)
    }

    /// The source of the n-th stream that was started.
    pub fn started_info(&self, nth: usize) -> Option<SourceInfo> {
        self.st.lock().unwrap().starts.get(nth).map(|s| s.info.clone())
    }

    pub fn permission_queries(&self) -> usize {
        self.st.lock().unwrap().permission_queries
    }

    pub fn set_permission(&self, p: Permission) {
        self.st.lock().unwrap().permission = p;
    }

    pub fn fail_listing(&self, msg: &str) {
        self.st.lock().unwrap().fail_listing = Some(msg.to_string());
    }

    pub fn set_window_open(&self, title_contains: &str, open: bool) {
        for w in self.st.lock().unwrap().windows.iter_mut() {
            if w.info.title.contains(title_contains) {
                w.open = open;
            }
        }
    }

    /// Deliver an arbitrary image to the n-th stream that was started.
    pub fn push_image(&self, nth_started: usize, img: &Image) {
        let slot = self.st.lock().unwrap().starts[nth_started].slot.clone();
        let bgra: Vec<u8> = img.rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
        slot.put(Frame { w: img.w, h: img.h, bgra, captured_at: Instant::now(), seq: 0 });
    }

    /// Deliver a solid frame to the n-th stream that was started.
    pub fn push_frame(&self, nth_started: usize, w: u32, h: u32, rgb: [u8; 3]) {
        let s = self.st.lock().unwrap();
        let slot = s.starts[nth_started].slot.clone();
        drop(s);
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..w * h {
            bgra.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
        }
        slot.put(Frame { w, h, bgra, captured_at: Instant::now(), seq: 0 });
    }
}

pub struct FakeBackend {
    st: Arc<Mutex<State>>,
    live: bool,
    name: &'static str,
}

fn mk_display(index: usize, w: u32, h: u32) -> SourceInfo {
    SourceInfo { native_id: FakeControl::display_native_id(index), kind: SourceKind::Display, index, title: format!("Fake display {index}"), app: String::new(), owner_pid: 0, width: w, height: h, excluded: None }
}

fn mk_window(id: u64, title: &str, app: &str, pid: u32, w: u32, h: u32) -> FakeWindow {
    FakeWindow { info: SourceInfo { native_id: id, kind: SourceKind::Window, index: 0, title: title.into(), app: app.into(), owner_pid: pid, width: w, height: h, excluded: None }, open: true }
}

impl FakeBackend {
    fn build(live: bool) -> (FakeBackend, FakeControl) {
        let st = Arc::new(Mutex::new(State {
            permission: Permission::Granted,
            permission_queries: 0,
            list_calls: 0,
            starts: vec![],
            stops: 0,
            displays: vec![mk_display(0, 1920, 1080), mk_display(1, 1280, 720)],
            // the last window plays the compositor's own preview window (pid 4242 in tests)
            windows: vec![mk_window(2000, "notes.rs - Editor", "FakeEdit", 5, 1100, 720), mk_window(2001, "Terminal", "FakeTerm", 6, 900, 540), mk_window(2002, "Glasses Preview", "glasses-compositor", 4242, 960, 540)],
            fail_listing: None,
        }));
        (FakeBackend { st: st.clone(), live, name: "fake" }, FakeControl { st })
    }

    /// Report a different backend name (screenshots of what a macOS user would see).
    pub fn named(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }

    /// Frames only when `FakeControl::push_frame` is called.
    pub fn manual() -> (FakeBackend, FakeControl) {
        Self::build(false)
    }

    /// Animated desktop at ~30 fps.
    pub fn live() -> (FakeBackend, FakeControl) {
        Self::build(true)
    }
}

struct LiveStream {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    st: Arc<Mutex<State>>,
    stopped: bool,
}

impl CaptureStream for LiveStream {
    fn stop(&mut self) {
        if !self.stopped {
            self.stopped = true;
            self.stop.store(true, Ordering::SeqCst);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
            self.st.lock().unwrap().stops += 1;
        }
    }
}

impl Drop for LiveStream {
    fn drop(&mut self) {
        self.stop();
    }
}

impl CaptureBackend for FakeBackend {
    fn name(&self) -> &'static str {
        self.name
    }

    fn permission(&self) -> Permission {
        let mut s = self.st.lock().unwrap();
        s.permission_queries += 1;
        s.permission
    }

    fn list_sources(&mut self) -> Result<Vec<SourceInfo>, CaptureError> {
        let mut s = self.st.lock().unwrap();
        s.list_calls += 1;
        if let Some(m) = &s.fail_listing {
            return Err(CaptureError::Backend(m.clone()));
        }
        let mut out = s.displays.clone();
        out.extend(s.windows.iter().filter(|w| w.open).map(|w| w.info.clone()));
        Ok(out)
    }

    fn start(&mut self, src: &SourceInfo, slot: FrameSlot) -> Result<Box<dyn CaptureStream>, CaptureError> {
        {
            let mut s = self.st.lock().unwrap();
            if s.permission == Permission::Denied {
                return Err(CaptureError::PermissionDenied);
            }
            s.starts.push(Started { slot: slot.clone(), info: src.clone() });
        }
        let stop = Arc::new(AtomicBool::new(false));
        let thread = if self.live {
            let (stop2, info) = (stop.clone(), src.clone());
            Some(std::thread::spawn(move || {
                let t0 = Instant::now();
                let mut seq = 0u64;
                let mut base: Option<Image> = None;
                while !stop2.load(Ordering::SeqCst) {
                    let img = demo_frame(&info, t0.elapsed().as_secs_f32(), &mut base);
                    let bgra: Vec<u8> = img.rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
                    slot.put(Frame { w: info.width, h: info.height, bgra, captured_at: Instant::now(), seq });
                    seq += 1;
                    std::thread::sleep(Duration::from_millis(33));
                }
            }))
        } else {
            None
        };
        Ok(Box::new(LiveStream { stop, thread, st: self.st.clone(), stopped: false }))
    }
}

const CODE: [&str; 14] = [
    "use std::collections::HashMap;",
    "",
    "fn main() {",
    "    let mut totals: HashMap<&str, f64> = HashMap::new();",
    "    for (sym, px) in feed() {",
    "        *totals.entry(sym).or_insert(0.0) += px;",
    "    }",
    "    for (k, v) in &totals {",
    "        println!(\"{k:<6} {v:>10.2}\");",
    "    }",
    "}",
    "",
    "// 1:1 text should stay crisp at 12 px",
    "// Il1| O0 {}[]() => != ==",
];

/// A recognisable fake desktop (menu bar, a code window with a moving cursor), deterministic in `t`.
pub fn demo_frame(info: &SourceInfo, t: f32, cache: &mut Option<Image>) -> Image {
    let (w, h) = (info.width, info.height);
    let base = cache.get_or_insert_with(|| {
        let mut img = Image::black(w, h);
        let is_window = info.kind == SourceKind::Window;
        // background
        for y in 0..h {
            let g = 28 + (y * 40 / h.max(1)) as u8;
            for x in 0..w {
                img.set(x as i32, y as i32, if is_window { [24, 27, 34] } else { [g / 2, g / 2 + 6, g] });
            }
        }
        let (bx, by, bw, bh) = if is_window { (0, 0, w as i32, h as i32) } else { (w as i32 / 12, h as i32 / 8, w as i32 * 3 / 4, h as i32 * 3 / 4) };
        img.fill_rect(crate::geometry::Rect { x: bx, y: by, w: bw as u32, h: bh as u32 }, [24, 27, 34]);
        img.fill_rect(crate::geometry::Rect { x: bx, y: by, w: bw as u32, h: 26 }, [48, 54, 68]);
        draw_text(&mut img, bx + 12, by + 5, 13.0, &info.label(), [210, 215, 225]);
        for (i, line) in CODE.iter().enumerate() {
            draw_text(&mut img, bx + 16, by + 40 + i as i32 * 18, 14.0, line, [200, 205, 215]);
        }
        if !is_window {
            img.fill_rect(crate::geometry::Rect { x: 0, y: 0, w, h: 22 }, [18, 20, 26]);
            draw_text(&mut img, 14, 4, 13.0, "Fake  File  Edit  View  Window  Help", [190, 195, 205]);
        }
        img
    });
    let mut f = base.clone();
    // moving cursor (a white arrow-ish block) and a frame clock
    let cx = (w as f32 * (0.5 + 0.35 * (t * 0.7).sin())) as i32;
    let cy = (h as f32 * (0.5 + 0.3 * (t * 0.9).cos())) as i32;
    f.fill_rect(crate::geometry::Rect { x: cx, y: cy, w: 10, h: 16 }, [255, 255, 255]);
    f.fill_rect(crate::geometry::Rect { x: cx + 2, y: cy + 2, w: 6, h: 12 }, [0, 0, 0]);
    draw_text(&mut f, w as i32 - 150, 4, 13.0, &format!("t = {t:6.2} s"), [160, 200, 160]);
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_frames_have_the_source_size_and_move_the_cursor() {
        let info = mk_display(0, 640, 360);
        let mut cache = None;
        let a = demo_frame(&info, 0.0, &mut cache);
        let b = demo_frame(&info, 2.0, &mut cache);
        assert_eq!((a.w, a.h), (640, 360));
        assert!(a != b, "the cursor and clock move");
        // static content (the code window text) is identical between frames
        assert_eq!(a.get(100, 100), b.get(100, 100));
        assert!(demo_frame(&info, 2.0, &mut cache) == b, "deterministic in t");
    }

    #[test]
    fn live_streams_produce_frames_and_stop_cleanly() {
        let (mut b, c) = FakeBackend::live();
        let list = b.list_sources().unwrap();
        let slot = FrameSlot::new();
        let mut s = b.start(&list[0], slot.clone()).unwrap();
        let t = Instant::now();
        while slot.received() < 3 && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(slot.received() >= 3);
        s.stop();
        s.stop(); // idempotent
        assert_eq!(c.counts().2, 1);
        let n = slot.received();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(slot.received(), n, "no frames after stop");
    }
}
