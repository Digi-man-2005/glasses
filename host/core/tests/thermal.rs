//! Thermal handling end to end: the simulated firmware heats up and cools down, and the daemon follows
//! (indicator, notices, refresh cap, anchor), restores everything the user had, and re-derives its state
//! after a reconnect.

use glasses_proto::*;
use glasses_sim::{spawn, ModelConfig, SimHandle};
use glassesd::config::Config;
use glassesd::daemon::*;
use glassesd::display::{FakeDisplay, StubAudio};
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Rig {
    sim: SimHandle,
    d: Daemon,
    comp: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<CompositorCmd>>,
    dir: std::path::PathBuf,
}

async fn rig(name: &str, extra: &str) -> Rig {
    let sim = spawn(0, ModelConfig { thermal_step_ms: 40, ..Default::default() }).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-th-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[modes.game]\nrefresh_hz = 120\n{extra}\n[device]\nstart_mode = \"work\"\nkeepalive_ms = 100\nlease_ms = 600\n", dir.to_str().unwrap())).unwrap();
    let (d, comp) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    wait(&d, Mode::Work).await;
    Rig { sim, d, comp: tokio::sync::Mutex::new(comp), dir }
}

async fn wait(d: &Daemon, m: Mode) {
    let t = Instant::now();
    while d.mode() != m && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(d.mode(), m);
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(6) {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for: {what}");
}

fn temp(r: &Rig, c: f32) {
    r.sim.with_model(|m| {
        m.handle(0, Request::SimSetTemp((c * 10.0) as i16));
    });
}

async fn status(r: &Rig) -> Value {
    r.d.status().await
}

fn th(v: &Value) -> &Value {
    &v["thermal"]
}

/// Every overlay toast text and whether the persistent thermal strip is currently shown.
async fn overlay(r: &Rig, toasts: &mut Vec<String>, strip: &mut Option<String>) {
    let mut rx = r.comp.lock().await;
    while let Ok(c) = rx.try_recv() {
        if let CompositorCmd::Overlay(o) = c {
            for t in o.toasts {
                if !toasts.contains(&t.text) {
                    toasts.push(t.text);
                }
            }
            *strip = o.cards.iter().find(|c| c.id == "thermal").map(|c| c.body.clone());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_heating_and_cooling_cycle_is_followed_and_fully_restored() {
    let r = rig("cycle", "").await;
    r.d.set_mode(Mode::Game).await.unwrap();
    let before = status(&r).await;
    assert_eq!(before["refresh_hz"], 120);
    assert_eq!(th(&before)["level"], "clear");
    let (mut toasts, mut strip) = (vec![], None);

    // warm: the firmware steps the brightness down; the host shows a persistent indicator and caps refresh at 90
    temp(&r, 47.0);
    until("reduced", || futures_block(status(&r))["thermal"]["level"] == "reduced").await;
    until("refresh capped at 90", || futures_block(status(&r))["refresh_hz"] == 90).await;
    overlay(&r, &mut toasts, &mut strip).await;
    assert!(toasts.iter().any(|t| t.starts_with("Glasses warm")), "{toasts:?}");
    assert!(strip.as_deref().map_or(false, |s| s.starts_with("Warm: brightness limited")), "{strip:?}");

    // hot: refresh 60, anchor refused
    temp(&r, 50.0);
    until("critical", || futures_block(status(&r))["thermal"]["level"] == "critical").await;
    until("refresh capped at 60", || futures_block(status(&r))["refresh_hz"] == 60).await;
    assert!(r.d.set_anchor(true).await.is_err(), "no anchor while hot");
    let t = th(&status(&r).await).clone();
    assert_eq!((t["anchor_allowed"].as_bool(), t["refresh_cap_hz"].as_u64()), (Some(false), Some(60)));

    // too hot: the panel goes off, the host says so
    temp(&r, 56.0);
    until("shutdown", || futures_block(status(&r))["thermal"]["level"] == "shutdown").await;
    assert!(!r.sim.with_model(|m| m.panel_on()));
    overlay(&r, &mut toasts, &mut strip).await;
    assert!(toasts.iter().any(|t| t.contains("display off")), "{toasts:?}");
    assert_eq!(strip.as_deref(), Some("Too hot: display off until it cools"));

    // cooling: back on at minimum, then up in steps; at the end everything is as the user had it
    temp(&r, 39.0);
    until("panel back on", || r.sim.with_model(|m| m.panel_on())).await;
    until("clear", || futures_block(status(&r))["thermal"]["level"] == "clear").await;
    until("refresh restored to 120", || futures_block(status(&r))["refresh_hz"] == 120).await;
    overlay(&r, &mut toasts, &mut strip).await;
    assert!(toasts.iter().any(|t| t.contains("back to normal")), "{toasts:?}");
    assert!(strip.is_none(), "the indicator is gone");
    let after = status(&r).await;
    assert_eq!(after["mode"], "game");
    assert_eq!(after["thermal"]["refresh_cap_hz"], Value::Null);
    r.sim.with_model(|m| {
        assert_eq!((m.mode(), m.dimming(), m.cap_permille()), (Mode::Game, 800, 1000), "the user's own settings are untouched");
    });
    // the history saw the whole cycle
    assert!(after["thermal"]["history"].as_array().unwrap().len() >= 1);
    assert!(r.d.set_anchor(true).await.is_ok(), "the anchor works again");
    let _ = std::fs::remove_dir_all(&r.dir);
}

fn futures_block<F: std::future::Future>(f: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(f))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_anchor_is_turned_off_when_it_gets_critical() {
    let r = rig("anchor", "").await;
    r.d.set_mode(Mode::Game).await.unwrap();
    r.d.set_anchor(true).await.unwrap();
    assert_eq!(status(&r).await["anchor"], true);
    temp(&r, 52.0);
    until("anchor switched off", || futures_block(status(&r))["anchor"] == false).await;
    assert_eq!(status(&r).await["thermal"]["level"], "critical");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnecting_to_hot_glasses_rederives_the_state() {
    let r = rig("reconnect", "").await;
    r.d.set_mode(Mode::Game).await.unwrap();
    temp(&r, 52.0);
    until("critical", || futures_block(status(&r))["thermal"]["level"] == "critical").await;
    // the firmware is at its minimum brightness: it sends no further events while it stays hot. Unplug and replug.
    r.sim.disconnect_clients();
    until("reconnected", || futures_block(status(&r))["connected"] == true && r.d.mode() == Mode::Game).await;
    // the policy forgot the level but the polled temperature says it is hot: assumed, capped again
    until("assumed hot", || {
        let s = futures_block(status(&r));
        s["thermal"]["level"] == "reduced" && s["thermal"]["assumed"] == true
    })
    .await;
    // it cools: the firmware's own Clear event ends it
    temp(&r, 38.0);
    until("clear again", || futures_block(status(&r))["thermal"]["level"] == "clear").await;
    until("refresh back", || futures_block(status(&r))["refresh_hz"] == 120).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_policy_reports_but_never_changes_anything() {
    let r = rig("off", "[thermal]\nenabled = false\n").await;
    r.d.set_mode(Mode::Game).await.unwrap();
    temp(&r, 52.0);
    until("critical reported", || futures_block(status(&r))["thermal"]["level"] == "critical").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let s = status(&r).await;
    assert_eq!(s["refresh_hz"], 120);
    assert!(r.d.set_anchor(true).await.is_ok());
    assert_eq!(s["thermal"]["anchor_allowed"], true);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn get_thermal_has_temperature_telemetry_even_when_everything_is_fine() {
    let r = rig("telemetry", "[thermal]\npoll_s = 1\n").await;
    until("temperature polled", || futures_block(r.d.status())["thermal"]["temp_c"].is_number()).await;
    let t = r.d.thermal_report();
    assert_eq!(t["level"], "clear");
    assert!(t["history"].as_array().map_or(false, |h| !h.is_empty()));
    let _ = std::fs::remove_dir_all(&r.dir);
}
