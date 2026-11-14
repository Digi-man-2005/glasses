//! Pure device model: the reference behaviour the real firmware must match
//! (ownership rule, STANDALONE ring mapping, thermal policy, calibration store).
//! No I/O and no clocks: callers pass `now_ms`.

use glasses_proto::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandaloneAction {
    None,
    CycleDimming,
    ToggleVideo,
    BrightnessUp,
    BrightnessDown,
    SleepWake,
}

/// Flash-stored ring mapping (spec §9). Default per spec §5.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingMapping(pub [StandaloneAction; 8]);

impl Default for RingMapping {
    fn default() -> Self {
        use StandaloneAction::*;
        // order = RingKind discriminants: tap, double, long, swipe next, swipe prev, long release, press down, press up
        RingMapping([CycleDimming, ToggleVideo, SleepWake, BrightnessUp, BrightnessDown, None, None, None])
    }
}

impl StandaloneAction {
    pub fn id(self) -> u8 {
        self as u8
    }
    pub fn from_id(v: u8) -> Option<StandaloneAction> {
        use StandaloneAction::*;
        Some(match v {
            0 => None,
            1 => CycleDimming,
            2 => ToggleVideo,
            3 => BrightnessUp,
            4 => BrightnessDown,
            5 => SleepWake,
            _ => return Option::None,
        })
    }
}

/// The ring link as the firmware's `gl_ringlink` manages it: one bonded ring, a 60 s pairing window,
/// sequence tracking, transient notices (mirrors firmware/components/glasses_core/gl_ringlink.c).
#[derive(Debug, Clone, Default)]
pub struct RingLink {
    pub bond: Option<String>,
    pub connected: bool,
    pub connecting: bool,
    pub battery: Option<u8>,
    pub window_until: Option<u64>,
    pub seq: Option<u8>,
    pub lost: u32,
    pub dropped: u32,
}

pub const PAIR_WINDOW_MS: u64 = 60_000;

impl RingLink {
    pub fn status(&self, now_ms: u64) -> RingStatus {
        let window = self.window_until.filter(|t| now_ms < *t);
        let (state, window_s) = match window {
            Some(t) => (RingState::PairingOpen, ((t - now_ms + 999) / 1000) as u8),
            None if self.connected => (RingState::Connected, 0),
            None if self.connecting => (RingState::Connecting, 0),
            None if self.bond.is_some() => (RingState::Searching, 0),
            None => (RingState::None, 0),
        };
        RingStatus { state, battery: self.battery, reason: 0, window_s, name: self.bond.clone().unwrap_or_default() }
    }

    fn notice(&self, state: RingState, reason: u8, name: &str) -> Event {
        Event::RingStatus(RingStatus { state, battery: self.battery, reason, window_s: 0, name: name.chars().take(16).collect() })
    }
}

#[derive(Debug, Clone)]
pub struct ModelConfig {
    pub thermal_limit_x10: i16,
    pub thermal_step_ms: u64,
    pub thermal_hysteresis_x10: i16,
    pub serial: String,
    /// Advertise `caps::HW_EYE_OFFSETS` (the bridge applies eye offsets itself).
    pub hw_eye_offsets: bool,
}

impl Default for ModelConfig {
    fn default() -> Self {
        ModelConfig { thermal_limit_x10: 450, thermal_step_ms: 5000, thermal_hysteresis_x10: 30, serial: "GL-SIM00001".into(), hw_eye_offsets: false }
    }
}

pub const DIM_STEPS: [u16; 4] = [0, 333, 666, 1000];
const BRIGHTNESS_STEP: i32 = 100;
const MIN_CAP: u16 = 200;
/// Above limit + 10 C the panel powers off; it returns below limit - 5 C (firmware `GL_THERMAL_*_DELTA_X10`).
const SHUTDOWN_DELTA_X10: i16 = 100;
const RESUME_DELTA_X10: i16 = 50;
const SLOW_TICK_MS: u64 = 50;

pub struct DeviceModel {
    cfg: ModelConfig,
    pub mapping: RingMapping,
    pub ring: RingLink,
    /// HID fallback (simplified model: a button usage acts as press-down / press-up / press, no timing)
    pub hid_map: Vec<(u16, u8)>,
    pub hid_learn: Option<u8>,
    hid_down: Vec<u16>,
    mode: Mode,
    brightness_req: u16,
    dimming: u16,
    panel_on: bool,
    imu_enabled: bool,
    imu_rate: u16,
    temp_x10: i16,
    video_setting: VideoFormat,
    video_detected: Detected,
    video_dims: (u16, u16, u16),
    host_owned: bool,
    lease_ms: u16,
    lease_expires: Option<u64>,
    last_slow_tick: u64,
    tap_fired_on_down: bool,
    thermal_shutdown: bool,
    thermal_recovering: bool,
    pub ring_connected: bool,
    cap_permille: u16,
    last_thermal_step: Option<u64>,
    persisted_dimming: u16,
    ram_calib: Calibration,
    flash_calib: Calibration,
    pub rx_bad_frames: u32,
    start_ms: u64,
    /// Actions the *firmware* took on its own (for tests/log): never populated while hosted.
    pub local_actions: Vec<StandaloneAction>,
    yaw_ref: f32,
    imu_seq: u8,
}

