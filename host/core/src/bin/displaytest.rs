//! glassesd-displaytest: a stand-in for the daemon, used by the restore tests. It switches the
//! (simulated) glasses display with the real DisplayManager and guard, then leaves in the way
//! the test asks, so the tests can prove the original mode comes back.
//!
//! Usage: glassesd-displaytest <normal|panic|abort|sleep> --backend sim:<path> --guard <path> --journal <path>
//!
//! `live` is the supervised switch of a REAL display, only ever run with the owner watching:
//!   glassesd-displaytest live --backend os --display <id> --mode <WxH@Hz[hidpi]> --hold <1..5 s> --guard <path> --journal <path>
//! It changes that one display, holds, restores, verifies, and exits non-zero if it could not verify.

use glassesd::display::{open_backend, DisplayManager, DisplayPolicy, GuardMode, Wanted};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    if glasses_proto::early_exit("glassesd-displaytest", "glassesd-displaytest <normal|panic|abort|sleep|live> --backend <spec> --guard <path> --journal <path>\n  test harness for the display-restore proofs. `live` changes a REAL display and is only for supervised use.") {
        return;
    }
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
    if scenario == "live" {
        live(&args, backend, guard, journal);
        return;
    }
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

fn live(args: &[String], backend: Arc<dyn glassesd::display::DisplayBackend>, guard: String, journal: String) {
    use glassesd::display::DisplayMode;
    let (Some(id), Some(mode), Some(hold)) = (arg(args, "--display"), arg(args, "--mode"), arg(args, "--hold")) else {
        eprintln!("live needs --display, --mode and --hold");
        std::process::exit(2);
    };
    let Some(want) = DisplayMode::parse(&mode) else {
        eprintln!("bad --mode {mode}");
        std::process::exit(2);
    };
    let hold: u64 = hold.parse().unwrap_or(99);
    if !(1..=5).contains(&hold) {
        eprintln!("--hold must be 1..5 seconds");
        std::process::exit(2);
    }
    let before = match backend.current(&id) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("cannot read {id}: {e}");
            std::process::exit(2);
        }
    };
    if !backend.modes(&id).map(|m| m.contains(&want)).unwrap_or(false) {
        eprintln!("{id} does not advertise {mode}; refusing");
        std::process::exit(2);
    }
    let policy = DisplayPolicy { edid_name: String::new(), allow_ids: vec![id.clone()], journal: Some(PathBuf::from(journal)), guard: GuardMode::Required(PathBuf::from(guard)), ..Default::default() };
    let mgr = Arc::new(DisplayManager::new(backend.clone(), policy));
    mgr.install_panic_restore();
    println!("original {}", before.label());
    let applied = mgr.apply(&Wanted { width: want.width, height: want.height, hz: want.hz, vrr: false });
    println!("apply: {applied:?}");
    println!("now {}", backend.current(&id).map(|m| m.label()).unwrap_or_default());
    let _ = std::io::stdout().flush();
    std::thread::sleep(std::time::Duration::from_secs(hold));
    let r = mgr.restore();
    let after = backend.current(&id).ok();
    println!("restore: {r:?}; now {}", after.as_ref().map(|m| m.label()).unwrap_or_default());
    if after.as_ref() != Some(&before) {
        eprintln!("NOT RESTORED to {}", before.label());
        std::process::exit(4);
    }
    println!("verified: back to {}", before.label());
}
