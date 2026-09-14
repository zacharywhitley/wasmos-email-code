//! Wasmtime-backed core-engine adapter (plan §22).
//!
//! Implements the [`wasmcm_host_api::HostEngine`] trait on top of the
//! **core** wasmtime API — `Engine` / `Module` / `Store` / `Instance` /
//! `Linker` / `Func` / `Memory` / `Table` / `Global` — and nothing from
//! wasmtime's own Component Model. See [ADR-002] and plan §22 for why
//! the two are kept strictly separate.
//!
//! # What this crate is for
//!
//! - Lets WasmCM development proceed against a mature core-Wasm engine
//!   long before the Endive adapter is ready.
//! - Provides a differential-testing oracle for future milestones: the
//!   same core module executed by both adapters must produce the same
//!   observable behaviour.
//!
//! # Non-goals
//!
//! - Not a production engine wrapper. In particular, this adapter uses
//!   interior mutability (`RefCell`) around a single wasmtime `Store`
//!   because [`wasmcm_host_api::HostEngine`] takes `&self` throughout, which suffices
//!   for single-threaded portable-runtime work but is not `Send`. A
//!   production wrapper on wasmtime would want per-thread stores and
//!   probably its own trait shape.
//!
//! [ADR-002]: ../../docs/decisions/ADR-002-core-engine-boundary.md

mod dispatcher;
mod engine;
mod handle;

pub use dispatcher::{GuestDispatch, GUEST_DISPATCH_TRAP_NOT_REGISTERED};
pub use engine::WasmtimeCoreEngine;
