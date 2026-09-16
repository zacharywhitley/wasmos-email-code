//! webmachine-types — platform-independent types for WebMachine.
//!
//! Shared between the WASM component (v86-component) and the native
//! daemon (webmachine-daemon). No WASI or platform-specific dependencies.

pub mod artifact;
pub mod machine;
pub mod instance;
pub mod event;
pub mod admission;
pub mod transport;
pub mod cache;
pub mod session;
pub mod package;
pub mod vtpm;
pub mod capability;
pub mod component_admission;
pub mod execution;
pub mod principal;
pub mod workload;
