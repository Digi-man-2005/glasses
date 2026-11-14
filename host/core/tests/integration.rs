//! Daemon + simulator integration tests (no hardware).

use futures_util::{SinkExt, StreamExt};
use glasses_sim::{spawn, ModelConfig, SimHandle};
use glassesd::api;
use glassesd::config::Config;
use glassesd::daemon::*;
use glassesd::display::{FakeDisplay, StubAudio};
use glassesd::input::{InputEvent, Source};
use glasses_proto::*;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;

struct Rig {
    sim: SimHandle,
    d: Daemon,
    comp: UnboundedReceiver<CompositorCmd>,
    display: Arc<FakeDisplay>,
    dir: std::path::PathBuf,
}

async fn rig(name: &str, start_mode: &str) -> Rig {
    let sim = spawn(0, ModelConfig { thermal_step_ms: 50, ..Default::default() }).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"{start_mode}\"\nkeepalive_ms = 100\nlease_ms = 600\nmismatch_grace_ms = 100\n", dir.to_str().unwrap())).unwrap();
    let display = Arc::new(FakeDisplay::new(vec![]));
    let (d, comp) = Daemon::new(cfg, Platform { display: display.clone(), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    Rig { sim, d, comp, display, dir }
}

async fn until<F: FnMut() -> bool>(what: &str, mut f: F) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for: {what}");
}

async fn wait_mode(r: &Rig, m: Mode) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        if r.d.mode() == m {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("mode never became {m:?}, is {:?}", r.d.mode());
}

fn drain(rx: &mut UnboundedReceiver<CompositorCmd>) -> Vec<CompositorCmd> {
    let mut v = vec![];
    while let Ok(c) = rx.try_recv() {
        v.push(c);
    }
    v
}

