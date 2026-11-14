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

#[test]
fn the_compositor_answers_version_and_help_without_a_window_a_gpu_or_a_daemon_connection() {
    check_early_exit(env!("CARGO_BIN_EXE_glasses-compositor"), "glasses-compositor", &["--preview", "--request-permission"]);
}
