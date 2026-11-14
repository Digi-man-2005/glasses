//! Device link: request/response client over any byte stream (USB CDC or the
//! simulator's TCP), with retry, version handshake and an event stream.

use glasses_proto::frame::{self, Decoder, FrameError, Kind};
use glasses_proto::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, oneshot};
use tracing::{debug, warn};

pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(250);
pub const RETRIES: usize = 3;

#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    #[error("device disconnected")]
    Disconnected,
    #[error("no response after {0} attempts")]
    Timeout(usize),
    #[error("device returned {0:?}")]
    Status(Status),
    #[error("unsupported protocol version {0} (host speaks {PROTO_VERSION}); update firmware or host")]
    Version(u8),
    #[error("malformed response: {0}")]
    Malformed(String),
    #[error("unexpected response body")]
    UnexpectedBody,
}

#[derive(Debug, Clone)]
pub enum DeviceMsg {
    Event(Event),
    Disconnected,
}

type Pending = Arc<Mutex<HashMap<u16, oneshot::Sender<(u16, Vec<u8>)>>>>;

pub struct DeviceClient {
    out: mpsc::UnboundedSender<Vec<u8>>,
    pending: Pending,
    seq: AtomicU16,
    events: broadcast::Sender<DeviceMsg>,
    alive: Arc<AtomicBool>,
    pub info: DeviceInfo,
}

impl DeviceClient {
    /// Run the handshake (`GET_INFO`) and reject unsupported protocol versions.
    pub async fn connect<S>(stream: S) -> Result<Arc<DeviceClient>, DeviceError>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (mut rd, mut wr) = tokio::io::split(stream);
        let (out, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (events, _) = broadcast::channel(1024);
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let (ver_tx, mut ver_rx) = mpsc::unbounded_channel::<u8>();

        tokio::spawn(async move {
            while let Some(b) = out_rx.recv().await {
                if wr.write_all(&b).await.is_err() {
                    break;
                }
            }
        });

        let (p, ev, al) = (pending.clone(), events.clone(), alive.clone());
        tokio::spawn(async move {
            let mut dec = Decoder::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = match rd.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                for item in dec.push(&buf[..n]) {
                    match item {
                        Ok(f) => match f.kind {
                            Kind::Response => {
                                if let Some(tx) = p.lock().unwrap().remove(&f.seq) {
                                    let _ = tx.send((f.msg, f.payload));
                                }
                            }
                            Kind::Event => match Event::decode(f.msg, &f.payload) {
                                Ok(Some(e)) => {
                                    let _ = ev.send(DeviceMsg::Event(e));
                                }
                                Ok(None) => debug!(msg = f.msg, "ignoring unknown event"),
                                Err(e) => warn!(msg = f.msg, error = %e, "bad event payload"),
                            },
                            Kind::Request => {}
                        },
                        Err(FrameError::BadVersion(v)) => {
                            let _ = ver_tx.send(v);
                        }
                        Err(_) => {}
                    }
                }
            }
            al.store(false, Ordering::SeqCst);
            p.lock().unwrap().clear(); // wakes waiters with Disconnected
            let _ = ev.send(DeviceMsg::Disconnected);
        });

        // handshake with a placeholder client, then attach the real info
        let mut probe = DeviceClient { out, pending, seq: AtomicU16::new(1), events, alive, info: placeholder_info() };
        let info = tokio::select! {
            r = probe.call(Request::GetInfo) => match r? {
                ResponseBody::Info(i) => *i,
                _ => return Err(DeviceError::UnexpectedBody),
            },
            Some(v) = ver_rx.recv() => return Err(DeviceError::Version(v)),
        };
        if info.proto_version != PROTO_VERSION {
            return Err(DeviceError::Version(info.proto_version));
        }
        probe.info = info;
        Ok(Arc::new(probe))
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DeviceMsg> {
        self.events.subscribe()
    }

