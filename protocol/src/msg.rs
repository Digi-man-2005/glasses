//! Typed messages on top of frames (spec §3, §6).

use crate::calib::{Calibration, EyeOffsets};
use crate::frame::{Frame, Kind};
use crate::wire::{Rd, WireError, Wr};
use serde::{Deserialize, Serialize};

macro_rules! u8_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident = $val:expr),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($var = $val),+ }
        impl $name {
            pub fn from_u8(v: u8) -> Result<Self, WireError> {
                match v { $($val => Ok($name::$var),)+ _ => Err(WireError::Invalid(stringify!($name))) }
            }
        }
    };
}

u8_enum!(Mode { Off = 0, Work = 1, Game = 2 });
u8_enum!(VideoFormat { Auto = 0, TwoD = 1, Sbs = 2 });
u8_enum!(Detected { None = 0, TwoD = 1, Sbs = 2 });
u8_enum!(RingKind { Tap = 0, DoubleTap = 1, LongPress = 2, SwipeNext = 3, SwipePrev = 4, LongRelease = 5, PressDown = 6, PressUp = 7 });
u8_enum!(RingState { None = 0, Searching = 1, Connecting = 2, Connected = 3, PairingOpen = 4, Paired = 5, PairFailed = 6, Forgotten = 7, Incompatible = 8, HidLearned = 9, HidLearnFailed = 10 });
/// Why a pairing/link attempt failed (RING_STATUS `reason`).
pub mod ring_reason {
    pub const NONE: u8 = 0;
    pub const TIMEOUT: u8 = 1;
    pub const AUTH_FAILED: u8 = 2;
    pub const WINDOW_CLOSED: u8 = 3;
    pub const INCOMPATIBLE: u8 = 4;
    pub const BOND_LOST: u8 = 5;
    pub const TABLE_FULL: u8 = 6;
}
u8_enum!(ButtonAction { Press = 0, Release = 1, Click = 2, Double = 3, Long = 4 });
u8_enum!(ThermalLevel { Clear = 0, Reduced = 1, Critical = 2, Shutdown = 3 });