#[tokio::test]
async fn connects_claims_ownership_and_enters_work() {
    let r = rig("connect", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.sim.with_model(|m| {
        assert!(m.host_owned());
        assert_eq!(m.mode(), Mode::Work);
        assert_eq!(m.video_setting(), VideoFormat::Sbs);
        assert_eq!(m.dimming(), 0);
    });
    let st = r.d.status().await;
    assert_eq!(st["connected"], true);
    assert_eq!(st["device"]["serial"], "GL-SIM00001");
    // SBS at the OS level: 2 x 1920 by 1080
    let calls = r.display.calls.lock().unwrap().clone();
    assert!(calls.iter().any(|m| m.width == 3840 && m.height == 1080 && m.hz == 60), "{calls:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn work_game_switch_is_fast_reversible_and_applies_bundle() {
    let mut r = rig("switch", "work").await;
    wait_mode(&r, Mode::Work).await;
    drain(&mut r.comp);
    let t = Instant::now();
    r.d.set_mode(Mode::Game).await.unwrap();
    assert!(t.elapsed() < Duration::from_secs(2), "switch took {:?}", t.elapsed());
    r.sim.with_model(|m| {
        assert_eq!(m.mode(), Mode::Game);
        assert_eq!(m.dimming(), 800);
        assert_eq!(m.video_setting(), VideoFormat::Auto);
    });
    assert!(drain(&mut r.comp).iter().any(|c| matches!(c, CompositorCmd::Renderer { path: glassesd::mode::RendererPath::Passthrough })));
    // reversible
    r.d.revert_mode().await.unwrap();
    assert_eq!(r.d.mode(), Mode::Work);
    r.sim.with_model(|m| assert_eq!((m.mode(), m.dimming()), (Mode::Work, 0)));
    // invalid transition is refused and changes nothing
    r.d.set_mode(Mode::Off).await.unwrap();
    assert!(r.d.set_mode(Mode::Game).await.is_err());
    assert_eq!(r.d.mode(), Mode::Off);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn ring_events_are_forwarded_not_acted_on_by_firmware_when_hosted() {
    let r = rig("ring", "work").await;
    wait_mode(&r, Mode::Work).await;
    let mut ev = r.d.subscribe();
    // double tap in WORK toggles to GAME on the host; firmware must not also toggle video
    r.sim.ring(RingKind::DoubleTap);
    wait_mode(&r, Mode::Game).await;
    r.sim.with_model(|m| assert!(m.local_actions.is_empty(), "firmware acted while hosted: {:?}", m.local_actions));
    // the event reached API subscribers with its mapped action
    let mut saw = false;
    while let Ok(e) = ev.try_recv() {
        if e.method == "ring_event" && e.params["action"] == "toggle_mode" {
            saw = true;
        }
    }
    assert!(saw, "no ring_event notification");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn unplug_replug_does_not_crash_and_restores_mode() {
    let r = rig("replug", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.d.set_mode(Mode::Game).await.unwrap();
    let mut ev = r.d.subscribe();
    r.sim.disconnect_clients();
    until("disconnect event", || ev.try_recv().map(|e| e.method == "device_disconnected").unwrap_or(false)).await;
    assert!(r.d.set_dimming(100).await.is_err(), "calls while unplugged must fail cleanly");
    // the firmware took over at once (STANDALONE defaults), then the daemon reconnects, re-claims
    // and re-applies GAME from scratch
    until("firmware took over", || r.sim.with_model(|m| !m.host_owned() && m.dimming() == 0) || r.sim.with_model(|m| m.host_owned())).await;
    until("reconnected in GAME", || r.d.mode() == Mode::Game && r.sim.with_model(|m| m.host_owned() && m.mode() == Mode::Game && m.dimming() == 800 && m.video_setting() == VideoFormat::Auto)).await;
    assert_eq!(r.d.status().await["connected"], true);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn video_format_follows_source_when_auto() {
    let mut r = rig("auto", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.d.set_mode(Mode::Game).await.unwrap(); // game = auto
    drain(&mut r.comp);
    // announce a new source format the way firmware does: through the wire
    let c = {
        let s = tokio::net::TcpStream::connect(r.sim.addr).await.unwrap();
        glassesd::device::DeviceClient::connect(s).await.unwrap()
    };
    c.call(Request::SimSetVideo { detected: Detected::Sbs, width: 3840, height: 1080, hz: 90 }).await.unwrap();
    until("compositor told SBS", || drain(&mut r.comp).iter().any(|c| matches!(c, CompositorCmd::OutputSbs { sbs: true }))).await;
    let calls = r.display.calls.lock().unwrap().clone();
    assert!(calls.last().unwrap().width == 3840);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn cards_reach_compositor_within_50ms_and_expire() {
    let mut r = rig("cards", "work").await;
    wait_mode(&r, Mode::Work).await;
    drain(&mut r.comp);
    let t = Instant::now();
    let id = r.d.show_card(None, "Answer".into(), "**42**".into(), None, Some(300)).unwrap();
    let cmd = r.comp.recv().await.unwrap();
    assert!(t.elapsed() < Duration::from_millis(50), "took {:?}", t.elapsed());
    match cmd {
        CompositorCmd::Overlay(s) => assert_eq!(s.cards[0].id, id),
        c => panic!("unexpected {c:?}"),
    }
    // ttl removes it
    until("expiry", || drain(&mut r.comp).iter().any(|c| matches!(c, CompositorCmd::Overlay(s) if s.cards.is_empty()))).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn thermal_warning_shows_toast_and_event() {
    let mut r = rig("thermal", "work").await;
    wait_mode(&r, Mode::Work).await;
    let mut ev = r.d.subscribe();
    drain(&mut r.comp);
    r.sim.with_model(|m| {
        m.handle(0, Request::SimSetTemp(520));
    });
    until("thermal event", || ev.try_recv().map(|e| e.method == "thermal_warning").unwrap_or(false)).await;
    until("toast", || drain(&mut r.comp).iter().any(|c| matches!(c, CompositorCmd::Overlay(s) if !s.toasts.is_empty()))).await;
    assert!(r.d.status().await["thermal"]["cap_permille"].as_u64().unwrap() < 1000);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn calibration_session_saves_to_host_and_device() {
    let r = rig("calib", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.d.start_calibration().await.unwrap();
    // ring: swipe next nudges left eye x by +1, tap switches axis to vertical
    for _ in 0..3 {
        r.d.inject(InputEvent { kind: RingKind::SwipeNext, source: Source::Api });
    }
    r.d.calibration_nudge(glassesd::calibration::Eye::Right, 0, 2).await.unwrap();
    until("live offsets on device", || r.sim.with_model(|m| m.offsets().left_x == 3)).await;
    let res = r.d.finish_calibration(true).await.unwrap();
    assert_eq!(res["saved"], true);
    r.sim.with_model(|m| {
        assert!(m.flash_calibration().valid);
        assert_eq!(m.flash_calibration().offsets, EyeOffsets { left_x: 3, left_y: 0, right_x: 0, right_y: 2 });
    });
    let on_disk = std::fs::read_to_string(r.dir.join("calibration/GL-SIM00001.json")).unwrap();
    assert!(on_disk.contains("\"left_x\": 3"));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn cancel_restores_offsets() {
    let r = rig("cancel", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.d.start_calibration().await.unwrap();
    r.d.calibration_nudge(glassesd::calibration::Eye::Left, 9, 9).await.unwrap();
    let res = r.d.finish_calibration(false).await.unwrap();
    assert_eq!(res["saved"], false);
    r.sim.with_model(|m| assert_eq!(m.offsets(), EyeOffsets::ZERO));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn anchor_only_in_game_and_streams_orientation() {
    let mut r = rig("anchor", "work").await;
    wait_mode(&r, Mode::Work).await;
    assert!(r.d.set_anchor(true).await.is_err(), "anchor must be refused in WORK");
    r.d.set_mode(Mode::Game).await.unwrap();
    r.sim.with_model(|m| assert!(!m.imu_enabled(), "default game path keeps the IMU off"));
    drain(&mut r.comp);
    r.d.set_anchor(true).await.unwrap();
    until("orientation", || drain(&mut r.comp).iter().any(|c| matches!(c, CompositorCmd::Orientation(_)))).await;
    r.d.set_anchor(false).await.unwrap();
    r.sim.with_model(|m| assert!(!m.imu_enabled()));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn anchor_notice_states_the_content_lag_and_uses_the_measured_value() {
    let r = rig("anchor-notice", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.d.set_mode(Mode::Game).await.unwrap();
    // no measurement yet: the documented default
    let note = r.d.set_anchor(true).await.unwrap().unwrap();
    assert_eq!(note, "Anchor adds ~20 ms input lag (estimated)");
    let st = r.d.status().await;
    assert!(st["overlay"]["toasts"].as_u64().unwrap() >= 1, "the note is shown to the user: {st}");
    assert_eq!(st["anchor_latency"]["on"], true);
    r.d.set_anchor(false).await.unwrap();
    // with a measured capture latency the note uses it
    r.d.report_capture(json!({"latency": {"capture_to_present_ms": {"avg": 33.0, "p50": 32.6, "p99": 40.0, "max": 41.0}}}));
    assert_eq!(r.d.set_anchor(true).await.unwrap().unwrap(), "Anchor adds ~33 ms input lag");
    assert_eq!(r.d.set_anchor(false).await.unwrap(), None);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn orientation_stream_is_opt_in_timestamped_and_latency_reports_show_in_status() {
    let r = rig("anchor-stream", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.d.set_mode(Mode::Game).await.unwrap();
    let token = "t".repeat(40);
    let addr = api::serve(r.d.clone(), 0, token.clone()).await.unwrap();
    let mut sub = ws_connect(addr, Some(&token), false).await.unwrap();
    let mut other = ws_connect(addr, Some(&token), false).await.unwrap();
    assert_eq!(rpc(&mut sub, 1, "subscribe_orientation", json!({})).await["result"]["subscribed"], true);
    r.d.set_anchor(true).await.unwrap();

    let mut got = vec![];
    let t = Instant::now();
    while got.len() < 20 && t.elapsed() < Duration::from_secs(5) {
        let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(500), sub.next()).await else { continue };
        let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        if v["method"] == "orientation" {
            got.push(v["params"].clone());
        }
    }
    assert!(got.len() >= 20, "only {} orientation samples", got.len());
    let now_us = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as u64;
    for g in &got {
        assert_eq!(g["q"].as_array().unwrap().len(), 4);
        let t_us = g["t_us"].as_u64().unwrap();
        assert!(now_us.saturating_sub(t_us) < 6_000_000, "timestamp is a recent Unix time in microseconds");
    }
    assert!(got.windows(2).all(|w| w[1]["t_us"].as_u64() >= w[0]["t_us"].as_u64()), "monotonic timestamps");
    let norm: f64 = got[0]["q"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap().powi(2)).sum();
    assert!((norm - 1.0).abs() < 0.01, "unit quaternion");

    // a connection that did not subscribe never gets the high-rate stream
    let quiet = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            let Some(Ok(m)) = other.next().await else { return false };
            if m.to_text().map(|t| t.contains("\"orientation\"")).unwrap_or(false) {
                return true;
            }
        }
    })
    .await;
    assert!(quiet.is_err(), "unsubscribed connection received orientation");

    // the compositor's measurements appear in status with the budget verdict
    assert_eq!(r.d.status().await["anchor_latency"]["report"], Value::Null);
    r.d.report_anchor(json!({"head_motion_ms": {"p50": 3.1, "p95": 6.2, "max": 7.9, "n": 600}}));
    let a = r.d.status().await["anchor_latency"].clone();
    assert_eq!(a["report"]["head_motion_budget_ms"], 8.0);
    assert_eq!(a["report"]["head_motion_within_budget"], true);
    r.d.report_anchor(json!({"head_motion_ms": {"p50": 5.0, "p95": 9.5, "max": 12.0, "n": 600}}));
    assert_eq!(r.d.status().await["anchor_latency"]["report"]["head_motion_within_budget"], false);
    let _ = std::fs::remove_dir_all(&r.dir);
}

// ───────────── API over a real WebSocket ─────────────

async fn ws_connect(addr: std::net::SocketAddr, token_query: Option<&str>, origin: bool) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, tokio_tungstenite::tungstenite::Error> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://{addr}/").into_client_request().unwrap();
    if let Some(t) = token_query {
        req.headers_mut().insert("authorization", format!("Bearer {t}").parse().unwrap());
    }
    if origin {
        req.headers_mut().insert("origin", "http://evil.example".parse().unwrap());
    }
    tokio_tungstenite::connect_async(req).await.map(|(s, _)| s)
}

async fn rpc(ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, id: u32, method: &str, params: Value) -> Value {
    ws.send(tokio_tungstenite::tungstenite::Message::Text(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string())).await.unwrap();
    loop {
        let m = tokio::time::timeout(Duration::from_secs(3), ws.next()).await.unwrap().unwrap().unwrap();
        let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        if v["id"] == id {
            return v;
        }
    }
}

#[tokio::test]
async fn websocket_api_auth_and_methods() {
    let r = rig("api", "work").await;
    wait_mode(&r, Mode::Work).await;
    let token = "t".repeat(40);
    let addr = api::serve(r.d.clone(), 0, token.clone()).await.unwrap();
    assert!(addr.ip().is_loopback());

    // auth: none, wrong, and browser-origin are all refused
    assert!(ws_connect(addr, None, false).await.is_err());
    assert!(ws_connect(addr, Some("wrong"), false).await.is_err());
    assert!(ws_connect(addr, Some(&token), true).await.is_err());

    let mut ws = ws_connect(addr, Some(&token), false).await.unwrap();
    let v = rpc(&mut ws, 1, "get_status", json!({})).await;
    assert_eq!(v["result"]["mode"], "work");

    let t = Instant::now();
    let v = rpc(&mut ws, 2, "show_card", json!({"title": "Hello", "body": "from the API", "ttl_ms": 5000})).await;
    assert!(v["result"]["id"].is_string());
    assert!(t.elapsed() < Duration::from_millis(50) , "round trip {:?}", t.elapsed());

    let v = rpc(&mut ws, 3, "set_mode", json!({"mode": "game"})).await;
    assert_eq!(v["result"]["mode"], "game");
    // events arrive as notifications
    // errors are structured
    assert_eq!(rpc(&mut ws, 4, "nope", json!({})).await["error"]["code"], -32601);
    assert_eq!(rpc(&mut ws, 5, "set_dimming", json!({"permille": "x"})).await["error"]["code"], -32602);
    assert_eq!(rpc(&mut ws, 6, "set_dimming", json!({"permille": 2000})).await["error"]["code"], -32000);
    assert_eq!(rpc(&mut ws, 7, "set_mode", json!({"mode": "work", "extra": 1})).await["error"]["code"], -32602);
    let v = rpc(&mut ws, 8, "inject_input", json!({"kind": "double_tap"})).await;
    assert!(v["result"].is_object());
    wait_mode(&r, Mode::Work).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn no_hardware_is_a_clear_error_not_a_crash() {
    let dir = std::env::temp_dir().join(format!("glasses-it-nohw-{}", std::process::id()));
    let cfg = Config::from_toml(&format!("config_dir = {:?}", dir.to_str().unwrap())).unwrap();
    let (d, _c) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(NoHardwareConnector) });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    let e = d.set_mode(Mode::Work).await.unwrap_err();
    assert!(e.to_string().contains("no glasses connected"));
    assert_eq!(d.status().await["connected"], false);
    // overlay still works without hardware (cards queue for when the display appears)
    assert!(d.show_card(None, "x".into(), "".into(), None, None).is_ok());
}

#[tokio::test]
async fn newer_host_calibration_is_pushed_to_a_blank_device_on_connect() {
    let dir = std::env::temp_dir().join(format!("glasses-it-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = glassesd::calibration::CalibStore::new(dir.join("calibration"));
    let host = Calibration { valid: true, generation: 5, offsets: EyeOffsets { left_x: 4, left_y: -2, right_x: 1, right_y: 0 }, ..Default::default() };
    store.save("GL-SIM00001", &host).unwrap();

    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"work\"", dir.to_str().unwrap())).unwrap();
    let (d, _c) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    until("calibration pushed", || sim.with_model(|m| m.flash_calibration().generation == 5)).await;
    sim.with_model(|m| assert_eq!(m.flash_calibration().offsets, host.offsets));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn newer_device_calibration_is_pulled_to_host_on_connect() {
    let dir = std::env::temp_dir().join(format!("glasses-it-pull-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    sim.with_model(|m| {
        m.handle(0, Request::SetEyeOffsets(EyeOffsets { left_x: 7, left_y: 0, right_x: 0, right_y: 0 }));
        m.handle(0, Request::SaveCalibration);
    });
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"work\"", dir.to_str().unwrap())).unwrap();
    let (d, _c) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    let path = dir.join("calibration/GL-SIM00001.json");
    until("mirrored to host", || path.exists()).await;
    assert!(std::fs::read_to_string(&path).unwrap().contains("\"left_x\": 7"));
    let _ = std::fs::remove_dir_all(&dir);
}

// ───────────── video format mismatch guard ─────────────

async fn announce(sim: &SimHandle, d: Detected, w: u16, h: u16, hz: u16) {
    let s = tokio::net::TcpStream::connect(sim.addr).await.unwrap();
    let c = glassesd::device::DeviceClient::connect(s).await.unwrap();
    c.call(Request::SimSetVideo { detected: d, width: w, height: h, hz }).await.unwrap();
}

fn saw(ev: &mut tokio::sync::broadcast::Receiver<ApiEvent>, name: &str) -> bool {
    let mut found = false;
    while let Ok(e) = ev.try_recv() {
        found |= e.method == name;
    }
    found
}

async fn wait_event(ev: &mut tokio::sync::broadcast::Receiver<ApiEvent>, name: &str) -> ApiEvent {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        while let Ok(e) = ev.try_recv() {
            if e.method == name {
                return e;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never saw event {name}");
}

#[tokio::test]
async fn forcing_sbs_on_a_2d_source_is_refused_unless_forced_then_warns_and_clears() {
    let r = rig("mm-force", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.d.set_mode(Mode::Game).await.unwrap(); // GAME uses AUTO: no mismatch possible
    let mut ev = r.d.subscribe();
    // source is 2D (simulator default)
    let err = r.d.set_video_format(VideoFormat::Sbs, false).await.unwrap_err().to_string();
    assert!(err.contains("half") && err.contains("force"), "{err}");
    r.sim.with_model(|m| assert_eq!(m.video_setting(), VideoFormat::Auto, "refused request must not reach the device"));
    assert!(r.d.status().await["video"]["mismatch"].is_null());

    // explicit override is allowed, and then warned about after the grace period
    r.d.set_video_format(VideoFormat::Sbs, true).await.unwrap();
    r.sim.with_model(|m| assert_eq!(m.video_setting(), VideoFormat::Sbs));
    let e = wait_event(&mut ev, "video_mismatch").await;
    assert_eq!(e.params["setting"], "sbs");
    assert_eq!(e.params["detected"], "two_d");
    assert!(e.params["message"].as_str().unwrap().contains("half"));
    let st = r.d.status().await;
    assert_eq!(st["video"]["mismatch"]["warned"], true);

    // the source starts sending SBS: the warning clears
    announce(&r.sim, Detected::Sbs, 3840, 1080, 90).await;
    wait_event(&mut ev, "video_mismatch_cleared").await;
    assert!(r.d.status().await["video"]["mismatch"].is_null());
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn forcing_2d_on_an_sbs_source_is_refused_too() {
    let r = rig("mm-2d", "off").await;
    until("connected", || r.sim.with_model(|m| m.host_owned())).await;
    announce(&r.sim, Detected::Sbs, 3840, 1080, 90).await;
    until("daemon saw SBS", || r.d.video_mismatch().is_none() && r.sim.with_model(|m| m.video_detected()) == Detected::Sbs).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let err = r.d.set_video_format(VideoFormat::TwoD, false).await.unwrap_err().to_string();
    assert!(err.contains("both eyes"), "{err}");
    // AUTO and the matching format are always fine
    r.d.set_video_format(VideoFormat::Auto, false).await.unwrap();
    r.d.set_video_format(VideoFormat::Sbs, false).await.unwrap();
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn entering_work_on_a_2d_source_warns_but_auto_stays_silent() {
    let r = rig("mm-work", "off").await; // start OFF: bridge setting is AUTO
    let mut ev = r.d.subscribe();
    until("connected", || r.sim.with_model(|m| m.host_owned())).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!saw(&mut ev, "video_mismatch"), "AUTO must never warn");
    // WORK forces SBS while nothing is sending SBS yet
    r.d.set_mode(Mode::Work).await.unwrap();
    wait_event(&mut ev, "video_mismatch").await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn transient_mismatch_during_a_mode_switch_stays_silent() {
    let r = rig("mm-transient", "off").await;
    let mut ev = r.d.subscribe();
    until("connected", || r.sim.with_model(|m| m.host_owned())).await;
    r.d.set_mode(Mode::Work).await.unwrap(); // forces SBS; detection lags behind the display mode change
    announce(&r.sim, Detected::Sbs, 3840, 1080, 60).await; // detection catches up inside the grace period
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!saw(&mut ev, "video_mismatch"), "a mismatch that resolves within the grace period must not warn");
    assert!(r.d.status().await["video"]["mismatch"].is_null());
    let _ = std::fs::remove_dir_all(&r.dir);
}

// ───────────── M2: test patterns, offsets API, frame stats ─────────────

use glassesd::pattern::Pattern;

#[tokio::test]
async fn patterns_need_the_compositor_and_clear_on_mode_change() {
    let mut r = rig("pat", "off").await;
    until("connected", || r.sim.with_model(|m| m.host_owned())).await;
    assert!(r.d.set_pattern(Some(Pattern::Crosshair)).is_err(), "no pattern while OFF");
    r.d.set_mode(Mode::Work).await.unwrap();
    drain(&mut r.comp);
    r.d.set_pattern(Some(Pattern::Text)).unwrap();
    assert!(drain(&mut r.comp).iter().any(|c| matches!(c, CompositorCmd::Pattern { pattern: Some(Pattern::Text) })));
    assert_eq!(r.d.status().await["pattern"], "text");
    // GAME passthrough has the compositor out of the video path: refused
    r.d.set_mode(Mode::Game).await.unwrap();
    assert_eq!(r.d.status().await["pattern"], Value::Null, "mode change clears the pattern");
    assert!(r.d.set_pattern(Some(Pattern::Text)).unwrap_err().to_string().contains("video path"));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn ring_swipes_cycle_patterns_while_one_is_shown() {
    let r = rig("patring", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.d.set_pattern(Some(Pattern::Crosshair)).unwrap();
    r.sim.ring(RingKind::SwipeNext);
    until("next", || r.d.pattern() == Some(Pattern::Vertical)).await;
    r.sim.ring(RingKind::SwipePrev);
    until("prev", || r.d.pattern() == Some(Pattern::Crosshair)).await;
    tokio::time::sleep(Duration::from_millis(100)).await; // same gesture inside 60 ms counts as a duplicate
    r.sim.ring(RingKind::SwipePrev);
    until("wrap", || r.d.pattern() == Some(Pattern::Pacing)).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn compositor_api_state_events_and_pattern_rpc() {
    let r = rig("compapi", "work").await;
    wait_mode(&r, Mode::Work).await;
    let token = "t".repeat(40);
    let addr = api::serve(r.d.clone(), 0, token.clone()).await.unwrap();
    let mut ws = ws_connect(addr, Some(&token), false).await.unwrap();
    let v = rpc(&mut ws, 1, "get_compositor_state", json!({})).await;
    assert_eq!(v["result"]["renderer"], "compositor");
    assert_eq!(v["result"]["software_offsets"], true);
    assert_eq!(v["result"]["output_sbs"], true);
    // pattern over RPC, and the compositor notification reaches API clients
    let v = rpc(&mut ws, 2, "set_pattern", json!({"name": "colorbars"})).await;
    assert_eq!(v["result"]["pattern"], "colorbars");
    let mut saw_note = false;
    for _ in 0..20 {
        let m = tokio::time::timeout(Duration::from_millis(300), ws.next()).await;
        let Ok(Some(Ok(m))) = m else { break };
        let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        if v["method"] == "compositor" && v["params"]["cmd"] == "pattern" && v["params"]["pattern"] == "colorbars" {
            saw_note = true;
            break;
        }
    }
    assert!(saw_note, "compositor notification missing");
    let v = rpc(&mut ws, 3, "set_pattern", json!({"name": "bogus"})).await;
    assert_eq!(v["error"]["code"], -32602);
    assert!(v["error"]["message"].as_str().unwrap().contains("crosshair"));
    let v = rpc(&mut ws, 4, "set_pattern", json!({"name": "off"})).await;
    assert_eq!(v["result"]["pattern"], Value::Null);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn eye_offsets_apply_immediately_and_survive_daemon_restart() {
    let r = rig("offs", "work").await;
    wait_mode(&r, Mode::Work).await;
    let mut ws_events = r.d.subscribe();
    let res = r.d.set_eye_offsets(EyeOffsets { left_x: 3, left_y: -2, right_x: 1, right_y: 4 }, true).await.unwrap();
    assert_eq!(res["saved"], true);
    // immediate: device RAM and compositor notification
    r.sim.with_model(|m| assert_eq!(m.offsets().left_x, 3));
    let e = wait_event(&mut ws_events, "compositor").await;
    let _ = e; // first compositor event after the call; the state snapshot is the authority:
    let st = r.d.compositor_state();
    assert_eq!(st["offsets"]["left_x"], 3);
    assert_eq!(st["offsets"]["right_y"], 4);
    // persisted on both sides
    r.sim.with_model(|m| assert!(m.flash_calibration().valid && m.flash_calibration().offsets.right_y == 4));
    assert!(std::fs::read_to_string(r.dir.join("calibration/GL-SIM00001.json")).unwrap().contains("\"left_x\": 3"));

    // "restart": a brand-new daemon with the same config dir against the same device
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"work\"", r.dir.to_str().unwrap())).unwrap();
    let (d2, _c2) = Daemon::new(cfg.clone(), Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(r.sim.addr.to_string())) });
    let runner = d2.clone();
    tokio::spawn(async move { runner.run().await });
    until("restarted daemon knows the offsets", || d2.compositor_state()["offsets"]["left_x"] == 3).await;

    // and with a *blank* device (replaced hardware): the host mirror is pushed back
    let sim2 = spawn(0, ModelConfig::default()).await.unwrap();
    let (d3, _c3) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim2.addr.to_string())) });
    let runner = d3.clone();
    tokio::spawn(async move { runner.run().await });
    until("pushed to blank device", || sim2.with_model(|m| m.flash_calibration().offsets.left_x == 3)).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn eye_offset_validation_and_calibration_exclusion() {
    let r = rig("offval", "work").await;
    wait_mode(&r, Mode::Work).await;
    let bad = EyeOffsets { left_x: 500, left_y: 0, right_x: 0, right_y: 0 };
    assert!(r.d.set_eye_offsets(bad, true).await.is_err());
    r.sim.with_model(|m| assert_eq!(m.offsets(), EyeOffsets::ZERO));
    r.d.start_calibration().await.unwrap();
    assert!(r.d.set_eye_offsets(EyeOffsets::ZERO, true).await.unwrap_err().to_string().contains("calibration session"));
    r.d.finish_calibration(false).await.unwrap();
    // live-only change does not touch flash
    r.d.set_eye_offsets(EyeOffsets { left_x: 1, ..EyeOffsets::ZERO }, false).await.unwrap();
    r.sim.with_model(|m| {
        assert_eq!(m.offsets().left_x, 1);
        assert!(!m.flash_calibration().valid);
    });
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn bridge_that_applies_offsets_in_hardware_stops_the_compositor_doing_it() {
    let sim = spawn(0, ModelConfig { hw_eye_offsets: true, ..Default::default() }).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-it-hwoff-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"work\"", dir.to_str().unwrap())).unwrap();
    let (d, mut comp) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    until("work", || d.mode() == Mode::Work).await;
    d.set_eye_offsets(EyeOffsets { left_x: 2, ..EyeOffsets::ZERO }, false).await.unwrap();
    assert_eq!(d.compositor_state()["software_offsets"], false);
    let mut last = None;
    while let Ok(c) = comp.try_recv() {
        if let CompositorCmd::Offsets { software, .. } = c {
            last = Some(software);
        }
    }
    assert_eq!(last, Some(false));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn frame_stats_reported_by_the_compositor_show_in_status() {
    let r = rig("fstats", "work").await;
    wait_mode(&r, Mode::Work).await;
    assert!(r.d.status().await["compositor"]["frame_stats"].is_null());
    r.d.report_frame_stats(glassesd::daemon::FrameStatsReport { frames: 120, avg_ms: 16.7, p50_ms: 16.6, p99_ms: 17.9, max_ms: 21.0, missed: 1, fps: 59.9, target_hz: 60.0, window: "preview".into() });
    let st = r.d.status().await;
    assert_eq!(st["compositor"]["frame_stats"]["missed"], 1);
    assert_eq!(st["compositor"]["frame_stats"]["window"], "preview");
    let _ = std::fs::remove_dir_all(&r.dir);
}

// ───────────── M3: work layout, sources, focus, FOV ─────────────

use glassesd::worklayout::{Preset, ScaleMode, SourceSpec};

#[tokio::test]
async fn layout_presets_switch_keep_sources_and_notify_the_compositor() {
    let mut r = rig("lay", "work").await;
    wait_mode(&r, Mode::Work).await;
    assert_eq!(r.d.layout().preset, Some(Preset::Single));
    r.d.set_source(0, SourceSpec::Display(0)).unwrap();
    drain(&mut r.comp);
    r.d.set_preset(Preset::Three).unwrap();
    let cmds = drain(&mut r.comp);
    assert!(cmds.iter().any(|c| matches!(c, CompositorCmd::Layout(l) if l.monitors.len() == 3)));
    let l = r.d.layout();
    assert_eq!(l.monitors[0].source, SourceSpec::Display(0), "assignment survives the preset change");
    assert_eq!(l.monitors[1].source, SourceSpec::None);
    assert_eq!(r.d.compositor_state()["layout"]["monitors"].as_array().unwrap().len(), 3);
    // cycling wraps single -> two -> three -> single
    assert_eq!(r.d.cycle_layout(true).unwrap(), Preset::Single);
    assert_eq!(r.d.cycle_layout(true).unwrap(), Preset::Two);
    assert_eq!(r.d.cycle_layout(false).unwrap(), Preset::Single);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn source_scale_pan_and_focus_api_with_validation() {
    let r = rig("lay2", "work").await;
    wait_mode(&r, Mode::Work).await;
    let token = "t".repeat(40);
    let addr = api::serve(r.d.clone(), 0, token.clone()).await.unwrap();
    let mut ws = ws_connect(addr, Some(&token), false).await.unwrap();
    assert_eq!(rpc(&mut ws, 1, "set_work_layout", json!({"preset": "two"})).await["result"]["layout"]["monitors"].as_array().unwrap().len(), 2);
    let v = rpc(&mut ws, 2, "set_source", json!({"monitor": 1, "source": "window:Terminal"})).await;
    assert_eq!(v["result"]["layout"]["monitors"][1]["source"], "window:Terminal");
    assert_eq!(rpc(&mut ws, 3, "set_source", json!({"monitor": 5, "source": "none"})).await["error"]["code"], -32602);
    assert_eq!(rpc(&mut ws, 4, "set_source", json!({"monitor": 0, "source": "screen:1"})).await["error"]["code"], -32602);
    let v = rpc(&mut ws, 5, "set_scale_mode", json!({"mode": "one_to_one"})).await;
    assert!(v["result"]["layout"]["monitors"].as_array().unwrap().iter().all(|m| m["scale"] == "one_to_one"));
    rpc(&mut ws, 6, "set_scale_mode", json!({"monitor": 0, "mode": "fit"})).await;
    assert_eq!(r.d.layout().monitors[0].scale, ScaleMode::Fit);
    assert_eq!(r.d.layout().monitors[1].scale, ScaleMode::OneToOne);
    rpc(&mut ws, 7, "pan_monitor", json!({"monitor": 1, "dx": 30, "dy": -10})).await;
    rpc(&mut ws, 8, "pan_monitor", json!({"monitor": 1, "dx": 5, "dy": 0})).await;
    assert_eq!((r.d.layout().monitors[1].pan_x, r.d.layout().monitors[1].pan_y), (35, -10));
    assert_eq!(rpc(&mut ws, 9, "set_focus", json!({"monitor": 1})).await["result"], json!({}));
    assert_eq!(r.d.focus(), 1);
    assert_eq!(rpc(&mut ws, 10, "set_focus", json!({"monitor": 2})).await["error"]["code"], -32602);
    // bad layouts are refused with a reason and change nothing
    assert_eq!(rpc(&mut ws, 11, "set_work_layout", json!({"preset": "huge"})).await["error"]["code"], -32602);
    assert_eq!(rpc(&mut ws, 12, "set_work_layout", json!({"preset": "two", "count": 3})).await["error"]["code"], -32602);
    assert_eq!(r.d.layout().monitors.len(), 2);
    // custom monitors are validated against the central 35 degrees
    let wide = json!({"monitors": [{"source": "none", "yaw_deg": -20.0, "width_deg": 20.0}, {"source": "none", "yaw_deg": 20.0, "width_deg": 20.0}]});
    assert_eq!(rpc(&mut ws, 13, "set_work_layout", wide).await["error"]["code"], -32602);
    // status shows the work state
    let st = rpc(&mut ws, 14, "get_status", json!({})).await;
    assert_eq!(st["result"]["work"]["focus"], 1);
    assert_eq!(st["result"]["work"]["layout"]["preset"], "two");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn ring_swipes_move_focus_between_monitors_and_tap_cycles_layout_without_cards() {
    let r = rig("layring", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.d.set_preset(Preset::Three).unwrap();
    assert_eq!(r.d.focus(), 0);
    r.sim.ring(RingKind::SwipeNext);
    until("focus 1", || r.d.focus() == 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    r.sim.ring(RingKind::SwipeNext);
    until("focus 2", || r.d.focus() == 2).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    r.sim.ring(RingKind::SwipeNext);
    until("wraps to 0", || r.d.focus() == 0).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    r.sim.ring(RingKind::SwipePrev);
    until("back to 2", || r.d.focus() == 2).await;
    // tap with a card on screen dismisses the card and leaves the layout alone
    r.d.show_card(None, "c".into(), "".into(), None, None).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    r.sim.ring(RingKind::Tap);
    until("card gone", || r.d.overlay_card_count() == 0).await;
    assert_eq!(r.d.layout().preset, Some(Preset::Three));
    // tap with nothing to dismiss steps to the next preset (three -> single)
    tokio::time::sleep(Duration::from_millis(100)).await;
    r.sim.ring(RingKind::Tap);
    until("layout cycled", || r.d.layout().preset == Some(Preset::Single)).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn layout_and_sources_survive_a_daemon_restart() {
    let r = rig("laypersist", "work").await;
    wait_mode(&r, Mode::Work).await;
    r.d.set_preset(Preset::Two).unwrap();
    r.d.set_source(0, SourceSpec::Display(1)).unwrap();
    r.d.set_source(1, SourceSpec::Window("Editor".into())).unwrap();
    r.d.set_scale_mode(Some(1), ScaleMode::OneToOne).unwrap();
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"work\"", r.dir.to_str().unwrap())).unwrap();
    let (d2, _c) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(NoHardwareConnector) });
    let l = d2.layout();
    assert_eq!(l.preset, Some(Preset::Two));
    assert_eq!(l.monitors[0].source, SourceSpec::Display(1));
    assert_eq!(l.monitors[1].source, SourceSpec::Window("Editor".into()));
    assert_eq!(l.monitors[1].scale, ScaleMode::OneToOne);
    // a corrupt saved file falls back to the config default instead of crashing
    std::fs::write(r.dir.join("work_layout.json"), "{oops").unwrap();
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[work]\npreset = \"three\"", r.dir.to_str().unwrap())).unwrap();
    let (d3, _c) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(NoHardwareConnector) });
    assert_eq!(d3.layout().preset, Some(Preset::Three));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn fov_follows_config_and_the_connected_panel() {
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-it-fov-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // diagonal FOV is converted with the connected panel's aspect ratio (sim panel is 1920x1080)
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[display]\nfov_diag_deg = 41.0\n[device]\nstart_mode = \"work\"", dir.to_str().unwrap())).unwrap();
    let (d, _c) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    until("fov applied", || (d.compositor_state()["fov_h_deg"].as_f64().unwrap() - 36.0).abs() < 0.2).await;
    assert!(d.compositor_state()["fov_source"].as_str().unwrap().contains("fov_diag_deg"));
    // default (no [display]) is the production target and says it is derived
    let sim2 = spawn(0, ModelConfig::default()).await.unwrap();
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"work\"", dir.join("b").to_str().unwrap())).unwrap();
    let (d2, _c2) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim2.addr.to_string())) });
    let runner = d2.clone();
    tokio::spawn(async move { runner.run().await });
    until("default", || d2.mode() == Mode::Work).await;
    assert_eq!(d2.compositor_state()["fov_h_deg"], 38.7f32 as f64);
    assert!(d2.compositor_state()["fov_source"].as_str().unwrap().contains("not measured"));
    // bad FOV config is a startup error with a clear message
    assert!(Config::from_toml("[display]\nfov_h_deg = 40.0\nfov_diag_deg = 45.0").unwrap_err().contains("[display]"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn capture_report_from_the_compositor_shows_in_status() {
    let r = rig("capstat", "work").await;
    wait_mode(&r, Mode::Work).await;
    assert!(r.d.status().await["capture"].is_null());
    r.d.report_capture(json!({"permission": "denied", "active": [], "message": "Screen Recording is off"}));
    let st = r.d.status().await;
    assert_eq!(st["capture"]["permission"], "denied");
    assert!(st["capture"]["age_ms"].as_u64().unwrap() < 5000, "reports carry their age so a vanished compositor is visible");
    let _ = std::fs::remove_dir_all(&r.dir);
}
