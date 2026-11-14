//! The local API's security properties: loopback only, no browser origins (cross-site WebSocket hijacking), the token
//! only in the Authorization header (never in the URL), strict token checks.

use glasses_sim::{spawn, ModelConfig};
use glassesd::api;
use glassesd::config::Config;
use glassesd::daemon::*;
use glassesd::display::{FakeDisplay, StubAudio};
use std::sync::Arc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Error as WsError;

async fn daemon() -> Daemon {
    let sim = spawn(0, ModelConfig::default()).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-apisec-{}-{}", std::process::id(), std::time::Instant::now().elapsed().as_nanos()));
    let cfg = Config::from_toml(&format!("config_dir = {:?}\n[device]\nstart_mode = \"off\"\n", dir.to_str().unwrap())).unwrap();
    let (d, _c) = Daemon::new(cfg, Platform { display: Arc::new(FakeDisplay::new(vec![])), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    d
}

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

async fn try_connect(addr: std::net::SocketAddr, path: &str, headers: &[(&str, String)]) -> Result<(), u16> {
    use tokio_tungstenite::tungstenite::http::HeaderName;
    let mut req = format!("ws://{addr}{path}").into_client_request().unwrap();
    for (k, v) in headers {
        req.headers_mut().insert(HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
    }
    match tokio_tungstenite::connect_async(req).await {
        Ok(_) => Ok(()),
        Err(WsError::Http(r)) => Err(r.status().as_u16()),
        Err(e) => panic!("unexpected error {e}"),
    }
}

fn bearer(t: &str) -> (&'static str, String) {
    ("authorization", format!("Bearer {t}"))
}

#[tokio::test]
async fn the_api_listens_on_loopback_only() {
    let d = daemon().await;
    let addr = api::serve(d, 0, TOKEN.into()).await.unwrap();
    assert!(addr.ip().is_loopback() && addr.ip().to_string() == "127.0.0.1", "{addr}");
}

#[tokio::test]
async fn browser_origins_are_refused_even_with_the_right_token() {
    let d = daemon().await;
    let addr = api::serve(d, 0, TOKEN.into()).await.unwrap();
    for origin in ["http://evil.example", "https://localhost:3000", "null", "http://127.0.0.1"] {
        assert_eq!(try_connect(addr, "/", &[bearer(TOKEN), ("origin", origin.into())]).await, Err(403), "origin {origin}");
    }
    // the same request without an Origin (a native client) works
    assert_eq!(try_connect(addr, "/", &[bearer(TOKEN)]).await, Ok(()));
}

#[tokio::test]
async fn the_token_is_never_accepted_in_the_url() {
    let d = daemon().await;
    let addr = api::serve(d, 0, TOKEN.into()).await.unwrap();
    // only in the URL: refused (and never authenticates)
    assert_eq!(try_connect(addr, &format!("/?token={TOKEN}"), &[]).await, Err(400));
    assert_eq!(try_connect(addr, &format!("/?access_token={TOKEN}"), &[]).await, Err(400));
    assert_eq!(try_connect(addr, &format!("/?TOKEN={TOKEN}"), &[]).await, Err(400));
    assert_eq!(try_connect(addr, &format!("/?a=1&token={TOKEN}"), &[]).await, Err(400));
    // in the URL AND correct in the header: still refused, so a client that does it by mistake finds out
    assert_eq!(try_connect(addr, &format!("/?token={TOKEN}"), &[bearer(TOKEN)]).await, Err(400));
    // unrelated query parameters are fine
    assert_eq!(try_connect(addr, "/?verbose=1", &[bearer(TOKEN)]).await, Ok(()));
}

#[tokio::test]
async fn missing_wrong_or_malformed_tokens_are_unauthorised() {
    let d = daemon().await;
    let addr = api::serve(d, 0, TOKEN.into()).await.unwrap();
    assert_eq!(try_connect(addr, "/", &[]).await, Err(401), "no header");
    assert_eq!(try_connect(addr, "/", &[bearer("wrong")]).await, Err(401));
    assert_eq!(try_connect(addr, "/", &[bearer("")]).await, Err(401));
    let mut off_by_one = TOKEN.to_string();
    off_by_one.pop();
    off_by_one.push('0');
    assert_eq!(try_connect(addr, "/", &[bearer(&off_by_one)]).await, Err(401), "last character differs");
    let mut first = TOKEN.to_string();
    first.replace_range(0..1, "f");
    assert_eq!(try_connect(addr, "/", &[bearer(&first)]).await, Err(401), "first character differs");
    assert_eq!(try_connect(addr, "/", &[bearer(&format!("{TOKEN}00"))]).await, Err(401), "too long");
    assert_eq!(try_connect(addr, "/", &[bearer(&TOKEN[..40])]).await, Err(401), "too short");
    assert_eq!(try_connect(addr, "/", &[("authorization", TOKEN.to_string())]).await, Err(401), "no Bearer scheme");
    assert_eq!(try_connect(addr, "/", &[("authorization", format!("Basic {TOKEN}"))]).await, Err(401), "wrong scheme");
    assert_eq!(try_connect(addr, "/", &[bearer(TOKEN)]).await, Ok(()));
}
