//! glassesctl: command-line client for glassesd's local API.
//!
//!   glassesctl status | mode <off|work|game> | dim <0-100> | brightness <0-100>
//!   glassesctl video <auto|2d|sbs> [--force] | card <title> [body] [--ttl ms] | notify <text>
//!   glassesctl pattern <crosshair|vertical|colorbars|text|checker|black|pacing|off>
//!   glassesctl offset <left|right> <x> <y> [--no-save]    (pixels; saved to device+host unless --no-save)
//!   glassesctl offset all <lx> <ly> <rx> <ry> [--no-save]
//!   glassesctl layout <single|two|three|next|previous>   | focus <monitor>
//!   glassesctl source <monitor> <none|display:N|window:TEXT>   | scale <fit|1:1> [monitor]
//!   glassesctl pan <monitor> <dx> <dy>   | sources   (what can be captured, and what is)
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
    if let Some(d) = std::env::var_os("GLASSES_CONFIG_DIR") {
        return std::path::PathBuf::from(d).join("token");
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

/// A command that needs the current offsets first (changes one eye, keeps the other).
struct OffsetCmd {
    eye: Option<&'static str>,
    vals: Vec<i16>,
    save: bool,
}

fn parse_offset(args: &[String]) -> Result<Option<OffsetCmd>, String> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    if a.first() != Some(&"offset") {
        return Ok(None);
    }
    let save = !a.contains(&"--no-save");
    let rest: Vec<&str> = a[1..].iter().copied().filter(|x| *x != "--no-save").collect();
    let num = |s: &str| s.parse::<i16>().map_err(|_| format!("not an integer pixel value: {s}"));
    match rest.as_slice() {
        [e @ ("left" | "right"), x, y] => Ok(Some(OffsetCmd { eye: Some(if *e == "left" { "left" } else { "right" }), vals: vec![num(x)?, num(y)?], save })),
        ["all", lx, ly, rx, ry] => Ok(Some(OffsetCmd { eye: None, vals: vec![num(lx)?, num(ly)?, num(rx)?, num(ry)?], save })),
        _ => Err("usage: glassesctl offset <left|right> <x> <y> [--no-save]  |  offset all <lx> <ly> <rx> <ry> [--no-save]".into()),
    }
}

