//! glassesd: host daemon for the dual-mode binocular glasses.
pub mod api;
pub mod calibration;
pub mod config;
pub mod daemon;
pub mod device;
pub mod display;
pub mod imu;
pub mod input;
pub mod mode;
pub mod overlay;
pub mod rpc;
#[cfg(feature = "hardware")]
pub mod usb;
