//! The compositor's API client against a real glassesd + simulator: state snapshot on
//! connect, live notifications, offsets, calibration events, and calls going back.

use glasses_compositor::client::{self, ClientEvent};
use glasses_proto::{EyeOffsets, Mode};
use glasses_sim::{spawn, ModelConfig};
use glassesd::api;
use glassesd::config::Config;
use glassesd::daemon::*;
use glassesd::display::{FakeDisplay, StubAudio};
use glassesd::pattern::Pattern;
use serde_json::json;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Rig {
    d: Daemon,
    port: u16,
    token_file: std::path::PathBuf,
    dir: std::path::PathBuf,
}

async fn rig(name: &str) -> Rig {
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-comp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"work\"\nkeepalive_ms = 100\nlease_ms = 600", dir.to_str().unwrap())).unwrap();
    let (d, mut comp) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    tokio::spawn(async move { while comp.recv().await.is_some() {} });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    let t = Instant::now();
    while d.mode() != Mode::Work && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(d.mode(), Mode::Work);
    std::fs::create_dir_all(&dir).unwrap();
    let token = "c".repeat(48);
    let token_file = dir.join("token");
    std::fs::write(&token_file, &token).unwrap();
    let addr = api::serve(d.clone(), 0, token).await.unwrap();
    std::mem::forget(sim); // keep the simulator alive for the test's duration
    Rig { d, port: addr.port(), token_file, dir }
}

fn next(rx: &mpsc::Receiver<ClientEvent>, what: &str, pred: impl Fn(&ClientEvent) -> bool) -> ClientEvent {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        if let Ok(e) = rx.recv_timeout(Duration::from_millis(100)) {
            if pred(&e) {
                return e;
            }
        }
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn snapshot_on_connect_then_live_updates() {
    let r = rig("live").await;
    r.d.set_eye_offsets(EyeOffsets { left_x: 5, left_y: 0, right_x: 0, right_y: -2 }, false).await.unwrap();
    r.d.set_pattern(Some(Pattern::Checker)).unwrap();
    let (tx, rx) = mpsc::channel();
    let handle = client::spawn(r.port, r.token_file.clone(), Default::default(), move |e| {
        let _ = tx.send(e);
    });
    // snapshot reflects the state that existed before the client connected
    let ClientEvent::Connected { state, panel } = next(&rx, "connect", |e| matches!(e, ClientEvent::Connected { .. })) else { unreachable!() };
    assert_eq!(state.pattern, Some(Pattern::Checker));
    assert_eq!(state.offsets.left_x, 5);
    assert!(state.software_offsets);
    assert_eq!(panel.map(|p| (p.w, p.h)), Some((1920, 1080)));

    // live: offsets change shows up as a notification
    r.d.set_eye_offsets(EyeOffsets { left_x: 9, left_y: 1, right_x: 0, right_y: -2 }, false).await.unwrap();
    next(&rx, "offsets update", |e| matches!(e, ClientEvent::Cmd(c) if matches!(&**c, CompositorCmd::Offsets { offsets, .. } if offsets.left_x == 9)));

    // calls go back through the API: pattern from the compositor side
    handle.call("set_pattern", json!({"name": "text"}));
    next(&rx, "pattern via client call", |e| matches!(e, ClientEvent::Cmd(c) if matches!(&**c, CompositorCmd::Pattern { pattern: Some(Pattern::Text) })));
    assert_eq!(r.d.pattern(), Some(Pattern::Text));

    // errors from the daemon come back as Failed events, not silence
    handle.call("set_pattern", json!({"name": "bogus"}));
    let ClientEvent::Failed { method, message } = next(&rx, "failure", |e| matches!(e, ClientEvent::Failed { .. })) else { unreachable!() };
    assert_eq!(method, "set_pattern");
    assert!(message.contains("unknown pattern"));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn calibration_session_driven_through_the_client() {
    let r = rig("calib").await;
    let (tx, rx) = mpsc::channel();
    let handle = client::spawn(r.port, r.token_file.clone(), Default::default(), move |e| {
        let _ = tx.send(e);
    });
    next(&rx, "connect", |e| matches!(e, ClientEvent::Connected { .. }));
    handle.call("start_calibration", json!({}));
    next(&rx, "calibration view", |e| matches!(e, ClientEvent::Cmd(c) if matches!(&**c, CompositorCmd::Calibration { view: Some(v) } if !v.vertical_axis)));
    handle.call("calibration_nudge", json!({"eye": "left", "dx": 3, "dy": 1}));
    handle.call("calibration_nudge", json!({"eye": "right", "dx": 0, "dy": -4}));
    let e = next(&rx, "vertical error visible", |e| matches!(e, ClientEvent::Cmd(c) if matches!(&**c, CompositorCmd::Calibration { view: Some(v) } if v.vertical_error_px == 5)));
    let ClientEvent::Cmd(c) = e else { unreachable!() };
    let CompositorCmd::Calibration { view: Some(v) } = *c else { unreachable!() };
    assert!(!v.vertical_ok);
    // Tab / V keys map onto these controls
    handle.call("calibration_control", json!({"action": "toggle_axis"}));
    next(&rx, "vertical check on", |e| matches!(e, ClientEvent::Cmd(c) if matches!(&**c, CompositorCmd::Calibration { view: Some(v) } if v.vertical_axis)));
    handle.call("calibration_control", json!({"action": "switch_eye"}));
    next(&rx, "other eye", |e| matches!(e, ClientEvent::Cmd(c) if matches!(&**c, CompositorCmd::Calibration { view: Some(v) } if v.eye == glassesd::calibration::Eye::Right)));
    // Enter saves: view closes and the offsets are final
    handle.call("finish_calibration", json!({"save": true}));
    next(&rx, "view closed", |e| matches!(e, ClientEvent::Cmd(c) if matches!(&**c, CompositorCmd::Calibration { view: None })));
    next(&rx, "final offsets", |e| matches!(e, ClientEvent::Cmd(c) if matches!(&**c, CompositorCmd::Offsets { offsets, .. } if offsets.left_x == 3 && offsets.right_y == -4)));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn client_retries_quietly_while_the_daemon_is_unreachable() {
    let r = rig("reconnect").await;
    let (tx, rx) = mpsc::channel();
    let _h = client::spawn(r.port, r.token_file.clone(), Default::default(), move |e| {
        let _ = tx.send(e);
    });
    next(&rx, "first connect", |e| matches!(e, ClientEvent::Connected { .. }));
    // a client pointed at a dead port keeps retrying quietly and never panics
    let (tx2, rx2) = mpsc::channel();
    let _h2 = client::spawn(1, r.token_file.clone(), Default::default(), move |e| {
        let _ = tx2.send(e);
    });
    assert!(rx2.recv_timeout(Duration::from_millis(1500)).is_err(), "no events while the daemon is unreachable");
    let _ = std::fs::remove_dir_all(&r.dir);
}