fn build(args: &[String]) -> Result<Option<(String, Value)>, String> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    Ok(Some(match a.as_slice() {
        ["status"] => ("get_status".into(), json!({})),
        ["layout", "next"] => ("next_layout".into(), json!({})),
        ["layout", "previous"] => ("previous_layout".into(), json!({})),
        ["layout", p @ ("single" | "two" | "three")] => ("set_work_layout".into(), json!({"preset": p})),
        ["focus", s @ ("on" | "off")] => ("set_focus_mode".into(), json!({"enabled": *s == "on"})),
        ["focus", "toggle"] => ("toggle_focus_mode".into(), json!({})),
        ["focus", m] => ("set_focus".into(), json!({"monitor": m.parse::<usize>().map_err(|_| "monitor must be a number")?})),
        ["source", m, spec] => ("set_source".into(), json!({"monitor": m.parse::<usize>().map_err(|_| "monitor must be a number")?, "source": spec})),
        ["scale", mode @ ("fit" | "1:1")] => ("set_scale_mode".into(), json!({"mode": if *mode == "1:1" { "one_to_one" } else { "fit" }})),
        ["scale", mode @ ("fit" | "1:1"), m] => ("set_scale_mode".into(), json!({"mode": if *mode == "1:1" { "one_to_one" } else { "fit" }, "monitor": m.parse::<usize>().map_err(|_| "monitor must be a number")?})),
        ["pan", m, dx, dy] => ("pan_monitor".into(), json!({"monitor": m.parse::<usize>().map_err(|_| "monitor must be a number")?, "dx": dx.parse::<i32>().map_err(|_| "dx must be an integer")?, "dy": dy.parse::<i32>().map_err(|_| "dy must be an integer")?})),
        ["burn-in"] => ("get_burn_in".into(), json!({})),
        ["thermal"] => ("get_thermal".into(), json!({})),
        ["ring"] => ("get_ring".into(), json!({})),
        ["ring", "pair"] => ("ring_pairing".into(), json!({"open": true})),
        ["ring", "stop"] => ("ring_pairing".into(), json!({"open": false})),
        ["ring", "forget"] => ("forget_ring".into(), json!({})),
        ["ring", "learn", t @ ("button" | "swipe_up" | "swipe_down" | "cancel")] => ("ring_learn".into(), json!({"target": t})),
        ["ring", "hid"] => ("get_hid_map".into(), json!({})),
        ["ring", "hid", "clear"] => ("clear_hid_map".into(), json!({})),
        ["ring", "map"] => ("get_ring_mapping".into(), json!({})),
        ["ring", "map", k, a] => {
            let kinds = ["tap", "double_tap", "long_press", "swipe_next", "swipe_prev", "long_release", "press_down", "press_up"];
            let actions = ["none", "cycle_dimming", "toggle_video", "brightness_up", "brightness_down", "sleep_wake"];
            let kind = kinds.iter().position(|n| n == k).ok_or("kind: tap double_tap long_press swipe_next swipe_prev long_release press_down press_up")?;
            let action = actions.iter().position(|n| n == a).ok_or("action: none cycle_dimming toggle_video brightness_up brightness_down sleep_wake")?;
            ("set_ring_mapping".into(), json!({"kind": kind, "action": action}))
        }
        ["display"] => ("get_displays".into(), json!({})),
        ["display", "restore"] => ("restore_display".into(), json!({})),
        ["sources"] => ("get_status".into(), json!({"__select": "capture"})),
        ["pattern", name] => ("set_pattern".into(), json!({"name": name})),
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
            let mut id: Option<String> = None;
            let mut pos = vec![];
            let mut it = rest.iter();
            while let Some(x) = it.next() {
                if *x == "--id" {
                    id = Some(it.next().ok_or("--id needs a value")?.to_string());
                } else if *x == "--ttl" {
                    ttl = Some(it.next().ok_or("--ttl needs a value")?.parse::<u64>().map_err(|_| "bad --ttl")?);
                } else {
                    pos.push(*x);
                }
            }
            let mut p = json!({"title": pos[0], "body": pos.get(1).copied().unwrap_or("")});
            if let Some(t) = ttl {
                p["ttl_ms"] = json!(t);
            }
            if let Some(i) = id {
                p["id"] = json!(i); // same id = update in place
            }
            ("show_card".into(), p)
        }
        ["raw", m] => (m.to_string(), json!({})),
        ["raw", m, p] => (m.to_string(), serde_json::from_str(p).map_err(|e| format!("bad json: {e}"))?),
        ["watch"] => return Ok(None),
        _ => return Err("usage: glassesctl status|display|thermal|focus|burn-in|ring|mode|dim|brightness|video|card|notify|clear|recentre|anchor|calibrate|raw|watch (see source header)".into()),
    }))
}

