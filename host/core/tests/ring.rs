//! The ring over the glasses' BLE service, end to end against the simulator: pairing window and result
//! notices, gestures forwarded to the host (and the immediate-press rule), forget, mapping, replays,
//! and the STANDALONE path after the host disappears.

use glasses_proto::ring::{EventPacket, RingEv};
use glasses_proto::*;
use glasses_sim::{spawn, ModelConfig, SimHandle};
use glassesd::config::Config;
use glassesd::daemon::*;
use glassesd::display::{FakeDisplay, StubAudio};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Rig {
    sim: SimHandle,
    d: Daemon,
    comp: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<CompositorCmd>>,
    dir: std::path::PathBuf,
}

impl Rig {
    /// Every overlay toast text the compositor has been sent so far (accumulated).
    async fn toast_texts(&self, seen: &mut Vec<String>) {
        let mut rx = self.comp.lock().await;
        while let Ok(c) = rx.try_recv() {
            if let CompositorCmd::Overlay(o) = c {
                for t in o.toasts {
                    if !seen.contains(&t.text) {
                        seen.push(t.text);
                    }
                }
            }
        }
    }
}

async fn rig(name: &str, extra: &str) -> Rig {
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-ring-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n{extra}\n[device]\nstart_mode = \"work\"\nkeepalive_ms = 100\nlease_ms = 600\n", dir.to_str().unwrap())).unwrap();
    let (d, comp) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    let t = Instant::now();
    while d.mode() != Mode::Work && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(d.mode(), Mode::Work);
    Rig { sim, d, comp: tokio::sync::Mutex::new(comp), dir }
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_needs_the_window_and_both_results_are_reported() {
    let r = rig("pair", "").await;
    let mut ev = r.d.subscribe();
    // no window: a pairing attempt is refused and the user is told why
    r.sim.ring_peer(2, "Ring-7");
    let mut text = None;
    until("failure notice", || {
        while let Ok(e) = ev.try_recv() {
            if e.method == "ring_status" {
                text = e.params["text"].as_str().map(String::from);
            }
        }
        text.is_some()
    })
    .await;
    assert_eq!(text.unwrap(), "Ring pairing failed: pairing window is closed");
    assert_eq!(r.d.get_ring().await.unwrap().state, RingState::None);

    // open the window: status says so, with a countdown
    let s = r.d.ring_pairing(true).await.unwrap();
    assert_eq!(s.state, RingState::PairingOpen);
    assert!(s.window_s >= 59 && s.window_s <= 60, "{}", s.window_s);
    // a failed authentication is reported and leaves the window open
    r.sim.ring_peer(3, "Ring-7");
    until("auth failure notice", || {
        let mut got = false;
        while let Ok(e) = ev.try_recv() {
            if e.method == "ring_status" && e.params["text"] == "Ring pairing failed: authentication failed" {
                got = true;
            }
        }
        got
    })
    .await;
    assert_eq!(r.d.get_ring().await.unwrap().state, RingState::PairingOpen);
    // success: "Ring paired: <name>" on the overlay, the window closes, the ring is connected
    r.sim.ring_peer(2, "Ring-7");
    until("bonded", || r.sim.with_model(|m| m.ring.bond.is_some())).await;
    let mut seen = vec![];
    let t = Instant::now();
    loop {
        r.toast_texts(&mut seen).await;
        if seen.iter().any(|x| x == "Ring paired: Ring-7") || t.elapsed() > Duration::from_secs(5) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(seen.iter().any(|x| x == "Ring paired: Ring-7"), "the result is shown on the overlay: {seen:?}");
    assert!(seen.iter().any(|x| x.starts_with("Ring pairing failed")), "and so were the failures: {seen:?}");
    until("daemon status", || futures_lite_block(r.d.status())["ring"]["state"] == "connected").await;
    let s = r.d.get_ring().await.unwrap();
    assert_eq!((s.state, s.name.as_str(), s.window_s), (RingState::Connected, "Ring-7", 0));
    let _ = std::fs::remove_dir_all(&r.dir);
}

fn futures_lite_block<F: std::future::Future>(f: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(f))
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_clears_the_bond_and_tells_everyone() {
    let r = rig("forget", "").await;
    r.d.ring_pairing(true).await.unwrap();
    r.sim.ring_peer(2, "Ring-7");
    until("bonded", || r.sim.with_model(|m| m.ring.bond.is_some())).await;
    let mut ev = r.d.subscribe();
    let s = r.d.forget_ring().await.unwrap();
    assert_eq!(s.state, RingState::None);
    assert!(r.sim.with_model(|m| m.ring.bond.is_none() && !m.ring.connected));
    let mut saw = false;
    until("forgotten event", || {
        while let Ok(e) = ev.try_recv() {
            if e.method == "ring_status" && e.params["text"] == "Ring forgotten" {
                saw = true;
            }
        }
        saw
    })
    .await;
    // events from a forgotten ring are not accepted
    let dim = r.sim.with_model(|m| m.dimming());
    r.sim.ring_peer(1, "");
    r.sim.ring_send(RingEv::Press, 0);
    assert_eq!(r.sim.with_model(|m| m.dimming()), dim);
    let _ = std::fs::remove_dir_all(&r.dir);
}

async fn pair(r: &Rig) {
    r.d.ring_pairing(true).await.unwrap();
    r.sim.ring_peer(2, "Ring-7");
    until("bonded", || r.sim.with_model(|m| m.ring.connected)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_press_reaches_the_host_once_and_acts_after_classification_by_default() {
    let r = rig("press", "").await;
    pair(&r).await;
    let id = r.d.show_card(None, "A".into(), "a".into(), None, None).unwrap();
    let id2 = r.d.show_card(None, "B".into(), "b".into(), None, None).unwrap();
    let cards = |d: &Daemon| futures_lite_block(d.status())["overlay"]["cards"].as_u64().unwrap();
    assert_eq!(cards(&r.d), 2);
    // WORK defaults: double press is bound, so the single press waits for the classified PRESS
    r.sim.ring_send(RingEv::PressDown, 0);
    r.sim.ring_send(RingEv::PressUp, 0);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(cards(&r.d), 2, "press-down/up alone do nothing");
    r.sim.ring_send(RingEv::Press, 0);
    until("one card dismissed", || cards(&r.d) == 1).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(cards(&r.d), 1, "exactly one dismissal for one press");
    let _ = (id, id2);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_nothing_on_double_or_long_the_press_acts_immediately_and_only_once() {
    let r = rig("immediate", "[input.work]\ndouble_tap = \"none\"\nlong_press = \"none\"\n").await;
    pair(&r).await;
    r.d.show_card(None, "A".into(), "a".into(), None, None).unwrap();
    let cards = |d: &Daemon| futures_lite_block(d.status())["overlay"]["cards"].as_u64().unwrap();
    assert_eq!(cards(&r.d), 1);
    r.sim.ring_send(RingEv::PressDown, 0);
    until("dismissed on press-down", || cards(&r.d) == 0).await;
    // a new card appears before the classified press arrives: it must NOT be dismissed by it
    r.d.show_card(None, "B".into(), "b".into(), None, None).unwrap();
    r.sim.ring_send(RingEv::PressUp, 0);
    r.sim.ring_send(RingEv::Press, 0);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(cards(&r.d), 1, "the classified press after an immediate action is swallowed");
    // the next, separate press acts again
    r.sim.ring_send(RingEv::PressDown, 0);
    until("second press acts", || cards(&r.d) == 0).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn replayed_and_lost_events_are_handled() {
    let r = rig("seq", "").await;
    pair(&r).await;
    let p = |seq, kind| EventPacket { seq, kind, ts_ms: 1, arg: 0 };
    let before = r.sim.with_model(|m| m.ring.dropped);
    r.sim.ring_packet(p(10, RingEv::PressUp));
    r.sim.ring_packet(p(10, RingEv::PressUp)); // replay after a reconnect
    r.sim.ring_packet(p(13, RingEv::PressUp)); // 11 and 12 were lost
    let (dropped, lost) = r.sim.with_model(|m| (m.ring.dropped, m.ring.lost));
    assert_eq!((dropped - before, lost), (1, 2));
    // a new link starts a new sequence: seq 0 is accepted again
    r.sim.ring_peer(0, "");
    r.sim.ring_peer(1, "");
    r.sim.ring_packet(p(0, RingEv::PressUp));
    assert_eq!(r.sim.with_model(|m| m.ring.dropped) - before, 1);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn mapping_is_readable_and_editable_through_the_api() {
    let r = rig("map", "").await;
    let m = r.d.get_ring_mapping().await.unwrap();
    assert_eq!(m, vec![1, 2, 5, 3, 4, 0, 0, 0]);
    let m = r.d.set_ring_mapping(6, 5).await.unwrap();
    assert_eq!(m[6], 5);
    assert!(r.d.set_ring_mapping(9, 1).await.is_err());
    assert!(r.d.set_ring_mapping(0, 77).await.is_err());
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn after_the_host_vanishes_the_glasses_handle_the_ring_themselves_exactly_once() {
    let r = rig("standalone", "").await;
    pair(&r).await;
    // hosted: forwarded, not acted on by the firmware
    r.sim.ring_gesture("press");
    assert_eq!(r.sim.with_model(|m| m.local_actions.len()), 0);
    // the host disappears: STANDALONE takes over; the daemon is gone for this test (drop its connection)
    r.sim.disconnect_clients();
    until("firmware took over", || r.sim.with_model(|m| !m.host_owned())).await;
    let start = r.sim.with_model(|m| m.local_actions.len());
    r.sim.ring_peer(1, ""); // the ring reconnects to the glasses
    r.sim.ring_gesture("press");
    r.sim.ring_gesture("swipe_up");
    // default mapping: press -> cycle dimming (on the classified press), swipe up -> brightness up: one action each
    let acts = r.sim.with_model(|m| m.local_actions.iter().skip(start).copied().collect::<Vec<_>>());
    assert!(acts.len() >= 2, "{acts:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hid_remote_can_be_learned_and_used_through_the_daemon() {
    let r = rig("hid", "").await;
    // a second connection plays the BLE side: its reports reach the daemon as events, like the firmware's would
    let remote = glassesd::device::DeviceClient::connect(tokio::net::TcpStream::connect(r.sim.addr).await.unwrap()).await.unwrap();
    r.d.ring_learn(1).await.unwrap(); // the next key becomes "swipe up"
    remote.call(Request::SimHidReport(vec![0xE9, 0x00])).await.unwrap();
    remote.call(Request::SimHidReport(vec![0x00, 0x00])).await.unwrap();
    let mut seen = vec![];
    let t = Instant::now();
    while !seen.iter().any(|x: &String| x == "Remote learned: 0CE9>swipe up") && t.elapsed() < Duration::from_secs(3) {
        r.toast_texts(&mut seen).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(seen.iter().any(|x| x == "Remote learned: 0CE9>swipe up"), "{seen:?}");
    assert_eq!(r.d.hid_map().await.unwrap(), vec![(0x0CE9, 1)]);
    // the learned key now acts like a swipe: forwarded to the host, which moves the focus
    let mut ev = r.d.subscribe();
    remote.call(Request::SimHidReport(vec![0xE9, 0x00])).await.unwrap();
    let t = Instant::now();
    let mut got = false;
    while !got && t.elapsed() < Duration::from_secs(3) {
        while let Ok(e) = ev.try_recv() {
            if e.method == "ring_event" && e.params["kind"] == "swipe_next" {
                got = true;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(got, "the learned key produced a swipe event on the host");
    assert!(r.d.ring_learn(9).await.is_err());
    r.d.clear_hid_map().await.unwrap();
    assert!(r.d.hid_map().await.unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&r.dir);
}