impl DeviceModel {
    pub fn new(cfg: ModelConfig, now_ms: u64) -> Self {
        DeviceModel {
            cfg,
            mapping: RingMapping::default(),
            ring: RingLink::default(),
            hid_map: vec![],
            hid_learn: None,
            hid_down: vec![],
            mode: Mode::Game, // STANDALONE default
            brightness_req: 800,
            dimming: 0,
            panel_on: true,
            imu_enabled: false,
            imu_rate: 400,
            temp_x10: 300,
            video_setting: VideoFormat::Auto,
            video_detected: Detected::TwoD,
            video_dims: (1920, 1080, 60),
            host_owned: false,
            lease_ms: 0,
            lease_expires: None,
            last_slow_tick: 0,
            tap_fired_on_down: false,
            thermal_shutdown: false,
            thermal_recovering: false,
            ring_connected: true,
            cap_permille: 1000,
            last_thermal_step: None,
            persisted_dimming: 0,
            ram_calib: Calibration::default(),
            flash_calib: Calibration::default(),
            rx_bad_frames: 0,
            start_ms: now_ms,
            local_actions: vec![],
            yaw_ref: 0.0,
            imu_seq: 0,
        }
    }

    pub fn host_owned(&self) -> bool {
        self.host_owned
    }
    pub fn dimming(&self) -> u16 {
        self.dimming
    }
    pub fn applied_brightness(&self) -> u16 {
        self.brightness_req.min(self.cap_permille)
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
    pub fn thermal_shutdown(&self) -> bool {
        self.thermal_shutdown
    }

    pub fn cap_permille(&self) -> u16 {
        self.cap_permille
    }

    pub fn panel_on(&self) -> bool {
        self.panel_on
    }
    pub fn imu_enabled(&self) -> bool {
        self.imu_enabled
    }
    pub fn imu_rate(&self) -> u16 {
        self.imu_rate
    }
    pub fn video_setting(&self) -> VideoFormat {
        self.video_setting
    }
    pub fn video_detected(&self) -> Detected {
        self.video_detected
    }
    pub fn calibration(&self) -> &Calibration {
        &self.ram_calib
    }
    pub fn flash_calibration(&self) -> &Calibration {
        &self.flash_calib
    }
    pub fn offsets(&self) -> EyeOffsets {
        self.ram_calib.offsets.clone()
    }

    /// Effective output format after resolving AUTO against the detected input.
    pub fn effective_format(&self) -> Detected {
        match self.video_setting {
            VideoFormat::Auto => self.video_detected,
            VideoFormat::TwoD => Detected::TwoD,
            VideoFormat::Sbs => Detected::Sbs,
        }
    }

    fn info(&self, now_ms: u64) -> DeviceInfo {
        DeviceInfo {
            proto_version: PROTO_VERSION,
            fw: (0, 1, 0),
            serial: self.cfg.serial.clone(),
            hw_revision: 0,
            panel_type: "SIM".into(),
            panel_w: 1920,
            panel_h: 1080,
            caps: caps::IMU | caps::DIMMING | caps::TEMP | caps::BUTTON | caps::REFRESH_HINT | caps::PERSIST_CAL | caps::BLE_RING | if self.cfg.hw_eye_offsets { caps::HW_EYE_OFFSETS } else { 0 },
            state: DeviceState {
                mode: self.mode,
                brightness: self.applied_brightness(),
                dimming: self.dimming,
                panel_on: self.panel_on,
                imu_enabled: self.imu_enabled,
                temp_c_x10: self.temp_x10,
                video_setting: self.video_setting,
                video_detected: self.video_detected,
                host_owned: self.host_owned,
                ring_connected: self.ring_connected,
            },
            rx_bad_frames: self.rx_bad_frames,
            uptime_ms: (now_ms - self.start_ms) as u32,
            reset_reason: 0,
        }
    }

    fn set_dimming(&mut self, v: u16) -> u16 {
        self.dimming = v.min(1000);
        if self.mode == Mode::Game {
            self.persisted_dimming = self.dimming;
        }
        self.ram_calib.dim_output(self.dimming)
    }

    /// Handle one request. Returns status, body and any events to emit.
    pub fn handle(&mut self, now_ms: u64, req: Request) -> (Status, ResponseBody, Vec<Event>) {
        use ResponseBody as B;
        if !matches!(req, Request::HostClaim { .. }) {
            self.check_lease(now_ms); // an expired lease is not renewed by a late PING
        }
        let ok = |b| (Status::Ok, b, vec![]);
        match req {
            Request::GetInfo => ok(B::Info(Box::new(self.info(now_ms)))),
            Request::Ping { nonce } => {
                if self.host_owned && self.lease_ms > 0 {
                    self.lease_expires = Some(now_ms + self.lease_ms as u64);
                }
                ok(B::Pong { nonce, uptime_ms: (now_ms - self.start_ms) as u32 })
            }
            Request::SetMode(m) => {
                self.mode = m;
                ok(B::Empty)
            }
            Request::SetBrightness(v) => {
                if v > 1000 {
                    return (Status::BadArg, B::Empty, vec![]);
                }
                self.brightness_req = v;
                ok(B::Applied(self.applied_brightness()))
            }
            Request::SetDimming(v) => {
                if v > 1000 {
                    return (Status::BadArg, B::Empty, vec![]);
                }
                self.set_dimming(v);
                ok(B::Applied(self.dimming))
            }
            Request::SetPanelPower(on) => {
                if self.thermal_shutdown && on {
                    return (Status::Thermal, B::Empty, vec![]);
                }
                self.panel_on = on;
                ok(B::Empty)
            }
            Request::SetVideoFormat(f) => {
                self.video_setting = f;
                ok(B::Empty)
            }
            Request::SetRefreshHint(hz) => ok(B::Accepted(hz > 0 && hz <= 120)),
            Request::SetEyeOffsets(o) => {
                if !o.in_range() {
                    return (Status::BadArg, B::Empty, vec![]);
                }
                self.ram_calib.offsets = o;
                ok(B::Empty)
            }
            Request::GetCalibration => ok(B::Calibration(Box::new(self.ram_calib.clone()))),
            Request::ImuEnable { enable, rate_hz } => {
                self.imu_enabled = enable;
                self.imu_rate = if rate_hz == 0 { 400 } else { rate_hz.clamp(200, 400) };
                ok(B::ImuRate(self.imu_rate))
            }
            Request::ImuRecentre => {
                self.yaw_ref = Self::raw_yaw(now_ms);
                ok(B::Empty)
            }
            Request::SetCalibration(c) => {
                if c.validate().is_err() {
                    return (Status::BadArg, B::Empty, vec![]);
                }
                self.ram_calib = c;
                ok(B::Empty)
            }
            Request::SaveCalibration => {
                if self.ram_calib.generation <= self.flash_calib.generation {
                    self.ram_calib.generation = self.flash_calib.generation + 1;
                }
                self.ram_calib.valid = true;
                self.flash_calib = self.ram_calib.clone();
                ok(B::Empty)
            }
            Request::HostClaim { lease_ms } => {
                if lease_ms == 0 {
                    self.release_host();
                } else {
                    let l = lease_ms.min(glasses_proto::LEASE_MAX_MS);
                    self.host_owned = true;
                    self.lease_ms = l;
                    self.lease_expires = Some(now_ms + l as u64);
                }
                ok(B::Empty)
            }
            Request::SimRingEvent(k) => (Status::Ok, B::Empty, self.ring_input(now_ms, k)),
            Request::RingPairing { open } => {
                if open {
                    self.ring.window_until = Some(now_ms + PAIR_WINDOW_MS);
                    let st = self.ring.status(now_ms);
                    (Status::Ok, B::Empty, vec![Event::RingStatus(st)])
                } else {
                    self.ring.window_until = None;
                    ok(B::Empty)
                }
            }
            Request::RingForget => {
                let name = self.ring.bond.take().unwrap_or_default();
                self.ring.connected = false;
                self.ring.connecting = false;
                self.ring.battery = None;
                self.ring.window_until = None;
                self.ring.seq = None;
                (Status::Ok, B::Empty, vec![self.ring.notice(RingState::Forgotten, 0, &name)])
            }
            Request::GetRing => ok(B::Ring(self.ring.status(now_ms))),
            Request::SetRingMapping { kind, action } => match (kind < 8, StandaloneAction::from_id(action)) {
                (true, Some(a)) => {
                    self.mapping.0[kind as usize] = a;
                    ok(B::Empty)
                }
                _ => (Status::BadArg, B::Empty, vec![]),
            },
            Request::GetRingMapping => ok(B::RingMapping(self.mapping.0.iter().map(|a| a.id()).collect())),
            Request::RingLearn { target } => {
                if target != 255 && target > 2 {
                    return (Status::BadArg, B::Empty, vec![]);
                }
                self.hid_learn = if target == 255 { None } else { Some(target) };
                ok(B::Empty)
            }
            Request::GetHidMap => ok(B::HidMap(self.hid_map.clone())),
            Request::ClearHidMap => {
                self.hid_map.clear();
                ok(B::Empty)
            }
            Request::SimHidReport(bytes) => (Status::Ok, B::Empty, self.hid_report(now_ms, &bytes)),
            Request::SimRingPacket(bytes) => match glasses_proto::ring::EventPacket::decode(&bytes) {
                Ok(p) => (Status::Ok, B::Empty, self.ring_packet(now_ms, p)),
                Err(_) => (Status::BadArg, B::Empty, vec![]),
            },
            Request::SimRingPeer { action, name } => (Status::Ok, B::Empty, self.ring_peer(now_ms, action, &name)),
            Request::SimSetTemp(t) => {
                self.temp_x10 = t;
                ok(B::Empty)
            }
            Request::SimSetVideo { detected, width, height, hz } => {
                self.video_detected = detected;
                self.video_dims = (width, height, hz);
                (Status::Ok, B::Empty, vec![Event::VideoFormatChanged { detected, width, height, hz }])
            }
            Request::SimLeaseExpire => {
                self.release_host();
                ok(B::Empty)
            }
        }
    }

    /// Scripted head motion: slow ±20° yaw sweep (radians).
    fn raw_yaw(now_ms: u64) -> f32 {
        20f32.to_radians() * (now_ms as f32 / 1000.0 * 0.5).sin()
    }

    /// Next simulated orientation sample (yaw relative to the last recentre).
    pub fn imu_sample(&mut self, now_ms: u64) -> ImuSample {
        let yaw = Self::raw_yaw(now_ms) - self.yaw_ref;
        let (s, c) = ((yaw / 2.0).sin(), (yaw / 2.0).cos());
        self.imu_seq = self.imu_seq.wrapping_add(1);
        ImuSample::from_quat([c, 0.0, s, 0.0], (now_ms * 1000) as u16, 3, self.imu_seq)
    }

    /// Return to STANDALONE: GAME defaults, remembered dimming, auto video.
    fn release_host(&mut self) {
        let was = self.host_owned;
        self.host_owned = false;
        self.lease_expires = None;
        self.lease_ms = 0;
        if was {
            self.mode = Mode::Game;
            self.dimming = self.persisted_dimming;
            self.video_setting = VideoFormat::Auto;
            self.imu_enabled = false;
            if !self.thermal_shutdown {
                self.panel_on = true;
            }
        }
    }

    /// Lease expiry is decided when an event or request arrives (as in the firmware), so an event
    /// right after expiry is acted on locally instead of being forwarded to a host that has gone.
    fn check_lease(&mut self, now_ms: u64) {
        if let Some(t) = self.lease_expires {
            if now_ms >= t {
                self.release_host();
            }
        }
    }

    /// The USB link went away (unplug/suspend): STANDALONE immediately.
    pub fn host_lost(&mut self) {
        self.release_host();
    }

    /// The ownership rule (spec §5): exactly one side acts on a ring event.
    pub fn ring_input(&mut self, now_ms: u64, kind: RingKind) -> Vec<Event> {
        self.check_lease(now_ms);
        if self.host_owned {
            return vec![Event::Ring { kind, ts_ms: now_ms as u32 }];
        }
        // The immediate-press rule (same as the firmware): a single-press action runs on PRESS_DOWN when
        // nothing is bound to double press or long press; the classified press that follows is swallowed.
        match kind {
            RingKind::PressDown => {
                if self.tap_is_immediate() {
                    self.tap_fired_on_down = true;
                    self.apply_local(self.mapping.0[RingKind::Tap as usize]);
                }
                self.apply_local(self.mapping.0[RingKind::PressDown as usize]);
            }
            RingKind::Tap => {
                if std::mem::take(&mut self.tap_fired_on_down) {
                    return vec![];
                }
                self.apply_local(self.mapping.0[RingKind::Tap as usize]);
            }
            RingKind::DoubleTap | RingKind::LongPress => {
                self.tap_fired_on_down = false;
                self.apply_local(self.mapping.0[kind as usize]);
            }
            _ => self.apply_local(self.mapping.0[kind as usize]),
        }
        vec![]
    }

    /// One ring event packet received over BLE: drop a replayed sequence number, count lost events,
    /// then the same ownership rule / immediate-press rule as any ring event.
    pub fn ring_packet(&mut self, now_ms: u64, p: glasses_proto::ring::EventPacket) -> Vec<Event> {
        if self.ring.bond.is_none() || !self.ring.connected {
            return vec![]; // events only arrive over a bonded, connected link
        }
        if let Some(last) = self.ring.seq {
            let d = p.seq.wrapping_sub(last);
            if d == 0 || d > 128 {
                self.ring.dropped += 1;
                return vec![];
            }
            self.ring.lost += d as u32 - 1;
        }
        self.ring.seq = Some(p.seq);
        self.ring_input(now_ms, p.kind.to_glasses())
    }

    /// One HID input report from a bonded remote (8 bytes keyboard, 2 bytes consumer usage).
    pub fn hid_report(&mut self, now_ms: u64, d: &[u8]) -> Vec<Event> {
        let mut cur: Vec<u16> = vec![];
        if d.len() == 8 {
            cur.extend(d[2..8].iter().filter(|k| **k > 3).map(|k| 0x0700 | *k as u16));
        } else if d.len() == 2 {
            let u = u16::from_le_bytes([d[0], d[1]]);
            if u != 0 && u < 0x0400 {
                cur.push(0x0C00 + u);
            }
        } else {
            return vec![];
        }
        let mut out = vec![];
        let prev = std::mem::replace(&mut self.hid_down, cur.clone());
        for u in cur.iter().filter(|u| !prev.contains(u)) {
            if let Some(t) = self.hid_learn.take() {
                self.hid_map.retain(|(x, _)| x != u);
                self.hid_map.push((*u, t));
                let tn = ["button", "swipe up", "swipe down"][t as usize];
                out.push(Event::RingStatus(RingStatus { state: RingState::HidLearned, battery: None, reason: 0, window_s: 0, name: format!("{u:04X}>{tn}") }));
                continue;
            }
            match self.hid_map.iter().find(|(x, _)| x == u).map(|(_, t)| *t) {
                Some(0) => out.extend(self.ring_input(now_ms, RingKind::PressDown)),
                Some(1) => out.extend(self.ring_input(now_ms, RingKind::SwipeNext)),
                Some(2) => out.extend(self.ring_input(now_ms, RingKind::SwipePrev)),
                _ => {}
            }
        }
        for u in prev.iter().filter(|u| !cur.contains(u)) {
            if self.hid_map.iter().any(|(x, t)| x == u && *t == 0) {
                out.extend(self.ring_input(now_ms, RingKind::PressUp));
                out.extend(self.ring_input(now_ms, RingKind::Tap));
            }
        }
        out
    }

    /// The remote end of the link (tests/console): 0 disconnect, 1 connect (bonded), 2 try to pair,
    /// 3 pairing fails authentication, 4 incompatible protocol version.
    pub fn ring_peer(&mut self, now_ms: u64, action: u8, name: &str) -> Vec<Event> {
        match action {
            0 => {
                self.ring.connected = false;
                self.ring.connecting = false;
                self.ring.battery = None;
                vec![]
            }
            1 if self.ring.bond.is_some() => {
                self.ring.connected = true;
                self.ring.connecting = false;
                self.ring.seq = None; // a new link starts a new sequence
                vec![]
            }
            2 => {
                let open = self.ring.window_until.map_or(false, |t| now_ms < t);
                if !open {
                    return vec![self.ring.notice(RingState::PairFailed, ring_reason::WINDOW_CLOSED, name)];
                }
                let n: String = if name.is_empty() { "Ring".into() } else { name.chars().take(16).collect() };
                self.ring.bond = Some(n.clone());
                self.ring.window_until = None;
                self.ring.connected = true;
                self.ring.seq = None;
                vec![self.ring.notice(RingState::Paired, 0, &n)]
            }
            3 => vec![self.ring.notice(RingState::PairFailed, ring_reason::AUTH_FAILED, name)],
            4 => vec![self.ring.notice(RingState::Incompatible, ring_reason::INCOMPATIBLE, &self.ring.bond.clone().unwrap_or_default())],
            _ => vec![],
        }
    }

    fn tap_is_immediate(&self) -> bool {
        let m = &self.mapping.0;
        m[RingKind::Tap as usize] != StandaloneAction::None && m[RingKind::DoubleTap as usize] == StandaloneAction::None && m[RingKind::LongPress as usize] == StandaloneAction::None
    }

    pub fn button_input(&mut self, now_ms: u64, action: ButtonAction) -> Vec<Event> {
        self.check_lease(now_ms);
        // Hosted: forward the raw gesture once (host maps it). Standalone: act locally.
        if self.host_owned {
            return vec![Event::Button { action, ts_ms: now_ms as u32 }];
        }
        match action.as_ring_kind() {
            Some(k) => self.ring_input(now_ms, k),
            None => vec![],
        }
    }

    fn apply_local(&mut self, action: StandaloneAction) {
        use StandaloneAction::*;
        if action != None {
            self.local_actions.push(action);
        }
        match action {
            None => {}
            CycleDimming => {
                let next = DIM_STEPS.iter().copied().find(|&s| s > self.dimming).unwrap_or(DIM_STEPS[0]);
                self.set_dimming(next);
            }
            ToggleVideo => {
                self.video_setting = if self.effective_format() == Detected::Sbs { VideoFormat::TwoD } else { VideoFormat::Sbs };
            }
            BrightnessUp => self.brightness_req = (self.brightness_req as i32 + BRIGHTNESS_STEP).clamp(0, 1000) as u16,
            BrightnessDown => self.brightness_req = (self.brightness_req as i32 - BRIGHTNESS_STEP).clamp(0, 1000) as u16,
            SleepWake => {
                if !self.thermal_shutdown {
                    self.panel_on = !self.panel_on
                }
            }
        }
    }

    /// Periodic housekeeping: lease expiry and thermal policy.
    pub fn tick(&mut self, now_ms: u64) -> Vec<Event> {
        let mut ev = vec![];
        if let Some(t) = self.ring.window_until {
            if now_ms >= t {
                self.ring.window_until = None;
                ev.push(self.ring.notice(RingState::PairFailed, ring_reason::TIMEOUT, ""));
            }
        }
        // the firmware's slow tick runs every 50 ms; expiry is also decided at event time
        if now_ms >= self.last_slow_tick + SLOW_TICK_MS {
            self.last_slow_tick = now_ms;
            self.check_lease(now_ms);
        }
        let over = self.temp_x10 > self.cfg.thermal_limit_x10;
        let due = self.last_thermal_step.map_or(true, |t| now_ms - t >= self.cfg.thermal_step_ms);
        // hard stop: far over the limit the panel goes off and stays off until it has really cooled
        if !self.thermal_shutdown && self.temp_x10 > self.cfg.thermal_limit_x10 + SHUTDOWN_DELTA_X10 {
            self.thermal_shutdown = true;
            self.thermal_recovering = false;
            self.cap_permille = MIN_CAP;
            self.panel_on = false;
            ev.push(Event::Thermal { temp_c_x10: self.temp_x10, level: ThermalLevel::Shutdown, cap_permille: self.cap_permille });
            return ev;
        }
        if self.thermal_shutdown {
            if self.temp_x10 <= self.cfg.thermal_limit_x10 - RESUME_DELTA_X10 {
                self.thermal_shutdown = false;
                self.thermal_recovering = true; // never straight back to full brightness
                self.last_thermal_step = Some(now_ms);
                self.cap_permille = MIN_CAP;
                self.panel_on = true;
                ev.push(Event::Thermal { temp_c_x10: self.temp_x10, level: ThermalLevel::Critical, cap_permille: self.cap_permille });
            }
            return ev;
        }
        if self.thermal_recovering && !over && self.temp_x10 <= self.cfg.thermal_limit_x10 - self.cfg.thermal_hysteresis_x10 {
            if due {
                self.cap_permille = (self.cap_permille + BRIGHTNESS_STEP as u16).min(1000);
                self.last_thermal_step = Some(now_ms);
                let level = if self.cap_permille >= 1000 {
                    self.thermal_recovering = false;
                    self.last_thermal_step = None;
                    ThermalLevel::Clear
                } else if self.cap_permille <= 300 {
                    ThermalLevel::Critical
                } else {
                    ThermalLevel::Reduced
                };
                ev.push(Event::Thermal { temp_c_x10: self.temp_x10, level, cap_permille: self.cap_permille });
            }
            return ev;
        }
        if self.thermal_recovering && over {
            self.thermal_recovering = false;
        }
        if over && due && self.cap_permille > MIN_CAP {
            self.cap_permille = (self.cap_permille as i32 - BRIGHTNESS_STEP).max(MIN_CAP as i32) as u16;
            self.last_thermal_step = Some(now_ms);
            let level = if self.cap_permille <= 300 { ThermalLevel::Critical } else { ThermalLevel::Reduced };
            ev.push(Event::Thermal { temp_c_x10: self.temp_x10, level, cap_permille: self.cap_permille });
        } else if !over && self.cap_permille < 1000 && self.temp_x10 <= self.cfg.thermal_limit_x10 - self.cfg.thermal_hysteresis_x10 {
            self.cap_permille = 1000;
            self.last_thermal_step = None;
            ev.push(Event::Thermal { temp_c_x10: self.temp_x10, level: ThermalLevel::Clear, cap_permille: 1000 });
        }
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> DeviceModel {
        DeviceModel::new(ModelConfig { thermal_step_ms: 100, ..Default::default() }, 0)
    }

    fn claim(m: &mut DeviceModel, now: u64) {
        m.handle(now, Request::HostClaim { lease_ms: 800 });
    }

    #[test]
    fn standalone_boot_defaults() {
        let m = model();
        assert_eq!(m.mode(), Mode::Game);
        assert_eq!(m.video_setting(), VideoFormat::Auto);
        assert!(!m.host_owned());
    }

    #[test]
    fn ownership_exactly_one_actor() {
        let mut m = model();
        // STANDALONE: firmware acts, nothing forwarded.
        let ev = m.ring_input(10, RingKind::Tap);
        assert!(ev.is_empty());
        assert_eq!(m.dimming(), 333);
        assert_eq!(m.local_actions, vec![StandaloneAction::CycleDimming]);
        // HOSTED: firmware forwards, does NOT act.
        claim(&mut m, 20);
        let ev = m.ring_input(30, RingKind::Tap);
        assert_eq!(ev, vec![Event::Ring { kind: RingKind::Tap, ts_ms: 30 }]);
        assert_eq!(m.dimming(), 333);
        assert_eq!(m.local_actions.len(), 1);
    }

    #[test]
    fn lease_expiry_returns_to_standalone_with_game_defaults() {
        let mut m = model();
        claim(&mut m, 0);
        m.handle(1, Request::SetMode(Mode::Work));
        m.handle(1, Request::SetDimming(100));
        m.handle(1, Request::SetVideoFormat(VideoFormat::Sbs));
        assert!(m.tick(799).is_empty() && m.host_owned());
        m.handle(500, Request::Ping { nonce: 1 }); // renews to 1300
        m.tick(1000);
        assert!(m.host_owned());
        m.tick(1400);
        assert!(!m.host_owned());
        assert_eq!(m.mode(), Mode::Game);
        assert_eq!(m.video_setting(), VideoFormat::Auto);
        assert_eq!(m.dimming(), 0, "WORK-mode dimming must not be remembered as the standalone level");
        // events act locally again
        assert!(m.ring_input(4000, RingKind::DoubleTap).is_empty());
        assert_eq!(m.video_setting(), VideoFormat::Sbs);
    }

    #[test]
    fn immediate_press_rule_in_standalone() {
        // defaults (double + long bound): press-down does nothing, the classified press acts
        let mut m = model();
        m.ring_input(10, RingKind::PressDown);
        assert_eq!(m.dimming(), 0);
        m.ring_input(310, RingKind::Tap);
        assert_eq!(m.dimming(), 333);
        // double + long unbound: the press acts on press-down, the classified press is swallowed
        let mut m = model();
        m.mapping.0[RingKind::DoubleTap as usize] = StandaloneAction::None;
        m.mapping.0[RingKind::LongPress as usize] = StandaloneAction::None;
        m.ring_input(10, RingKind::PressDown);
        assert_eq!(m.dimming(), 333);
        m.ring_input(20, RingKind::PressUp);
        m.ring_input(310, RingKind::Tap);
        assert_eq!(m.dimming(), 333, "the classified press must not act twice");
        // hosted: every kind is forwarded, nothing acted on
        let mut m = model();
        claim(&mut m, 0);
        for k in [RingKind::PressDown, RingKind::PressUp, RingKind::Tap, RingKind::LongRelease] {
            assert_eq!(m.ring_input(5, k).len(), 1);
        }
        assert_eq!(m.dimming(), 0);
    }

    #[test]
    fn thermal_shutdown_and_stepwise_recovery() {
        let mut m = model();
        m.handle(0, Request::SimSetTemp(540));
        let ev = m.tick(1000);
        assert!(matches!(ev.as_slice(), [Event::Thermal { level: ThermalLevel::Reduced, cap_permille: 900, .. }]));
        m.handle(0, Request::SimSetTemp(551));
        let ev = m.tick(1100);
        assert!(matches!(ev.as_slice(), [Event::Thermal { level: ThermalLevel::Shutdown, cap_permille: 200, .. }]));
        assert!(!m.panel_on() && m.thermal_shutdown());
        assert!(m.tick(1200).is_empty(), "reported once");
        // cannot be switched on; sleep/wake ignored; a host release does not wake it
        assert_eq!(m.handle(1300, Request::SetPanelPower(true)).0, Status::Thermal);
        m.ring_input(1300, RingKind::LongPress);
        assert!(!m.panel_on());
        claim(&mut m, 1400);
        m.handle(1400, Request::HostClaim { lease_ms: 0 });
        assert!(!m.panel_on());
        // 41 C is not cool enough; 40 C is
        m.handle(0, Request::SimSetTemp(410));
        assert!(m.tick(2000).is_empty() && m.thermal_shutdown());
        m.handle(0, Request::SimSetTemp(400));
        assert!(matches!(m.tick(2100).as_slice(), [Event::Thermal { level: ThermalLevel::Critical, cap_permille: 200, .. }]));
        assert!(m.panel_on());
        // back up in steps, Clear only at the top
        let mut t = 2100;
        let mut levels = vec![];
        while m.cap_permille() < 1000 && t < 20_000 {
            t += 100;
            for e in m.tick(t) {
                if let Event::Thermal { level, .. } = e {
                    levels.push(level);
                }
            }
        }
        assert_eq!(levels.len(), 8);
        assert_eq!(*levels.last().unwrap(), ThermalLevel::Clear);
        assert!(levels[..7].iter().all(|l| *l != ThermalLevel::Clear));
    }

    #[test]
    fn leases_are_clamped_and_a_late_ping_does_not_revive_an_expired_one() {
        let mut m = model();
        m.handle(0, Request::HostClaim { lease_ms: 60_000 });
        assert!(m.tick(799).is_empty() && m.host_owned(), "a long lease is clamped, not refused");
        m.tick(900);
        assert!(!m.host_owned(), "clamped to 800 ms");
        claim(&mut m, 1000);
        m.handle(2000, Request::Ping { nonce: 1 }); // 1000 ms after the claim: already expired at 1800
        assert!(!m.host_owned(), "a PING after expiry does not reclaim");
    }

    #[test]
    fn usb_loss_takes_over_immediately() {
        let mut m = model();
        claim(&mut m, 0);
        m.handle(1, Request::SetMode(Mode::Work));
        m.host_lost();
        assert!(!m.host_owned() && m.mode() == Mode::Game);
    }

    /// For an event at EVERY millisecond around the lease expiry exactly one side handles it:
    /// forwarded (host still owns) xor acted on (firmware), never both and never neither.
    #[test]
    fn every_event_around_lease_expiry_is_handled_exactly_once() {
        for t in 0..1000u64 {
            let mut m = model();
            claim(&mut m, 0); // expires at 800
            let acted_before = m.local_actions.len();
            let ev = m.ring_input(t, RingKind::Tap);
            let forwarded = ev.len();
            let acted = m.local_actions.len() - acted_before;
            assert_eq!(forwarded + acted, 1, "t={t}: forwarded {forwarded}, acted {acted}");
            assert_eq!(forwarded == 1, t < 800, "t={t}: the decision follows the lease exactly");
        }
    }

    #[test]
    fn explicit_release_equals_lease_expiry() {
        let mut m = model();
        claim(&mut m, 0);
        m.handle(1, Request::HostClaim { lease_ms: 0 });
        assert!(!m.host_owned());
    }

    #[test]
    fn standalone_mapping_per_spec() {
        let mut m = model();
        for want in [333, 666, 1000, 0] {
            m.ring_input(0, RingKind::Tap);
            assert_eq!(m.dimming(), want);
        }
        m.ring_input(0, RingKind::SwipeNext);
        assert_eq!(m.applied_brightness(), 900);
        m.ring_input(0, RingKind::SwipePrev);
        m.ring_input(0, RingKind::SwipePrev);
        assert_eq!(m.applied_brightness(), 700);
        m.ring_input(0, RingKind::LongPress);
        assert!(!m.panel_on());
        m.ring_input(0, RingKind::LongPress);
        assert!(m.panel_on());
        // toggle 2D<->SBS, starting from AUTO/2D input
        m.ring_input(0, RingKind::DoubleTap);
        assert_eq!(m.effective_format(), Detected::Sbs);
        m.ring_input(0, RingKind::DoubleTap);
        assert_eq!(m.effective_format(), Detected::TwoD);
    }

    #[test]
    fn standalone_remembers_dimming_across_hosted_session() {
        let mut m = model();
        m.ring_input(0, RingKind::Tap);
        m.ring_input(0, RingKind::Tap); // 666
        claim(&mut m, 0);
        m.handle(1, Request::SetMode(Mode::Work));
        m.handle(1, Request::SetDimming(0));
        m.handle(5000, Request::SimLeaseExpire);
        assert_eq!(m.dimming(), 666);
    }

    #[test]
    fn button_forwarded_once_when_hosted() {
        let mut m = model();
        claim(&mut m, 0);
        let ev = m.button_input(5, ButtonAction::Click);
        assert_eq!(ev, vec![Event::Button { action: ButtonAction::Click, ts_ms: 5 }]);
        assert!(m.local_actions.is_empty());
        let mut s = model();
        assert!(s.button_input(5, ButtonAction::Click).is_empty());
        assert_eq!(s.local_actions.len(), 1);
    }

    #[test]
    fn thermal_policy_steps_and_recovers() {
        let mut m = model();
        m.handle(0, Request::SimSetTemp(500));
        let e = m.tick(0);
        assert!(matches!(e[0], Event::Thermal { level: ThermalLevel::Reduced, cap_permille: 900, .. }));
        assert!(m.tick(50).is_empty(), "step interval respected");
        for t in 1..=10 {
            m.tick(t * 100);
        }
        assert_eq!(m.applied_brightness(), 200);
        // SET_BRIGHTNESS is clamped, not an error
        let (st, b, _) = m.handle(2000, Request::SetBrightness(1000));
        assert_eq!((st, b), (Status::Ok, ResponseBody::Applied(200)));
        m.handle(2000, Request::SimSetTemp(430)); // inside hysteresis band
        assert!(m.tick(2100).is_empty());
        m.handle(2000, Request::SimSetTemp(400));
        let e = m.tick(2200);
        assert!(matches!(e[0], Event::Thermal { level: ThermalLevel::Clear, cap_permille: 1000, .. }));
    }

    #[test]
    fn calibration_save_bumps_generation_and_validates() {
        let mut m = model();
        let off = EyeOffsets { left_x: 2, left_y: 0, right_x: -2, right_y: 1 };
        m.handle(0, Request::SetEyeOffsets(off.clone()));
        assert_eq!(m.flash_calibration().generation, 0);
        m.handle(0, Request::SaveCalibration);
        assert_eq!(m.flash_calibration().generation, 1);
        assert!(m.flash_calibration().valid);
        assert_eq!(m.flash_calibration().offsets, off);
        let bad = EyeOffsets { left_x: 500, ..off };
        assert_eq!(m.handle(0, Request::SetEyeOffsets(bad)).0, Status::BadArg);
    }

    #[test]
    fn video_events() {
        let mut m = model();
        let (_, _, ev) = m.handle(0, Request::SimSetVideo { detected: Detected::Sbs, width: 3840, height: 1080, hz: 90 });
        assert_eq!(ev.len(), 1);
        assert_eq!(m.effective_format(), Detected::Sbs);
        m.handle(0, Request::SetVideoFormat(VideoFormat::TwoD));
        assert_eq!(m.effective_format(), Detected::TwoD);
    }
}
