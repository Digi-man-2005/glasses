//! WORK <-> GAME switching with REAL display mode changes against the simulated display
//! (file-backed, so the real guard process can watch it), and the original mode always restored.

use glasses_proto::*;
use glasses_sim::{spawn, ModelConfig, SimHandle};
use glassesd::config::Config;
use glassesd::daemon::*;
use glassesd::display::{sim::Knobs, DisplayMode, SimConfig, SimDisplay, StubAudio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const GUARD: &str = env!("CARGO_BIN_EXE_glassesd-guard");

struct Rig {
    sim: SimHandle,
    d: Daemon,
    disp: Arc<SimDisplay>,
    dir: std::path::PathBuf,
}

async fn rig(name: &str, start_mode: &str, latency_ms: u64, extra: &str) -> Rig {
    let sim = spawn(0, ModelConfig { thermal_step_ms: 50, ..Default::default() }).await.unwrap();
    let dir = std::env::temp_dir().join(format!("glasses-dm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let disp = Arc::new(SimDisplay::create_file(dir.join("display.json"), SimConfig { set_latency: Duration::from_millis(latency_ms), ..Default::default() }));
    let cfg = Config::from_toml(&format!(
        "config_dir = {:?}\n[display]\nguard_path = {:?}\n{extra}\n[device]\nstart_mode = \"{start_mode}\"\nkeepalive_ms = 100\nlease_ms = 600\nmismatch_grace_ms = 100\n",
        dir.to_str().unwrap(),
        GUARD
    ))
    .unwrap();
    let (d, _comp) = Daemon::new(cfg, Platform { display: disp.clone(), audio: Arc::new(StubAudio), connector: Arc::new(TcpConnector(sim.addr.to_string())) });
    let runner = d.clone();
    tokio::spawn(async move { runner.run().await });
    Rig { sim, d, disp, dir }
}

async fn wait_mode(r: &Rig, m: Mode) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(8) {
        if r.d.mode() == m {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("mode never became {m:?}, is {:?}", r.d.mode());
}

fn glasses(r: &Rig) -> DisplayMode {
    r.disp.current_of("GLASSES")
}

fn builtin_untouched(r: &Rig) {
    assert_eq!(r.disp.current_of("Sim Built-in Retina Display"), DisplayMode::fixed(2940, 1912, 60));
    assert!(r.disp.ops().iter().all(|o| o.starts_with("set sim:1 ")), "only the glasses display may be changed: {:?}", r.disp.ops());
}

#[tokio::test]
async fn work_game_switching_makes_real_mode_changes_in_under_two_seconds_and_restores() {
    // every mode change takes 150 ms, like a slow driver
    let r = rig("switch", "work", 150, "").await;
    wait_mode(&r, Mode::Work).await;
    assert_eq!(glasses(&r), DisplayMode::fixed(3840, 1080, 60), "WORK = side-by-side at 60 Hz");

    let t = Instant::now();
    r.d.set_mode(Mode::Game).await.unwrap();
    let to_game = t.elapsed();
    assert!(to_game < Duration::from_secs(2), "WORK->GAME took {to_game:?}");
    assert_eq!(glasses(&r), DisplayMode::fixed(1920, 1080, 90), "GAME = per-eye refresh bundle");

    let t = Instant::now();
    r.d.revert_mode().await.unwrap();
    let to_work = t.elapsed();
    assert!(to_work < Duration::from_secs(2), "GAME->WORK took {to_work:?}");
    assert_eq!(glasses(&r), DisplayMode::fixed(3840, 1080, 60));

    // OFF puts back what it was before the daemon touched anything
    r.d.set_mode(Mode::Off).await.unwrap();
    assert_eq!(glasses(&r), DisplayMode::fixed(1920, 1080, 60), "original mode restored on OFF");
    assert!(!r.dir.join("display_restore.json").exists(), "journal cleaned");
    builtin_untouched(&r);
    eprintln!("WORK->GAME {to_game:?}, GAME->WORK {to_work:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn shutdown_and_disconnect_restore_the_original() {
    let r = rig("shutdown", "work", 0, "").await;
    wait_mode(&r, Mode::Work).await;
    assert_ne!(glasses(&r), DisplayMode::fixed(1920, 1080, 60));
    r.d.shutdown().await;
    assert_eq!(glasses(&r), DisplayMode::fixed(1920, 1080, 60));

    // power-cut style: the daemon vanishes, the next start undoes it
    let r2 = rig("disconnect", "work", 0, "").await;
    wait_mode(&r2, Mode::Work).await;
    r2.d.set_mode(Mode::Game).await.unwrap();
    assert_eq!(glasses(&r2), DisplayMode::fixed(1920, 1080, 90));
    r2.sim.disconnect_clients();
    let t = Instant::now();
    while glasses(&r2) != DisplayMode::fixed(1920, 1080, 60) && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(glasses(&r2), DisplayMode::fixed(1920, 1080, 60), "device disconnect restores the display");
    builtin_untouched(&r2);
    let _ = std::fs::remove_dir_all(&r.dir);
    let _ = std::fs::remove_dir_all(&r2.dir);
}

#[tokio::test]
async fn a_failing_or_ignoring_display_driver_is_reported_and_never_fatal() {
    let r = rig("faulty", "work", 0, "").await;
    wait_mode(&r, Mode::Work).await;
    r.disp.set_knobs(Knobs { fail_next_sets: 1, ..Default::default() });
    r.d.set_mode(Mode::Game).await.unwrap(); // the mode switch itself still succeeds
    assert_eq!(r.d.mode(), Mode::Game);
    let st = r.d.status().await;
    assert!(st["display_warning"].is_string() && st["display"]["last_change"]["result"] == "error", "{st}");
    r.d.revert_mode().await.unwrap();
    r.d.set_mode(Mode::Off).await.unwrap();
    assert_eq!(glasses(&r), DisplayMode::fixed(1920, 1080, 60));
    builtin_untouched(&r);
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn control_off_never_changes_any_display() {
    let r = rig("noctl", "work", 0, "control = false").await;
    wait_mode(&r, Mode::Work).await;
    r.d.set_mode(Mode::Game).await.unwrap();
    assert!(r.disp.ops().is_empty(), "{:?}", r.disp.ops());
    assert_eq!(glasses(&r), DisplayMode::fixed(1920, 1080, 60));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn get_displays_reports_inventory_and_manual_restore_works() {
    let r = rig("report", "work", 0, "").await;
    wait_mode(&r, Mode::Work).await;
    let rep = r.d.display_report();
    let ds = rep["displays"].as_array().unwrap();
    assert_eq!(ds.len(), 2, "{rep}");
    assert!(ds.iter().any(|d| d["builtin"] == true));
    assert_eq!(rep["last_change"]["result"], "changed");
    r.d.restore_display().await;
    assert_eq!(glasses(&r), DisplayMode::fixed(1920, 1080, 60));
    let _ = std::fs::remove_dir_all(&r.dir);
}
