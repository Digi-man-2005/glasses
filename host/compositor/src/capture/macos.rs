//! macOS capture via ScreenCaptureKit. Needs the Screen Recording permission, granted to the
//! app that started the compositor (Terminal, iTerm, an IDE, ...). We never trigger the OS
//! prompt on our own: if the permission is missing we say what to do.

use super::{CaptureBackend, CaptureError, CaptureStream, Frame, FrameSlot, Permission, SourceInfo, SourceKind};
use screencapturekit::cm::CMSampleBufferExt;
use screencapturekit::cv::CVPixelBufferLockFlags;
use screencapturekit::prelude::*;
use std::time::Instant;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGMainDisplayID() -> u32;
}

/// May show the system permission prompt. Only called on explicit user request.
pub fn request_permission() -> bool {
    // SAFETY: plain CoreGraphics call.
    unsafe { CGRequestScreenCaptureAccess() }
}

pub struct MacBackend {
    own_pid: u32,
}

impl MacBackend {
    pub fn new(own_pid: u32) -> MacBackend {
        MacBackend { own_pid }
    }
}

fn map_err(e: impl std::fmt::Display) -> CaptureError {
    let s = e.to_string();
    let l = s.to_lowercase();
    if l.contains("permission") || l.contains("declined") || l.contains("not authorized") || l.contains("tcc") || l.contains("-3801") {
        CaptureError::PermissionDenied
    } else {
        CaptureError::Backend(s)
    }
}

struct Handler {
    slot: FrameSlot,
    seq: std::sync::atomic::AtomicU64,
}

impl SCStreamOutputTrait for Handler {
    fn did_output_sample_buffer(&self, sample: CMSampleBuffer, kind: SCStreamOutputType) {
        if !matches!(kind, SCStreamOutputType::Screen) {
            return;
        }
        let arrived = Instant::now();
        let Some(pb) = sample.pixel_buffer() else { return };
        let Ok(guard) = pb.lock(CVPixelBufferLockFlags::READ_ONLY) else { return };
        let (w, h, stride) = (guard.width() as u32, guard.height() as u32, guard.bytes_per_row());
        // SAFETY: the buffer is locked for reading for the lifetime of `guard`.
        let Some(raw) = (unsafe { guard.as_slice() }) else { return };
        if w == 0 || h == 0 || raw.len() < stride * (h as usize - 1) + w as usize * 4 {
            return;
        }
        // copy into a tightly packed buffer (rows are padded); this is the only copy
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h as usize {
            bgra.extend_from_slice(&raw[row * stride..row * stride + w as usize * 4]);
        }
        let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.slot.put(Frame { w, h, bgra, captured_at: arrived, seq });
    }
}

struct MacStream {
    stream: Option<SCStream>,
}

impl CaptureStream for MacStream {
    fn stop(&mut self) {
        if let Some(s) = self.stream.take() {
            let _ = s.stop_capture();
        }
    }
}

impl Drop for MacStream {
    fn drop(&mut self) {
        self.stop();
    }
}