#[tokio::main]
async fn main() {
    if glasses_proto::early_exit("glassesctl", "glassesctl <command>   control glassesd (status, mode, dim, ring, thermal, ...). See docs/cli.md.\n\n  --version, -V   print the version and exit\n  --help, -h      this text\n\nEnvironment: GLASSES_PORT (default 47810), GLASSES_TOKEN_FILE or GLASSES_CONFIG_DIR (where the API token is).") {
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let offset = match parse_offset(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let call = if offset.is_some() { Ok(Some(("get_status".to_string(), json!({})))) } else { build(&args) };
    let call = match call {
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
    let mut req = format!("ws://127.0.0.1:{port}/").into_client_request().unwrap();
    req.headers_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut ws, _) = match tokio_tungstenite::connect_async(req).await {
        Ok(x) => x,
        Err(e) => {
            eprintln!("cannot connect to glassesd on 127.0.0.1:{port}: {e}");
            std::process::exit(1);
        }
    };
    if let Some(off) = offset {
        // read current offsets, change what was asked, write them back
        ws.send(Message::Text(json!({"jsonrpc": "2.0", "id": 1, "method": "get_status"}).to_string())).await.unwrap();
        let mut cur = json!({"left_x":0,"left_y":0,"right_x":0,"right_y":0});
        while let Some(Ok(m)) = ws.next().await {
            let Message::Text(t) = m else { continue };
            let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
            if v["id"] == 1 {
                cur = v["result"]["calibration"]["offsets"].clone();
                break;
            }
        }
        match off.eye {
            Some("left") => {
                cur["left_x"] = json!(off.vals[0]);
                cur["left_y"] = json!(off.vals[1]);
            }
            Some(_) => {
                cur["right_x"] = json!(off.vals[0]);
                cur["right_y"] = json!(off.vals[1]);
            }
            None => {
                cur = json!({"left_x": off.vals[0], "left_y": off.vals[1], "right_x": off.vals[2], "right_y": off.vals[3]});
            }
        }
        cur["save"] = json!(off.save);
        ws.send(Message::Text(json!({"jsonrpc": "2.0", "id": 2, "method": "set_eye_offsets", "params": cur}).to_string())).await.unwrap();
        while let Some(Ok(m)) = ws.next().await {
            let Message::Text(t) = m else { continue };
            let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
            if v["id"] == 2 {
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
    let Some((method, params)) = call else {
        while let Some(Ok(m)) = ws.next().await {
            if let Message::Text(t) = m {
                println!("{t}");
            }
        }
        return;
    };
    // `__select` is a client-side hint: print only that field of the result (e.g. `sources`)
    let mut params = params;
    let select = params.get("__select").and_then(|v| v.as_str()).map(str::to_string);
    if let Some(o) = params.as_object_mut() {
        o.remove("__select");
    }
    ws.send(Message::Text(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string())).await.unwrap();
    while let Some(Ok(m)) = ws.next().await {
        let Message::Text(t) = m else { continue };
        let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
        if v["id"] == 1 {
            if let Some(e) = v.get("error") {
                eprintln!("error {}: {}", e["code"], e["message"].as_str().unwrap_or(""));
                std::process::exit(1);
            }
            let shown = match &select {
                Some(k) => v["result"][k.as_str()].clone(),
                None => v["result"].clone(),
            };
            println!("{}", serde_json::to_string_pretty(&shown).unwrap());
            return;
        }
    }
    eprintln!("connection closed before a reply");
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(s: &str) -> Result<Option<(String, Value)>, String> {
        build(&s.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn focus_mode_and_focus_monitor_do_not_shadow_each_other() {
        assert_eq!(b("focus on").unwrap().unwrap(), ("set_focus_mode".into(), json!({"enabled": true})));
        assert_eq!(b("focus off").unwrap().unwrap(), ("set_focus_mode".into(), json!({"enabled": false})));
        assert_eq!(b("focus toggle").unwrap().unwrap().0, "toggle_focus_mode");
        assert_eq!(b("focus 1").unwrap().unwrap(), ("set_focus".into(), json!({"monitor": 1})));
        assert!(b("focus banana").is_err());
    }

    #[test]
    fn the_newer_commands_map_to_their_methods() {
        for (cmd, method) in [("thermal", "get_thermal"), ("burn-in", "get_burn_in"), ("ring", "get_ring"), ("ring pair", "ring_pairing"), ("ring forget", "forget_ring"), ("ring hid", "get_hid_map"), ("display", "get_displays"), ("display restore", "restore_display")] {
            assert_eq!(b(cmd).unwrap().unwrap().0, method, "{cmd}");
        }
        assert_eq!(b("ring map tap sleep_wake").unwrap().unwrap(), ("set_ring_mapping".into(), json!({"kind": 0, "action": 5})));
        assert!(b("ring map nope sleep_wake").is_err());
        assert_eq!(b("ring learn swipe_up").unwrap().unwrap(), ("ring_learn".into(), json!({"target": "swipe_up"})));
    }
}
