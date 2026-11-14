//! The daemon's side of burn-in protection: per-mode configuration reaches the compositor, input and API calls
//! count as activity (rate limited), focus mode (API, CLI method, ring mapping), status.

use glasses_proto::*;
use glasses_sim::{spawn, ModelConfig};
use glassesd::config::Config;
use glassesd::daemon::*;
use glassesd::display::{FakeDisplay, StubAudio};
use glassesd::input::{InputEvent, Source};
use std::sync::Arc;
use std::time::{Duration, Instant};

async fn rig(extra: &str) -> (Daemon, tokio::sync::mpsc::UnboundedReceiver<CompositorCmd>, glasses_sim::SimHandle) {
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-bi-{}-{}", std::process::id(), Instant::now().elapsed().as_nanos()));
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n{extra}\n[device]\nstart_mode = \"work\"\nkeepalive_ms = 100\nlease_ms = 600\n", dir.to_str().unwrap())).unwrap();
    let (d, comp) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    let r = d.clone();
    tokio::spawn(async move { r.run().await });
    let t = Instant::now();
    while d.mode() != Mode::Work && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (d, comp, sim)
}

fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<CompositorCmd>) -> Vec<CompositorCmd> {
    let mut v = vec![];
    while let Ok(c) = rx.try_recv() {
        v.push(c);
    }
    v
}

#[tokio::test]
async fn defaults_are_gentle_for_work_and_stronger_for_game_and_everything_is_configurable_per_mode() {
    let c = Config::from_toml("").unwrap();
    assert_eq!((c.burn_in.work.idle_dim_after_s, c.burn_in.work.idle_blank_after_s, c.burn_in.work.static_floor, c.burn_in.work.orbit_radius_px), (600.0, 1800.0, 0.75, 3));
    assert_eq!((c.burn_in.game.idle_dim_after_s, c.burn_in.game.idle_blank_after_s, c.burn_in.game.static_floor), (300.0, 900.0, 0.60));
    let c = Config::from_toml("[burn_in.work]\nidle_dim_after_s = 1200\nstatic_floor = 0.9\n[burn_in.game]\nenabled = false\n").unwrap();
    assert_eq!((c.burn_in.work.idle_dim_after_s, c.burn_in.work.static_floor, c.burn_in.work.idle_blank_after_s), (1200.0, 0.9, 1800.0), "unset values keep their defaults");
    assert!(!c.burn_in.game.enabled && c.burn_in.work.enabled);
    assert!(Config::from_toml("[burn_in.work]\nnonsense = 1").is_err());
    assert!(Config::from_toml("[burn_in.office]\n").is_err());
}

#[tokio::test]
async fn the_compositor_gets_the_configuration_in_its_snapshot() {
    let (d, _c, _s) = rig("[burn_in.work]\nidle_dim_after_s = 1200\n").await;
    let st: CompState = serde_json::from_value(d.compositor_state()).unwrap();
    assert_eq!(st.burn_in.work.idle_dim_after_s, 1200.0);
    assert!(!st.focus_mode);
}

#[tokio::test]
async fn input_and_api_calls_are_activity_but_only_once_a_second() {
    let (d, mut comp, _s) = rig("").await;
    drain(&mut comp);
    d.inject(InputEvent { kind: RingKind::SwipeNext, source: Source::Glasses });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let n = drain(&mut comp).iter().filter(|c| matches!(c, CompositorCmd::Activity)).count();
    assert_eq!(n, 1, "an input event tells the compositor");
    for _ in 0..20 {
        d.inject(InputEvent { kind: RingKind::SwipeNext, source: Source::Glasses });
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(drain(&mut comp).iter().filter(|c| matches!(c, CompositorCmd::Activity)).count(), 0, "rate limited to one per second");
    tokio::time::sleep(Duration::from_millis(1000)).await;
    d.inject(InputEvent { kind: RingKind::SwipeNext, source: Source::Glasses });
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(drain(&mut comp).iter().filter(|c| matches!(c, CompositorCmd::Activity)).count(), 1);
    // an API call that changes something counts; a read does not
    tokio::time::sleep(Duration::from_millis(1000)).await;
    glassesd::rpc::dispatch(&d, "get_status", serde_json::json!({})).await.unwrap();
    glassesd::rpc::dispatch(&d, "get_thermal", serde_json::json!({})).await.unwrap();
    assert_eq!(drain(&mut comp).iter().filter(|c| matches!(c, CompositorCmd::Activity)).count(), 0, "reads are not activity");
    glassesd::rpc::dispatch(&d, "notify", serde_json::json!({"text": "hi"})).await.unwrap();
    assert_eq!(drain(&mut comp).iter().filter(|c| matches!(c, CompositorCmd::Activity)).count(), 1);
}

#[tokio::test]
async fn focus_mode_through_the_api_and_through_a_ring_mapping() {
    let (d, mut comp, _s) = rig("[input.work]\nlong_press = \"toggle_focus_mode\"\n").await;
    drain(&mut comp);
    let v = glassesd::rpc::dispatch(&d, "set_focus_mode", serde_json::json!({"enabled": true})).await.unwrap();
    assert_eq!(v["focus_mode"], true);
    assert!(d.focus_mode());
    let cmds = drain(&mut comp);
    assert!(cmds.iter().any(|c| matches!(c, CompositorCmd::FocusMode { on: true })));
    let st: CompState = serde_json::from_value(d.compositor_state()).unwrap();
    assert!(st.focus_mode, "a reconnecting compositor learns it");
    assert_eq!(d.status().await["burn_in"]["focus_mode"], true);
    // the ring: the long press mapped to the toggle turns it off again
    d.inject(InputEvent { kind: RingKind::LongPress, source: Source::Glasses });
    let t = Instant::now();
    while d.focus_mode() && t.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!d.focus_mode());
    let v = glassesd::rpc::dispatch(&d, "toggle_focus_mode", serde_json::json!({})).await.unwrap();
    assert_eq!(v["focus_mode"], true);
    assert!(glassesd::rpc::dispatch(&d, "set_focus_mode", serde_json::json!({"enabled": "yes"})).await.is_err());
}

#[tokio::test]
async fn the_compositors_report_shows_in_status() {
    let (d, _c, _s) = rig("").await;
    assert!(d.status().await["burn_in"]["compositor"].is_null());
    glassesd::rpc::dispatch(&d, "report_burn_in", serde_json::json!({"enabled": true, "mode": "work", "orbit_px": [3, 0], "idle": "dimming", "idle_factor": 0.7, "static_dimmed_pct": 12.0, "focus_mode": false})).await.unwrap();
    let b = d.status().await["burn_in"].clone();
    assert_eq!(b["compositor"]["idle"], "dimming");
    assert_eq!(b["compositor"]["orbit_px"][0], 3);
    assert!(b["compositor"]["age_ms"].is_number());
    assert_eq!(b["config"]["work"]["static_floor"], 0.75);
}
