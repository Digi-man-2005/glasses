//! glassesd-guard: restores a display's original mode when its parent goes away for ANY reason.
//!
//! The daemon starts this process (in its own process group) before it changes a display and
//! keeps the write end of this process's stdin open. When the daemon exits, panics, aborts or is
//! killed with SIGKILL, the OS closes the pipe and we see end-of-file: that is the signal to
//! restore. A deliberate shutdown sends `disarm` first, so nothing is touched.
//!
//! Usage: glassesd-guard --backend <spec> --display <id> --original <WxH@Hz[hidpi]> [--journal <path>]

use glassesd::display::{open_backend, DisplayMode};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    if glasses_proto::early_exit("glassesd-guard", "glassesd-guard --backend <spec> --display <id> --original <mode> [--journal <path>]\n  internal helper: restores a display mode if its parent dies. Not for direct use.") {
        return;
    }
    let args: Vec<String> = std::env::args().collect();
    let (Some(spec), Some(display), Some(orig)) = (arg(&args, "--backend"), arg(&args, "--display"), arg(&args, "--original")) else {
        eprintln!("usage: glassesd-guard --backend <spec> --display <id> --original <mode> [--journal <path>]");
        std::process::exit(2);
    };
    let Some(original) = DisplayMode::parse(&orig) else {
        eprintln!("bad --original {orig:?}");
        std::process::exit(2);
    };
    let journal = arg(&args, "--journal").map(PathBuf::from);
    // a terminal hang-up must not stop the guard
    #[cfg(unix)]
    // SAFETY: setting a signal disposition to ignore is async-signal-safe.
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
    }
    println!("armed");
    let _ = std::io::stdout().flush();

    let mut disarmed = false;
    for line in std::io::stdin().lock().lines() {
        match line.as_deref().map(str::trim) {
            Ok("disarm") => disarmed = true,
            Ok("restore") => break,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    if disarmed {
        return;
    }
    // the parent is gone and never said it was done: put the display back
    let Ok(backend) = open_backend(&spec) else { std::process::exit(1) };
    let mut ok = false;
    for _ in 0..10 {
        let current = backend.current(&display);
        if matches!(&current, Ok(c) if *c == original) || matches!(&current, Err(glassesd::display::DisplayError::NotFound(_))) {
            ok = true; // restored, or the display is gone (nothing to put back)
            break;
        }
        let _ = backend.set_mode(&display, &original);
        std::thread::sleep(Duration::from_millis(150));
    }
    if ok {
        if let Some(j) = journal {
            let _ = std::fs::remove_file(j);
        }
        eprintln!("glassesd-guard: restored {display} to {}", original.label());
    } else {
        eprintln!("glassesd-guard: could NOT restore {display} to {}", original.label());
        std::process::exit(1);
    }
}
