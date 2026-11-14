//! Side-by-side compositor for the glasses: geometry, test patterns, frame statistics,
//! optical-correction hook, GPU renderer and the window application.
pub mod frame;
pub mod geometry;
pub mod patterns;
pub mod optics;
pub mod reference;
pub mod gpu;
pub mod keys;
pub mod client;
pub mod app;
pub mod monitors;
pub mod b64;
pub mod burnin;
pub mod screen_burnin;
pub mod layer;
pub mod imgdecode;
pub mod markdown;
pub mod overlay_render;
pub mod gpu_work;
pub mod capture;
pub mod work;
pub mod anchor;
pub mod shot;
