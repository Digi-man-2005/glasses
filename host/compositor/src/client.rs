//! Client for glassesd's local JSON-RPC API. Runs on its own thread (tokio current-thread),
//! reconnects forever, and turns daemon notifications into [`ClientEvent`]s for the window.

use crate::geometry::EyeSize;
use futures_util::{SinkExt, StreamExt};
use glassesd::daemon::{CompState, CompositorCmd};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

#[derive(Debug, Clone)]
pub enum ClientEvent {
    /// (Re)connected: full state snapshot plus the panel size if a device is attached.
    Connected { state: Box<CompState>, panel: Option<EyeSize> },
    Cmd(Box<CompositorCmd>),
    Disconnected,
    /// A call we made failed (shown in the log).
    Failed { method: String, message: String },
}

#[derive(Clone)]
pub struct ClientHandle {
    tx: mpsc::UnboundedSender<(String, Value)>,
}

impl ClientHandle {
    /// Fire-and-forget RPC.
    pub fn call(&self, method: &str, params: Value) {
        let _ = self.tx.send((method.to_string(), params));
    }
}

pub fn token_path() -> PathBuf {
    std::env::var_os("GLASSES_TOKEN_FILE").map(PathBuf::from).unwrap_or_else(|| glassesd::config::default_config_dir().join("token"))
}

/// Parse a `compositor` notification's params into a command.
pub fn parse_cmd(params: &Value) -> Option<CompositorCmd> {
    serde_json::from_value(params.clone()).ok()
}

/// Pull the panel size out of a `get_status` result.
pub fn panel_from_status(status: &Value) -> Option<EyeSize> {
    let d = status.get("device")?;
    Some(EyeSize { w: d.get("panel_w")?.as_u64()? as u32, h: d.get("panel_h")?.as_u64()? as u32 })
}

pub fn spawn(port: u16, token_file: PathBuf, orient: crate::anchor::OrientCell, on_event: impl Fn(ClientEvent) + Send + 'static) -> ClientHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
        rt.block_on(run(port, token_file, rx, orient, on_event));
    });
    ClientHandle { tx }
}

