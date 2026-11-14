// macOS: the screencapturekit crate links Swift compatibility libraries and looks for them in a
// full Xcode toolchain path. Machines with only the Command Line Tools keep them elsewhere, so
// locate the active toolchain through `xcrun` and add its Swift library directory.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    // the Swift runtime (libswift_Concurrency, ...) is part of macOS: let dyld find it
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    let Ok(out) = std::process::Command::new("xcrun").args(["--find", "swift"]).output() else { return };
    let swift = String::from_utf8_lossy(&out.stdout).trim().to_string();
    // <toolchain>/usr/bin/swift -> <toolchain>/usr/lib/swift/macosx
    if let Some(usr) = std::path::Path::new(&swift).parent().and_then(|bin| bin.parent()) {
        let lib = usr.join("lib/swift/macosx");
        if lib.exists() {
            println!("cargo:rustc-link-search=native={}", lib.display());
        }
    }
}
