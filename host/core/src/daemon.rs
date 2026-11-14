//! glassesd core: device supervision, mode execution, input, overlay, calibration.

use crate::calibration::{plan_sync, CalibSession, CalibStore, Eye};
use crate::pattern::Pattern;
use crate::config::Config;
use crate::device::{DeviceClient, DeviceError, DeviceMsg};
use crate::display::{Applied, AudioController, DisplayBackend, DisplayManager, DisplayPolicy, GuardMode, Wanted};
use crate::imu::{ImuPipeline, Quat};
use crate::input::{Action, InputEvent, InputRouter, Mapping, Source};
use crate::mode::{ModeError, ModeManager, RendererPath, Step};
use crate::video::{self, Mismatch};
use crate::fov::Fov;
use crate::overlay::{Card, CardPatch, CardStyle, OverlayError, OverlayState, Toast};
use crate::worklayout::{LayoutStore, Preset, ScaleMode, SourceSpec, WorkLayout};
use glasses_proto::calib::SyncAction;
use glasses_proto::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, mpsc, RwLock};
use tracing::{debug, error, info, warn};

pub const SWITCH_BUDGET: Duration = Duration::from_secs(2);
pub const CARD_BUDGET_MS: u128 = 50;

pub trait AsyncStream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> AsyncStream for T {}
pub type BoxedStream = Box<dyn AsyncStream>;

/// Finds and opens the control link. USB (CDC) discovery is a later milestone.
pub trait Connector: Send + Sync {
    fn connect(&self) -> Pin<Box<dyn Future<Output = std::io::Result<BoxedStream>> + Send + '_>>;
}

pub struct TcpConnector(pub String);

impl Connector for TcpConnector {
    fn connect(&self) -> Pin<Box<dyn Future<Output = std::io::Result<BoxedStream>> + Send + '_>> {
        Box::pin(async move {
            let s = tokio::net::TcpStream::connect(&self.0).await?;
            Ok(Box::new(s) as BoxedStream)
        })
    }
}

/// Used when the daemon is built without the `hardware` feature: always "not found",
/// with a message that says why.
pub struct NoHardwareConnector;

impl Connector for NoHardwareConnector {
    fn connect(&self) -> Pin<Box<dyn Future<Output = std::io::Result<BoxedStream>> + Send + '_>> {
        Box::pin(async { Err(std::io::Error::new(std::io::ErrorKind::NotFound, "built without the `hardware` feature; set device.sim_addr to use the simulator")) })
    }
}

/// Everything the compositor needs, pushed as state changes. Also forwarded to API
/// clients (the compositor process) as `compositor` notifications, except `Orientation`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum CompositorCmd {
    Renderer { path: RendererPath },
    /// `software` = the compositor must apply them (the bridge does not).
    Offsets { offsets: EyeOffsets, software: bool },
    Overlay(OverlaySnapshot),
    Layout(WorkLayout),
    #[serde(skip)]
    Orientation(Quat),
    Recentre,
    /// Input or API activity happened (resets the idle policy). Rate-limited by the daemon.
    Activity,
    /// Burn-in protection settings for the monitors (per mode).
    BurnIn(crate::burnin_cfg::BurnInCfg),
    /// Focus mode: pause idle dim/blank (the orbit keeps running).
    FocusMode { on: bool },
    FocusMonitor { index: i32 },
    /// Calibration view on/off.
    Calibration { view: Option<CalibView> },
    OutputSbs { sbs: bool },
    /// Test pattern on/off.
    Pattern { pattern: Option<Pattern> },
    /// Panel field of view (derived target until measured values exist).
    Fov { h_deg: f32, source: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlaySnapshot {
    pub cards: Vec<Card>,
    pub toasts: Vec<Toast>,
    pub focus: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibView {
    pub offsets: EyeOffsets,
    pub eye: Eye,
    pub vertical_axis: bool,
    pub vertical_ok: bool,
    pub vertical_error_px: i16,
}

/// Snapshot a (re)connecting compositor needs to catch up.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompState {
    pub renderer: RendererPath,
    pub offsets: EyeOffsets,
    pub software_offsets: bool,
    pub output_sbs: bool,
    pub pattern: Option<Pattern>,
    pub calibration: Option<CalibView>,
    pub layout: WorkLayout,
    pub focus: usize,
    pub fov_h_deg: f32,
    pub fov_source: String,
    pub overlay: OverlaySnapshot,
    #[serde(default)]
    pub burn_in: crate::burnin_cfg::BurnInCfg,
    #[serde(default)]
    pub focus_mode: bool,
}

impl CompState {
    fn new() -> Self {
        CompState {
            renderer: RendererPath::Off,
            offsets: EyeOffsets::ZERO,
            software_offsets: true,
            output_sbs: true,
            pattern: None,
            calibration: None,
            layout: WorkLayout::preset(Preset::Single),
            focus: 0,
            fov_h_deg: crate::fov::PRODUCTION_H_DEG,
            fov_source: "preset production (derived target, not measured)".into(),
            overlay: OverlaySnapshot { cards: vec![], toasts: vec![], focus: None },
            burn_in: Default::default(),
            focus_mode: false,
        }
    }

    fn apply(&mut self, c: &CompositorCmd) {
        match c {
            CompositorCmd::Renderer { path } => self.renderer = *path,
            CompositorCmd::Offsets { offsets, software } => {
                self.offsets = offsets.clone();
                self.software_offsets = *software;
            }
            CompositorCmd::Overlay(o) => self.overlay = o.clone(),
            CompositorCmd::Layout(l) => {
                self.layout = l.clone();
                self.focus = self.focus.min(l.monitors.len().saturating_sub(1));
            }
            CompositorCmd::Fov { h_deg, source } => {
                self.fov_h_deg = *h_deg;
                self.fov_source = source.clone();
            }
            CompositorCmd::FocusMonitor { index } => self.focus = *index as usize,
            CompositorCmd::OutputSbs { sbs } => self.output_sbs = *sbs,
            CompositorCmd::Pattern { pattern } => self.pattern = *pattern,
            CompositorCmd::Calibration { view } => self.calibration = view.clone(),
            CompositorCmd::BurnIn(c) => self.burn_in = c.clone(),
            CompositorCmd::FocusMode { on } => self.focus_mode = *on,
            CompositorCmd::Orientation(_) | CompositorCmd::Recentre | CompositorCmd::Activity => {}
        }
    }
}

/// Frame-time report sent by the compositor (see `report_frame_stats`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FrameStatsReport {
    pub frames: u64,
    pub avg_ms: f32,
    pub p50_ms: f32,
    pub p99_ms: f32,
    pub max_ms: f32,
    pub missed: u64,
    pub fps: f32,
    pub target_hz: f32,
    pub window: String,
}

#[derive(Debug, Clone)]
pub struct ApiEvent {
    pub method: String,
    pub params: Value,
}

#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    #[error("method not found: {0}")]
    NotFound(String),
    #[error("invalid params: {0}")]
    Params(String),
    #[error("no glasses connected")]
    NoDevice,
    #[error("{0}")]
    App(String),
}

impl RpcError {
    pub fn code(&self) -> i32 {
        match self {
            RpcError::NotFound(_) => -32601,
            RpcError::Params(_) => -32602,
            RpcError::NoDevice => -32001,
            RpcError::App(_) => -32000,
        }
    }
}

impl From<DeviceError> for RpcError {
    fn from(e: DeviceError) -> Self {
        match e {
            DeviceError::Disconnected => RpcError::NoDevice,
            e => RpcError::App(format!("device: {e}")),
        }
    }
}
impl From<ModeError> for RpcError {
    fn from(e: ModeError) -> Self {
        RpcError::App(e.to_string())
    }
}
impl From<OverlayError> for RpcError {
    fn from(e: OverlayError) -> Self {
        RpcError::Params(e.to_string())
    }
}

#[derive(Default)]
struct State {
    video: (Option<Detected>, u16, u16, u16),
    video_setting: Option<VideoFormat>,
    /// Refresh ceiling imposed by the thermal policy (None = no cap).
    thermal_cap_hz: Option<u16>,
    ring_on_glasses: bool,
    /// The ring link as last reported by the glasses (steady states only).
    ring: Option<RingStatus>,
    display_warning: Option<String>,
    vrr: bool,
    display_last: Option<Value>,
    refresh_hz: u16,
    mismatch_warned: bool,
    mismatch_gen: u64,
}