impl ButtonAction {
    /// Firmware maps button gestures onto ring events (spec §6).
    pub fn as_ring_kind(self) -> Option<RingKind> {
        match self {
            ButtonAction::Click => Some(RingKind::Tap),
            ButtonAction::Double => Some(RingKind::DoubleTap),
            ButtonAction::Long => Some(RingKind::LongPress),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum Status {
    Ok = 0,
    UnknownMsg = 1,
    BadLength = 2,
    BadArg = 3,
    Unsupported = 4,
    Busy = 5,
    Hw = 6,
    Thermal = 7,
    Flash = 8,
}

impl Status {
    pub fn from_u8(v: u8) -> Status {
        match v {
            0 => Status::Ok,
            1 => Status::UnknownMsg,
            2 => Status::BadLength,
            3 => Status::BadArg,
            4 => Status::Unsupported,
            5 => Status::Busy,
            7 => Status::Thermal,
            8 => Status::Flash,
            _ => Status::Hw,
        }
    }
}

pub mod id {
    pub const GET_INFO: u16 = 0x0001;
    pub const PING: u16 = 0x0002;
    pub const SET_MODE: u16 = 0x0003;
    pub const SET_BRIGHTNESS: u16 = 0x0004;
    pub const SET_DIMMING: u16 = 0x0005;
    pub const SET_PANEL_POWER: u16 = 0x0006;
    pub const SET_VIDEO_FORMAT: u16 = 0x0007;
    pub const SET_REFRESH_HINT: u16 = 0x0008;
    pub const SET_EYE_OFFSETS: u16 = 0x0009;
    pub const GET_CALIBRATION: u16 = 0x000A;
    pub const IMU_ENABLE: u16 = 0x000B;
    pub const IMU_RECENTRE: u16 = 0x000C;
    pub const SET_CALIBRATION: u16 = 0x000D;
    pub const SAVE_CALIBRATION: u16 = 0x000E;
    pub const HOST_CLAIM: u16 = 0x000F;
    pub const RING_PAIRING: u16 = 0x0010;
    pub const RING_FORGET: u16 = 0x0011;
    pub const GET_RING: u16 = 0x0012;
    pub const SET_RING_MAPPING: u16 = 0x0013;
    pub const GET_RING_MAPPING: u16 = 0x0014;
    pub const RING_LEARN: u16 = 0x0015;
    pub const GET_HID_MAP: u16 = 0x0016;
    pub const CLEAR_HID_MAP: u16 = 0x0017;

    pub const EV_BUTTON: u16 = 0x0101;
    pub const EV_THERMAL: u16 = 0x0102;
    pub const EV_FAULT: u16 = 0x0103;
    pub const EV_VIDEO_FORMAT: u16 = 0x0104;
    pub const EV_RING: u16 = 0x0105;
    pub const EV_IMU_SAMPLE: u16 = 0x0106;
    pub const EV_RING_STATUS: u16 = 0x0107;

    pub const SIM_RING_EVENT: u16 = 0x7F01;
    pub const SIM_SET_TEMP: u16 = 0x7F02;
    pub const SIM_SET_VIDEO: u16 = 0x7F03;
    pub const SIM_LEASE_EXPIRE: u16 = 0x7F04;
    pub const SIM_RING_PACKET: u16 = 0x7F05;
    pub const SIM_RING_PEER: u16 = 0x7F06;
    pub const SIM_HID_REPORT: u16 = 0x7F07;
}

/// The ring link as the glasses see it (GET_RING response and RING_STATUS event body).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingStatus {
    pub state: RingState,
    /// percent; None = unknown
    pub battery: Option<u8>,
    pub reason: u8,
    /// seconds left of the pairing window (0 = closed)
    pub window_s: u8,
    /// name of the bonded/pairing ring ("" = none)
    pub name: String,
}

impl RingStatus {
    pub fn encode(&self, w: &mut Wr) {
        w.u8(self.state as u8);
        w.u8(self.battery.unwrap_or(255));
        w.u8(self.reason);
        w.u8(self.window_s);
        w.str(&self.name);
    }
    pub fn decode(r: &mut Rd) -> Result<RingStatus, WireError> {
        let state = RingState::from_u8(r.u8()?)?;
        let b = r.u8()?;
        Ok(RingStatus { state, battery: (b != 255).then_some(b), reason: r.u8()?, window_s: r.u8()?, name: r.str()? })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceState {
    pub mode: Mode,
    pub brightness: u16,
    pub dimming: u16,
    pub panel_on: bool,
    pub imu_enabled: bool,
    /// 0x7FFF = unavailable
    pub temp_c_x10: i16,
    pub video_setting: VideoFormat,
    pub video_detected: Detected,
    pub host_owned: bool,
    pub ring_connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub proto_version: u8,
    pub fw: (u8, u8, u8),
    pub serial: String,
    pub hw_revision: u8,
    pub panel_type: String,
    pub panel_w: u16,
    pub panel_h: u16,
    pub caps: u32,
    pub state: DeviceState,
    pub rx_bad_frames: u32,
    pub uptime_ms: u32,
    pub reset_reason: u8,
}

pub mod caps {
    pub const IMU: u32 = 1;
    pub const DIMMING: u32 = 1 << 1;
    pub const TEMP: u32 = 1 << 2;
    pub const BUTTON: u32 = 1 << 3;
    pub const REFRESH_HINT: u32 = 1 << 4;
    pub const PERSIST_CAL: u32 = 1 << 5;
    pub const BLE_RING: u32 = 1 << 6;
    /// The bridge/panel applies the per-eye offsets itself, so the host compositor must NOT
    /// (otherwise the alignment would be applied twice).
    pub const HW_EYE_OFFSETS: u32 = 1 << 7;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    GetInfo,
    Ping { nonce: u32 },
    SetMode(Mode),
    SetBrightness(u16),
    SetDimming(u16),
    SetPanelPower(bool),
    SetVideoFormat(VideoFormat),
    SetRefreshHint(u16),
    SetEyeOffsets(EyeOffsets),
    GetCalibration,
    ImuEnable { enable: bool, rate_hz: u16 },
    ImuRecentre,
    SetCalibration(Calibration),
    SaveCalibration,
    HostClaim { lease_ms: u16 },
    /// Open (true) or close (false) the 60 s window in which a new ring may bond.
    RingPairing { open: bool },
    /// Forget the bonded ring.
    RingForget,
    GetRing,
    /// kind: RING_EVENT kind 0..7, action: firmware action id (0 none, 1 cycle dimming, 2 toggle video, 3 brightness up, 4 brightness down, 5 sleep/wake)
    SetRingMapping { kind: u8, action: u8 },
    GetRingMapping,
    /// HID fallback learn mode: target 0 button, 1 swipe up, 2 swipe down; 255 cancels.
    RingLearn { target: u8 },
    GetHidMap,
    ClearHidMap,
    SimRingEvent(RingKind),
    SimSetTemp(i16),
    SimSetVideo { detected: Detected, width: u16, height: u16, hz: u16 },
    SimLeaseExpire,
    /// A raw ring event packet (ring.md §2) as if it arrived over BLE from the bonded ring.
    SimRingPacket(Vec<u8>),
    /// peer actions: 0 disconnect, 1 connect (bonded), 2 try to pair, 3 pairing fails authentication, 4 incompatible version
    SimRingPeer { action: u8, name: String },
    /// An input report from a bonded HID remote (8 bytes keyboard / 2 bytes consumer usage).
    SimHidReport(Vec<u8>),
}

impl Request {
    pub fn msg_id(&self) -> u16 {
        use id::*;
        match self {
            Request::GetInfo => GET_INFO,
            Request::Ping { .. } => PING,
            Request::SetMode(_) => SET_MODE,
            Request::SetBrightness(_) => SET_BRIGHTNESS,
            Request::SetDimming(_) => SET_DIMMING,
            Request::SetPanelPower(_) => SET_PANEL_POWER,
            Request::SetVideoFormat(_) => SET_VIDEO_FORMAT,
            Request::SetRefreshHint(_) => SET_REFRESH_HINT,
            Request::SetEyeOffsets(_) => SET_EYE_OFFSETS,
            Request::GetCalibration => GET_CALIBRATION,
            Request::ImuEnable { .. } => IMU_ENABLE,
            Request::ImuRecentre => IMU_RECENTRE,
            Request::SetCalibration(_) => SET_CALIBRATION,
            Request::SaveCalibration => SAVE_CALIBRATION,
            Request::HostClaim { .. } => HOST_CLAIM,
            Request::SimRingEvent(_) => SIM_RING_EVENT,
            Request::SimSetTemp(_) => SIM_SET_TEMP,
            Request::SimSetVideo { .. } => SIM_SET_VIDEO,
            Request::SimLeaseExpire => SIM_LEASE_EXPIRE,
            Request::RingPairing { .. } => RING_PAIRING,
            Request::RingForget => RING_FORGET,
            Request::GetRing => GET_RING,
            Request::SetRingMapping { .. } => SET_RING_MAPPING,
            Request::GetRingMapping => GET_RING_MAPPING,
            Request::RingLearn { .. } => RING_LEARN,
            Request::GetHidMap => GET_HID_MAP,
            Request::ClearHidMap => CLEAR_HID_MAP,
            Request::SimHidReport(_) => SIM_HID_REPORT,
            Request::SimRingPacket(_) => SIM_RING_PACKET,
            Request::SimRingPeer { .. } => SIM_RING_PEER,
        }
    }

    pub fn encode_payload(&self) -> Vec<u8> {
        let mut w = Wr::new();
        match self {
            Request::GetInfo | Request::GetCalibration | Request::ImuRecentre | Request::SaveCalibration | Request::SimLeaseExpire | Request::RingForget | Request::GetRing | Request::GetRingMapping | Request::GetHidMap | Request::ClearHidMap => {}
            Request::RingLearn { target } => w.u8(*target),
            Request::SimHidReport(b) => return b.clone(),
            Request::RingPairing { open } => w.u8(*open as u8),
            Request::SetRingMapping { kind, action } => {
                w.u8(*kind);
                w.u8(*action);
            }
            Request::SimRingPacket(b) => return b.clone(),
            Request::SimRingPeer { action, name } => {
                w.u8(*action);
                w.str(name);
            }
            Request::Ping { nonce } => w.u32(*nonce),
            Request::SetMode(m) => w.u8(*m as u8),
            Request::SetBrightness(v) | Request::SetDimming(v) | Request::SetRefreshHint(v) => w.u16(*v),
            Request::SetPanelPower(on) => w.u8(*on as u8),
            Request::SetVideoFormat(f) => w.u8(*f as u8),
            Request::SetEyeOffsets(o) => {
                w.i16(o.left_x);
                w.i16(o.left_y);
                w.i16(o.right_x);
                w.i16(o.right_y);
            }
            Request::ImuEnable { enable, rate_hz } => {
                w.u8(*enable as u8);
                w.u16(*rate_hz);
            }
            Request::SetCalibration(c) => return c.encode(),
            Request::HostClaim { lease_ms } => w.u16(*lease_ms),
            Request::SimRingEvent(k) => w.u8(*k as u8),
            Request::SimSetTemp(t) => w.i16(*t),
            Request::SimSetVideo { detected, width, height, hz } => {
                w.u8(*detected as u8);
                w.u16(*width);
                w.u16(*height);
                w.u16(*hz);
            }
        }
        w.into_vec()
    }

    pub fn decode(msg: u16, p: &[u8]) -> Result<Option<Request>, WireError> {
        use id::*;
        let mut r = Rd::new(p);
        let req = match msg {
            GET_INFO => Request::GetInfo,
            PING => Request::Ping { nonce: r.u32()? },
            SET_MODE => Request::SetMode(Mode::from_u8(r.u8()?)?),
            SET_BRIGHTNESS => Request::SetBrightness(r.u16()?),
            SET_DIMMING => Request::SetDimming(r.u16()?),
            SET_PANEL_POWER => Request::SetPanelPower(r.u8()? != 0),
            SET_VIDEO_FORMAT => Request::SetVideoFormat(VideoFormat::from_u8(r.u8()?)?),
            SET_REFRESH_HINT => Request::SetRefreshHint(r.u16()?),
            SET_EYE_OFFSETS => Request::SetEyeOffsets(EyeOffsets { left_x: r.i16()?, left_y: r.i16()?, right_x: r.i16()?, right_y: r.i16()? }),
            GET_CALIBRATION => Request::GetCalibration,
            IMU_ENABLE => Request::ImuEnable { enable: r.u8()? != 0, rate_hz: r.u16()? },
            IMU_RECENTRE => Request::ImuRecentre,
            SET_CALIBRATION => return Ok(Some(Request::SetCalibration(Calibration::decode(p)?))),
            SAVE_CALIBRATION => Request::SaveCalibration,
            HOST_CLAIM => Request::HostClaim { lease_ms: r.u16()? },
            SIM_RING_EVENT => Request::SimRingEvent(RingKind::from_u8(r.u8()?)?),
            SIM_SET_TEMP => Request::SimSetTemp(r.i16()?),
            SIM_SET_VIDEO => Request::SimSetVideo { detected: Detected::from_u8(r.u8()?)?, width: r.u16()?, height: r.u16()?, hz: r.u16()? },
            SIM_LEASE_EXPIRE => Request::SimLeaseExpire,
            RING_PAIRING => Request::RingPairing { open: r.u8()? != 0 },
            RING_FORGET => Request::RingForget,
            GET_RING => Request::GetRing,
            SET_RING_MAPPING => Request::SetRingMapping { kind: r.u8()?, action: r.u8()? },
            GET_RING_MAPPING => Request::GetRingMapping,
            RING_LEARN => Request::RingLearn { target: r.u8()? },
            GET_HID_MAP => Request::GetHidMap,
            CLEAR_HID_MAP => Request::ClearHidMap,
            SIM_HID_REPORT => return Ok(Some(Request::SimHidReport(p.to_vec()))),
            SIM_RING_PACKET => return Ok(Some(Request::SimRingPacket(p.to_vec()))),
            SIM_RING_PEER => Request::SimRingPeer { action: r.u8()?, name: r.str()? },
            _ => return Ok(None),
        };
        r.finish()?;
        Ok(Some(req))
    }

    pub fn to_frame(&self, seq: u16) -> Frame {
        Frame { kind: Kind::Request, msg: self.msg_id(), seq, payload: self.encode_payload() }
    }
}

/// Response body (present only when status = OK).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResponseBody {
    Empty,
    Info(Box<DeviceInfo>),
    Pong { nonce: u32, uptime_ms: u32 },
    Applied(u16),
    Accepted(bool),
    Calibration(Box<Calibration>),
    ImuRate(u16),
    Ring(RingStatus),
    /// action id per RING_EVENT kind, index = kind
    RingMapping(Vec<u8>),
    /// learned HID usages: (usage, target)
    HidMap(Vec<(u16, u8)>),
}

pub fn encode_response(msg: u16, seq: u16, status: Status, body: &ResponseBody) -> Frame {
    let mut w = Wr::new();
    w.u8(status as u8);
    if status == Status::Ok {
        match body {
            ResponseBody::Empty => {}
            ResponseBody::Info(i) => encode_info(&mut w, i),
            ResponseBody::Pong { nonce, uptime_ms } => {
                w.u32(*nonce);
                w.u32(*uptime_ms);
            }
            ResponseBody::Applied(v) | ResponseBody::ImuRate(v) => w.u16(*v),
            ResponseBody::Accepted(a) => w.u8(*a as u8),
            ResponseBody::Ring(s) => s.encode(&mut w),
            ResponseBody::HidMap(m) => {
                w.u8(m.len() as u8);
                for (u, t) in m {
                    w.u16(*u);
                    w.u8(*t);
                }
            }
            ResponseBody::RingMapping(m) => {
                w.u8(m.len() as u8);
                for a in m {
                    w.u8(*a);
                }
            }
            ResponseBody::Calibration(c) => {
                let mut v = w.into_vec();
                v.extend(c.encode());
                return Frame { kind: Kind::Response, msg, seq, payload: v };
            }
        }
    }
    Frame { kind: Kind::Response, msg, seq, payload: w.into_vec() }
}

pub fn decode_response(msg: u16, p: &[u8]) -> Result<(Status, ResponseBody), WireError> {
    use id::*;
    let mut r = Rd::new(p);
    let status = Status::from_u8(r.u8()?);
    if status != Status::Ok {
        r.finish()?;
        return Ok((status, ResponseBody::Empty));
    }
    let body = match msg {
        GET_INFO => ResponseBody::Info(Box::new(decode_info(&mut r)?)),
        PING => ResponseBody::Pong { nonce: r.u32()?, uptime_ms: r.u32()? },
        SET_BRIGHTNESS | SET_DIMMING => ResponseBody::Applied(r.u16()?),
        SET_REFRESH_HINT => ResponseBody::Accepted(r.u8()? != 0),
        GET_CALIBRATION => return Ok((status, ResponseBody::Calibration(Box::new(Calibration::decode(&p[1..])?)))),
        IMU_ENABLE => ResponseBody::ImuRate(r.u16()?),
        GET_RING => ResponseBody::Ring(RingStatus::decode(&mut r)?),
        GET_HID_MAP => {
            let n = r.u8()? as usize;
            let mut m = Vec::with_capacity(n);
            for _ in 0..n {
                m.push((r.u16()?, r.u8()?));
            }
            ResponseBody::HidMap(m)
        }
        GET_RING_MAPPING => {
            let n = r.u8()? as usize;
            let mut m = Vec::with_capacity(n);
            for _ in 0..n {
                m.push(r.u8()?);
            }
            ResponseBody::RingMapping(m)
        }
        _ => ResponseBody::Empty,
    };
    r.finish()?;
    Ok((status, body))
}

fn encode_info(w: &mut Wr, i: &DeviceInfo) {
    w.u8(i.proto_version);
    w.u8(i.fw.0);
    w.u8(i.fw.1);
    w.u8(i.fw.2);
    w.str(&i.serial);
    w.u8(i.hw_revision);
    w.str(&i.panel_type);
    w.u16(i.panel_w);
    w.u16(i.panel_h);
    w.u32(i.caps);
    let s = &i.state;
    w.u8(s.mode as u8);
    w.u16(s.brightness);
    w.u16(s.dimming);
    w.u8(s.panel_on as u8);
    w.u8(s.imu_enabled as u8);
    w.i16(s.temp_c_x10);
    w.u8(s.video_setting as u8);
    w.u8(s.video_detected as u8);
    w.u8(s.host_owned as u8);
    w.u8(s.ring_connected as u8);
    w.u32(i.rx_bad_frames);
    w.u32(i.uptime_ms);
    w.u8(i.reset_reason);
}

fn decode_info(r: &mut Rd) -> Result<DeviceInfo, WireError> {
    let proto_version = r.u8()?;
    let fw = (r.u8()?, r.u8()?, r.u8()?);
    let serial = r.str()?;
    let hw_revision = r.u8()?;
    let panel_type = r.str()?;
    let panel_w = r.u16()?;
    let panel_h = r.u16()?;
    let caps = r.u32()?;
    let state = DeviceState {
        mode: Mode::from_u8(r.u8()?)?,
        brightness: r.u16()?,
        dimming: r.u16()?,
        panel_on: r.u8()? != 0,
        imu_enabled: r.u8()? != 0,
        temp_c_x10: r.i16()?,
        video_setting: VideoFormat::from_u8(r.u8()?)?,
        video_detected: Detected::from_u8(r.u8()?)?,
        host_owned: r.u8()? != 0,
        ring_connected: r.u8()? != 0,
    };
    Ok(DeviceInfo { proto_version, fw, serial, hw_revision, panel_type, panel_w, panel_h, caps, state, rx_bad_frames: r.u32()?, uptime_ms: r.u32()?, reset_reason: r.u8()? })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImuSample {
    /// i16 / 32767
    pub q: [i16; 4], // w x y z
    pub ts_us: u16,
    pub accuracy: u8,
    pub seq: u8,
}

impl ImuSample {
    pub fn quat(&self) -> [f32; 4] {
        self.q.map(|v| v as f32 / 32767.0)
    }
    pub fn from_quat(q: [f32; 4], ts_us: u16, accuracy: u8, seq: u8) -> Self {
        ImuSample { q: q.map(|v| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16), ts_us, accuracy, seq }
    }
    pub fn encode_report(&self) -> [u8; 13] {
        let mut b = [0u8; 13];
        b[0] = 1;
        for (i, v) in self.q.iter().enumerate() {
            b[1 + i * 2..3 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        b[9..11].copy_from_slice(&self.ts_us.to_le_bytes());
        b[11] = self.accuracy;
        b[12] = self.seq;
        b
    }
    pub fn decode_report(b: &[u8]) -> Result<Self, WireError> {
        if b.len() != 13 || b[0] != 1 {
            return Err(WireError::Invalid("imu report"));
        }
        let g = |i: usize| i16::from_le_bytes([b[i], b[i + 1]]);
        Ok(ImuSample { q: [g(1), g(3), g(5), g(7)], ts_us: u16::from_le_bytes([b[9], b[10]]), accuracy: b[11], seq: b[12] })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Button { action: ButtonAction, ts_ms: u32 },
    Thermal { temp_c_x10: i16, level: ThermalLevel, cap_permille: u16 },
    Fault { code: u16, detail: u32 },
    VideoFormatChanged { detected: Detected, width: u16, height: u16, hz: u16 },
    Ring { kind: RingKind, ts_ms: u32 },
    ImuSample(ImuSample),
    RingStatus(RingStatus),
}

impl Event {
    pub fn to_frame(&self, seq: u16) -> Frame {
        let mut w = Wr::new();
        let msg = match self {
            Event::Button { action, ts_ms } => {
                w.u8(*action as u8);
                w.u32(*ts_ms);
                id::EV_BUTTON
            }
            Event::Thermal { temp_c_x10, level, cap_permille } => {
                w.i16(*temp_c_x10);
                w.u8(*level as u8);
                w.u16(*cap_permille);
                id::EV_THERMAL
            }
            Event::Fault { code, detail } => {
                w.u16(*code);
                w.u32(*detail);
                id::EV_FAULT
            }
            Event::VideoFormatChanged { detected, width, height, hz } => {
                w.u8(*detected as u8);
                w.u16(*width);
                w.u16(*height);
                w.u16(*hz);
                id::EV_VIDEO_FORMAT
            }
            Event::Ring { kind, ts_ms } => {
                w.u8(*kind as u8);
                w.u32(*ts_ms);
                id::EV_RING
            }
            Event::RingStatus(s) => {
                s.encode(&mut w);
                id::EV_RING_STATUS
            }
            Event::ImuSample(s) => {
                return Frame { kind: Kind::Event, msg: id::EV_IMU_SAMPLE, seq, payload: s.encode_report()[1..].to_vec() };
            }
        };
        Frame { kind: Kind::Event, msg, seq, payload: w.into_vec() }
    }

    /// `Ok(None)` for unknown event IDs (must be ignored, spec §1).
    pub fn decode(msg: u16, p: &[u8]) -> Result<Option<Event>, WireError> {
        let mut r = Rd::new(p);
        let ev = match msg {
            id::EV_BUTTON => Event::Button { action: ButtonAction::from_u8(r.u8()?)?, ts_ms: r.u32()? },
            id::EV_THERMAL => Event::Thermal { temp_c_x10: r.i16()?, level: ThermalLevel::from_u8(r.u8()?)?, cap_permille: r.u16()? },
            id::EV_FAULT => Event::Fault { code: r.u16()?, detail: r.u32()? },
            id::EV_VIDEO_FORMAT => Event::VideoFormatChanged { detected: Detected::from_u8(r.u8()?)?, width: r.u16()?, height: r.u16()?, hz: r.u16()? },
            id::EV_RING => Event::Ring { kind: RingKind::from_u8(r.u8()?)?, ts_ms: r.u32()? },
            id::EV_RING_STATUS => Event::RingStatus(RingStatus::decode(&mut r)?),
            id::EV_IMU_SAMPLE => {
                let mut b = vec![1u8];
                b.extend_from_slice(p);
                return Ok(Some(Event::ImuSample(ImuSample::decode_report(&b)?)));
            }
            _ => return Ok(None),
        };
        r.finish()?;
        Ok(Some(ev))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame;

    fn all_requests() -> Vec<Request> {
        vec![
            Request::GetInfo,
            Request::Ping { nonce: 0xDEADBEEF },
            Request::SetMode(Mode::Game),
            Request::SetBrightness(800),
            Request::SetDimming(1000),
            Request::SetPanelPower(true),
            Request::SetVideoFormat(VideoFormat::Sbs),
            Request::SetRefreshHint(90),
            Request::SetEyeOffsets(EyeOffsets { left_x: -1, left_y: 2, right_x: 3, right_y: -4 }),
            Request::GetCalibration,
            Request::ImuEnable { enable: true, rate_hz: 200 },
            Request::ImuRecentre,
            Request::SetCalibration(Calibration { valid: true, generation: 2, ..Default::default() }),
            Request::SaveCalibration,
            Request::HostClaim { lease_ms: 2000 },
            Request::SimRingEvent(RingKind::SwipeNext),
            Request::SimSetTemp(471),
            Request::SimSetVideo { detected: Detected::Sbs, width: 3840, height: 1080, hz: 90 },
            Request::SimLeaseExpire,
            Request::RingPairing { open: true },
            Request::RingForget,
            Request::GetRing,
            Request::SetRingMapping { kind: 6, action: 5 },
            Request::GetRingMapping,
            Request::SimRingPacket(vec![1, 2, 3, 0, 0, 0, 0, 0]),
            Request::SimRingPeer { action: 2, name: "Ring-7".into() },
            Request::RingLearn { target: 1 },
            Request::GetHidMap,
            Request::ClearHidMap,
            Request::SimHidReport(vec![0xCD, 0x00]),
        ]
    }

    #[test]
    fn every_request_roundtrips_through_wire() {
        for (i, r) in all_requests().into_iter().enumerate() {
            let wire = frame::encode(&r.to_frame(i as u16)).unwrap();
            let f = frame::decode(&wire[..wire.len() - 1]).unwrap();
            assert_eq!(f.kind, Kind::Request);
            assert_eq!(Request::decode(f.msg, &f.payload).unwrap(), Some(r));
        }
    }

    #[test]
    fn request_rejects_bad_payloads() {
        assert!(Request::decode(id::SET_MODE, &[]).is_err());
        assert!(Request::decode(id::SET_MODE, &[9]).is_err());
        assert!(Request::decode(id::SET_MODE, &[1, 0]).is_err()); // trailing
        assert!(Request::decode(id::PING, &[1, 2]).is_err());
        assert_eq!(Request::decode(0x0999, &[]).unwrap(), None);
    }

    fn info() -> DeviceInfo {
        DeviceInfo {
            proto_version: 1,
            fw: (0, 1, 2),
            serial: "GL-0001A2B3".into(),
            hw_revision: 3,
            panel_type: "STUB".into(),
            panel_w: 1920,
            panel_h: 1080,
            caps: caps::IMU | caps::DIMMING | caps::BLE_RING,
            state: DeviceState {
                mode: Mode::Work,
                brightness: 600,
                dimming: 100,
                panel_on: true,
                imu_enabled: false,
                temp_c_x10: 312,
                video_setting: VideoFormat::Auto,
                video_detected: Detected::Sbs,
                host_owned: true,
                ring_connected: false,
            },
            rx_bad_frames: 4,
            uptime_ms: 123456,
            reset_reason: 1,
        }
    }

    #[test]
    fn responses_roundtrip() {
        let cases: Vec<(u16, ResponseBody)> = vec![
            (id::GET_INFO, ResponseBody::Info(Box::new(info()))),
            (id::PING, ResponseBody::Pong { nonce: 5, uptime_ms: 9 }),
            (id::SET_DIMMING, ResponseBody::Applied(333)),
            (id::SET_REFRESH_HINT, ResponseBody::Accepted(true)),
            (id::GET_CALIBRATION, ResponseBody::Calibration(Box::new(Calibration::default()))),
            (id::IMU_ENABLE, ResponseBody::ImuRate(200)),
            (id::SET_MODE, ResponseBody::Empty),
            (id::GET_RING, ResponseBody::Ring(RingStatus { state: RingState::Connected, battery: Some(87), reason: 0, window_s: 0, name: "Ring-7".into() })),
            (id::GET_RING, ResponseBody::Ring(RingStatus { state: RingState::None, battery: None, reason: 0, window_s: 0, name: String::new() })),
            (id::GET_RING_MAPPING, ResponseBody::RingMapping(vec![1, 2, 5, 3, 4, 0, 0, 0])),
            (id::GET_HID_MAP, ResponseBody::HidMap(vec![(0x0CCD, 0), (0x0CE9, 1)])),
            (id::GET_HID_MAP, ResponseBody::HidMap(vec![])),
        ];
        for (m, b) in cases {
            let f = encode_response(m, 1, Status::Ok, &b);
            assert_eq!(decode_response(m, &f.payload).unwrap(), (Status::Ok, b));
        }
        let f = encode_response(id::SET_MODE, 1, Status::BadArg, &ResponseBody::Empty);
        assert_eq!(decode_response(id::SET_MODE, &f.payload).unwrap().0, Status::BadArg);
    }

    #[test]
    fn events_roundtrip() {
        let evs = vec![
            Event::Button { action: ButtonAction::Long, ts_ms: 99 },
            Event::Thermal { temp_c_x10: 480, level: ThermalLevel::Reduced, cap_permille: 800 },
            Event::Fault { code: 3, detail: 0xAABB },
            Event::VideoFormatChanged { detected: Detected::TwoD, width: 1920, height: 1080, hz: 120 },
            Event::Ring { kind: RingKind::DoubleTap, ts_ms: 5 },
            Event::ImuSample(ImuSample::from_quat([1.0, 0.0, 0.0, 0.0], 100, 3, 7)),
            Event::RingStatus(RingStatus { state: RingState::Paired, battery: Some(64), reason: 0, window_s: 0, name: "Ring-7".into() }),
            Event::RingStatus(RingStatus { state: RingState::PairFailed, battery: None, reason: ring_reason::AUTH_FAILED, window_s: 41, name: String::new() }),
        ];
        for e in evs {
            let f = e.to_frame(1);
            assert_eq!(f.kind, Kind::Event);
            assert_eq!(Event::decode(f.msg, &f.payload).unwrap(), Some(e));
        }
        assert_eq!(Event::decode(0x01FF, &[1, 2]).unwrap(), None);
    }

    #[test]
    fn imu_report_roundtrip() {
        let s = ImuSample::from_quat([0.5, 0.5, 0.5, 0.5], 65535, 2, 255);
        assert_eq!(ImuSample::decode_report(&s.encode_report()).unwrap(), s);
        assert!(ImuSample::decode_report(&[1, 2, 3]).is_err());
        let q = s.quat();
        assert!((q[0] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn button_maps_to_ring_kind() {
        assert_eq!(ButtonAction::Click.as_ring_kind(), Some(RingKind::Tap));
        assert_eq!(ButtonAction::Press.as_ring_kind(), None);
    }
}

/// `HOST_CLAIM` leases are clamped to this by the firmware: with its 50 ms housekeeping tick a
/// vanished host is replaced by STANDALONE in well under 1 s (spec §5).
pub const LEASE_MAX_MS: u16 = 800;
