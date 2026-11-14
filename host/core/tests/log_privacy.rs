//! Logs must never contain what the user is looking at or the API token: window titles, card and toast text, the
//! token (not even when someone sends a wrong one). Everything is logged at TRACE level into a buffer and searched.

use glasses_sim::{spawn, ModelConfig};
use glassesd::api;
use glassesd::config::Config;
use glassesd::daemon::*;
use glassesd::display::{FakeDisplay, StubAudio};
use serde_json::json;
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
    type Writer = Buf;
    fn make_writer(&'a self) -> Buf {
        self.clone()
    }
}

fn logs() -> &'static Buf {
    static B: OnceLock<Buf> = OnceLock::new();
    B.get_or_init(|| {
        let b = Buf::default();
        let _ = tracing_subscriber::fmt().with_env_filter(glassesd::privacy_directives(tracing_subscriber::EnvFilter::new("trace"))).with_ansi(false).with_writer(b.clone()).try_init();
        b
    })
}

fn text() -> String {
    String::from_utf8_lossy(&logs().0.lock().unwrap()).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn titles_card_text_toasts_and_the_token_never_reach_the_logs() {
    logs();
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-logpriv-{}", std::process::id()));
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"work\"\n", dir.to_str().unwrap())).unwrap();
    let (d, _c) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    let r = d.clone();
    tokio::spawn(async move { r.run().await });
    while d.mode() != glasses_proto::Mode::Work {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let token = "tok-SECRETTOKEN-0123456789abcdef0123456789abcdef0123456789abcdef";
    let addr = api::serve(d.clone(), 0, token.into()).await.unwrap();

    // everything a user might put on screen, through the real API paths
    for (m, p) in [
        ("show_card", json!({"id": "c1", "title": "SECRET-CARD-TITLE", "body": "SECRET-CARD-BODY **bold**"})),
        ("update_card", json!({"id": "c1", "body": "SECRET-UPDATED-BODY"})),
        ("show_card", json!({"id": "c2", "style": "strip", "title": "t", "body": "SECRET-TICKER-TEXT"})),
        ("notify", json!({"text": "SECRET-TOAST-TEXT"})),
        ("set_source", json!({"monitor": 0, "source": "window:SECRET-WINDOW-TITLE"})),
        ("set_source", json!({"monitor": 0, "source": "window:"})),
        ("dismiss_card", json!({"id": "c1"})),
        ("show_card", json!({"title": "x".repeat(10_000), "body": "SECRET-OVERSIZE-BODY"})), // refused: the error must not echo the text
        ("set_work_layout", json!({"preset": "two"})),
    ] {
        let reply = api::handle_text(&d, &json!({"jsonrpc": "2.0", "id": 1, "method": m, "params": p}).to_string()).await;
        let _ = reply;
    }
    // authentication failures, with the real token near-missed and in the wrong place
    for (path, auth) in [("/", Some("Bearer wrong")), ("/", None), ("/", Some("Bearer tok-SECRETTOKEN-0123456789abcdef0123456789abcdef0123456789abcdef0")), ("/?token=tok-SECRETTOKEN-0123456789abcdef0123456789abcdef0123456789abcdef", None)] {
        let mut req = format!("ws://{addr}{path}").into_client_request().unwrap();
        if let Some(a) = auth {
            req.headers_mut().insert("authorization", a.parse().unwrap());
        }
        let _ = tokio_tungstenite::connect_async(req).await;
    }
    // and one good connection that makes calls
    let mut ok = "ws://127.0.0.1/".to_string();
    ok = ok.replace("127.0.0.1", &addr.to_string());
    let mut req = ok.into_client_request().unwrap();
    req.headers_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
    let _ = tokio_tungstenite::connect_async(req).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let log = text();
    assert!(log.len() > 200, "the test did capture logs ({} bytes)", log.len());
    for secret in ["SECRET-CARD-TITLE", "SECRET-CARD-BODY", "SECRET-UPDATED-BODY", "SECRET-TICKER-TEXT", "SECRET-TOAST-TEXT", "SECRET-WINDOW-TITLE", "SECRET-OVERSIZE-BODY", "SECRETTOKEN"] {
        assert!(!log.contains(secret), "the logs contain {secret:?}:\n{}", log.lines().filter(|l| l.contains(secret)).take(3).collect::<Vec<_>>().join("\n"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