pub struct Inner {
    cfg: Config,
    start: Instant,
    state: Mutex<State>,
    modes: tokio::sync::Mutex<ModeManager>,
    mode_now: Mutex<Mode>,
    overlay: Mutex<OverlayState>,
    layout: Mutex<WorkLayout>,
    events: broadcast::Sender<ApiEvent>,
    comp: mpsc::UnboundedSender<CompositorCmd>,
    display: Arc<DisplayManager>,
    audio: Arc<dyn AudioController>,
    store: CalibStore,
    mapping: Mapping,
    router: Mutex<InputRouter>,
    calib: Mutex<Option<CalibSession>>,
    calib_cache: Mutex<Calibration>,
    imu: Mutex<ImuPipeline>,
    anchor: AtomicBool,
    device: RwLock<Option<Arc<DeviceClient>>>,
    connector: Arc<dyn Connector>,
    pub last_overlay_latency_us: AtomicU64,
    input_tx: mpsc::UnboundedSender<InputEvent>,
    comp_state: Mutex<CompState>,
    layout_store: LayoutStore,
    capture_report: Mutex<Option<(Instant, Value)>>,
    orient: broadcast::Sender<OrientMsg>,
    anchor_report: Mutex<Option<(Instant, Value)>>,
    burn_report: Mutex<Option<(Instant, Value)>>,
    last_activity_ms: AtomicU64,
    thermal: Mutex<crate::thermal::ThermalPolicy>,
    frame_stats: Mutex<Option<FrameStatsReport>>,
}

#[derive(Clone)]
pub struct Daemon(pub Arc<Inner>);

/// One orientation sample for the compositor's last-moment reprojection.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct OrientMsg {
    /// w, x, y, z of the smoothed, recentred orientation.
    pub q: [f32; 4],
    /// When the daemon received the IMU sample (microseconds since the Unix epoch).
    pub t_us: u64,
}

pub fn unix_us() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0)
}

fn st_ring_set(inner: &Inner, r: RingStatus) {
    inner.state.lock().unwrap().ring = Some(r);
}

/// Software part of the head-motion budget (orientation received -> frame submitted).
pub const HEAD_MOTION_BUDGET_MS: f32 = 8.0;
/// What we tell the user the anchor costs the game's own input latency until measured.
pub const DEFAULT_CONTENT_LAG_MS: u32 = 20;

pub struct Platform {
    pub display: Arc<dyn DisplayBackend>,
    pub audio: Arc<dyn AudioController>,
    pub connector: Arc<dyn Connector>,
}

impl Daemon {
    /// Build the daemon. Returns the compositor command stream.
    pub fn new(cfg: Config, platform: Platform) -> (Daemon, mpsc::UnboundedReceiver<CompositorCmd>) {
        let (events, _) = broadcast::channel(256);
        let (comp, comp_rx) = mpsc::unbounded_channel();
        let (input_tx, input_rx) = mpsc::unbounded_channel();
        let store = CalibStore::new(cfg.dir().join("calibration"));
        let inner = Inner {
            start: Instant::now(),
            state: Mutex::new(State { refresh_hz: 60, ..Default::default() }),
            modes: tokio::sync::Mutex::new(ModeManager::new(cfg.modes.clone())),
            mode_now: Mutex::new(Mode::Off),
            overlay: Mutex::new(OverlayState::default()),
            layout: Mutex::new(WorkLayout::preset(Preset::Single)),
            events,
            comp,
            display: Arc::new(DisplayManager::new(platform.display.clone(), display_policy(&cfg, platform.display.name()))),
            audio: platform.audio,
            store,
            mapping: Mapping::from_cfg(&cfg.input),
            router: Mutex::new(InputRouter::new()),
            calib: Mutex::new(None),
            calib_cache: Mutex::new(Calibration::default()),
            imu: Mutex::new(ImuPipeline::new(cfg.imu.build())),
            anchor: AtomicBool::new(false),
            device: RwLock::new(None),
            connector: platform.connector,
            last_overlay_latency_us: AtomicU64::new(0),
            input_tx,
            comp_state: Mutex::new({
                let mut s = CompState::new();
                s.burn_in = cfg.burn_in.clone();
                s
            }),
            layout_store: LayoutStore::new(cfg.dir().join("work_layout.json")),
            capture_report: Mutex::new(None),
            orient: broadcast::channel(64).0,
            anchor_report: Mutex::new(None),
            burn_report: Mutex::new(None),
            last_activity_ms: AtomicU64::new(0),
            thermal: Mutex::new(crate::thermal::ThermalPolicy::new(cfg.thermal.clone())),
            frame_stats: Mutex::new(None),
            cfg,
        };
        let d = Daemon(Arc::new(inner));
        d.recover_display();
        d.load_initial_layout();
        d.spawn_input_loop(input_rx);
        d.spawn_overlay_expiry();
        d.spawn_thermal_poll();
        (d, comp_rx)
    }