async fn run(port: u16, token_file: PathBuf, mut rx: mpsc::UnboundedReceiver<(String, Value)>, orient: crate::anchor::OrientCell, on_event: impl Fn(ClientEvent)) {
    let mut announced_missing = false;
    loop {
        let token = match std::fs::read_to_string(&token_file) {
            Ok(t) => t.trim().to_string(),
            Err(e) => {
                if !announced_missing {
                    tracing::warn!("cannot read API token {}: {e} (is glassesd running?)", token_file.display());
                    announced_missing = true;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let mut req = format!("ws://127.0.0.1:{port}/").into_client_request().expect("valid url");
        req.headers_mut().insert("authorization", format!("Bearer {token}").parse().expect("token is header-safe"));
        let ws = match tokio_tungstenite::connect_async(req).await {
            Ok((ws, _)) => ws,
            Err(e) => {
                tracing::debug!("daemon not reachable yet: {e}");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        announced_missing = false;
        let (mut tx, mut rd) = ws.split();
        let _ = tx.send(Message::Text(json!({"jsonrpc":"2.0","id":1,"method":"get_compositor_state"}).to_string())).await;
        let _ = tx.send(Message::Text(json!({"jsonrpc":"2.0","id":2,"method":"get_status"}).to_string())).await;
        // the high-rate orientation stream goes straight into a shared cell read at draw time,
        // not through the window's event queue (the newest sample must win, with no queueing)
        let _ = tx.send(Message::Text(json!({"jsonrpc":"2.0","id":3,"method":"subscribe_orientation"}).to_string())).await;
        orient.clear();
        let (mut state, mut panel, mut got_state, mut got_status) = (None, None, false, false);
        let mut next_id = 10u64;
        let mut pending: std::collections::HashMap<u64, String> = Default::default();
        loop {
            tokio::select! {
                msg = rd.next() => {
                    let Some(Ok(Message::Text(t))) = msg else {
                        if matches!(msg, Some(Ok(_))) { continue }
                        break
                    };
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    if v["method"] == "orientation" {
                        if let (Some(q), Some(t)) = (v["params"]["q"].as_array(), v["params"]["t_us"].as_u64()) {
                            let f = |i: usize| q.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32;
                            orient.push(glassesd::imu::Quat { w: f(0), x: f(1), y: f(2), z: f(3) }, t);
                        }
                    } else if v["method"] == "compositor" {
                        if let Some(c) = parse_cmd(&v["params"]) {
                            // keep the snapshot we are about to send current
                            on_event(ClientEvent::Cmd(Box::new(c)));
                        }
                    } else if let Some(id) = v["id"].as_u64() {
                        match id {
                            1 => { state = serde_json::from_value::<CompState>(v["result"].clone()).ok().map(Box::new); got_state = true; }
                            2 => { panel = panel_from_status(&v["result"]); got_status = true; }
                            _ => if let Some(e) = v.get("error") {
                                on_event(ClientEvent::Failed { method: pending.remove(&id).unwrap_or_default(), message: e["message"].as_str().unwrap_or("error").to_string() });
                            } else { pending.remove(&id); },
                        }
                        if got_state && got_status {
                            if let Some(s) = state.take() { on_event(ClientEvent::Connected { state: s, panel }); }
                            got_state = false; got_status = false;
                        }
                    }
                }
                call = rx.recv() => {
                    let Some((method, params)) = call else { return };
                    let id = next_id; next_id += 1;
                    pending.insert(id, method.clone());
                    if tx.send(Message::Text(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string())).await.is_err() { break }
                }
            }
        }
        on_event(ClientEvent::Disconnected);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassesd::mode::RendererPath;
    use glassesd::pattern::Pattern;

    #[test]
    fn parses_every_notification_shape_the_daemon_sends() {
        let c = parse_cmd(&json!({"cmd":"pattern","pattern":"text"})).unwrap();
        assert!(matches!(c, CompositorCmd::Pattern { pattern: Some(Pattern::Text) }));
        let c = parse_cmd(&json!({"cmd":"pattern","pattern":null})).unwrap();
        assert!(matches!(c, CompositorCmd::Pattern { pattern: None }));
        let c = parse_cmd(&json!({"cmd":"offsets","offsets":{"left_x":1,"left_y":2,"right_x":3,"right_y":4},"software":true})).unwrap();
        assert!(matches!(c, CompositorCmd::Offsets { software: true, .. }));
        let c = parse_cmd(&json!({"cmd":"renderer","path":"passthrough"})).unwrap();
        assert!(matches!(c, CompositorCmd::Renderer { path: RendererPath::Passthrough }));
        let c = parse_cmd(&json!({"cmd":"output_sbs","sbs":false})).unwrap();
        assert!(matches!(c, CompositorCmd::OutputSbs { sbs: false }));
        let c = parse_cmd(&json!({"cmd":"calibration","view":{"offsets":{"left_x":0,"left_y":0,"right_x":0,"right_y":0},"eye":"left","vertical_axis":true,"vertical_ok":true,"vertical_error_px":0}})).unwrap();
        assert!(matches!(c, CompositorCmd::Calibration { view: Some(_) }));
        assert!(parse_cmd(&json!({"cmd":"nope"})).is_none());
    }

    #[test]
    fn panel_size_comes_from_status() {
        assert_eq!(panel_from_status(&json!({"device":{"panel_w":1920,"panel_h":1200}})), Some(EyeSize { w: 1920, h: 1200 }));
        assert_eq!(panel_from_status(&json!({"device":null})), None);
        assert_eq!(panel_from_status(&json!({})), None);
    }

    #[test]
    fn a_real_daemon_snapshot_deserialises() {
        // the shape of get_compositor_state
        let v = json!({"renderer":"compositor","offsets":{"left_x":3,"left_y":-2,"right_x":1,"right_y":4},"software_offsets":true,"output_sbs":true,"pattern":"crosshair","calibration":null,
            "layout":{"monitors":[{"source":"display:0","yaw_deg":0.0,"width_deg":30.0,"scale":"one_to_one","pan_x":0,"pan_y":0}],"overlay_disparity_px":2,"preset":"single"},
            "focus":0,"fov_h_deg":38.7,"fov_source":"preset production (derived target, not measured)","overlay":{"cards":[],"toasts":[],"focus":null}});
        let s: CompState = serde_json::from_value(v).unwrap();
        assert_eq!(s.pattern, Some(Pattern::Crosshair));
        assert_eq!(s.offsets.left_x, 3);
        assert_eq!(s.layout.monitors[0].source, glassesd::worklayout::SourceSpec::Display(0));
        assert_eq!(s.fov_h_deg, 38.7);
    }
}
