//! Local WebSocket JSON-RPC server: 127.0.0.1 only, token auth, no telemetry.

use crate::daemon::{ApiEvent, Daemon};
use crate::rpc::dispatch;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::path::Path;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

pub const MAX_MESSAGE: usize = 4 * 1024 * 1024;

/// Load the API token, creating it (mode 0600) on first run.
pub fn load_or_create_token(path: &Path) -> std::io::Result<String> {
    if let Ok(t) = std::fs::read_to_string(path) {
        let t = t.trim().to_string();
        if t.len() >= 32 {
            tighten_permissions(path); // a token file that someone made world-readable is fixed, not trusted
            return Ok(t);
        }
    }
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw).map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_private(path, &token)?;
    Ok(token)
}

#[cfg(unix)]
fn tighten_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(m) = std::fs::metadata(path) {
        if m.permissions().mode() & 0o077 != 0 {
            warn!(path = %path.display(), "the API token file was readable by others: set to owner-only (0600)");
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

#[cfg(not(unix))]
fn tighten_permissions(_path: &Path) {}

#[cfg(unix)]
fn write_private(path: &Path, s: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(s.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &Path, s: &str) -> std::io::Result<()> {
    std::fs::write(path, s) // TODO(platform): restrict ACL on Windows
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn deny(code: StatusCode, msg: &str) -> ErrorResponse {
    let mut r = ErrorResponse::new(Some(msg.to_string()));
    *r.status_mut() = code;
    r
}

fn authorised(req: &Request, token: &str) -> Result<(), ErrorResponse> {
    // Browsers always send Origin; native clients never do. Refusing any Origin
    // blocks cross-site WebSocket hijacking from web pages.
    if req.headers().contains_key("origin") {
        return Err(deny(StatusCode::FORBIDDEN, "browser origins are not allowed"));
    }
    // The token is never accepted in the URL (URLs end up in logs, history and referrers): a request that tries is
    // refused outright, even if the token is also given correctly in the header.
    if req.uri().query().map_or(false, |q| q.split('&').any(|kv| kv.split('=').next().map_or(false, |k| k.eq_ignore_ascii_case("token") || k.eq_ignore_ascii_case("access_token")))) {
        return Err(deny(StatusCode::BAD_REQUEST, "the token must be sent in the Authorization header, never in the URL"));
    }
    let bearer = req.headers().get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    match bearer {
        Some(t) if ct_eq(t.as_bytes(), token.as_bytes()) => Ok(()),
        _ => Err(deny(StatusCode::UNAUTHORIZED, "missing or invalid token")),
    }
}

/// Bind to loopback only. Port 0 picks a free port; returns the bound address.
pub async fn serve(d: Daemon, port: u16, token: String) -> std::io::Result<std::net::SocketAddr> {
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let addr = listener.local_addr()?;
    info!(%addr, "API listening (loopback only)");
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((s, peer)) => {
                    if !peer.ip().is_loopback() {
                        continue;
                    }
                    let (d, t) = (d.clone(), token.clone());
                    tokio::spawn(async move { client(d, s, t).await });
                }
                Err(e) => warn!(error = %e, "accept failed"),
            }
        }
    });
    Ok(addr)
}

async fn client(d: Daemon, sock: TcpStream, token: String) {
    let cfg = WebSocketConfig { max_message_size: Some(MAX_MESSAGE), max_frame_size: Some(MAX_MESSAGE), ..Default::default() };
    let ws = match tokio_tungstenite::accept_hdr_async_with_config(sock, |req: &Request, resp: Response| authorised(req, &token).map(|_| resp), Some(cfg)).await {
        Ok(ws) => ws,
        Err(e) => return debug!(error = %e, "ws handshake rejected"),
    };
    let (mut tx, mut rx) = ws.split();
    let mut events = d.subscribe();
    // only connections that ask (the compositor) get the high-rate orientation stream
    let mut orient: Option<tokio::sync::broadcast::Receiver<crate::daemon::OrientMsg>> = None;
    loop {
        tokio::select! {
            o = async { match orient.as_mut() { Some(r) => r.recv().await, None => std::future::pending().await } } => {
                match o {
                    Ok(mut m) => {
                        // latest wins: anything queued behind this sample is older news
                        let r = orient.as_mut().unwrap();
                        while let Ok(n) = r.try_recv() { m = n; }
                        let n = json!({"jsonrpc": "2.0", "method": "orientation", "params": {"q": m.q, "t_us": m.t_us}});
                        if tx.send(Message::Text(n.to_string())).await.is_err() { break }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => orient = None,
                }
            }
            msg = rx.next() => {
                let Some(Ok(msg)) = msg else { break };
                let Message::Text(text) = msg else {
                    if matches!(msg, Message::Close(_)) { break }
                    continue
                };
                if text.contains("subscribe_orientation") && serde_json::from_str::<Value>(&text).map(|v| v["method"] == "subscribe_orientation").unwrap_or(false) {
                    orient = Some(d.subscribe_orientation());
                }
                let reply = handle_text(&d, &text).await;
                if let Some(r) = reply {
                    if tx.send(Message::Text(r.to_string())).await.is_err() { break }
                }
            }
            ev = events.recv() => match ev {
                Ok(ApiEvent { method, params }) => {
                    let n = json!({"jsonrpc": "2.0", "method": method, "params": params});
                    if tx.send(Message::Text(n.to_string())).await.is_err() { break }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }
}

/// One JSON-RPC request → reply (None for notifications without an id).
pub async fn handle_text(d: &Daemon, text: &str) -> Option<Value> {
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}})),
    };
    let id = v.get("id").cloned();
    let Some(method) = v.get("method").and_then(Value::as_str) else {
        return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32600, "message": "invalid request"}}));
    };
    let result = dispatch(d, method, v.get("params").cloned().unwrap_or(Value::Null)).await;
    let id = id?;
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": e.code(), "message": e.to_string()}}),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_world_readable_token_file_is_tightened_not_trusted() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir().join(format!("glasses-tokperm-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let p = dir.join("token");
            std::fs::write(&p, "a".repeat(64)).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(load_or_create_token(&p).unwrap(), "a".repeat(64));
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn constant_time_compare() {
        assert!(!ct_eq(b"abcd", b"abce") && !ct_eq(b"abcd", b"bbcd"), "a difference anywhere is a mismatch");
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }

    #[test]
    fn token_is_created_private_and_stable() {
        let dir = std::env::temp_dir().join(format!("glasses-tok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("token");
        let t1 = load_or_create_token(&p).unwrap();
        assert_eq!(t1.len(), 64);
        assert_eq!(load_or_create_token(&p).unwrap(), t1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
