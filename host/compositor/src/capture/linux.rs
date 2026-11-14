//! Linux screen capture through the xdg-desktop-portal ScreenCast interface and PipeWire.
//! Built only with `--features linux-capture` on Linux. **Never run on a real Linux desktop** (it is compiled in CI;
//! the pure parts, `pixels` and `portal`, are tested everywhere).
//!
//! How it works: the portal shows its own picker (monitor or window) when a source is started; the choice is remembered
//! through a restore token so the picker is not shown again; frames arrive over PipeWire as shared memory and are
//! converted to BGRA in memory (nothing is written to disk). The portal cannot exclude our own window, so after the user
//! has chosen, a monitor that is the glasses' own display is refused (feedback loop).
//!
//! The sources this backend lists are placeholders for "ask the portal": `display:0` (a screen) and `window:portal` (a window).

use super::pixels::{to_bgra, PixelFormat};
use super::portal::{is_glasses_display, RectI, TokenStore};
use super::{CaptureBackend, CaptureError, CaptureStream, Frame, FrameSlot, Permission, SourceInfo, SourceKind};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType, Stream as PortalStreamInfo};
use ashpd::desktop::{PersistMode, Session};
use pipewire as pw;
use pw::{properties::properties, spa};
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DISPLAY_ID: u64 = 1;
const WINDOW_ID: u64 = 2;

pub struct PortalBackend {
    glasses: Arc<Mutex<Vec<RectI>>>,
    tokens: TokenStore,
}

impl PortalBackend {
    pub fn new() -> PortalBackend {
        let path = glassesd::config::default_config_dir().join("portal_tokens.json");
        PortalBackend { glasses: Arc::new(Mutex::new(vec![])), tokens: TokenStore::new(Some(path)) }
    }
}

impl CaptureBackend for PortalBackend {
    fn name(&self) -> &'static str {
        "linux-portal"
    }

    fn permission(&self) -> Permission {
        Permission::Unknown // the portal asks the user itself, when a source is started
    }

    fn list_sources(&mut self) -> Result<Vec<SourceInfo>, CaptureError> {
        Ok(vec![
            SourceInfo { native_id: DISPLAY_ID, kind: SourceKind::Display, index: 0, title: "Screen (choose in the system dialog)".into(), app: "xdg-desktop-portal".into(), owner_pid: 0, width: 0, height: 0, excluded: None },
            SourceInfo { native_id: WINDOW_ID, kind: SourceKind::Window, index: 0, title: "Window (choose in the system dialog)".into(), app: "portal".into(), owner_pid: 0, width: 0, height: 0, excluded: None },
        ])
    }

    fn start(&mut self, src: &SourceInfo, slot: FrameSlot) -> Result<Box<dyn CaptureStream>, CaptureError> {
        let monitor = src.kind == SourceKind::Display;
        let key = if monitor { "display:0".to_string() } else { "window:portal".to_string() };
        let stop = Arc::new(AtomicBool::new(false));
        let fail = Arc::new(Mutex::new(None::<String>));
        let (stop2, fail2, glasses, tokens) = (stop.clone(), fail.clone(), self.glasses.clone(), self.tokens.clone());
        let join = std::thread::Builder::new()
            .name("portal-capture".into())
            .spawn(move || {
                if let Err(e) = run(monitor, &key, slot, glasses, tokens, stop2) {
                    *fail2.lock().unwrap() = Some(e);
                }
            })
            .map_err(|e| CaptureError::Backend(e.to_string()))?;
        Ok(Box::new(PortalStream { stop, fail, join: Some(join) }))
    }

    fn note_glasses_display(&mut self, x: i32, y: i32, w: u32, h: u32) {
        let mut g = self.glasses.lock().unwrap();
        if !g.contains(&(x, y, w, h)) {
            g.push((x, y, w, h));
        }
    }
}

