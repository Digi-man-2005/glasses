//! Glasses control protocol: framing, messages, calibration blob. See /protocol/spec.md.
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