    pub fn now_ms(&self) -> u64 {
        self.0.start.elapsed().as_millis() as u64
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ApiEvent> {
        self.0.events.subscribe()
    }

    fn emit(&self, method: &str, params: Value) {
        let _ = self.0.events.send(ApiEvent { method: method.into(), params });
    }

    fn comp(&self, c: CompositorCmd) {
        if !matches!(c, CompositorCmd::Orientation(_)) {
            self.0.comp_state.lock().unwrap().apply(&c);
            if let Ok(v) = serde_json::to_value(&c) {
                self.emit("compositor", v);
            }
        }
        let _ = self.0.comp.send(c);
    }

    /// True when the compositor must apply per-eye offsets itself (the bridge cannot).
    async fn software_offsets(&self) -> bool {
        match self.0.device.read().await.as_ref() {
            Some(d) => d.info.caps & caps::HW_EYE_OFFSETS == 0,
            None => true,
        }
    }

    async fn send_offsets(&self, offsets: EyeOffsets) {
        let software = self.software_offsets().await;
        self.comp(CompositorCmd::Offsets { offsets, software });
    }

    /// Something happened that proves a person is there (input event, API call). Tells the compositor at most once a second.
    pub fn note_activity(&self) {
        let now = self.now_ms();
        let last = self.0.last_activity_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= 1000 || last == 0 {
            self.0.last_activity_ms.store(now.max(1), Ordering::Relaxed);
            let _ = self.0.comp.send(CompositorCmd::Activity); // transient: not part of the snapshot
            if let Ok(v) = serde_json::to_value(&CompositorCmd::Activity) {
                self.emit("compositor", v);
            }
        }
    }

    /// Focus mode on/off (pauses idle dim/blank; the orbit keeps running).
    pub fn set_focus_mode(&self, on: bool) -> bool {
        self.comp(CompositorCmd::FocusMode { on });
        self.emit("focus_mode", json!({"enabled": on}));
        let now = self.now_ms();
        self.0.overlay.lock().unwrap().notify(if on { "Focus mode on: idle dimming paused".to_string() } else { "Focus mode off".to_string() }, 4000, now);
        self.push_overlay();
        on
    }

    pub fn focus_mode(&self) -> bool {
        self.0.comp_state.lock().unwrap().focus_mode
    }

    pub fn toggle_focus_mode(&self) -> bool {
        self.set_focus_mode(!self.focus_mode())
    }

    /// The compositor's burn-in measurements (orbit, idle state, static dimming).
    pub fn report_burn_in(&self, v: Value) {
        *self.0.burn_report.lock().unwrap() = Some((Instant::now(), v));
    }

    pub fn burn_in_report(&self) -> Value {
        let cfg = self.0.comp_state.lock().unwrap().burn_in.clone();
        let live = self.0.burn_report.lock().unwrap().as_ref().map(|(at, v)| {
            let mut v = v.clone();
            v["age_ms"] = json!(at.elapsed().as_millis() as u64);
            v
        });
        json!({"focus_mode": self.focus_mode(), "config": cfg, "compositor": live})
    }

    pub fn compositor_state(&self) -> Value {
        serde_json::to_value(&*self.0.comp_state.lock().unwrap()).unwrap_or(Value::Null)
    }

    pub fn report_frame_stats(&self, r: FrameStatsReport) {
        info!(avg_ms = r.avg_ms, p99_ms = r.p99_ms, missed = r.missed, fps = r.fps, target_hz = r.target_hz, window = %r.window, "compositor frame stats");
        *self.0.frame_stats.lock().unwrap() = Some(r);
    }

    pub fn mode(&self) -> Mode {
        *self.0.mode_now.lock().unwrap()
    }

    pub fn config(&self) -> &Config {
        &self.0.cfg
    }

    async fn device(&self) -> Result<Arc<DeviceClient>, RpcError> {
        match self.0.device.read().await.as_ref() {
            Some(d) if d.is_alive() => Ok(d.clone()),
            _ => Err(RpcError::NoDevice),
        }
    }

    /// Queue an input event (API injection or HID source).
    pub fn inject(&self, ev: InputEvent) {
        let _ = self.0.input_tx.send(ev);
    }

    // ───────────────────────── supervision ─────────────────────────

    /// Hot-plug supervisor: connect, serve, and reconnect forever.
    pub async fn run(&self) {
        let mut backoff = Duration::from_millis(250);
        loop {
            match self.0.connector.connect().await {
                Ok(stream) => match DeviceClient::connect(stream).await {
                    Ok(client) => {
                        backoff = Duration::from_millis(250);
                        self.serve_device(client).await;
                    }
                    Err(e) => warn!(error = %e, "glasses found but handshake failed"),
                },
                Err(e) => debug!(error = %e, "no glasses yet"),
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(2));
        }
    }

    async fn serve_device(&self, client: Arc<DeviceClient>) {
        let serial = client.info.serial.clone();
        info!(%serial, fw = ?client.info.fw, panel = %client.info.panel_type, "glasses connected");
        let mut sub = client.subscribe();
        *self.0.device.write().await = Some(client.clone());
        {
            let mut st = self.0.state.lock().unwrap();
            st.video = (Some(client.info.state.video_detected), 0, 0, 0);
            st.video_setting = Some(client.info.state.video_setting);
            st.ring_on_glasses = client.info.state.ring_connected;
        }
        self.0.router.lock().unwrap().glasses_ring_connected = client.info.state.ring_connected;
        if let Ok(ResponseBody::Ring(r)) = client.call(Request::GetRing).await {
            st_ring_set(&self.0, r);
        }

        if let Err(e) = self.on_connected(&client).await {
            warn!(error = %e, "post-connect setup failed");
        }
        self.evaluate_mismatch();
        self.send_fov(client.info.panel_w as u32, client.info.panel_h as u32);
        self.emit("device_connected", json!({"serial": serial, "firmware": format!("{}.{}.{}", client.info.fw.0, client.info.fw.1, client.info.fw.2), "panel": client.info.panel_type}));

        let ka = {
            let (c, every) = (client.clone(), Duration::from_millis(self.0.cfg.device.keepalive_ms));
            tokio::spawn(async move {
                let mut n = 0u32;
                loop {
                    tokio::time::sleep(every).await;
                    n = n.wrapping_add(1);
                    match c.call(Request::Ping { nonce: n }).await {
                        Ok(_) => {}
                        Err(DeviceError::Disconnected) => break,
                        Err(e) => warn!(error = %e, "keepalive failed"),
                    }
                }
            })
        };

        loop {
            match sub.recv().await {
                Ok(DeviceMsg::Event(e)) => self.on_device_event(e).await,
                Ok(DeviceMsg::Disconnected) | Err(broadcast::error::RecvError::Closed) => break,
                Err(broadcast::error::RecvError::Lagged(n)) => warn!(dropped = n, "device events lagged"),
            }
        }
        ka.abort();
        *self.0.device.write().await = None;
        self.0.anchor.store(false, Ordering::SeqCst);
        if self.0.calib.lock().unwrap().take().is_some() {
            self.comp(CompositorCmd::Calibration { view: None });
        }
        self.restore_display().await;
        warn!(%serial, "glasses disconnected");
        self.emit("device_disconnected", json!({"serial": serial}));
    }

    async fn on_connected(&self, c: &Arc<DeviceClient>) -> Result<(), RpcError> {
        // the glasses may have changed state while we were away: re-derive from their next events and the temperature
        self.0.thermal.lock().unwrap().reconnected();
        self.0.state.lock().unwrap().thermal_cap_hz = None;
        {
            let t = c.info.state.temp_c_x10;
            if t != 0x7FFF {
                let _ = self.0.thermal.lock().unwrap().on_temp(t, self.now_s());
            }
        }
        c.call(Request::HostClaim { lease_ms: self.0.cfg.device.lease_ms }).await?;
        self.sync_calibration(c).await;
        // Restore the mode we were in before an unplug, else enter the start mode.
        let want = {
            let m = self.0.modes.lock().await.current();
            if m == Mode::Off { self.0.cfg.device.start_mode } else { m }
        };
        {
            // The device came up in STANDALONE defaults: re-apply from scratch.
            self.0.modes.lock().await.force(Mode::Off);
            *self.0.mode_now.lock().unwrap() = Mode::Off;
        }
        if want != Mode::Off {
            // OFF -> GAME is not a legal transition; the way back goes through WORK
            let path: &[Mode] = if want == Mode::Game { &[Mode::Work, Mode::Game] } else { &[Mode::Work] };
            for m in path {
                if let Err(e) = self.set_mode(*m).await {
                    warn!(error = %e, "could not enter {m:?} after connect");
                    break;
                }
            }
        }
        Ok(())
    }

    async fn sync_calibration(&self, c: &Arc<DeviceClient>) {
        let serial = c.info.serial.clone();
        let dev = match c.call(Request::GetCalibration).await {
            Ok(ResponseBody::Calibration(d)) => *d,
            other => return warn!(?other, "cannot read device calibration"),
        };
        let host = match self.0.store.load(&serial) {
            Ok(h) => h,
            Err(e) => {
                warn!(error = %e, "host calibration unreadable; using device copy");
                None
            }
        };
        let current = match plan_sync(host.as_ref(), &dev) {
            SyncAction::InSync => host.unwrap_or(dev),
            SyncAction::PushToDevice => {
                let h = host.expect("push implies host copy");
                if c.call(Request::SetCalibration(h.clone())).await.is_ok() && c.call(Request::SaveCalibration).await.is_ok() {
                    info!(generation = h.generation, "pushed calibration to device");
                }
                h
            }
            SyncAction::PullFromDevice => {
                if let Err(e) = self.0.store.save(&serial, &dev) {
                    warn!(error = %e, "could not mirror device calibration to host");
                } else {
                    info!(generation = dev.generation, "pulled calibration from device");
                }
                dev
            }
        };
        *self.0.calib_cache.lock().unwrap() = current.clone();
        self.send_offsets(current.offsets).await;
    }

    // ───────────────────────── thermal ─────────────────────────

    fn now_s(&self) -> u64 {
        self.0.start.elapsed().as_secs()
    }

    async fn on_thermal(&self, level: ThermalLevel, cap_permille: u16, temp_x10: i16) {
        let notice = self.0.thermal.lock().unwrap().on_event(level, cap_permille, temp_x10, self.now_s());
        self.emit("thermal_warning", json!({"level": level, "temp_c": temp_x10 as f32 / 10.0, "brightness_cap_permille": cap_permille}));
        if let Some(n) = notice {
            let now = self.now_ms();
            self.0.overlay.lock().unwrap().notify(n, 7000, now);
            self.push_overlay();
        }
        self.apply_thermal().await;
    }

    async fn on_temperature(&self, temp_x10: i16) {
        let notice = self.0.thermal.lock().unwrap().on_temp(temp_x10, self.now_s());
        if let Some(n) = notice {
            let now = self.now_ms();
            self.0.overlay.lock().unwrap().notify(n, 7000, now);
            self.push_overlay();
            self.apply_thermal().await;
        }
    }

    /// Make the host follow the policy: the persistent indicator, the refresh ceiling, the anchor.
    async fn apply_thermal(&self) {
        let d = self.0.thermal.lock().unwrap().decision();
        // persistent indicator
        {
            let mut o = self.0.overlay.lock().unwrap();
            match &d.indicator {
                Some(t) => {
                    let _ = o.show_card(Some("thermal".into()), CardStyle::Strip, "Thermal".into(), t.clone(), None, None, self.now_ms());
                }
                None => {
                    let _ = o.dismiss_card("thermal");
                }
            }
        }
        self.push_overlay();
        // refresh ceiling: re-apply the current mode's refresh through the cap
        let changed = {
            let mut st = self.0.state.lock().unwrap();
            let c = st.thermal_cap_hz != d.refresh_cap_hz;
            st.thermal_cap_hz = d.refresh_cap_hz;
            c
        };
        if changed {
            let (mode, base) = {
                let mm = self.0.modes.lock().await;
                (mm.current(), mm.bundle(mm.current()))
            };
            if mode != Mode::Off {
                if let Ok(dev) = self.device().await {
                    let _ = self.exec_step(&dev, &Step::Refresh { hz: base.refresh_hz, vrr: base.vrr }).await;
                }
            }
        }
        // the anchor is not allowed while hot
        if !d.anchor_allowed && self.0.anchor.load(Ordering::SeqCst) {
            let _ = self.set_anchor(false).await;
        }
    }

    pub fn thermal_report(&self) -> Value {
        let t = self.0.thermal.lock().unwrap();
        let d = t.decision();
        json!({
            "level": t.level(), "cap_permille": t.cap_permille(), "temp_c": t.temp_c(), "assumed": t.assumed(),
            "refresh_cap_hz": d.refresh_cap_hz, "anchor_allowed": d.anchor_allowed, "indicator": d.indicator,
            "history": t.history().map(|(s, v)| json!([s, *v as f32 / 10.0])).collect::<Vec<_>>(),
        })
    }

    fn spawn_thermal_poll(&self) {
        let d = self.clone();
        let every = Duration::from_secs(self.0.cfg.thermal.poll_s.max(1));
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(every);
            loop {
                iv.tick().await;
                if let Ok(info) = d.device_info().await {
                    if info.state.temp_c_x10 != 0x7FFF {
                        d.on_temperature(info.state.temp_c_x10).await;
                    }
                }
            }
        });
    }

    // ───────────────────────── ring link ─────────────────────────

    /// What the user is told for a ring status ("Ring paired: <name>", ...); None = nothing to say.
    pub fn ring_text(s: &RingStatus) -> Option<String> {
        let why = |r: u8| match r {
            ring_reason::TIMEOUT => "no ring found in time",
            ring_reason::AUTH_FAILED => "authentication failed",
            ring_reason::WINDOW_CLOSED => "pairing window is closed",
            ring_reason::INCOMPATIBLE => "ring protocol version not supported",
            ring_reason::BOND_LOST => "bond lost",
            _ => "error",
        };
        match s.state {
            RingState::Paired => Some(format!("Ring paired: {}", s.name)),
            RingState::PairFailed => Some(format!("Ring pairing failed: {}", why(s.reason))),
            RingState::Forgotten => Some("Ring forgotten".into()),
            RingState::Incompatible => Some("Ring not supported (protocol version)".into()),
            RingState::PairingOpen => Some(format!("Ring pairing open ({} s)", s.window_s)),
            RingState::HidLearned => Some(format!("Remote learned: {}", s.name)),
            RingState::HidLearnFailed => Some(format!("Remote learn failed: {}", if s.reason == ring_reason::TABLE_FULL { "the remote table is full" } else { "no key pressed in time" })),
            _ => None,
        }
    }

    async fn on_ring_status(&self, s: RingStatus) {
        let steady = matches!(s.state, RingState::None | RingState::Searching | RingState::Connecting | RingState::Connected | RingState::PairingOpen);
        if steady {
            self.0.state.lock().unwrap().ring = Some(s.clone());
        }
        let text = Self::ring_text(&s);
        if let Some(t) = &text {
            let now = self.now_ms();
            self.0.overlay.lock().unwrap().notify(t.clone(), 6000, now);
            self.push_overlay();
        }
        self.emit("ring_status", json!({"state": s.state, "name": s.name, "reason": s.reason, "battery": s.battery, "window_s": s.window_s, "text": text}));
        // fold the transient result into the steady picture (connected / searching / none)
        if let Ok(d) = self.device().await {
            if let Ok(ResponseBody::Ring(cur)) = d.call(Request::GetRing).await {
                self.0.router.lock().unwrap().glasses_ring_connected = cur.state == RingState::Connected;
                self.0.state.lock().unwrap().ring = Some(cur);
            }
        }
    }

    pub async fn get_ring(&self) -> Result<RingStatus, RpcError> {
        match self.device().await?.call(Request::GetRing).await? {
            ResponseBody::Ring(s) => {
                self.0.state.lock().unwrap().ring = Some(s.clone());
                Ok(s)
            }
            _ => Err(RpcError::App("unexpected response".into())),
        }
    }

    /// Open (or close) the 60 s window in which a new ring may bond.
    pub async fn ring_pairing(&self, open: bool) -> Result<RingStatus, RpcError> {
        self.device().await?.call(Request::RingPairing { open }).await?;
        self.get_ring().await
    }

    pub async fn forget_ring(&self) -> Result<RingStatus, RpcError> {
        self.device().await?.call(Request::RingForget).await?;
        self.get_ring().await
    }

    pub async fn set_ring_mapping(&self, kind: u8, action: u8) -> Result<Vec<u8>, RpcError> {
        let d = self.device().await?;
        d.call(Request::SetRingMapping { kind, action }).await?;
        self.get_ring_mapping().await
    }

    /// HID fallback: bind the next key pressed on a bonded remote to `target` (0 button, 1 swipe up, 2 swipe down; 255 cancels).
    pub async fn ring_learn(&self, target: u8) -> Result<(), RpcError> {
        self.device().await?.call(Request::RingLearn { target }).await?;
        Ok(())
    }

    pub async fn hid_map(&self) -> Result<Vec<(u16, u8)>, RpcError> {
        match self.device().await?.call(Request::GetHidMap).await? {
            ResponseBody::HidMap(m) => Ok(m),
            _ => Err(RpcError::App("unexpected response".into())),
        }
    }

    pub async fn clear_hid_map(&self) -> Result<(), RpcError> {
        self.device().await?.call(Request::ClearHidMap).await?;
        Ok(())
    }

    pub async fn get_ring_mapping(&self) -> Result<Vec<u8>, RpcError> {
        match self.device().await?.call(Request::GetRingMapping).await? {
            ResponseBody::RingMapping(m) => Ok(m),
            _ => Err(RpcError::App("unexpected response".into())),
        }
    }

    // ───────────────────────── device events ─────────────────────────

    async fn on_device_event(&self, e: Event) {
        match e {
            Event::Ring { kind, .. } => self.inject(InputEvent { kind, source: Source::Glasses }),
            Event::Button { action, .. } => {
                if let Some(kind) = action.as_ring_kind() {
                    self.inject(InputEvent { kind, source: Source::Glasses });
                }
            }
            Event::Thermal { temp_c_x10, level, cap_permille } => self.on_thermal(level, cap_permille, temp_c_x10).await,
            Event::RingStatus(s) => self.on_ring_status(s).await,
            Event::Fault { code, detail } => {
                error!(code, detail, "device fault");
                self.emit("fault", json!({"code": code, "detail": detail}));
            }
            Event::VideoFormatChanged { detected, width, height, hz } => {
                self.0.state.lock().unwrap().video = (Some(detected), width, height, hz);
                self.emit("video_format_changed", json!({"format": detected, "width": width, "height": height, "hz": hz}));
                self.evaluate_mismatch();
                // AUTO follows the source: keep the OS mode and compositor output in step.
                let auto = self.0.state.lock().unwrap().video_setting == Some(VideoFormat::Auto);
                if auto && self.mode() != Mode::Off {
                    self.apply_display().await;
                }
            }
            Event::ImuSample(s) => self.on_imu(s),
        }
    }

    /// Feed an orientation sample from any source (CDC event in the simulator, HID on hardware).
    pub fn feed_imu(&self, s: ImuSample) {
        self.on_imu(s)
    }

    fn on_imu(&self, s: ImuSample) {
        if !self.0.anchor.load(Ordering::Relaxed) {
            return;
        }
        let t0 = Instant::now();
        let t = self.0.start.elapsed().as_secs_f32();
        let q = self.0.imu.lock().unwrap().push(s.quat(), t);
        self.comp(CompositorCmd::Orientation(q));
        let _ = self.0.orient.send(OrientMsg { q: [q.w, q.x, q.y, q.z], t_us: unix_us() });
        let us = t0.elapsed().as_micros();
        if us > 1000 {
            warn!(us, "orientation processing slow (budget: part of 8 ms)");
        }
    }

    // ───────────────────────── mode switching ─────────────────────────

    /// Switch mode: planned by the state machine, executed with a 2 s budget,
    /// rolled back to the previous bundle on failure.
    pub async fn set_mode(&self, target: Mode) -> Result<Mode, RpcError> {
        let dev = self.device().await?;
        let mut mm = self.0.modes.lock().await;
        let t = mm.begin(target)?;
        if t.steps.is_empty() {
            return Ok(mm.current());
        }
        let started = Instant::now();
        let run = tokio::time::timeout(SWITCH_BUDGET, async {
            for s in &t.steps {
                self.exec_step(&dev, s).await?;
            }
            Ok::<(), RpcError>(())
        })
        .await;
        let result = match run {
            Ok(r) => r,
            Err(_) => Err(RpcError::App(format!("mode switch exceeded {} ms", SWITCH_BUDGET.as_millis()))),
        };
        if let Err(e) = result {
            warn!(error = %e, from = ?t.from, to = ?t.to, "mode switch failed; rolling back");
            let _ = tokio::time::timeout(SWITCH_BUDGET, async {
                for s in &mm.steps_for(t.from) {
                    let _ = self.exec_step(&dev, s).await;
                }
            })
            .await;
            return Err(e);
        }
        let prev = mm.current();
        mm.commit(&t);
        *self.0.mode_now.lock().unwrap() = target;
        self.0.anchor.store(false, Ordering::SeqCst);
        if self.pattern().is_some() {
            self.comp(CompositorCmd::Pattern { pattern: None });
        }
        info!(from = ?prev, to = ?target, ms = started.elapsed().as_millis() as u64, "mode switched");
        self.evaluate_mismatch();
        self.emit("mode_changed", json!({"mode": target, "previous": prev}));
        Ok(target)
    }

    /// Reverse the last mode switch.
    pub async fn revert_mode(&self) -> Result<Mode, RpcError> {
        let t = self.0.modes.lock().await.revert()?;
        self.set_mode(t.to).await
    }

    async fn exec_step(&self, dev: &Arc<DeviceClient>, s: &Step) -> Result<(), RpcError> {
        match s {
            Step::PanelPower(on) => {
                dev.call(Request::SetPanelPower(*on)).await?;
            }
            Step::DeviceMode(m) => {
                dev.call(Request::SetMode(*m)).await?;
            }
            Step::VideoFormat(f) => {
                dev.call(Request::SetVideoFormat(*f)).await?;
                self.0.state.lock().unwrap().video_setting = Some(*f);
            }
            Step::Refresh { hz, vrr } => {
                // a thermal cap lowers what the mode asked for; the mode's own value is never overwritten
                let hz = &{
                    let cap = self.0.state.lock().unwrap().thermal_cap_hz;
                    cap.map_or(*hz, |c| (*hz).min(c))
                };
                {
                    let mut st = self.0.state.lock().unwrap();
                    st.refresh_hz = *hz;
                    st.vrr = *vrr;
                }
                let _ = dev.call(Request::SetRefreshHint(*hz)).await?; // `accepted = false` is advisory
                self.apply_display().await;
            }
            Step::Dimming(v) => {
                dev.call(Request::SetDimming(*v)).await?;
            }
            Step::Brightness(v) => {
                dev.call(Request::SetBrightness(*v)).await?;
            }
            Step::Renderer(r) => self.comp(CompositorCmd::Renderer { path: *r }),
            Step::Imu(on) => {
                dev.call(Request::ImuEnable { enable: *on, rate_hz: 0 }).await?;
                if *on {
                    self.0.imu.lock().unwrap().recentre();
                }
            }
            Step::Audio(p) => self.0.audio.set_profile(*p),
            Step::RestoreDisplay => self.restore_display().await,
        }
        Ok(())
    }

    /// Whether the bridge output is currently side-by-side.
    fn output_sbs(&self) -> bool {
        let st = self.0.state.lock().unwrap();
        match st.video_setting {
            Some(VideoFormat::Sbs) => true,
            Some(VideoFormat::TwoD) => false,
            _ => st.video.0 == Some(Detected::Sbs),
        }
    }

    /// Change the glasses display to the mode the current bundle and video format need, through
    /// the display manager (which never touches any other display), and tell the compositor which
    /// layout to output. A missing glasses display or a refused mode is reported, never fatal.
    async fn apply_display(&self) {
        let (hz, vrr) = {
            let st = self.0.state.lock().unwrap();
            (st.refresh_hz as u32, st.vrr)
        };
        let (pw, ph) = match self.0.device.read().await.as_ref() {
            Some(d) => (d.info.panel_w as u32, d.info.panel_h as u32),
            None => return,
        };
        let sbs = self.output_sbs();
        let want = Wanted { width: if sbs { pw * 2 } else { pw }, height: ph, hz, vrr };
        let mgr = self.0.display.clone();
        let w2 = want.clone();
        let t0 = Instant::now();
        let res = tokio::task::spawn_blocking(move || mgr.apply(&w2)).await;
        let (warning, last) = match res {
            Ok(Ok(Applied::Changed { from, to, took })) => (None, json!({"result": "changed", "from": from.label(), "to": to.label(), "took_ms": took.as_millis() as u64})),
            Ok(Ok(Applied::Unchanged(m))) => (None, json!({"result": "unchanged", "mode": m.label()})),
            Ok(Ok(Applied::NoTarget)) => (None, json!({"result": "no glasses display found: nothing was changed"})),
            Ok(Err(e)) => {
                warn!(error = %e, wanted = %format!("{}x{}@{}", want.width, want.height, want.hz), "display mode not applied");
                (Some(e.to_string()), json!({"result": "error", "message": e.to_string()}))
            }
            Err(e) => (Some(e.to_string()), json!({"result": "error", "message": e.to_string()})),
        };
        debug!(ms = t0.elapsed().as_millis() as u64, "apply_display");
        {
            let mut st = self.0.state.lock().unwrap();
            st.display_warning = warning;
            st.display_last = Some(last);
        }
        self.comp(CompositorCmd::OutputSbs { sbs });
    }

    /// Put the glasses display back to the mode it had before we first changed it.
    pub async fn restore_display(&self) {
        let mgr = self.0.display.clone();
        match tokio::task::spawn_blocking(move || mgr.restore()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                warn!(error = %e, "could not restore the display mode (the guard and journal stay armed)");
                self.0.state.lock().unwrap().display_warning = Some(format!("restore failed: {e}"));
            }
            Err(e) => warn!(error = %e, "restore task failed"),
        }
    }

    /// At startup: undo a display change a previous run left behind (crash, power cut).
    fn recover_display(&self) {
        let Some(j) = self.0.cfg.dir().join("display_restore.json").to_str().map(std::path::PathBuf::from) else { return };
        match DisplayManager::recover(&j) {
            Ok(Some(r)) => warn!(display = %r.display_id, mode = %r.original.label(), "restored a display mode a previous run left behind"),
            Ok(None) => {}
            Err(e) => warn!(error = %e, "could not recover the display from the previous run"),
        }
    }

    /// Orderly shutdown: release the glasses and put the display back.
    pub async fn shutdown(&self) {
        if let Ok(d) = self.device().await {
            let _ = d.call(Request::HostClaim { lease_ms: 0 }).await;
        }
        self.restore_display().await;
    }

    /// Restore the display mode if this process panics (the guard covers abort and kill -9).
    pub fn install_panic_restore(&self) {
        self.0.display.install_panic_restore();
    }

    /// Everything about display control for `get_displays`.
    pub fn display_report(&self) -> Value {
        json!({"manager": self.0.display.status(), "displays": self.0.display.inventory(), "last_change": self.0.state.lock().unwrap().display_last.clone()})
    }

    // ───────────────────────── simple device setters ─────────────────────────

    pub async fn set_dimming(&self, permille: u16) -> Result<u16, RpcError> {
        let d = self.device().await?;
        match d.call(Request::SetDimming(permille)).await? {
            ResponseBody::Applied(v) => Ok(v),
            _ => Err(RpcError::App("unexpected response".into())),
        }
    }

    pub async fn set_brightness(&self, permille: u16) -> Result<u16, RpcError> {
        let d = self.device().await?;
        match d.call(Request::SetBrightness(permille)).await? {
            ResponseBody::Applied(v) => Ok(v),
            _ => Err(RpcError::App("unexpected response".into())),
        }
    }

    /// Set the bridge format. A forced format that contradicts what the source is
    /// sending is refused unless `force` is set (see `video`).
    pub async fn set_video_format(&self, f: VideoFormat, force: bool) -> Result<(), RpcError> {
        let d = self.device().await?;
        let detected = self.0.state.lock().unwrap().video.0;
        if let Some(m) = video::check(Some(f), detected) {
            if !force {
                return Err(RpcError::App(format!("{} (pass force=true to override)", m.message())));
            }
            warn!(?m, "video format override forced despite mismatch");
        }
        d.call(Request::SetVideoFormat(f)).await?;
        self.0.state.lock().unwrap().video_setting = Some(f);
        self.apply_display().await;
        self.evaluate_mismatch();
        Ok(())
    }

    /// Current mismatch between the bridge setting and the detected source, if any.
    pub fn video_mismatch(&self) -> Option<Mismatch> {
        let st = self.0.state.lock().unwrap();
        video::check(st.video_setting, st.video.0)
    }

    /// Warn (event + toast + log) if a mismatch outlives the grace period; announce when it clears.
    /// Display-mode changes take a moment to be detected, so transient mismatches stay silent.
    fn evaluate_mismatch(&self) {
        let gen = {
            let mut st = self.0.state.lock().unwrap();
            st.mismatch_gen += 1;
            st.mismatch_gen
        };
        let d = self.clone();
        let grace = Duration::from_millis(self.0.cfg.device.mismatch_grace_ms);
        tokio::spawn(async move {
            let now = d.video_mismatch();
            if now.is_some() {
                tokio::time::sleep(grace).await;
            }
            let (current, warned) = {
                let st = d.0.state.lock().unwrap();
                if st.mismatch_gen != gen {
                    return; // superseded by a newer evaluation
                }
                (video::check(st.video_setting, st.video.0), st.mismatch_warned)
            };
            match (current, warned) {
                (Some(m), false) => {
                    d.0.state.lock().unwrap().mismatch_warned = true;
                    warn!(setting = ?m.setting, detected = ?m.detected, "{}", m.message());
                    d.emit("video_mismatch", json!({"setting": m.setting, "detected": m.detected, "message": m.message()}));
                    d.notify(m.message(), 8000);
                }
                (None, true) => {
                    d.0.state.lock().unwrap().mismatch_warned = false;
                    info!("video format mismatch resolved");
                    d.emit("video_mismatch_cleared", json!({}));
                }
                _ => {}
            }
        });
    }

    pub async fn recentre(&self) -> Result<(), RpcError> {
        let d = self.device().await?;
        self.0.imu.lock().unwrap().recentre();
        d.call(Request::ImuRecentre).await?;
        self.comp(CompositorCmd::Recentre);
        Ok(())
    }

    /// Toggle the 3DoF anchor (GAME only). Default path stays at 0 ms added latency.
    /// Returns the notice shown to the user when the anchor was turned on.
    pub async fn set_anchor(&self, on: bool) -> Result<Option<String>, RpcError> {
        if self.mode() != Mode::Game {
            return Err(RpcError::App("the 3DoF anchor is only available in GAME mode".into()));
        }
        if on && !self.0.thermal.lock().unwrap().decision().anchor_allowed {
            return Err(RpcError::App("the 3DoF anchor is not available while the glasses are hot".into()));
        }
        let d = self.device().await?;
        d.call(Request::ImuEnable { enable: on, rate_hz: 0 }).await?;
        if on {
            self.0.imu.lock().unwrap().recentre();
        }
        self.0.anchor.store(on, Ordering::SeqCst);
        self.comp(CompositorCmd::Renderer { path: if on { RendererPath::Anchored } else { RendererPath::Passthrough } });
        if !on {
            *self.0.anchor_report.lock().unwrap() = None;
            return Ok(None);
        }
        // the anchor shows a capture of the game: say what that costs the game's own input lag
        let (lag, measured) = self.content_lag();
        let note = format!("Anchor adds ~{lag} ms input lag{}", if measured { "" } else { " (estimated)" });
        self.notify(note.clone(), 5000);
        self.emit("anchor_notice", json!({"message": note, "content_lag_ms": lag, "estimated": !measured}));
        Ok(Some(note))
    }

    /// Measured capture-to-present latency (median) if the compositor has reported one, else the default.
    fn content_lag(&self) -> (u32, bool) {
        let g = self.0.capture_report.lock().unwrap();
        match g.as_ref().and_then(|(_, v)| v["latency"]["capture_to_present_ms"]["p50"].as_f64()).filter(|m| *m > 0.0) {
            Some(m) => (m.round().max(1.0) as u32, true),
            None => (DEFAULT_CONTENT_LAG_MS, false),
        }
    }

    pub fn subscribe_orientation(&self) -> broadcast::Receiver<OrientMsg> {
        self.0.orient.subscribe()
    }

    /// The compositor's anchor measurements (head-motion and content latency, prediction).
    pub fn report_anchor(&self, v: Value) {
        *self.0.anchor_report.lock().unwrap() = Some((Instant::now(), v));
    }

    fn anchor_latency_json(&self) -> Value {
        let head = self.0.anchor_report.lock().unwrap().as_ref().map(|(at, v)| {
            let mut v = v.clone();
            v["age_ms"] = json!(at.elapsed().as_millis() as u64);
            v["head_motion_budget_ms"] = json!(HEAD_MOTION_BUDGET_MS);
            if let Some(p95) = v["head_motion_ms"]["p95"].as_f64() {
                v["head_motion_within_budget"] = json!(p95 < HEAD_MOTION_BUDGET_MS as f64);
            }
            v
        });
        json!({"on": self.0.anchor.load(Ordering::SeqCst), "content_lag_ms": self.content_lag().0, "content_lag_estimated": !self.content_lag().1, "report": head})
    }

    // ───────────────────────── overlay ─────────────────────────

    fn push_overlay(&self) {
        let o = self.0.overlay.lock().unwrap();
        let snap = OverlaySnapshot { cards: o.cards().to_vec(), toasts: o.toasts().cloned().collect(), focus: o.focused().map(|c| c.id.clone()) };
        drop(o);
        self.comp(CompositorCmd::Overlay(snap));
    }

    fn note_latency(&self, t0: Instant, what: &str) {
        let us = t0.elapsed().as_micros();
        self.0.last_overlay_latency_us.store(us as u64, Ordering::Relaxed);
        if us / 1000 >= CARD_BUDGET_MS {
            warn!(us, what, "overlay update exceeded 50 ms budget");
        }
    }

    pub fn show_card(&self, id: Option<String>, title: String, body: String, image: Option<String>, ttl: Option<u64>) -> Result<String, RpcError> {
        self.show_card_styled(id, CardStyle::Card, title, body, image, ttl)
    }

    pub fn show_card_styled(&self, id: Option<String>, style: CardStyle, title: String, body: String, image: Option<String>, ttl: Option<u64>) -> Result<String, RpcError> {
        let t0 = Instant::now();
        let id = self.0.overlay.lock().unwrap().show_card(id, style, title, body, image, ttl, self.now_ms())?;
        self.push_overlay();
        self.note_latency(t0, "show_card");
        Ok(id)
    }

    pub fn update_card(&self, id: &str, p: CardPatch) -> Result<(), RpcError> {
        let t0 = Instant::now();
        self.0.overlay.lock().unwrap().update_card(id, p, self.now_ms())?;
        self.push_overlay();
        self.note_latency(t0, "update_card");
        Ok(())
    }

    pub fn dismiss_card(&self, id: &str) -> Result<(), RpcError> {
        self.0.overlay.lock().unwrap().dismiss_card(id)?;
        self.push_overlay();
        self.emit("card_dismissed", json!({"id": id}));
        Ok(())
    }

    pub fn notify(&self, text: String, ttl_ms: u64) -> String {
        let t0 = Instant::now();
        let id = self.0.overlay.lock().unwrap().notify(text, ttl_ms, self.now_ms());
        self.push_overlay();
        self.note_latency(t0, "notify");
        id
    }

    pub fn clear_overlay(&self) {
        self.0.overlay.lock().unwrap().clear();
        self.push_overlay();
    }

    fn load_initial_layout(&self) {
        let layout = match self.0.layout_store.load() {
            Ok(Some(l)) => {
                info!(path = %self.0.layout_store.path().display(), "restored saved work layout");
                l
            }
            Ok(None) => self.0.cfg.work.initial_layout().unwrap_or_else(|e| {
                warn!(error = %e, "invalid [work] config; using the single-monitor preset");
                WorkLayout::preset(Preset::Single)
            }),
            Err(e) => {
                warn!(error = %e, "saved work layout unusable; using the configured default");
                self.0.cfg.work.initial_layout().unwrap_or_else(|_| WorkLayout::preset(Preset::Single))
            }
        };
        *self.0.layout.lock().unwrap() = layout.clone();
        self.comp(CompositorCmd::Layout(layout));
        self.send_fov(1920, 1080);
    }

    /// Resolve the configured field of view for a panel size and tell the compositor.
    fn send_fov(&self, w: u32, h: u32) {
        match self.0.cfg.display.resolve(w, h) {
            Ok(Fov { h_deg, source }) => self.comp(CompositorCmd::Fov { h_deg, source }),
            Err(e) => warn!(error = %e, "invalid [display] field of view; keeping the previous value"),
        }
    }

    pub fn overlay_card_count(&self) -> usize {
        self.0.overlay.lock().unwrap().cards().len()
    }

    pub fn layout(&self) -> WorkLayout {
        self.0.layout.lock().unwrap().clone()
    }

    pub fn focus(&self) -> usize {
        self.0.comp_state.lock().unwrap().focus
    }

    /// Replace the layout (validated, saved, pushed to the compositor).
    pub fn set_work_layout(&self, l: WorkLayout) -> Result<(), RpcError> {
        l.validate().map_err(|e| RpcError::Params(e.to_string()))?;
        *self.0.layout.lock().unwrap() = l.clone();
        if let Err(e) = self.0.layout_store.save(&l) {
            warn!(error = %e, "could not save the work layout");
        }
        self.comp(CompositorCmd::Layout(l.clone()));
        self.emit("layout_changed", json!({"preset": l.preset, "monitors": l.monitors.len()}));
        Ok(())
    }

    pub fn set_preset(&self, p: Preset) -> Result<(), RpcError> {
        let l = self.layout().with_preset_keeping_assignments(p);
        self.set_work_layout(l)
    }

    /// Next preset in the cycle (single -> two -> three -> single).
    pub fn cycle_layout(&self, forward: bool) -> Result<Preset, RpcError> {
        let cur = self.layout().preset.unwrap_or_else(|| Preset::from_count(self.layout().monitors.len()));
        let p = if forward { cur.next() } else { cur.prev() };
        self.set_preset(p)?;
        Ok(p)
    }

    fn edit_layout(&self, f: impl FnOnce(&mut WorkLayout) -> Result<(), crate::worklayout::LayoutError>) -> Result<(), RpcError> {
        let mut l = self.layout();
        f(&mut l).map_err(|e| RpcError::Params(e.to_string()))?;
        l.preset = l.preset.filter(|p| *p == Preset::from_count(l.monitors.len()));
        self.set_work_layout(l)
    }

    pub fn set_source(&self, monitor: usize, s: SourceSpec) -> Result<(), RpcError> {
        self.edit_layout(|l| {
            l.monitor_mut(monitor)?.source = s;
            Ok(())
        })
    }

    /// `monitor = None` applies to every monitor.
    pub fn set_scale_mode(&self, monitor: Option<usize>, mode: ScaleMode) -> Result<(), RpcError> {
        self.edit_layout(|l| {
            match monitor {
                Some(i) => l.monitor_mut(i)?.scale = mode,
                None => l.monitors.iter_mut().for_each(|m| m.scale = mode),
            }
            Ok(())
        })
    }

    /// Move a 1:1 crop by (dx, dy) source pixels. The compositor clamps it to the source size.
    pub fn pan_monitor(&self, monitor: usize, dx: i32, dy: i32) -> Result<(), RpcError> {
        self.edit_layout(|l| {
            let m = l.monitor_mut(monitor)?;
            m.pan_x = m.pan_x.saturating_add(dx);
            m.pan_y = m.pan_y.saturating_add(dy);
            Ok(())
        })
    }

    pub fn set_focus(&self, monitor: usize) -> Result<(), RpcError> {
        let n = self.layout().monitors.len();
        if monitor >= n {
            return Err(RpcError::Params(format!("monitor {monitor} does not exist (layout has {n})")));
        }
        self.comp(CompositorCmd::FocusMonitor { index: monitor as i32 });
        Ok(())
    }

    /// The compositor reports what it can capture, what it is capturing, permission state and latency.
    pub fn report_capture(&self, v: Value) {
        *self.0.capture_report.lock().unwrap() = Some((Instant::now(), v));
    }

    fn spawn_overlay_expiry(&self) {
        let d = self.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_millis(100));
            loop {
                iv.tick().await;
                let changed = d.0.overlay.lock().unwrap().expire(d.now_ms());
                if changed {
                    d.push_overlay();
                }
            }
        });
    }

    // ───────────────────────── input ─────────────────────────

    fn spawn_input_loop(&self, mut rx: mpsc::UnboundedReceiver<InputEvent>) {
        let d = self.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                d.handle_input(ev).await;
            }
        });
    }

    async fn handle_input(&self, ev: InputEvent) {
        self.note_activity();
        let now = self.now_ms();
        if !self.0.router.lock().unwrap().accept(&ev, now) {
            debug!(?ev, "duplicate input dropped");
            return;
        }
        // Calibration captures the ring while active.
        if self.calibration_input(ev.kind).await {
            return;
        }
        // single-press actions run on press-down when nothing is bound to double/long press
        let mode = self.mode();
        let immediate = self.0.mapping.tap_is_immediate(mode);
        let Some(kind) = self.0.router.lock().unwrap().resolve(ev.kind, immediate) else {
            debug!(?ev, "classified press dropped: its action already ran on press-down");
            return;
        };
        let action = self.0.mapping.action(mode, kind);
        self.emit("ring_event", json!({"kind": ev.kind, "source": ev.source, "action": action, "mode": mode}));
        if let Err(e) = self.perform(action).await {
            warn!(error = %e, ?action, "input action failed");
        }
    }

    async fn perform(&self, a: Action) -> Result<(), RpcError> {
        match a {
            Action::None => {}
            Action::ToggleMode => {
                let to = match self.mode() {
                    Mode::Off | Mode::Game => Mode::Work,
                    Mode::Work => Mode::Game,
                };
                self.set_mode(to).await?;
            }
            Action::SelectDismiss => {
                let id = self.0.overlay.lock().unwrap().dismiss_focused();
                if let Some(id) = id {
                    self.push_overlay();
                    self.emit("card_dismissed", json!({"id": id}));
                } else if self.0.cfg.work.tap_cycles_layout() && self.mode() == Mode::Work {
                    // nothing to dismiss: a tap steps through the layout presets
                    self.cycle_layout(true)?;
                }
            }
            Action::NextLayout => {
                self.cycle_layout(true)?;
            }
            Action::Next | Action::Previous if self.pattern().is_some() => {
                let p = self.pattern().unwrap();
                let _ = self.set_pattern(Some(if a == Action::Next { p.next() } else { p.prev() }));
            }
            Action::Next | Action::Previous => {
                let fwd = a == Action::Next;
                let moved = {
                    let mut o = self.0.overlay.lock().unwrap();
                    if fwd { o.focus_next() } else { o.focus_prev() }
                };
                if moved {
                    self.push_overlay();
                } else {
                    let n = self.layout().monitors.len() as i32;
                    let cur = self.focus() as i32;
                    let v = (cur + if fwd { 1 } else { n - 1 }) % n.max(1);
                    self.comp(CompositorCmd::FocusMonitor { index: v });
                }
            }
            Action::SummonAssistant => self.emit("assistant_summoned", json!({})),
            Action::Recentre => self.recentre().await?,
            Action::ToggleFocusMode => {
                self.toggle_focus_mode();
            }
        }
        Ok(())
    }

    // ───────────────────────── calibration ─────────────────────────

    fn calib_view(s: &CalibSession) -> CalibView {
        CalibView { offsets: s.working.clone(), eye: s.eye, vertical_axis: s.vertical_axis, vertical_ok: s.vertical_ok(), vertical_error_px: s.working.vertical_error() }
    }

    pub async fn start_calibration(&self) -> Result<Value, RpcError> {
        if self.mode() == Mode::Off {
            return Err(RpcError::App("enter WORK mode before calibrating".into()));
        }
        let start = self.0.calib_cache.lock().unwrap().offsets.clone();
        let s = CalibSession::new(start);
        self.comp(CompositorCmd::Calibration { view: Some(Self::calib_view(&s)) });
        *self.0.calib.lock().unwrap() = Some(s);
        Ok(json!({"status": "started"}))
    }

    /// Calibration session controls that are not nudges: change the selected eye or axis
    /// (the vertical axis shows the dedicated vertical-alignment check).
    pub async fn calibration_control(&self, action: &str) -> Result<(), RpcError> {
        let view = {
            let mut g = self.0.calib.lock().unwrap();
            let s = g.as_mut().ok_or_else(|| RpcError::App("no calibration in progress".into()))?;
            match action {
                "switch_eye" => s.switch_eye(),
                "toggle_axis" => s.toggle_axis(),
                other => return Err(RpcError::Params(format!("unknown calibration action {other:?} (switch_eye | toggle_axis)"))),
            }
            Self::calib_view(s)
        };
        self.comp(CompositorCmd::Calibration { view: Some(view) });
        Ok(())
    }

    pub async fn calibration_nudge(&self, eye: Eye, dx: i16, dy: i16) -> Result<EyeOffsets, RpcError> {
        let (view, off) = {
            let mut g = self.0.calib.lock().unwrap();
            let s = g.as_mut().ok_or_else(|| RpcError::App("no calibration in progress".into()))?;
            s.nudge(eye, dx, dy);
            (Self::calib_view(s), s.working.clone())
        };
        self.live_offsets(off.clone(), view).await;
        Ok(off)
    }

    async fn live_offsets(&self, off: EyeOffsets, view: CalibView) {
        if let Ok(d) = self.device().await {
            let _ = d.call(Request::SetEyeOffsets(off.clone())).await;
        }
        self.send_offsets(off).await;
        self.comp(CompositorCmd::Calibration { view: Some(view) });
    }

    /// True when the event was consumed by an active calibration session.
    async fn calibration_input(&self, kind: RingKind) -> bool {
        let (view, off, finish) = {
            let mut g = self.0.calib.lock().unwrap();
            let Some(s) = g.as_mut() else { return false };
            let mut finish = false;
            match kind {
                RingKind::SwipeNext => s.ring_nudge(1),
                RingKind::SwipePrev => s.ring_nudge(-1),
                RingKind::Tap => s.toggle_axis(),
                RingKind::DoubleTap => s.switch_eye(),
                RingKind::LongPress => finish = true,
                // raw edges and the long-press release are not calibration controls
                RingKind::LongRelease | RingKind::PressDown | RingKind::PressUp => return false,
            }
            (Self::calib_view(s), s.working.clone(), finish)
        };
        if finish {
            if let Err(e) = self.finish_calibration(true).await {
                warn!(error = %e, "saving calibration failed");
            }
        } else {
            self.live_offsets(off, view).await;
        }
        true
    }

    pub async fn finish_calibration(&self, save: bool) -> Result<Value, RpcError> {
        let s = self.0.calib.lock().unwrap().take().ok_or_else(|| RpcError::App("no calibration in progress".into()))?;
        self.comp(CompositorCmd::Calibration { view: None });
        let d = self.device().await?;
        if !save {
            let off = s.cancel();
            d.call(Request::SetEyeOffsets(off.clone())).await?;
            self.send_offsets(off).await;
            return Ok(json!({"saved": false}));
        }
        let base = self.0.calib_cache.lock().unwrap().clone();
        let dev_gen = match d.call(Request::GetCalibration).await? {
            ResponseBody::Calibration(c) => c.generation,
            _ => 0,
        };
        let c = s.finish(&base, dev_gen);
        let stored = self.persist_calibration(&d, c).await?;
        Ok(json!({"saved": true, "generation": stored.generation, "vertical_error_px": stored.offsets.vertical_error()}))
    }

    /// Write a calibration to the device flash and the host mirror, and tell the compositor.
    /// Returns what the device actually stored.
    async fn persist_calibration(&self, d: &Arc<DeviceClient>, c: Calibration) -> Result<Calibration, RpcError> {
        d.call(Request::SetCalibration(c.clone())).await?;
        d.call(Request::SaveCalibration).await?;
        let stored = match d.call(Request::GetCalibration).await? {
            ResponseBody::Calibration(c) => *c,
            _ => c,
        };
        self.0.store.save(&d.info.serial, &stored).map_err(|e| RpcError::App(e.to_string()))?;
        *self.0.calib_cache.lock().unwrap() = stored.clone();
        self.send_offsets(stored.offsets.clone()).await;
        Ok(stored)
    }

    /// Set both eyes' offsets: applied immediately; with `save`, also persisted to the
    /// device and host so they survive a restart. Not allowed during a calibration session.
    pub async fn set_eye_offsets(&self, off: EyeOffsets, save: bool) -> Result<Value, RpcError> {
        if !off.in_range() {
            return Err(RpcError::Params(format!("offsets must be within ±{} px", glasses_proto::calib::OFFSET_LIMIT)));
        }
        if self.0.calib.lock().unwrap().is_some() {
            return Err(RpcError::App("a calibration session is in progress; finish or cancel it first".into()));
        }
        let d = self.device().await?;
        d.call(Request::SetEyeOffsets(off.clone())).await?;
        self.send_offsets(off.clone()).await;
        if !save {
            return Ok(json!({"saved": false, "offsets": off}));
        }
        let mut base = self.0.calib_cache.lock().unwrap().clone();
        base.offsets = off;
        base.valid = true;
        base.generation += 1;
        let stored = self.persist_calibration(&d, base).await?;
        Ok(json!({"saved": true, "generation": stored.generation, "offsets": stored.offsets}))
    }

    // ───────────────────────── test patterns ─────────────────────────

    /// Show (or clear) a test pattern. The compositor must be in the video path.
    pub fn set_pattern(&self, p: Option<Pattern>) -> Result<(), RpcError> {
        if p.is_some() {
            let r = self.0.comp_state.lock().unwrap().renderer;
            if r != RendererPath::Compositor {
                return Err(RpcError::App(format!("test patterns need the compositor in the video path (renderer is {r:?}; enter WORK mode)")));
            }
        }
        self.comp(CompositorCmd::Pattern { pattern: p });
        Ok(())
    }

    pub fn pattern(&self) -> Option<Pattern> {
        self.0.comp_state.lock().unwrap().pattern
    }

    // ───────────────────────── status ─────────────────────────

    pub async fn status(&self) -> Value {
        let dev = self.0.device.read().await.clone().filter(|d| d.is_alive());
        let st = self.0.state.lock().unwrap();
        let (cards, toasts) = {
            let o = self.0.overlay.lock().unwrap();
            (o.cards().len(), o.toasts().count())
        };
        let cal = self.0.calib_cache.lock().unwrap().clone();
        json!({
            "mode": self.mode(),
            "connected": dev.is_some(),
            "device": dev.as_ref().map(|d| json!({
                "serial": d.info.serial, "firmware": format!("{}.{}.{}", d.info.fw.0, d.info.fw.1, d.info.fw.2),
                "panel": d.info.panel_type, "panel_w": d.info.panel_w, "panel_h": d.info.panel_h,
            })),
            "video": {"detected": st.video.0, "width": st.video.1, "height": st.video.2, "hz": st.video.3, "setting": st.video_setting, "output_sbs": drop_lock_sbs(&st),
                "mismatch": video::check(st.video_setting, st.video.0).map(|m| json!({"setting": m.setting, "detected": m.detected, "message": m.message(), "warned": st.mismatch_warned}))},
            "refresh_hz": st.refresh_hz,
            "thermal": self.thermal_report(),
            "burn_in": self.burn_in_report(),
            "display_warning": st.display_warning,
            "display": json!({"manager": self.0.display.status(), "last_change": st.display_last.clone()}),
            "ring": st.ring.as_ref().map(|r| json!({"state": r.state, "name": r.name, "battery": r.battery, "window_s": r.window_s})),
            "anchor": self.0.anchor.load(Ordering::SeqCst),
            "anchor_latency": self.anchor_latency_json(),
            "overlay": {"cards": cards, "toasts": toasts},
            "work": {"layout": self.0.layout.lock().unwrap().clone(), "focus": self.0.comp_state.lock().unwrap().focus, "fov_h_deg": self.0.comp_state.lock().unwrap().fov_h_deg, "fov_source": self.0.comp_state.lock().unwrap().fov_source.clone()},
            "capture": self.0.capture_report.lock().unwrap().as_ref().map(|(at, v)| {
                // a report from a compositor that has gone away must not look current
                let mut v = v.clone();
                v["age_ms"] = json!(at.elapsed().as_millis() as u64);
                v
            }),
            "calibration": {"valid": cal.valid, "generation": cal.generation, "offsets": cal.offsets, "in_progress": self.0.calib.lock().unwrap().is_some()},
            "last_overlay_latency_us": self.0.last_overlay_latency_us.load(Ordering::Relaxed),
            "pattern": self.pattern(),
            "compositor": {"frame_stats": *self.0.frame_stats.lock().unwrap(), "software_offsets": self.0.comp_state.lock().unwrap().software_offsets},
        })
    }

    /// Fresh status poll straight from the device (state may have been changed by
    /// a button press in STANDALONE or thermal policy).
    pub async fn device_info(&self) -> Result<DeviceInfo, RpcError> {
        match self.device().await?.call(Request::GetInfo).await? {
            ResponseBody::Info(i) => Ok(*i),
            _ => Err(RpcError::App("unexpected response".into())),
        }
    }
}

