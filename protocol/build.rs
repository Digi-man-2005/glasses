// Embeds `git describe` so every binary can say exactly what it is built from (`--version`).
use std::process::Command;

fn main() {
    let out = Command::new("git").args(["describe", "--tags", "--always", "--dirty"]).output();
    let v = match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => "unknown".to_string(),
    };
    println!("cargo:rustc-env=GLASSES_GIT={v}");
    println!("cargo:rerun-if-changed=../.git/HEAD");
    println!("cargo:rerun-if-changed=../.git/refs");
}
