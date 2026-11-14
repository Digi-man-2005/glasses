//! glassesd: host daemon for the dual-mode binocular glasses.
/// The log filter every program uses. Whatever `RUST_LOG` says, the WebSocket libraries are capped at `warn`: at TRACE
/// they print whole handshake requests, including the `Authorization: Bearer <token>` header.
pub fn log_filter(default: &str) -> tracing_subscriber::EnvFilter {
    privacy_directives(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| default.into()))
}

pub fn privacy_directives(f: tracing_subscriber::EnvFilter) -> tracing_subscriber::EnvFilter {
    f.add_directive("tungstenite=warn".parse().expect("valid directive")).add_directive("tokio_tungstenite=warn".parse().expect("valid directive"))
}

pub mod burnin_cfg;
pub mod thermal;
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
pub mod private_file;
pub mod rpc;
pub mod video;
pub mod worklayout;
#[cfg(feature = "hardware")]
pub mod usb;
