//! glasses-calibrate: per-eye alignment from the terminal.
//!
//!   glasses-calibrate                 interactive session (type `help`)
//!   glasses-calibrate --set lx,ly,rx,ry   set and save offsets directly (no session)
//!   glasses-calibrate --show          print the current offsets and vertical error
//! Env: GLASSES_PORT (47810), GLASSES_TOKEN_FILE.

use glasses_calibrate::{connect, describe, parse, Client, Command, HELP};
use std::io::{BufRead, Write};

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

#[tokio::main]
async fn main() {
    if glasses_proto::early_exit("glasses-calibrate", "glasses-calibrate   interactive per-eye alignment through a running glassesd.\n\n  --version, -V   print the version and exit\n  --help, -h      this text") {
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tp = token_path();
    let token = std::fs::read_to_string(&tp).unwrap_or_else(|e| {
        eprintln!("cannot read API token at {}: {e} (is glassesd running?)", tp.display());
        std::process::exit(1)
    });
    let port: u16 = std::env::var("GLASSES_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(47810);
    let ws = connect(port, token.trim()).await.unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    let mut c = Client::new(ws);
    let mut out = std::io::stdout();
    let die = |e: String| -> ! {
        eprintln!("error: {e}");
        std::process::exit(1)
    };
    match args.first().map(String::as_str) {
        Some("--show") => {
            let st = c.call("get_status", serde_json::json!({})).await.unwrap_or_else(|e| die(e));
            println!("{}", describe(&st["calibration"]["offsets"]));
        }
        Some("--set") => {
            let v: Vec<i16> = args.get(1).map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default();
            if v.len() != 4 {
                eprintln!("usage: glasses-calibrate --set lx,ly,rx,ry");
                std::process::exit(2);
            }
            let r = c.call("set_eye_offsets", serde_json::json!({"left_x": v[0], "left_y": v[1], "right_x": v[2], "right_y": v[3], "save": true})).await.unwrap_or_else(|e| die(e));
            println!("{}\nsaved (generation {})", describe(&r["offsets"]), r["generation"]);
        }
        Some("-h") | Some("--help") => println!("{HELP}"),
        _ => {
            c.start(&mut out).await.unwrap_or_else(|e| die(e));
            println!("{HELP}");
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                match parse(&line) {
                    Ok(None) => {}
                    Ok(Some(cmd)) => match c.run(cmd.clone(), &mut out).await {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(e) => eprintln!("error: {e}"),
                    },
                    Err(e) => eprintln!("{e}"),
                }
                out.flush().ok();
            }
            let _ = Command::Quit;
        }
    }
}
