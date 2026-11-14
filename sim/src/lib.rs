//! Mock glasses device speaking the real wire protocol over TCP.
pub mod model;
pub mod server;
pub use model::{DeviceModel, ModelConfig};
pub use server::{spawn, SimHandle};
