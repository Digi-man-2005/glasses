//! Glasses control protocol: framing, messages, calibration blob. See /protocol/spec.md.
/// "<crate version> (<git describe>)", for `--version`.
pub fn version_string() -> String {
    format!("{} ({})", env!("CARGO_PKG_VERSION"), env!("GLASSES_GIT"))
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
