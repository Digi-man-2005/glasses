//! Per-eye alignment tool. Drives glassesd's calibration session over the local API, so
//! the same session also works from the compositor window (arrow keys) and the ring.
//! Fusing check: vertical error is what causes headaches fastest, so it is shown and
//! gated: `save` warns unless the two eyes' vertical offsets agree to within 1 px.

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::io::Write;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

pub type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Nudge a specific eye.
    Nudge { eye: &'static str, dx: i16, dy: i16 },
    /// Nudge whichever eye the session currently has selected.
    NudgeCurrent { dx: i16, dy: i16 },
    SwitchEye,
    ToggleAxis,
    Save,
    Cancel,
    Show,
    Help,
    Quit,
}

pub const HELP: &str = "\
commands:
  l <dx> <dy>     move the LEFT eye image by dx,dy pixels (+x right, +y down)
  r <dx> <dy>     move the RIGHT eye image
  n <dx> <dy>     move the currently selected eye
  eye             switch the selected eye (yellow crosshair in the glasses)
  v               toggle the dedicated vertical-alignment check
  show            print the current offsets
  save            save to the device and the host
  cancel          restore the offsets from before and quit
  quit            leave the session open and exit
tip: lines of one command per line; with the compositor running you can also use the arrow keys in its window.";

pub fn parse(line: &str) -> Result<Option<Command>, String> {
    let w: Vec<&str> = line.split_whitespace().collect();
    let num = |s: &str| s.parse::<i16>().map_err(|_| format!("not an integer pixel value: {s}"));
    Ok(Some(match w.as_slice() {
        [] => return Ok(None),
        ["l", x, y] => Command::Nudge { eye: "left", dx: num(x)?, dy: num(y)? },
        ["r", x, y] => Command::Nudge { eye: "right", dx: num(x)?, dy: num(y)? },
        ["n", x, y] => Command::NudgeCurrent { dx: num(x)?, dy: num(y)? },
        ["eye"] => Command::SwitchEye,
        ["v"] | ["axis"] => Command::ToggleAxis,
        ["save"] => Command::Save,
        ["cancel"] => Command::Cancel,
        ["show"] => Command::Show,
        ["help"] | ["?"] => Command::Help,
        ["quit"] | ["exit"] => Command::Quit,
        _ => return Err(format!("unknown command {line:?} (type help)")),
    }))
}

/// Vertical alignment verdict from the two eyes' vertical offsets.
pub fn vertical_verdict(left_y: i64, right_y: i64) -> (i64, bool) {
    let err = left_y - right_y;
    (err, err.abs() <= 1)
}

pub fn describe(offsets: &Value) -> String {
    let g = |k: &str| offsets[k].as_i64().unwrap_or(0);
    let (err, ok) = vertical_verdict(g("left_y"), g("right_y"));
    format!("left ({:+},{:+})  right ({:+},{:+})  vertical error {} px: {}", g("left_x"), g("left_y"), g("right_x"), g("right_y"), err, if ok { "OK" } else { "TOO LARGE (will cause eye strain)" })
}

pub async fn connect(port: u16, token: &str) -> Result<Ws, String> {
    let mut req = format!("ws://127.0.0.1:{port}/").into_client_request().map_err(|e| e.to_string())?;
    req.headers_mut().insert("authorization", format!("Bearer {token}").parse().map_err(|_| "the token is not header-safe".to_string())?);
    tokio_tungstenite::connect_async(req).await.map(|(w, _)| w).map_err(|e| format!("cannot connect to glassesd on 127.0.0.1:{port}: {e}"))
}

pub struct Client {
    ws: Ws,
    next: u64,
    /// Latest working offsets and selected eye, learned from `compositor` notifications.
    pub offsets: Value,
    pub eye: String,
}

impl Client {
    pub fn new(ws: Ws) -> Client {
        Client { ws, next: 1, offsets: json!({"left_x":0,"left_y":0,"right_x":0,"right_y":0}), eye: "left".into() }
    }

    fn observe(&mut self, v: &Value) {
        if v["method"] == "compositor" && v["params"]["cmd"] == "calibration" {
            let view = &v["params"]["view"];
            if view.is_object() {
                self.offsets = view["offsets"].clone();
                self.eye = view["eye"].as_str().unwrap_or("left").to_string();
            }
        }
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        self.ws.send(Message::Text(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string())).await.map_err(|e| e.to_string())?;
        loop {
            let Some(m) = self.ws.next().await else { return Err("connection closed".into()) };
            let Message::Text(t) = m.map_err(|e| e.to_string())? else { continue };
            let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
            if v["id"] == id {
                return match v.get("error") {
                    Some(e) => Err(e["message"].as_str().unwrap_or("error").to_string()),
                    None => Ok(v["result"].clone()),
                };
            }
            self.observe(&v);
        }
    }

