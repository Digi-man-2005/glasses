//! glassesd: host daemon for the dual-mode binocular glasses.
pub mod api;
pub mod calibration;
pub mod config;
pub mod daemon;
pub mod device;
pub mod display;
pub mod fov;
pub mod imu;
pub mod input;
pub mod mode;
pub mod overlay;
pub mod pattern;
pub mod rpc;
pub mod video;
pub mod worklayout;
#[cfg(feature = "hardware")]
pub mod usb;
