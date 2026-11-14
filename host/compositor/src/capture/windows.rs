//! Windows capture via the Windows Graphics Capture API (windows-capture crate).
//! COMPILE-CHECKED ONLY so far: it has not been run on a Windows machine.
//! WGC needs no permission prompt (Windows 10 1903+). WGC cannot exclude our own windows from a
//! display capture, so the compositor window is excluded with SetWindowDisplayAffinity.

use super::{CaptureBackend, CaptureError, CaptureStream, Frame, FrameSlot, Permission, SourceInfo, SourceKind};
use std::time::Instant;
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame as WFrame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{GraphicsCaptureItemType, ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings, MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings};
use windows_capture::window::Window;

pub struct WindowsBackend {
    own_pid: u32,
}

impl WindowsBackend {
    pub fn new(own_pid: u32) -> WindowsBackend {
        WindowsBackend { own_pid }
    }
}

struct Grabber {
    slot: FrameSlot,
    seq: u64,
    scratch: Vec<u8>,
}

impl GraphicsCaptureApiHandler for Grabber {
    type Flags = FrameSlot;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Grabber { slot: ctx.flags, seq: 0, scratch: Vec::new() })
    }

    fn on_frame_arrived(&mut self, frame: &mut WFrame, _ctl: InternalCaptureControl) -> Result<(), Self::Error> {
        let arrived = Instant::now();
        let buf = frame.buffer()?;
        let (w, h) = (buf.width(), buf.height());
        let tight = buf.as_nopadding_buffer(&mut self.scratch);
        self.slot.put(Frame { w, h, bgra: tight.to_vec(), captured_at: arrived, seq: self.seq });
        self.seq += 1;
        Ok(())
    }
}

struct WinStream {
    control: Option<CaptureControl<Grabber, Box<dyn std::error::Error + Send + Sync>>>,
}

impl CaptureStream for WinStream {
    fn stop(&mut self) {
        if let Some(c) = self.control.take() {
            let _ = c.stop();
        }
    }
}

impl Drop for WinStream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn settings<T: TryInto<GraphicsCaptureItemType>>(item: T, slot: FrameSlot) -> Settings<FrameSlot, T> {
    Settings::new(item, CursorCaptureSettings::WithCursor, DrawBorderSettings::WithoutBorder, SecondaryWindowSettings::Default, MinimumUpdateIntervalSettings::Default, DirtyRegionSettings::Default, ColorFormat::Bgra8, slot)
}

fn berr(e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Backend(e.to_string())
}

impl CaptureBackend for WindowsBackend {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn permission(&self) -> Permission {
        Permission::Unknown // no per-app screen recording permission on Windows
    }

    fn list_sources(&mut self) -> Result<Vec<SourceInfo>, CaptureError> {
        let mut out = Vec::new();
        let mut monitors = Monitor::enumerate().map_err(berr)?;
        // primary first
        if let Ok(p) = Monitor::primary() {
            if let Ok(pi) = p.index() {
                monitors.sort_by_key(|m| if m.index().ok() == Some(pi) { 0 } else { 1 });
            }
        }
        for (i, m) in monitors.iter().enumerate() {
            out.push(SourceInfo { native_id: m.as_raw_hmonitor() as usize as u64, kind: SourceKind::Display, index: i, title: m.name().unwrap_or_else(|_| format!("Display {i}")), app: String::new(), owner_pid: 0, width: m.width().unwrap_or(0), height: m.height().unwrap_or(0), excluded: None });
        }
        for w in Window::enumerate().map_err(berr)? {
            if !w.is_valid() {
                continue;
            }
            let title = w.title().unwrap_or_default();
            if title.is_empty() {
                continue;
            }
            let (ww, wh) = (w.width().unwrap_or(0).max(0) as u32, w.height().unwrap_or(0).max(0) as u32);
            if ww < 32 || wh < 32 {
                continue;
            }
            out.push(SourceInfo { native_id: w.as_raw_hwnd() as usize as u64, kind: SourceKind::Window, index: 0, title, app: w.process_name().unwrap_or_default(), owner_pid: w.process_id().unwrap_or(0), width: ww, height: wh, excluded: None });
        }
        let _ = self.own_pid;
        Ok(out)
    }

    fn start(&mut self, src: &SourceInfo, slot: FrameSlot) -> Result<Box<dyn CaptureStream>, CaptureError> {
        let control = match src.kind {
            SourceKind::Display => {
                let m = Monitor::enumerate().map_err(berr)?.into_iter().find(|m| m.as_raw_hmonitor() as usize as u64 == src.native_id).ok_or_else(|| CaptureError::NotFound(format!("display {} is gone", src.index)))?;
                Grabber::start_free_threaded(settings(m, slot.clone())).map_err(berr)?
            }
            SourceKind::Window => {
                let w = Window::enumerate().map_err(berr)?.into_iter().find(|w| w.as_raw_hwnd() as usize as u64 == src.native_id).ok_or_else(|| CaptureError::NotFound(format!("window {:?} is gone", src.title)))?;
                Grabber::start_free_threaded(settings(w, slot.clone())).map_err(berr)?
            }
        };
        Ok(Box::new(WinStream { control: Some(control) }))
    }
}

/// Exclude one of our own windows from every screen capture (Windows 10 2004+).
pub fn exclude_hwnd_from_capture(hwnd: isize) -> Result<(), String> {
    use ::windows::Win32::Foundation::HWND;
    use ::windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};
    // SAFETY: `hwnd` is a live window handle owned by this process.
    unsafe { SetWindowDisplayAffinity(HWND(hwnd as *mut _), WDA_EXCLUDEFROMCAPTURE) }.map_err(|e| e.to_string())
}