    /// Make sure the glasses are in a mode where calibration is possible, then start.
    pub async fn start(&mut self, out: &mut impl Write) -> Result<(), String> {
        let st = self.call("get_status", json!({})).await?;
        if st["connected"] != true {
            return Err("no glasses connected".into());
        }
        if st["mode"] == "off" {
            writeln!(out, "glasses are OFF: switching to WORK for the calibration").ok();
            self.call("set_mode", json!({"mode": "work"})).await?;
        }
        let cur = st["calibration"]["offsets"].clone();
        if cur.is_object() {
            self.offsets = cur;
        }
        self.call("start_calibration", json!({})).await?;
        writeln!(out, "calibration started. {}", describe(&self.offsets)).ok();
        Ok(())
    }

    /// Execute one command. Returns false when the session should end.
    pub async fn run(&mut self, c: Command, out: &mut impl Write) -> Result<bool, String> {
        match c {
            Command::Help => {
                writeln!(out, "{HELP}").ok();
            }
            Command::Quit => return Ok(false),
            Command::Show => {
                writeln!(out, "{}", describe(&self.offsets)).ok();
            }
            Command::Nudge { eye, dx, dy } => {
                let r = self.call("calibration_nudge", json!({"eye": eye, "dx": dx, "dy": dy})).await?;
                self.offsets = r["offsets"].clone();
                writeln!(out, "{}", describe(&self.offsets)).ok();
            }
            Command::NudgeCurrent { dx, dy } => {
                let eye = if self.eye == "right" { "right" } else { "left" };
                let r = self.call("calibration_nudge", json!({"eye": eye, "dx": dx, "dy": dy})).await?;
                self.offsets = r["offsets"].clone();
                writeln!(out, "{}", describe(&self.offsets)).ok();
            }
            Command::SwitchEye => {
                self.call("calibration_control", json!({"action": "switch_eye"})).await?;
                self.eye = if self.eye == "right" { "left".into() } else { "right".into() };
                writeln!(out, "now moving the {} eye", self.eye).ok();
            }
            Command::ToggleAxis => {
                self.call("calibration_control", json!({"action": "toggle_axis"})).await?;
                writeln!(out, "toggled the vertical-alignment check").ok();
            }
            Command::Save => {
                let g = |k: &str| self.offsets[k].as_i64().unwrap_or(0);
                let (err, ok) = vertical_verdict(g("left_y"), g("right_y"));
                if !ok {
                    writeln!(out, "warning: vertical error is {err} px; saving anyway, but re-check it with `v`").ok();
                }
                let r = self.call("finish_calibration", json!({"save": true})).await?;
                writeln!(out, "saved to device and host (generation {})", r["generation"]).ok();
                return Ok(false);
            }
            Command::Cancel => {
                self.call("finish_calibration", json!({"save": false})).await?;
                writeln!(out, "cancelled: offsets restored").ok();
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        assert_eq!(parse("l 3 -2").unwrap(), Some(Command::Nudge { eye: "left", dx: 3, dy: -2 }));
        assert_eq!(parse("  r  0   5 ").unwrap(), Some(Command::Nudge { eye: "right", dx: 0, dy: 5 }));
        assert_eq!(parse("n 1 1").unwrap(), Some(Command::NudgeCurrent { dx: 1, dy: 1 }));
        assert_eq!(parse("v").unwrap(), Some(Command::ToggleAxis));
        assert_eq!(parse("eye").unwrap(), Some(Command::SwitchEye));
        assert_eq!(parse("save").unwrap(), Some(Command::Save));
        assert_eq!(parse("").unwrap(), None);
        assert!(parse("l x 1").is_err());
        assert!(parse("l 1").is_err());
        assert!(parse("fly").is_err());
        assert!(parse("l 99999 0").is_err());
    }

    #[test]
    fn vertical_verdict_tolerates_one_pixel() {
        assert_eq!(vertical_verdict(2, 2), (0, true));
        assert_eq!(vertical_verdict(3, 2), (1, true));
        assert_eq!(vertical_verdict(2, 3), (-1, true));
        assert_eq!(vertical_verdict(4, 2), (2, false));
        assert_eq!(vertical_verdict(-5, 5), (-10, false));
    }

    #[test]
    fn describe_flags_a_bad_vertical_error() {
        let ok = describe(&json!({"left_x":1,"left_y":2,"right_x":-1,"right_y":2}));
        assert!(ok.contains("OK") && ok.contains("(+1,+2)"));
        let bad = describe(&json!({"left_x":0,"left_y":6,"right_x":0,"right_y":0}));
        assert!(bad.contains("TOO LARGE") && bad.contains("6 px"));
    }
}
