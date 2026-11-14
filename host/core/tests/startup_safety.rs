//! `--version` / `--help` start nothing and touch nothing (the 'development safety rule').

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A throw-away HOME in which nothing may ever appear.
fn sandbox(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("glasses-startup-{tag}-{}-{}", std::process::id(), Instant::now().elapsed().as_nanos()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn command(bin: &str, home: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(bin);
    c.args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("APPDATA", home.join("appdata"))
        .env("USERPROFILE", home)
        .env_remove("GLASSES_CONFIG_DIR")
        .env_remove("GLASSES_TOKEN_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

/// Run to completion; fail (and kill) if it is still running after `secs`: a program that was only asked its version must not start anything.
fn run_to_exit(mut c: Command, secs: u64) -> (std::process::ExitStatus, String, String) {
    let mut child = c.spawn().expect("spawn");
    let t = Instant::now();
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            let out = child.wait_with_output().unwrap();
            return (st, String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned());
        }
        if t.elapsed() > Duration::from_secs(secs) {
            let _ = child.kill();
            panic!("still running after {secs}s: it started something instead of just answering");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn assert_nothing_created(home: &Path) {
    let left: Vec<_> = std::fs::read_dir(home).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
    assert!(left.is_empty(), "the program created files under HOME: {left:?}");
}

/// --version and --help (and -V / -h), also followed by arguments that would otherwise do real work, answer and exit
/// at once without creating anything.
fn check_early_exit(bin: &str, name: &str, junk: &[&str]) {
    let home = sandbox(name);
    for flag in ["--version", "-V", "--help", "-h"] {
        let mut args = vec![flag];
        args.extend_from_slice(junk);
        let (st, out, _) = run_to_exit(command(bin, &home, &args), 5);
        assert!(st.success(), "{name} {flag}: {st:?}");
        assert!(out.contains(name), "{name} {flag} printed {out:?}");
        if flag.starts_with("--v") || flag == "-V" {
            assert!(out.contains("0."), "version number missing: {out:?}");
        }
    }
    assert_nothing_created(&home);
    let _ = std::fs::remove_dir_all(&home);
}

const DAEMON: &str = env!("CARGO_BIN_EXE_glassesd");

#[test]
fn glassesd_and_its_helpers_answer_version_and_help_and_start_nothing() {
    // the dangerous ones: arguments that would normally start the daemon, read a config, or change a display
    check_early_exit(DAEMON, "glassesd", &["--config", "/nonexistent/glassesd.toml", "--use-real-config"]);
    check_early_exit(DAEMON, "glassesd", &["--restore-display"]);
    check_early_exit(env!("CARGO_BIN_EXE_glassesd-guard"), "glassesd-guard", &["--backend", "os", "--display", "cg:1", "--original", "1470x956@60hidpi"]);
    check_early_exit(env!("CARGO_BIN_EXE_glassesd-displaytest"), "glassesd-displaytest", &["live", "--backend", "os", "--display", "cg:1", "--mode", "1280x800@60hidpi", "--hold", "4"]);
}

#[test]
fn a_development_build_refuses_to_start_on_the_real_config_directory() {
    let home = sandbox("devguard");
    // no config dir given anywhere: exit code 2 and an explanation, before anything is created
    let (st, out, err) = run_to_exit(command(DAEMON, &home, &[]), 5);
    assert_eq!(st.code(), Some(2), "{out} {err}");
    assert!(err.contains("GLASSES_CONFIG_DIR") && err.contains("development build"), "{err}");
    assert_nothing_created(&home);
    // a config FILE that does not set config_dir does not make it safe either
    let cfg = home.join("g.toml");
    std::fs::write(&cfg, "[api]\nport = 0\n").unwrap();
    let (st, _, err) = run_to_exit(command(DAEMON, &home, &["--config", cfg.to_str().unwrap()]), 5);
    assert_eq!(st.code(), Some(2), "{err}");
    let left: Vec<_> = std::fs::read_dir(&home).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left, ["g.toml"], "only the file the test wrote");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn with_a_temporary_config_directory_the_daemon_runs_and_writes_only_there() {
    let home = sandbox("tmpcfg");
    let cfgdir = home.join("cfg");
    let mut c = command(DAEMON, &home, &["--config", home.join("g.toml").to_str().unwrap()]);
    std::fs::write(home.join("g.toml"), "[api]\nport = 0\n[display]\nbackend = \"none\"\n[device]\nstart_mode = \"off\"\n").unwrap();
    c.env("GLASSES_CONFIG_DIR", &cfgdir);
    let mut child = c.spawn().unwrap();
    let t = Instant::now();
    while !cfgdir.join("token").exists() && t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(cfgdir.join("token").exists(), "the daemon started and created its token in the temporary directory");
    let mut left: Vec<_> = std::fs::read_dir(&home).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["cfg", "g.toml"], "nothing outside the temporary config directory");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_read_only_commands_are_allowed_in_a_development_build_and_create_nothing() {
    let home = sandbox("readonly");
    let (st, out, err) = run_to_exit(command(DAEMON, &home, &["--list-displays"]), 10);
    assert!(st.success(), "{out} {err}");
    assert_nothing_created(&home);
    let (st, out, _) = run_to_exit(command(DAEMON, &home, &["--restore-display"]), 10);
    assert!(st.success() && out.contains("nothing to restore"), "{out}");
    assert_nothing_created(&home);
    let _ = std::fs::remove_dir_all(&home);
}