    /// Send a request, retrying on timeout (commands are idempotent).
    pub async fn call(&self, req: Request) -> Result<ResponseBody, DeviceError> {
        if !self.is_alive() {
            return Err(DeviceError::Disconnected);
        }
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let wire = frame::encode(&req.to_frame(seq)).map_err(|e| DeviceError::Malformed(e.to_string()))?;
        let (tx, mut rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(seq, tx);
        for _ in 0..=RETRIES {
            self.out.send(wire.clone()).map_err(|_| DeviceError::Disconnected)?;
            match tokio::time::timeout(REQUEST_TIMEOUT, &mut rx).await {
                Ok(Ok((msg, payload))) => {
                    let (status, body) = decode_response(msg, &payload).map_err(|e| DeviceError::Malformed(e.to_string()))?;
                    return if status == Status::Ok { Ok(body) } else { Err(DeviceError::Status(status)) };
                }
                Ok(Err(_)) => return Err(DeviceError::Disconnected),
                Err(_) => continue,
            }
        }
        self.pending.lock().unwrap().remove(&seq);
        Err(DeviceError::Timeout(RETRIES + 1))
    }
}

fn placeholder_info() -> DeviceInfo {
    DeviceInfo {
        proto_version: 0,
        fw: (0, 0, 0),
        serial: String::new(),
        hw_revision: 0,
        panel_type: String::new(),
        panel_w: 0,
        panel_h: 0,
        caps: 0,
        state: DeviceState {
            mode: Mode::Off,
            brightness: 0,
            dimming: 0,
            panel_on: false,
            imu_enabled: false,
            temp_c_x10: 0x7FFF,
            video_setting: VideoFormat::Auto,
            video_detected: Detected::None,
            host_owned: false,
            ring_connected: false,
        },
        rx_bad_frames: 0,
        uptime_ms: 0,
        reset_reason: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;
    use tokio::sync::Notify;

    /// Fake device: answers GET_INFO with `proto`, swallows the first
    /// `drop_first` non-handshake requests, exits (closing the link) on `quit`.
    async fn fake_device(mut s: tokio::io::DuplexStream, proto: u8, drop_first: usize, quit: Arc<Notify>) {
        let mut dec = Decoder::new();
        let mut buf = [0u8; 256];
        let mut dropped = 0;
        loop {
            let n = tokio::select! {
                r = s.read(&mut buf) => match r { Ok(0) | Err(_) => return, Ok(n) => n },
                _ = quit.notified() => return,
            };
            for f in dec.push(&buf[..n]).into_iter().flatten() {
                if f.msg != id::GET_INFO && dropped < drop_first {
                    dropped += 1;
                    continue;
                }
                let resp = match f.msg {
                    id::GET_INFO => {
                        let mut i = placeholder_info();
                        i.proto_version = proto;
                        i.serial = "GL-T".into();
                        encode_response(f.msg, f.seq, Status::Ok, &ResponseBody::Info(Box::new(i)))
                    }
                    id::PING => encode_response(f.msg, f.seq, Status::Ok, &ResponseBody::Pong { nonce: 7, uptime_ms: 1 }),
                    _ => encode_response(f.msg, f.seq, Status::BadArg, &ResponseBody::Empty),
                };
                let _ = s.write_all(&frame::encode(&resp).unwrap()).await;
            }
        }
    }

    fn start(proto: u8, drop_first: usize) -> (tokio::io::DuplexStream, Arc<Notify>) {
        let (a, b) = duplex(4096);
        let q = Arc::new(Notify::new());
        tokio::spawn(fake_device(b, proto, drop_first, q.clone()));
        (a, q)
    }

    #[tokio::test]
    async fn handshake_and_call() {
        let (a, _q) = start(PROTO_VERSION, 0);
        let c = DeviceClient::connect(a).await.unwrap();
        assert_eq!(c.info.serial, "GL-T");
        assert!(matches!(c.call(Request::Ping { nonce: 7 }).await.unwrap(), ResponseBody::Pong { nonce: 7, .. }));
        assert!(matches!(c.call(Request::SetMode(Mode::Work)).await, Err(DeviceError::Status(Status::BadArg))));
    }

    #[tokio::test]
    async fn retries_after_lost_request() {
        let (a, _q) = start(PROTO_VERSION, 2);
        let c = DeviceClient::connect(a).await.unwrap();
        let t = std::time::Instant::now();
        c.call(Request::Ping { nonce: 7 }).await.unwrap();
        assert!(t.elapsed() >= REQUEST_TIMEOUT * 2);
    }

    #[tokio::test]
    async fn gives_up_after_retries() {
        let (a, _q) = start(PROTO_VERSION, 99);
        let c = DeviceClient::connect(a).await.unwrap();
        assert!(matches!(c.call(Request::Ping { nonce: 7 }).await, Err(DeviceError::Timeout(4))));
    }

    #[tokio::test]
    async fn rejects_wrong_protocol_version_with_clear_error() {
        let (a, _q) = start(9, 0);
        match DeviceClient::connect(a).await {
            Err(DeviceError::Version(9)) => {}
            other => panic!("expected version error, got {:?}", other.err()),
        }
    }

    #[tokio::test]
    async fn disconnect_emits_event_and_fails_later_calls() {
        let (a, q) = start(PROTO_VERSION, 0);
        let c = DeviceClient::connect(a).await.unwrap();
        let mut sub = c.subscribe();
        q.notify_one();
        let m = tokio::time::timeout(Duration::from_secs(1), sub.recv()).await.unwrap().unwrap();
        assert!(matches!(m, DeviceMsg::Disconnected));
        assert!(!c.is_alive());
        assert!(matches!(c.call(Request::Ping { nonce: 1 }).await, Err(DeviceError::Disconnected)));
    }
}
