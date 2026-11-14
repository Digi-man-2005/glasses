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
    ];
    let events: Vec<Value> = evs.iter().map(|(n, e)| json!({"name": n, "wire": hex(&frame::encode(&e.to_frame(1)).unwrap())})).collect();
    let calib = sample_calib();
    let resp = |m: u16, b: ResponseBody| hex(&frame::encode(&encode_response(m, 1, Status::Ok, &b)).unwrap());
    let responses = json!([
        {"name": "get_info", "msg": id::GET_INFO, "wire": resp(id::GET_INFO, ResponseBody::Info(Box::new(fixture_info())))},
        {"name": "ping", "msg": id::PING, "wire": resp(id::PING, ResponseBody::Pong { nonce: 5, uptime_ms: 9 })},
        {"name": "get_calibration", "msg": id::GET_CALIBRATION, "wire": resp(id::GET_CALIBRATION, ResponseBody::Calibration(Box::new(calib.clone())))},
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
