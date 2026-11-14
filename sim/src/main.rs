//! glasses-sim: mock device with a tiny console.
//!   ring tap|double|long|next|prev   button click|double|long   temp <C>
//!   video none|2d|sbs   lease-expire   unplug   status   quit
use glasses_proto::*;
use glasses_sim::{spawn, ModelConfig};
use tokio::io::{AsyncBufReadExt, BufReader};

const HELP: &str = "glasses-sim [--port N]   mock glasses on 127.0.0.1 (default port 47800) with a tiny console (type `help`).\n\n  --version, -V   print the version and exit\n  --help, -h      this text";

#[tokio::main]
async fn main() {
    if glasses_proto::early_exit("glasses-sim", HELP) {
        return;
    }
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env().add_directive("info".parse().unwrap())).init();
    let port: u16 = std::env::args().skip_while(|a| a != "--port").nth(1).and_then(|p| p.parse().ok()).unwrap_or(47800);
    let h = match spawn(port, ModelConfig::default()).await {
        Ok(h) => h,
        Err(e) => {
            eprintln!("cannot bind 127.0.0.1:{port}: {e}");
            std::process::exit(1);
        }
    };
    println!("sim ready on {} — type 'help'", h.addr);
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["ring", k] => match *k {
                "tap" => h.ring(RingKind::Tap),
                "double" => h.ring(RingKind::DoubleTap),
                "long" => h.ring(RingKind::LongPress),
                "next" => h.ring(RingKind::SwipeNext),
                "prev" => h.ring(RingKind::SwipePrev),
                "down" => h.ring(RingKind::PressDown),
                "up" => h.ring(RingKind::PressUp),
                "release" => h.ring(RingKind::LongRelease),
                _ => println!("unknown ring kind"),
            },
            ["button", a] => match *a {
                "click" => h.button(ButtonAction::Click),
                "double" => h.button(ButtonAction::Double),
                "long" => h.button(ButtonAction::Long),
                _ => println!("unknown button action"),
            },
            ["temp", t] => match t.parse::<f32>() {
                Ok(t) => h.with_model(|m| { m.handle(0, Request::SimSetTemp((t * 10.0) as i16)); }),
                Err(_) => println!("bad temperature"),
            },
            ["video", v] => {
                let (d, w, hh, hz) = match *v {
                    "2d" => (Detected::TwoD, 1920, 1080, 60),
                    "sbs" => (Detected::Sbs, 3840, 1080, 90),
                    _ => (Detected::None, 0, 0, 0),
                };
                h.with_model(|m| { m.handle(0, Request::SimSetVideo { detected: d, width: w, height: hh, hz }); });
            }
            ["ringlink", "peer", a, rest @ ..] => {
                let name = rest.join(" ");
                match *a {
                    "disconnect" => h.ring_peer(0, &name),
                    "connect" => h.ring_peer(1, &name),
                    "pair" => h.ring_peer(2, &name),
                    "authfail" => h.ring_peer(3, &name),
                    "incompat" => h.ring_peer(4, &name),
                    _ => println!("ringlink peer <connect|disconnect|pair NAME|authfail|incompat>"),
                }
            }
            ["ringlink", "gesture", g] => {
                if !h.ring_gesture(g) {
                    println!("ringlink gesture <press|double|long|swipe_up|swipe_down>")
                }
            }
            ["lease-expire"] => h.with_model(|m| { m.handle(0, Request::SimLeaseExpire); }),
            ["unplug"] => h.disconnect_clients(),
            ["status"] => h.with_model(|m| println!("mode={:?} dim={} bright={} panel={} video={:?}/{:?} hosted={}", m.mode(), m.dimming(), m.applied_brightness(), m.panel_on(), m.video_setting(), m.video_detected(), m.host_owned())),
            ["quit"] => break,
            _ => println!("commands: ring <tap|double|long|next|prev|down|up|release>, ringlink peer <connect|disconnect|pair NAME|authfail|incompat>, ringlink gesture <press|double|long|swipe_up|swipe_down>, button <click|double|long>, temp <C>, video <none|2d|sbs>, lease-expire, unplug, status, quit"),
        }
    }
}
