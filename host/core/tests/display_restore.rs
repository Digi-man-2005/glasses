//! Proof that the display's original mode always comes back: normal exit, panic, abort (no hooks,
//! no destructors) and kill -9, using real processes against a file-backed simulated display
//! that never reverts changes by itself (the worst case). Also: the guard alone, a guard that is
//! missing, the double failure (victim AND guard killed) recovered from the journal, and that a
//! built-in display is never touched.

use glassesd::display::{DisplayBackend, DisplayMode, SimConfig, SimDisplay};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const HARNESS: &str = env!("CARGO_BIN_EXE_glassesd-displaytest");
const GUARD: &str = env!("CARGO_BIN_EXE_glassesd-guard");
#[cfg(unix)]
const DAEMON: &str = env!("CARGO_BIN_EXE_glassesd");

fn original() -> DisplayMode {
    DisplayMode::fixed(1920, 1080, 60)
}

fn switched() -> DisplayMode {
    DisplayMode::fixed(3840, 1080, 120)
}

struct Rig {
    dir: PathBuf,
    sim: SimDisplay,
    spec: String,
    journal: PathBuf,
}

fn rig(name: &str) -> Rig {
    let dir = std::env::temp_dir().join(format!("glasses-restore-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("display.json");
    let sim = SimDisplay::create_file(&state, SimConfig::default());
    let spec = sim.spec();
    let journal = dir.join("display_restore.json");
    Rig { dir, sim, spec, journal }
}

impl Rig {
    fn glasses(&self) -> DisplayMode {
        self.sim.current_of("GLASSES")
    }

    fn builtin(&self) -> DisplayMode {
        self.sim.current_of("Sim Built-in Retina Display")
    }

    /// Start the harness; returns it once it reports READY (the display is switched, the guard armed).
    fn start(&self, scenario: &str) -> (Child, u32) {
        let mut child = Command::new(HARNESS).args([scenario, "--backend", &self.spec, "--guard", GUARD, "--journal", self.journal.to_str().unwrap()]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
        assert!(line.starts_with("READY"), "harness said {line:?}");
        let guard_pid: u32 = line.trim().strip_prefix("READY ").unwrap().parse().unwrap();
        (child, guard_pid)
    }

    fn assert_untouched_builtin(&self) {
        assert_eq!(self.builtin(), DisplayMode::fixed(2940, 1912, 60), "the built-in display must never move");
        assert!(self.sim.ops().iter().all(|o| o.starts_with("set sim:1 ")), "only the glasses display was ever changed: {:?}", self.sim.ops());
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait_until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out after {secs}s waiting for: {what}");
}

fn alive(pid: u32) -> bool {
    glassesd::display::manager::pid_alive(pid)
}

#[test]
fn the_harness_really_does_switch_the_display_while_it_runs() {
    let r = rig("switches");
    let (mut child, _g) = r.start("sleep");
    assert_eq!(r.glasses(), switched(), "switched while the process is alive");
    assert!(r.journal.exists(), "journal written before the change");
    child.kill().unwrap();
    child.wait().unwrap();
    wait_until("guard restores", 8, || r.glasses() == original());
}

#[test]
fn normal_exit_restores_and_cleans_up() {
    let r = rig("normal");
    let (mut child, guard) = r.start("normal");
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}");
    assert_eq!(r.glasses(), original());
    assert!(!r.journal.exists(), "journal removed after a clean restore");
    wait_until("guard exits quietly", 5, || !alive(guard));
    assert_eq!(r.glasses(), original(), "the disarmed guard did not touch the display again");
    r.assert_untouched_builtin();
}

#[test]
fn a_panic_restores() {
    let r = rig("panic");
    let (mut child, _g) = r.start("panic");
    let status = child.wait().unwrap();
    assert!(!status.success(), "the harness panicked on purpose");
    wait_until("restored after the panic", 8, || r.glasses() == original());
    wait_until("journal cleaned", 5, || !r.journal.exists());
    r.assert_untouched_builtin();
}

#[test]
fn abort_with_no_hooks_and_no_destructors_is_restored_by_the_guard() {
    let r = rig("abort");
    let (mut child, _g) = r.start("abort");
    let status = child.wait().unwrap();
    assert!(!status.success());
    wait_until("guard restores after abort()", 8, || r.glasses() == original());
    wait_until("journal cleaned by the guard", 5, || !r.journal.exists());
    r.assert_untouched_builtin();
}

#[test]
fn kill_dash_nine_is_restored_by_the_guard() {
    let r = rig("sigkill");
    let (mut child, guard) = r.start("sleep");
    assert_eq!(r.glasses(), switched());
    assert!(alive(guard));
    child.kill().unwrap(); // SIGKILL on unix, TerminateProcess on Windows: nothing runs in the victim
    child.wait().unwrap();
    wait_until("guard restores after kill -9", 8, || r.glasses() == original());
    wait_until("journal cleaned by the guard", 5, || !r.journal.exists());
    wait_until("guard exits", 5, || !alive(guard));
    r.assert_untouched_builtin();
}

#[cfg(unix)]
#[test]
fn killing_the_victim_and_the_guard_too_is_recovered_from_the_journal() {
    let r = rig("double");
    let (mut child, guard) = r.start("sleep");
    // kill the guard first, then the victim: now nothing is left to restore anything
    // SAFETY: plain SIGKILL to a process id we just read from our own child.
    unsafe { libc::kill(guard as libc::pid_t, libc::SIGKILL) };
    // the guard is the victim's child, so until the victim is reaped it lingers as a zombie: count that as gone
    wait_until("guard is gone", 5, || {
        let o = Command::new("ps").args(["-o", "stat=", "-p", &guard.to_string()]).output().unwrap();
        let st = String::from_utf8_lossy(&o.stdout);
        st.trim().is_empty() || st.trim().starts_with('Z')
    });
    child.kill().unwrap();
    child.wait().unwrap();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(r.glasses(), switched(), "with both processes dead the display stays switched (the worst case)...");
    assert!(r.journal.exists(), "...but the journal remembers the original mode");
    // the next start (or `glassesd --restore-display`) puts it back
    let cfg = r.dir.join("glassesd.toml");
    std::fs::write(&cfg, format!("config_dir = {:?}\n", r.dir.to_str().unwrap())).unwrap();
    let out = Command::new(DAEMON).args(["--restore-display", "--config", cfg.to_str().unwrap()]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("restored sim:1 to 1920x1080@60"), "{text} {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(r.glasses(), original());
    assert!(!r.journal.exists());
    // and running it again is harmless
    let out = Command::new(DAEMON).args(["--restore-display", "--config", cfg.to_str().unwrap()]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("nothing to restore"));
    r.assert_untouched_builtin();
}

#[test]
fn the_guard_on_its_own_restores_on_eof_but_not_after_disarm() {
    let r = rig("guard");
    // switched by "someone", then the guard is told the original
    r.sim.set_mode("sim:1", &switched()).unwrap();
    let mut g = Command::new(GUARD).args(["--backend", &r.spec, "--display", "sim:1", "--original", "1920x1080@60"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(g.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "armed");
    drop(g.stdin.take()); // EOF without "disarm": the parent died
    assert!(g.wait().unwrap().success());
    assert_eq!(r.glasses(), original());

    r.sim.set_mode("sim:1", &switched()).unwrap();
    let mut g = Command::new(GUARD).args(["--backend", &r.spec, "--display", "sim:1", "--original", "1920x1080@60"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(g.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    let mut stdin = g.stdin.take().unwrap();
    stdin.write_all(b"disarm\n").unwrap();
    drop(stdin);
    assert!(g.wait().unwrap().success());
    assert_eq!(r.glasses(), switched(), "a disarmed guard must leave the display alone");
}

#[test]
fn the_guard_gives_up_cleanly_if_the_display_vanished() {
    let r = rig("vanished");
    let mut g = Command::new(GUARD).args(["--backend", &r.spec, "--display", "sim:99", "--original", "1920x1080@60"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(g.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    drop(g.stdin.take());
    assert!(g.wait().unwrap().success(), "an unplugged display is not an error: there is nothing to put back");
}

#[test]
fn without_the_guard_binary_nothing_is_changed_at_all() {
    let r = rig("noguard");
    let out = Command::new(HARNESS).args(["sleep", "--backend", &r.spec, "--guard", "/no/such/guard", "--journal", r.journal.to_str().unwrap()]).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("refusing to change the display without it"));
    assert_eq!(r.glasses(), original());
    assert!(r.sim.ops().is_empty(), "not a single mode change was attempted");
    assert!(!r.journal.exists());
}

#[test]
fn many_cycles_never_drift_from_the_original() {
    let r = rig("cycles");
    for i in 0..4 {
        let scenario = ["normal", "panic", "abort", "sleep"][i];
        let (mut child, _g) = r.start(scenario);
        if scenario == "sleep" {
            child.kill().unwrap();
        }
        let _ = child.wait();
        wait_until("restored", 8, || r.glasses() == original() && !r.journal.exists());
    }
    r.assert_untouched_builtin();
    let _ = Path::new(&r.dir);
}

#[test]
fn the_live_scenario_switches_holds_restores_and_verifies() {
    let r = rig("live");
    let out = Command::new(HARNESS)
        .args(["live", "--backend", &r.spec, "--display", "sim:1", "--mode", "3840x1080@90", "--hold", "1", "--guard", GUARD, "--journal", r.journal.to_str().unwrap()])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text} {}", String::from_utf8_lossy(&out.stderr));
    assert!(text.contains("verified: back to 1920x1080@60"), "{text}");
    assert_eq!(r.glasses(), original());
    // refuses a mode the display does not advertise, and a hold above 5 s, changing nothing
    for args in [["--mode", "1234x567@60", "--hold", "1"], ["--mode", "3840x1080@90", "--hold", "6"]] {
        let out = Command::new(HARNESS).args(["live", "--backend", &r.spec, "--display", "sim:1", args[0], args[1], args[2], args[3], "--guard", GUARD, "--journal", r.journal.to_str().unwrap()]).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
    }
    assert_eq!(r.glasses(), original());
    r.assert_untouched_builtin();
}