impl CaptureBackend for MacBackend {
    fn name(&self) -> &'static str {
        "macos"
    }

    fn permission(&self) -> Permission {
        // SAFETY: plain CoreGraphics query; it never shows a prompt.
        if unsafe { CGPreflightScreenCaptureAccess() } {
            Permission::Granted
        } else {
            Permission::Denied
        }
    }

    fn list_sources(&mut self) -> Result<Vec<SourceInfo>, CaptureError> {
        if self.permission() == Permission::Denied {
            return Err(CaptureError::PermissionDenied);
        }
        let content = SCShareableContent::get().map_err(map_err)?;
        let snap = content.snapshot().ok_or_else(|| CaptureError::Backend("could not read the list of displays and windows".into()))?;
        let main = unsafe { CGMainDisplayID() };
        let mut displays: Vec<_> = snap.displays.iter().collect();
        displays.sort_by_key(|d| if d.display_id == main { 0 } else { 1 });
        let live = content.displays();
        let mut out = Vec::new();
        for (i, d) in displays.iter().enumerate() {
            // native pixel size (a Retina display has twice the points)
            let (mut w, mut h) = (d.width.max(0) as u32, d.height.max(0) as u32);
            if let Some(ld) = live.iter().find(|l| l.display_id() == d.display_id) {
                if let Ok(f) = SCContentFilter::create().with_display(ld).with_excluding_windows(&[]).build() {
                    if let Some(info) = screencapturekit::shareable_content::SCShareableContentInfo::for_filter(&f) {
                        let (pw, ph) = info.pixel_size();
                        w = pw;
                        h = ph;
                    }
                }
            }
            out.push(SourceInfo { native_id: d.display_id as u64, kind: SourceKind::Display, index: i, title: format!("Display {}", i), app: String::new(), owner_pid: 0, width: w, height: h, excluded: None });
        }
        for w in snap.windows.iter() {
            let app = w.owning_app_index.and_then(|i| snap.applications.get(i));
            let title = w.title.clone().unwrap_or_default();
            // only ordinary on-screen windows with something to call them by
            if !w.is_on_screen || w.window_layer != 0 || (title.is_empty() && app.map(|a| a.application_name.is_empty()).unwrap_or(true)) {
                continue;
            }
            let (fw, fh) = (w.frame.size.width.max(0.0) as u32, w.frame.size.height.max(0.0) as u32);
            if fw < 32 || fh < 32 {
                continue;
            }
            out.push(SourceInfo { native_id: w.window_id as u64, kind: SourceKind::Window, index: 0, title, app: app.map(|a| a.application_name.clone()).unwrap_or_default(), owner_pid: app.map(|a| a.process_id.max(0) as u32).unwrap_or(0), width: fw, height: fh, excluded: None });
        }
        let _ = self.own_pid;
        Ok(out)
    }

    fn start(&mut self, src: &SourceInfo, slot: FrameSlot) -> Result<Box<dyn CaptureStream>, CaptureError> {
        if self.permission() == Permission::Denied {
            return Err(CaptureError::PermissionDenied);
        }
        let content = SCShareableContent::get().map_err(map_err)?;
        let (filter, (pw, ph)) = match src.kind {
            SourceKind::Display => {
                let d = content.displays().into_iter().find(|d| d.display_id() as u64 == src.native_id).ok_or_else(|| CaptureError::NotFound(format!("display {} is gone", src.index)))?;
                // never capture our own windows even if they are on this display
                let own: Vec<SCWindow> = content.windows().into_iter().filter(|w| w.owning_application().map(|a| a.process_id() as u32 == self.own_pid).unwrap_or(false)).collect();
                let own_refs: Vec<&SCWindow> = own.iter().collect();
                let f = SCContentFilter::create().with_display(&d).with_excluding_windows(&own_refs).build().map_err(map_err)?;
                let px = screencapturekit::shareable_content::SCShareableContentInfo::for_filter(&f).map(|i| i.pixel_size()).unwrap_or((src.width, src.height));
                (f, px)
            }
            SourceKind::Window => {
                let w = content.windows().into_iter().find(|w| w.window_id() as u64 == src.native_id).ok_or_else(|| CaptureError::NotFound(format!("window {:?} is gone", src.title)))?;
                let f = SCContentFilter::create().with_window(&w).build().map_err(map_err)?;
                let px = screencapturekit::shareable_content::SCShareableContentInfo::for_filter(&f).map(|i| i.pixel_size()).unwrap_or((src.width, src.height));
                (f, px)
            }
        };
        let config = SCStreamConfiguration::new().with_width(pw.max(1)).with_height(ph.max(1)).with_pixel_format(PixelFormat::BGRA).with_shows_cursor(true).with_queue_depth(3);
        let mut stream = SCStream::new(&filter, &config).map_err(map_err)?;
        stream.add_output_handler(Handler { slot, seq: Default::default() }, SCStreamOutputType::Screen).map_err(map_err)?;
        stream.start_capture().map_err(map_err)?;
        Ok(Box::new(MacStream { stream: Some(stream) }))
    }
}
