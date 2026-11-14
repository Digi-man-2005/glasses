//! Shared byte-level test vectors (`/protocol/vectors.json`) used by every codec.
use crate::{calib::*, frame, msg::*};
use serde_json::{json, Value};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sample_calib() -> Calibration {
    Calibration {
        valid: true,
        generation: 7,
        offsets: EyeOffsets { left_x: -3, left_y: 2, right_x: 4, right_y: -1 },
        ipd_mm_x10: 630,
        dim_curve: vec![(0, 0), (500, 420), (1000, 1000)],
        note: "fitted".into(),
    }
}

/// The device state the C test reproduces to compare GET_INFO bytes.
fn fixture_info() -> DeviceInfo {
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

/// Vectors for the ring protocol (`protocol/ring_vectors.json`): packets, config, and recorded gesture
/// timelines that the C recogniser in `common/ring_core/` must reproduce exactly.
pub fn generate_ring() -> Value {
    use crate::ring::*;
    let events: Vec<Value> = ALL_EVENTS
        .iter()
        .enumerate()
        .map(|(i, k)| {
            let swipe = matches!(k, RingEv::SwipeUp | RingEv::SwipeDown);
            let p = EventPacket { seq: 250u8.wrapping_add(i as u8 * 3), kind: *k, ts_ms: 0x0102_0304u32.wrapping_mul(i as u32 + 1), arg: if swipe { 40 + i as u8 } else { 0 } };
            json!({"name": k.name(), "kind": *k as u8, "seq": p.seq, "ts_ms": p.ts_ms, "arg": p.arg, "bytes": hex(&p.encode()), "glasses_kind": k.to_glasses() as u8})
        })
        .collect();
    let bad_events: Vec<Value> = [vec![], vec![0; 7], vec![0; 9], vec![1, 8, 0, 0, 0, 0, 0, 0], vec![1, 255, 0, 0, 0, 0, 0, 0]].iter().map(|b| json!({"bytes": hex(b)})).collect();
    let d = RingConfig::default();
    let cfgs: Vec<(&str, RingConfig)> = vec![
        ("default", d),
        ("fast", RingConfig { double_ms: 200, long_ms: 500, swipe_min_speed: 0, debounce_ms: 10, flags: 0 }),
        ("min", RingConfig { double_ms: 100, long_ms: 300, swipe_min_speed: 0, debounce_ms: 5, flags: 0 }),
        ("max", RingConfig { double_ms: 800, long_ms: 2000, swipe_min_speed: 255, debounce_ms: 50, flags: 255 }),
    ];
    let configs: Vec<Value> = cfgs.iter().map(|(n, c)| json!({"name": n, "double_ms": c.double_ms, "long_ms": c.long_ms, "swipe_min_speed": c.swipe_min_speed, "debounce_ms": c.debounce_ms, "flags": c.flags, "bytes": hex(&c.encode())})).collect();
    let mut bad_cfg: Vec<Vec<u8>> = vec![vec![], vec![0; 6], vec![0; 8]];
    for mutate in [
        RingConfig { double_ms: 99, ..d },
        RingConfig { double_ms: 801, ..d },
        RingConfig { long_ms: 299, ..d },
        RingConfig { long_ms: 2001, ..d },
        RingConfig { debounce_ms: 4, ..d },
        RingConfig { debounce_ms: 51, ..d },
        RingConfig { double_ms: 400, long_ms: 400, ..d },
    ] {
        bad_cfg.push(mutate.encode().to_vec());
    }
    let bad_configs: Vec<Value> = bad_cfg.iter().map(|b| json!({"bytes": hex(b)})).collect();
    let fast = cfgs[1].1;
    let timelines_in: Vec<(&str, RingConfig, Vec<(u32, bool)>, u32, u32)> = vec![
        ("single_press", d, vec![(100, true), (200, false)], 10, 1000),
        ("double_press", d, vec![(100, true), (160, false), (250, true), (310, false)], 10, 1000),
        ("long_press", d, vec![(100, true), (1000, false)], 10, 1500),
        ("two_slow_singles", d, vec![(100, true), (160, false), (700, true), (760, false)], 10, 1500),
        ("press_then_hold_is_long", d, vec![(100, true), (160, false), (250, true), (1200, false)], 10, 1800),
        ("contact_bounce", d, vec![(100, true), (105, false), (108, true), (112, false), (115, true), (300, false)], 1, 1200),
        ("glitch_shorter_than_debounce", d, vec![(100, true), (110, false)], 1, 800),
        ("triple_press", d, vec![(100, true), (160, false), (220, true), (280, false), (340, true), (400, false)], 10, 1500),
        ("fast_config_double", fast, vec![(100, true), (140, false), (200, true), (240, false)], 5, 800),
        ("fast_config_long", fast, vec![(100, true), (700, false)], 5, 900),
    ];
    let timelines: Vec<Value> = timelines_in
        .iter()
        .map(|(n, c, edges, step, until)| {
            let ev = run_timeline(*c, edges, *step, *until);
            json!({"name": n, "config": hex(&c.encode()), "edges": edges.iter().map(|(t, l)| json!([t, l])).collect::<Vec<_>>(), "step_ms": step, "until_ms": until,
                   "events": ev.iter().map(|(t, e)| json!([t, *e as u8])).collect::<Vec<_>>()})
        })
        .collect();
    json!({
        "protocol": {"major": PROTO_MAJOR, "minor": PROTO_MINOR, "version_bytes": hex(&version_bytes())},
        "uuids": {"base_tail": UUID_BASE_TAIL, "service": uuid(UUID_SERVICE), "event": uuid(UUID_EVENT), "config": uuid(UUID_CONFIG), "version": uuid(UUID_VERSION), "control": uuid(UUID_CONTROL)},
        "events": events, "bad_events": bad_events, "configs": configs, "bad_configs": bad_configs, "timelines": timelines,
    })
}

pub fn generate() -> Value {
    let cobs: Vec<Value> = [vec![], vec![0], vec![0, 0], vec![0x11, 0x22, 0, 0x33], vec![0xFF; 254], vec![1; 255]]
        .iter()
        .map(|i: &Vec<u8>| json!({"input": hex(i), "encoded": hex(&frame::cobs_encode(i))}))
        .collect();
    let reqs = vec![
        ("get_info", Request::GetInfo),
        ("ping", Request::Ping { nonce: 0xDEADBEEF }),
        ("set_mode_game", Request::SetMode(Mode::Game)),
        ("set_brightness", Request::SetBrightness(800)),
        ("set_dimming", Request::SetDimming(1000)),
        ("set_panel_power", Request::SetPanelPower(true)),
        ("set_video_format_sbs", Request::SetVideoFormat(VideoFormat::Sbs)),
        ("set_refresh_hint", Request::SetRefreshHint(90)),
        ("set_eye_offsets", Request::SetEyeOffsets(EyeOffsets { left_x: -1, left_y: 2, right_x: 3, right_y: -4 })),
        ("get_calibration", Request::GetCalibration),
        ("imu_enable", Request::ImuEnable { enable: true, rate_hz: 200 }),
        ("imu_recentre", Request::ImuRecentre),
        ("save_calibration", Request::SaveCalibration),
        ("host_claim", Request::HostClaim { lease_ms: 2000 }),
        ("set_calibration", Request::SetCalibration(sample_calib())),
        ("ring_pairing_open", Request::RingPairing { open: true }),
        ("ring_pairing_close", Request::RingPairing { open: false }),
        ("ring_forget", Request::RingForget),
        ("get_ring", Request::GetRing),
        ("set_ring_mapping", Request::SetRingMapping { kind: 6, action: 5 }),
        ("get_ring_mapping", Request::GetRingMapping),
        ("ring_learn", Request::RingLearn { target: 1 }),
        ("get_hid_map", Request::GetHidMap),
        ("clear_hid_map", Request::ClearHidMap),
    ];
    let frames: Vec<Value> = reqs
        .iter()
        .enumerate()
        .map(|(i, (name, r))| {
            let f = r.to_frame(i as u16 + 1);
            json!({"name": name, "wire": hex(&frame::encode(&f).unwrap())})
        })
        .collect();
    let evs = vec![
        ("ring_tap", Event::Ring { kind: RingKind::Tap, ts_ms: 1000 }),
        ("thermal", Event::Thermal { temp_c_x10: 480, level: ThermalLevel::Reduced, cap_permille: 800 }),
        ("video_changed", Event::VideoFormatChanged { detected: Detected::Sbs, width: 3840, height: 1080, hz: 90 }),
        ("ring_status_paired", Event::RingStatus(RingStatus { state: RingState::Paired, battery: Some(64), reason: 0, window_s: 0, name: "Ring-7".into() })),
        ("ring_status_failed", Event::RingStatus(RingStatus { state: RingState::PairFailed, battery: None, reason: ring_reason::AUTH_FAILED, window_s: 0, name: String::new() })),
    ];
    let events: Vec<Value> = evs.iter().map(|(n, e)| json!({"name": n, "wire": hex(&frame::encode(&e.to_frame(1)).unwrap())})).collect();
    let calib = sample_calib();
    let resp = |m: u16, b: ResponseBody| hex(&frame::encode(&encode_response(m, 1, Status::Ok, &b)).unwrap());
    let responses = json!([
        {"name": "get_info", "msg": id::GET_INFO, "wire": resp(id::GET_INFO, ResponseBody::Info(Box::new(fixture_info())))},
        {"name": "ping", "msg": id::PING, "wire": resp(id::PING, ResponseBody::Pong { nonce: 5, uptime_ms: 9 })},
        {"name": "get_calibration", "msg": id::GET_CALIBRATION, "wire": resp(id::GET_CALIBRATION, ResponseBody::Calibration(Box::new(calib.clone())))},
        {"name": "get_ring", "msg": id::GET_RING, "wire": resp(id::GET_RING, ResponseBody::Ring(RingStatus { state: RingState::Connected, battery: Some(87), reason: 0, window_s: 0, name: "Ring-7".into() }))},
        {"name": "get_ring_mapping", "msg": id::GET_RING_MAPPING, "wire": resp(id::GET_RING_MAPPING, ResponseBody::RingMapping(vec![1, 2, 5, 3, 4, 0, 0, 0]))},
        {"name": "get_hid_map", "msg": id::GET_HID_MAP, "wire": resp(id::GET_HID_MAP, ResponseBody::HidMap(vec![(0x0CCD, 0), (0x0CE9, 1)]))},
    ]);
    json!({
        "crc16_check": {"input_ascii": "123456789", "crc": 0x29B1},
        "cobs": cobs,
        "request_frames": frames,
        "event_frames": events,
        "calibration_blob": hex(&calib.encode()),
        "response_frames": responses,
        "corrupt_frames": [
            {"name": "bad_crc", "wire": hex(&{ let mut w = frame::encode(&Request::GetInfo.to_frame(1)).unwrap(); w[2] ^= 0x01; w })},
            {"name": "truncated", "wire": "0301"}
        ]
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn ring_vectors_file_is_current() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/ring_vectors.json");
        let want = serde_json::to_string_pretty(&super::generate_ring()).unwrap() + "\n";
        if std::env::var("UPDATE_VECTORS").is_ok() {
            std::fs::write(path, &want).unwrap();
        }
        let have = std::fs::read_to_string(path).expect("ring_vectors.json missing; run with UPDATE_VECTORS=1").replace("\r\n", "\n");
        assert_eq!(have, want, "ring_vectors.json stale; run UPDATE_VECTORS=1 cargo test -p glasses-proto");
    }

    #[test]
    fn vectors_file_is_current() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/vectors.json");
        let want = serde_json::to_string_pretty(&super::generate()).unwrap() + "\n";
        if std::env::var("UPDATE_VECTORS").is_ok() {
            std::fs::write(path, &want).unwrap();
        }
        // tolerate CRLF from a Windows checkout without .gitattributes
        let have = std::fs::read_to_string(path).expect("vectors.json missing; run with UPDATE_VECTORS=1").replace("\r\n", "\n");
        assert_eq!(have, want, "vectors.json stale; run UPDATE_VECTORS=1 cargo test -p glasses-proto");
    }
}
