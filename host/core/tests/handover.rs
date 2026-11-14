//! Ownership handover against the simulator with REAL timing: when the host vanishes (silently, or
//! by unplug) the firmware takes over in under 1 s, and every ring event is handled exactly once:
//! forwarded to the host XOR acted on by the firmware, never both, never neither.

use glasses_proto::*;
use glasses_sim::{spawn, ModelConfig};
use glassesd::device::{DeviceClient, DeviceMsg};
use std::time::{Duration, Instant};

async fn connect(addr: std::net::SocketAddr) -> std::sync::Arc<DeviceClient> {
    DeviceClient::connect(tokio::net::TcpStream::connect(addr).await.unwrap()).await.unwrap()
}

#[tokio::test]
async fn a_silent_host_is_replaced_within_one_second_and_no_event_is_double_handled() {
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let host = connect(sim.addr).await; // the "host": claims, then stops talking (connection stays open)
    let injector = connect(sim.addr).await; // stands in for the ring
    let mut host_events = host.subscribe();
    host.call(Request::HostClaim { lease_ms: 60_000 }).await.unwrap(); // clamped by the firmware to 800 ms
    let claimed = Instant::now();
    assert!(sim.with_model(|m| m.host_owned()));

    // inject a tap every 7 ms until well after the expected takeover, remembering when we first saw STANDALONE
    let mut injected = 0usize;
    let mut took_over_at = None;
    while claimed.elapsed() < Duration::from_millis(1400) {
        injector.call(Request::SimRingEvent(RingKind::Tap)).await.unwrap();
        injected += 1;
        if took_over_at.is_none() && !sim.with_model(|m| m.host_owned()) {
            took_over_at = Some(claimed.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(7)).await;
    }
    let took_over_at = took_over_at.expect("the firmware never took over");
    assert!(took_over_at < Duration::from_millis(1000), "takeover took {took_over_at:?}");
    assert!(took_over_at >= Duration::from_millis(700), "took over before the lease could expire: {took_over_at:?}");

    let mut forwarded = 0usize;
    while let Ok(m) = host_events.try_recv() {
        if matches!(m, DeviceMsg::Event(Event::Ring { .. })) {
            forwarded += 1;
        }
    }
    let acted = sim.with_model(|m| m.local_actions.len());
    assert_eq!(forwarded + acted, injected, "forwarded {forwarded} + acted {acted} != injected {injected}");
    assert!(forwarded > 10 && acted > 10, "both phases were exercised: {forwarded} forwarded, {acted} acted");
    eprintln!("takeover after {took_over_at:?}; {forwarded} forwarded while hosted, {acted} acted on afterwards");
}

#[tokio::test]
async fn usb_unplug_takes_over_immediately() {
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let host = connect(sim.addr).await;
    host.call(Request::HostClaim { lease_ms: 800 }).await.unwrap();
    host.call(Request::SetMode(Mode::Work)).await.unwrap();
    assert!(sim.with_model(|m| m.host_owned()));
    let t = Instant::now();
    sim.disconnect_clients();
    while sim.with_model(|m| m.host_owned()) && t.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(!sim.with_model(|m| m.host_owned()));
    assert!(t.elapsed() < Duration::from_millis(100), "unplug takeover took {:?}", t.elapsed());
    sim.with_model(|m| assert_eq!(m.mode(), Mode::Game)); // STANDALONE defaults
}

#[tokio::test]
async fn a_host_that_keeps_pinging_keeps_ownership() {
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let host = connect(sim.addr).await;
    host.call(Request::HostClaim { lease_ms: 800 }).await.unwrap();
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(2500) {
        host.call(Request::Ping { nonce: 1 }).await.unwrap();
        assert!(sim.with_model(|m| m.host_owned()), "lost ownership while pinging at {:?}", t.elapsed());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
