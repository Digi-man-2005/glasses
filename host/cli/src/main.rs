//! glassesctl: command-line client for glassesd's local API.
//!
//!   glassesctl status | mode <off|work|game> | dim <0-100> | brightness <0-100>
//!   glassesctl video <auto|2d|sbs> [--force] | card <title> [body] [--ttl ms] | notify <text>
//!   glassesctl clear | recentre | anchor <on|off> | calibrate | raw <method> [json]
//!   glassesctl watch            (print events)
//! Env: GLASSES_PORT (47810), GLASSES_TOKEN_FILE (per-user config dir `token`).

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

fn token_path() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("GLASSES_TOKEN_FILE") {
        return p.into();
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/glasses/token")
    } else if cfg!(target_os = "windows") {
        std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("glasses/token")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| home.join(".config")).join("glasses/token")
    }
}

fn pct(s: &str) -> Result<u16, String> {
    let v: f32 = s.parse().map_err(|_| format!("not a number: {s}"))?;
    if !(0.0..=100.0).contains(&v) {
        return Err("percentage must be 0-100".into());
    }
    Ok((v * 10.0).round() as u16)
}

fn build(args: &[String]) -> Result<Option<(String, Value)>, String> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    Ok(Some(match a.as_slice() {
        ["status"] => ("get_status".into(), json!({})),
        ["mode", m @ ("off" | "work" | "game")] => ("set_mode".into(), json!({"mode": m})),
        ["dim", v] => ("set_dimming".into(), json!({"permille": pct(v)?})),
        ["brightness", v] => ("set_brightness".into(), json!({"permille": pct(v)?})),
        ["video", f @ ("auto" | "2d" | "sbs")] => ("set_video_format".into(), json!({"format": if *f == "2d" { "two_d" } else { f }})),
        ["video", f @ ("auto" | "2d" | "sbs"), "--force"] => ("set_video_format".into(), json!({"format": if *f == "2d" { "two_d" } else { f }, "force": true})),
        ["notify", t] => ("notify".into(), json!({"text": t})),
        ["clear"] => ("clear_overlay".into(), json!({})),
        ["recentre"] => ("recentre".into(), json!({})),
        ["anchor", s @ ("on" | "off")] => ("set_anchor".into(), json!({"enabled": *s == "on"})),
        ["calibrate"] => ("start_calibration".into(), json!({})),
        ["card", rest @ ..] if !rest.is_empty() => {
            let mut ttl = None;
            let mut pos = vec![];
            let mut it = rest.iter();
            while let Some(x) = it.next() {
                if *x == "--ttl" {
                    ttl = Some(it.next().ok_or("--ttl needs a value")?.parse::<u64>().map_err(|_| "bad --ttl")?);
                } else {
                    pos.push(*x);
                }
            }
            let mut p = json!({"title": pos[0], "body": pos.get(1).copied().unwrap_or("")});
            if let Some(t) = ttl {
                p["ttl_ms"] = json!(t);
            }
            ("show_card".into(), p)
        }
        ["raw", m] => (m.to_string(), json!({})),
        ["raw", m, p] => (m.to_string(), serde_json::from_str(p).map_err(|e| format!("bad json: {e}"))?),
        ["watch"] => return Ok(None),
        _ => return Err("usage: glassesctl status|mode|dim|brightness|video|card|notify|clear|recentre|anchor|calibrate|raw|watch (see source header)".into()),
    }))
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let call = match build(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let tp = token_path();
    let token = match std::fs::read_to_string(&tp) {
        Ok(t) => t.trim().to_string(),
        Err(e) => {
            eprintln!("cannot read API token at {}: {e}\n(is glassesd running? it creates the token on first start)", tp.display());
            std::process::exit(1);
        }
    };
    let port = std::env::var("GLASSES_PORT").unwrap_or_else(|_| "47810".into());
    let req = format!("ws://127.0.0.1:{port}/?token={token}").into_client_request().unwrap();
    let (mut ws, _) = match tokio_tungstenite::connect_async(req).await {
        Ok(x) => x,
        Err(e) => {
            eprintln!("cannot connect to glassesd on 127.0.0.1:{port}: {e}");
            std::process::exit(1);
        }
    };
    let Some((method, params)) = call else {
        while let Some(Ok(m)) = ws.next().await {
            if let Message::Text(t) = m {
                println!("{t}");
            }
        }
        return;
    };
    ws.send(Message::Text(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string())).await.unwrap();
    while let Some(Ok(m)) = ws.next().await {
        let Message::Text(t) = m else { continue };
        let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
        if v["id"] == 1 {
            if let Some(e) = v.get("error") {
                eprintln!("error {}: {}", e["code"], e["message"].as_str().unwrap_or(""));
                std::process::exit(1);
            }
            println!("{}", serde_json::to_string_pretty(&v["result"]).unwrap());
            return;
        }
    }
    eprintln!("connection closed before a reply");
    std::process::exit(1);
}
