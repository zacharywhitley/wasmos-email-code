//! Pre-built `fc-admission-component` WebAssembly component,
//! redistributed as a plain Rust crate.
//!
//! Downstream hosts hand [`WASM`] to
//! [`wasmtime::component::Component::from_binary`] to instantiate the
//! FortuneCookie admission controller without cloning the FortuneCookie
//! repo or running `cargo component build --release` themselves.
//!
//! # Example
//!
//! ```no_run
//! use wasmtime::{Config, Engine};
//! use wasmtime::component::Component;
//!
//! let mut config = Config::new();
//! config.wasm_component_model(true);
//! let engine = Engine::new(&config).unwrap();
//! let component = Component::from_binary(&engine, fc_admission_wasm::WASM).unwrap();
//! # let _ = component;
//! ```
//!
//! # Byte-identity audits
//!
//! [`SHA256_HEX`] is the lower-case hex SHA-256 of the shipped bytes.
//! It is computed by `build.rs` from the actual file at compile time,
//! so it cannot drift from the bytes it labels. Operators pinning a
//! specific admission controller in their trust config compare this
//! constant against the digest baked into their release manifest.
//!
//! # Version co-evolution
//!
//! [`VERSION`] is this crate's `CARGO_PKG_VERSION` — which is chosen
//! to move lock-step with the version of `fc-admission-component`
//! whose bytes are shipped here. A bump to the underlying component
//! (new WIT world, new host imports, changed policy semantics) is a
//! bump to this crate. The two versions are the same by convention,
//! not enforced by tooling.

#![no_std]
#![forbid(unsafe_code)]

/// The pre-built `fc-admission-component` wasm bytes, produced by
/// `cargo component build --release` in
/// `runtime/crates/fc-admission-component/` and copied verbatim into
/// this crate's `dist/`. Ready to hand to
/// `wasmtime::component::Component::from_binary`.
pub static WASM: &[u8] = include_bytes!("../dist/fc_admission.wasm");

/// Lower-case hex SHA-256 of [`WASM`], computed at build time by
/// `build.rs`. Consumers compare this against the digest their
/// operators pin in a release manifest to verify byte-identity across
/// FortuneCookie releases without executing the wasm.
pub const SHA256_HEX: &str = env!("FC_ADMISSION_WASM_SHA256");

/// Version of the shipped wasm. Matches `CARGO_PKG_VERSION` of this
/// crate; the two versions co-evolve by convention. A bump to the
/// underlying `fc-admission-component` (new WIT world, new host
/// imports, changed policy semantics) is expressed as a bump to
/// `fc-admission-wasm`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
