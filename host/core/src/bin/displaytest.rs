//! glassesd-displaytest: a stand-in for the daemon, used by the restore tests. It switches the
//! (simulated) glasses display with the real DisplayManager and guard, then leaves in the way
//! the test asks, so the tests can prove the original mode comes back.
//!
//! Usage: glassesd-displaytest <normal|panic|abort|sleep> --backend sim:<path> --guard <path> --journal <path>

use glassesd::display::{open_backend, DisplayManager, DisplayPolicy, GuardMode, Wanted};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let scenario = args.get(1).cloned().unwrap_or_default();
    let (Some(spec), Some(guard), Some(journal)) = (arg(&args, "--backend"), arg(&args, "--guard"), arg(&args, "--journal")) else {
        eprintln!("usage: glassesd-displaytest <normal|panic|abort|sleep> --backend <spec> --guard <path> --journal <path>");
        std::process::exit(2);
    };
    let backend: Arc<dyn glassesd::display::DisplayBackend> = match open_backend(&spec) {
        Ok(b) => Arc::from(b),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let policy = DisplayPolicy { journal: Some(PathBuf::from(journal)), guard: GuardMode::Required(PathBuf::from(guard)), ..Default::default() };
    let mgr = Arc::new(DisplayManager::new(backend, policy));
    mgr.install_panic_restore();
    match mgr.apply(&Wanted { width: 3840, height: 1080, hz: 120, vrr: false }) {
        Ok(_) => {}
        Err(e) => {
            eprintln!("apply failed: {e}");
            std::process::exit(3);
        }
    }
    println!("READY {}", mgr.guard_pid().unwrap_or(0));
    let _ = std::io::stdout().flush();
    match scenario.as_str() {
        "normal" => {} // returning from main drops the manager, which restores
        "panic" => panic!("simulated crash"),
        "abort" => std::process::abort(), // no hooks, no destructors: only the guard can help
        "sleep" => loop {
            std::thread::sleep(std::time::Duration::from_secs(60)); // the test kills us
        },
        other => {
            eprintln!("unknown scenario {other}");
            std::process::exit(2);
        }
    }
}