fn drop_lock_sbs(st: &State) -> bool {
    match st.video_setting {
        Some(VideoFormat::Sbs) => true,
        Some(VideoFormat::TwoD) => false,
        _ => st.video.0 == Some(Detected::Sbs),
    }
}

/// Where the guard binary lives by default: next to the daemon (or one directory up, for test binaries).
pub fn default_guard_path() -> std::path::PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let name = if cfg!(windows) { "glassesd-guard.exe" } else { "glassesd-guard" };
    let here = exe.parent().map(|p| p.join(name)).unwrap_or_default();
    if here.exists() {
        return here;
    }
    exe.parent().and_then(|p| p.parent()).map(|p| p.join(name)).filter(|p| p.exists()).unwrap_or(here)
}

/// Display safety policy from the config. A real OS display always requires the restore guard.
fn display_policy(cfg: &Config, backend: &str) -> DisplayPolicy {
    let real = !matches!(backend, "sim" | "fake" | "stub");
    let path = cfg.display.guard_path.clone().unwrap_or_else(default_guard_path);
    DisplayPolicy {
        edid_name: cfg.device.edid_name.clone(),
        allow_ids: cfg.display.allow_display_ids.clone(),
        journal: Some(cfg.dir().join("display_restore.json")),
        guard: if real { GuardMode::Required(path) } else { GuardMode::Auto(path) },
        control: cfg.display.control.unwrap_or(true),
    }
}
