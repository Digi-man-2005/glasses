//! TCP server around [`DeviceModel`]; identical byte stream to the USB CDC link.

use crate::model::{DeviceModel, ModelConfig};
use glasses_proto::frame::{self, Decoder, Frame, Kind};
use glasses_proto::*;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, info, warn};

#[derive(Clone)]
pub struct SimHandle {
    pub addr: SocketAddr,
    model: Arc<Mutex<DeviceModel>>,
    events: broadcast::Sender<Event>,
    start: Instant,
    drop_tx: broadcast::Sender<()>,
    clients: Arc<std::sync::atomic::AtomicUsize>,
    ring_seq: Arc<std::sync::atomic::AtomicU8>,
}

impl SimHandle {
    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    /// Inspect/modify the model (tests, console).
    pub fn with_model<R>(&self, f: impl FnOnce(&mut DeviceModel) -> R) -> R {
        f(&mut self.model.lock().unwrap())
    }
    /// Simulate the ring (or button) producing an event: ownership rule applies.
    pub fn ring(&self, kind: RingKind) {
        let now = self.now_ms();
        let ev = self.model.lock().unwrap().ring_input(now, kind);
        for e in ev {
            let _ = self.events.send(e);
        }
    }
    /// The ring sends one raw event packet over the BLE service (sequence number assigned here).
    pub fn ring_send(&self, kind: glasses_proto::ring::RingEv, arg: u8) {
        let now = self.now_ms();
        let seq = self.ring_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.ring_packet(glasses_proto::ring::EventPacket { seq, kind, ts_ms: now as u32, arg });
    }
    /// Deliver a packet exactly as given (tests: replays, gaps).
    pub fn ring_packet(&self, p: glasses_proto::ring::EventPacket) {
        let now = self.now_ms();
        let ev = self.model.lock().unwrap().ring_packet(now, p);
        for e in ev {
            let _ = self.events.send(e);
        }
    }
    /// A whole gesture as the ring would send it: "press", "double", "long", "swipe_up", "swipe_down".
    pub fn ring_gesture(&self, name: &str) -> bool {
        use glasses_proto::ring::RingEv::*;
        let seq: &[(glasses_proto::ring::RingEv, u8)] = match name {
            "press" => &[(PressDown, 0), (PressUp, 0), (Press, 0)],
            "double" => &[(PressDown, 0), (PressUp, 0), (PressDown, 0), (PressUp, 0), (DoublePress, 0)],
            "long" => &[(PressDown, 0), (LongPressStart, 0), (PressUp, 0), (LongPressRelease, 0)],
            "swipe_up" => &[(SwipeUp, 120)],
            "swipe_down" => &[(SwipeDown, 120)],
            _ => return false,
        };
        for (k, a) in seq {
            self.ring_send(*k, *a);
        }
        true
    }
    /// The ring end of the link: 0 disconnect, 1 connect, 2 try to pair, 3 auth failure, 4 incompatible.
    pub fn ring_peer(&self, action: u8, name: &str) {
        let now = self.now_ms();
        if matches!(action, 1 | 2) {
            self.ring_seq.store(0, std::sync::atomic::Ordering::SeqCst); // a new link starts a new sequence
        }
        let ev = self.model.lock().unwrap().ring_peer(now, action, name);
        for e in ev {
            let _ = self.events.send(e);
        }
    }
    pub fn button(&self, a: ButtonAction) {
        let now = self.now_ms();
        let ev = self.model.lock().unwrap().button_input(now, a);
        for e in ev {
            let _ = self.events.send(e);
        }
    }
    /// Close every client connection (simulates unplug). The listener stays up (replug).
    pub fn disconnect_clients(&self) {
        let _ = self.drop_tx.send(());
    }
}