struct PortalStream {
    stop: Arc<AtomicBool>,
    fail: Arc<Mutex<Option<String>>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl CaptureStream for PortalStream {
    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
    fn failure(&mut self) -> Option<String> {
        self.fail.lock().unwrap().take()
    }
}

impl Drop for PortalStream {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Ask the portal (shows the picker unless a restore token applies); returns the open session, the chosen stream and the PipeWire fd.
async fn open_portal(monitor: bool, token: Option<String>) -> Result<(Session<Screencast>, PortalStreamInfo, OwnedFd, Option<String>), String> {
    let proxy = Screencast::new().await.map_err(|e| format!("the desktop's screen-capture portal is not available ({e}); install xdg-desktop-portal and a backend for your desktop"))?;
    let session = proxy.create_session(Default::default()).await.map_err(|e| e.to_string())?;
    proxy
        .select_sources(
            &session,
            SelectSourcesOptions::default()
                .set_cursor_mode(CursorMode::HIDDEN)
                .set_sources(if monitor { SourceType::MONITOR } else { SourceType::WINDOW })
                .set_multiple(false)
                .set_restore_token(token.as_deref())
                .set_persist_mode(PersistMode::ExplicitlyRevoked),
        )
        .await
        .map_err(|e| e.to_string())?;
    let response = proxy
        .start(&session, None, Default::default())
        .await
        .map_err(|e| e.to_string())?
        .response()
        .map_err(|_| "screen sharing was cancelled".to_string())?;
    let stream = response.streams().first().cloned().ok_or_else(|| "nothing was selected to share".to_string())?;
    let new_token = response.restore_token().map(String::from);
    let fd = proxy.open_pipe_wire_remote(&session, Default::default()).await.map_err(|e| e.to_string())?;
    Ok((session, stream, fd, new_token))
}

fn run(monitor: bool, key: &str, slot: FrameSlot, glasses: Arc<Mutex<Vec<RectI>>>, tokens: TokenStore, stop: Arc<AtomicBool>) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let (session, stream, fd, new_token) = rt.block_on(open_portal(monitor, tokens.get(key)))?;
    if monitor && is_glasses_display(stream.position(), stream.size(), &glasses.lock().unwrap()) {
        let _ = rt.block_on(session.close());
        tokens.forget(key); // the next time the picker must be shown again
        return Err("that is the glasses' own display: capturing it would show the picture inside itself. Choose your computer's screen.".into());
    }
    if let Some(t) = new_token {
        tokens.set(key, &t);
    }
    let result = stream_frames(stream.pipe_wire_node_id(), fd, slot, &stop);
    let _ = rt.block_on(session.close());
    result
}

struct UserData {
    format: spa::param::video::VideoInfoRaw,
}

fn pixel_format(f: spa::param::video::VideoFormat) -> Option<PixelFormat> {
    use spa::param::video::VideoFormat as V;
    Some(if f == V::BGRx {
        PixelFormat::Bgrx
    } else if f == V::BGRA {
        PixelFormat::Bgra
    } else if f == V::RGBx {
        PixelFormat::Rgbx
    } else if f == V::RGBA {
        PixelFormat::Rgba
    } else if f == V::RGB {
        PixelFormat::Rgb
    } else if f == V::BGR {
        PixelFormat::Bgr
    } else {
        return None;
    })
}

fn stream_frames(node_id: u32, fd: OwnedFd, slot: FrameSlot, stop: &AtomicBool) -> Result<(), String> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopBox::new(None).map_err(|e| e.to_string())?;
    let context = pw::context::ContextBox::new(mainloop.loop_(), None).map_err(|e| e.to_string())?;
    let core = context.connect_fd(fd, None).map_err(|e| e.to_string())?;
    let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let seq = Arc::new(AtomicU64::new(0));

    let stream = pw::stream::StreamBox::new(&core, "glasses-capture", properties! { *pw::keys::MEDIA_TYPE => "Video", *pw::keys::MEDIA_CATEGORY => "Capture", *pw::keys::MEDIA_ROLE => "Screen" }).map_err(|e| e.to_string())?;

    let err2 = error.clone();
    let seq2 = seq.clone();
    let _listener = stream
        .add_local_listener_with_user_data(UserData { format: Default::default() })
        .state_changed(move |_, _, _, new| {
            if let pw::stream::StreamState::Error(msg) = new {
                *err2.lock().unwrap() = Some(format!("PipeWire stream error: {msg}"));
            }
        })
        .param_changed(|_, ud, id, param| {
            let Some(param) = param else { return };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Ok((mt, st)) = spa::param::format_utils::parse_format(param) else { return };
            if mt != spa::param::format::MediaType::Video || st != spa::param::format::MediaSubtype::Raw {
                return;
            }
            let _ = ud.format.parse(param);
        })
        .process(move |stream, ud| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let datas = buffer.datas_mut();
            let Some(d) = datas.first_mut() else { return };
            let (stride, size) = (d.chunk().stride().max(0) as usize, d.chunk().size() as usize);
            let (w, h) = (ud.format.size().width, ud.format.size().height);
            let Some(fmt) = pixel_format(ud.format.format()) else { return };
            let Some(bytes) = d.data() else { return };
            let bytes = &bytes[..size.min(bytes.len())];
            if let Some(bgra) = to_bgra(fmt, w, h, stride, bytes) {
                slot.put(Frame { w, h, bgra, captured_at: Instant::now(), seq: seq2.fetch_add(1, Ordering::Relaxed) });
            }
        })
        .register()
        .map_err(|e| e.to_string())?;

    // BGRx first: what compositors deliver natively, so usually a straight copy
    let obj = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(spa::param::format::FormatProperties::MediaType, Id, spa::param::format::MediaType::Video),
        spa::pod::property!(spa::param::format::FormatProperties::MediaSubtype, Id, spa::param::format::MediaSubtype::Raw),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            spa::param::video::VideoFormat::BGRx,
            spa::param::video::VideoFormat::BGRx,
            spa::param::video::VideoFormat::BGRA,
            spa::param::video::VideoFormat::RGBx,
            spa::param::video::VideoFormat::RGBA,
            spa::param::video::VideoFormat::RGB,
            spa::param::video::VideoFormat::BGR,
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle { width: 1920, height: 1080 },
            spa::utils::Rectangle { width: 1, height: 1 },
            spa::utils::Rectangle { width: 8192, height: 8192 }
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: 60, denom: 1 },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction { num: 240, denom: 1 }
        ),
    );
    let bytes: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &spa::pod::Value::Object(obj)).map_err(|e| format!("{e:?}"))?.0.into_inner();
    let mut params = [spa::pod::Pod::from_bytes(&bytes).ok_or("could not build the format request")?];

    stream.connect(spa::utils::Direction::Input, Some(node_id), pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS, &mut params).map_err(|e| e.to_string())?;

    // run until asked to stop (checked every 50 ms) or the stream breaks
    while !stop.load(Ordering::SeqCst) {
        mainloop.loop_().iterate(pw::loop_::Timeout::Finite(Duration::from_millis(50)));
        if let Some(e) = error.lock().unwrap().take() {
            return Err(e);
        }
    }
    Ok(())
}
