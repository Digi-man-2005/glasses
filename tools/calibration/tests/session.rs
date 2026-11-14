//! The calibration tool against a real glassesd + simulator.

use glasses_calibrate::{connect, parse, Client};
use glasses_proto::{EyeOffsets, Mode};
use glasses_sim::{spawn, ModelConfig};
use glassesd::api;
use glassesd::config::Config;
use glassesd::daemon::*;
use glassesd::display::{FakeDisplay, StubAudio};
use std::sync::Arc;
use std::time::{Duration, Instant};

async fn rig(name: &str, start_mode: &str) -> (Daemon, glasses_sim::SimHandle, u16, std::path::PathBuf) {
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-calibtool-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"{start_mode}\"\nkeepalive_ms = 100\nlease_ms = 600", dir.to_str().unwrap())).unwrap();
    let (d, mut comp) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    tokio::spawn(async move { while comp.recv().await.is_some() {} });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    let t = Instant::now();
    while !sim.with_model(|m| m.host_owned()) && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let addr = api::serve(d.clone(), 0, "k".repeat(40)).await.unwrap();
    (d, sim, addr.port(), dir)
}

async fn script(c: &mut Client, lines: &[&str]) -> String {
    let mut out = Vec::new();
    for l in lines {
        if let Some(cmd) = parse(l).unwrap() {
            if !c.run(cmd, &mut out).await.unwrap() {
                break;
            }
        }
    }
    String::from_utf8(out).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scripted_session_aligns_both_eyes_and_saves_to_device_and_host() {
    let (d, sim, port, dir) = rig("save", "work").await;
    let mut c = Client::new(connect(port, &"k".repeat(40)).await.unwrap());
    let mut out = Vec::new();
    c.start(&mut out).await.unwrap();
    let text = script(&mut c, &["l 4 3", "r -2 -2", "show", "v", "eye", "n 0 1", "save"]).await;
    // the vertical error after the first two nudges was 3 - (-2) = 5 px: flagged
    assert!(text.contains("vertical error 5 px: TOO LARGE"), "{text}");
    // the last nudge moved the *right* eye (selected via `eye`): error becomes 3 - (-1) = 4 -> still too large
    assert!(text.contains("saved to device and host"), "{text}");
    assert!(text.contains("warning: vertical error is 4 px"), "{text}");
    sim.with_model(|m| {
        assert!(m.flash_calibration().valid);
        assert_eq!(m.flash_calibration().offsets, EyeOffsets { left_x: 4, left_y: 3, right_x: -2, right_y: -1 });
    });
    let file = std::fs::read_to_string(dir.join("calibration/GL-SIM00001.json")).unwrap();
    assert!(file.contains("\"left_x\": 4") && file.contains("\"right_y\": -1"));
    assert_eq!(d.mode(), Mode::Work);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn aligned_vertical_offsets_save_without_a_warning() {
    let (_d, _sim, port, dir) = rig("ok", "work").await;
    let mut c = Client::new(connect(port, &"k".repeat(40)).await.unwrap());
    c.start(&mut Vec::new()).await.unwrap();
    let text = script(&mut c, &["l 0 2", "r 0 2", "save"]).await;
    assert!(!text.contains("warning"), "{text}");
    assert!(text.contains("vertical error 0 px: OK"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_restores_the_previous_offsets() {
    let (d, sim, port, dir) = rig("cancel", "work").await;
    d.set_eye_offsets(EyeOffsets { left_x: 7, left_y: 0, right_x: 0, right_y: 0 }, true).await.unwrap();
    let mut c = Client::new(connect(port, &"k".repeat(40)).await.unwrap());
    c.start(&mut Vec::new()).await.unwrap();
    let text = script(&mut c, &["l 5 5", "cancel"]).await;
    assert!(text.contains("cancelled"));
    sim.with_model(|m| assert_eq!(m.offsets().left_x, 7, "back to the saved value, not zero and not the nudged value"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn starting_from_off_switches_to_work_first() {
    let (d, _sim, port, dir) = rig("off", "off").await;
    assert_eq!(d.mode(), Mode::Off);
    let mut c = Client::new(connect(port, &"k".repeat(40)).await.unwrap());
    let mut out = Vec::new();
    c.start(&mut out).await.unwrap();
    assert!(String::from_utf8(out).unwrap().contains("switching to WORK"));
    assert_eq!(d.mode(), Mode::Work);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_are_reported_not_swallowed() {
    let (_d, _sim, port, dir) = rig("err", "work").await;
    let mut c = Client::new(connect(port, &"k".repeat(40)).await.unwrap());
    // nudging without a session is an error from the daemon
    let cmd = parse("l 1 1").unwrap().unwrap();
    let e = c.run(cmd, &mut Vec::new()).await.unwrap_err();
    assert!(e.contains("no calibration in progress"), "{e}");
    assert!(connect(port, "wrong-token").await.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