/// Start the simulator on `127.0.0.1:port` (0 = ephemeral).
pub async fn spawn(port: u16, cfg: ModelConfig) -> std::io::Result<SimHandle> {
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let addr = listener.local_addr()?;
    let (events, _) = broadcast::channel(1024);
    let (drop_tx, _) = broadcast::channel(4);
    let start = Instant::now();
    let h = SimHandle { addr, model: Arc::new(Mutex::new(DeviceModel::new(cfg, 0))), events, start, drop_tx, clients: Arc::new(std::sync::atomic::AtomicUsize::new(0)), ring_seq: Arc::new(std::sync::atomic::AtomicU8::new(0)) };
    info!(%addr, "simulator listening");

    // housekeeping + IMU ticker
    let t = h.clone();
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(std::time::Duration::from_millis(1));
        let mut last_imu = 0u64;
        loop {
            iv.tick().await;
            let now = t.now_ms();
            let (evs, imu) = {
                let mut m = t.model.lock().unwrap();
                let evs = m.tick(now);
                let period = 1000 / m.imu_rate().max(1) as u64;
                let imu = if m.imu_enabled() && now >= last_imu + period {
                    last_imu = now;
                    Some(m.imu_sample(now))
                } else {
                    None
                };
                (evs, imu)
            };
            for e in evs.into_iter().chain(imu.map(Event::ImuSample)) {
                let _ = t.events.send(e);
            }
        }
    });

    let hh = h.clone();
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((sock, peer)) => {
                    debug!(%peer, "client connected");
                    let c = hh.clone();
                    tokio::spawn(async move { serve(c, sock).await });
                }
                Err(e) => {
                    warn!(error = %e, "accept failed");
                    break;
                }
            }
        }
    });
    Ok(h)
}

async fn serve(h: SimHandle, sock: TcpStream) {
    use std::sync::atomic::Ordering;
    h.clients.fetch_add(1, Ordering::SeqCst);
    serve_inner(&h, sock).await;
    // the last connection closing is the simulator's USB unplug: the firmware takes over at once
    if h.clients.fetch_sub(1, Ordering::SeqCst) == 1 {
        h.model.lock().unwrap().host_lost();
    }
}

async fn serve_inner(h: &SimHandle, sock: TcpStream) {
    let (mut rd, mut wr) = sock.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let writer = tokio::spawn(async move {
        while let Some(b) = rx.recv().await {
            if wr.write_all(&b).await.is_err() {
                break;
            }
        }
    });
    let mut evs = h.events.subscribe();
    let mut drop_rx = h.drop_tx.subscribe();
    let etx = tx.clone();
    let fwd = tokio::spawn(async move {
        let mut seq = 0u16;
        while let Ok(e) = evs.recv().await {
            seq = seq.wrapping_add(1);
            if etx.send(frame::encode(&e.to_frame(seq)).unwrap()).is_err() {
                break;
            }
        }
    });

    let mut dec = Decoder::new();
    let mut buf = [0u8; 512];
    loop {
        let n = tokio::select! {
            r = rd.read(&mut buf) => match r { Ok(0) | Err(_) => break, Ok(n) => n },
            _ = drop_rx.recv() => break,
        };
        for item in dec.push(&buf[..n]) {
            let Ok(f) = item else { continue };
            if f.kind != Kind::Request {
                continue;
            }
            let (status, body, evs) = match Request::decode(f.msg, &f.payload) {
                Ok(Some(req)) => {
                    let now = h.now_ms();
                    let mut m = h.model.lock().unwrap();
                    m.rx_bad_frames = dec.bad_frames;
                    m.handle(now, req)
                }
                Ok(None) => (Status::UnknownMsg, ResponseBody::Empty, vec![]),
                Err(_) => (Status::BadLength, ResponseBody::Empty, vec![]),
            };
            let resp: Frame = encode_response(f.msg, f.seq, status, &body);
            let _ = tx.send(frame::encode(&resp).unwrap());
            for e in evs {
                let _ = h.events.send(e);
            }
        }
    }
    fwd.abort();
    drop(tx);
    let _ = writer.await;
}
