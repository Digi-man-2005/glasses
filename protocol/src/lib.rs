//! Glasses control protocol: framing, messages, calibration blob. See /protocol/spec.md.
/// "<crate version> (<git describe>)", for `--version`.
pub fn version_string() -> String {
    format!("{} ({})", env!("CARGO_PKG_VERSION"), env!("GLASSES_GIT"))
}

/// `--version` / `-V` / `--help` / `-h` handling that must happen before ANY other startup work (no config, no
/// token, no sockets, no windows, no files). Returns true when it printed something and the program must exit now.
/// Every binary calls this first in `main`; a test per binary proves nothing else happens.
pub fn early_exit(name: &str, help: &str) -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{name} {}", version_string());
        return true;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{name} {}\n\n{help}", version_string());
        return true;
    }
    false
}

pub mod calib;
pub mod frame;
pub mod msg;
pub mod ring;
pub mod wire;

pub use calib::{Calibration, EyeOffsets};
pub use frame::{Decoder, Frame, FrameError, Kind, PROTO_VERSION};
pub use msg::*;
pub use wire::WireError;

#[cfg(test)]
mod vectors;
