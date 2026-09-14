//! Shared types and the tiny `host_primitives` extern-binding surface
//! every `wasi-p2-*` crate leans on.
//!
//! The extern-C block itself lives in
//! [`generated_host_primitives`] and is produced from
//! `wit/host-primitives.wit` by the `tools/host-primitives-codegen`
//! crate — regenerate via `just codegen`. That guarantees the Rust
//! guest side and the Java (Endive) host side stay in lockstep with
//! the WIT source of truth.
//!
//! ## Portability shim
//!
//! When compiled to a Wasm target, the generated bindings declare
//! real extern C imports and every call is a real host-primitive
//! invocation. When compiled to a native target (so `cargo check` and
//! `cargo test` still work on developer machines), the bindings
//! become `unimplemented!()` stubs so that library-level code still
//! compiles and integration tests targeting the host can use
//! `#[cfg]`-gated doubles instead.
//!
//! ## Safe wrappers
//!
//! [`host_primitives`] re-exports the raw generated symbols and layers
//! ergonomic Rust helpers (`args`, `env_pairs`, `fill_random`,
//! `write_stdout`, `write_stderr`) on top.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

pub mod generated_host_primitives;
pub use generated_host_primitives::*;

pub mod host_primitives;

/// Error variant returned from every fallible host-primitive.
///
/// Kept flat and opaque to satisfy the ADR-002-style discipline in the
/// project: WASI-shaped errors (e.g. `errno::badf`) are the wasi-p2-*
/// crate's job. Anything the host cannot classify flows through as
/// [`HostError::Internal`].
#[derive(Debug, Clone)]
pub enum HostError {
    /// No such entity (file, env var, fd, ...).
    NotFound,
    /// Caller lacks the required capability.
    PermissionDenied,
    /// Argument was not accepted (bad path shape, closed fd, ...).
    InvalidArgument,
    /// Underlying I/O failed; string is host-supplied.
    Io(String),
    /// Anything the adapter cannot classify.
    Internal(String),
    /// Non-blocking op has no data / room right now; caller polls +
    /// retries. Only appears from ops specified as non-blocking (the
    /// socket surface); fs / stdio / dns leaves never return this.
    WouldBlock,
}

impl HostError {
    /// Encode a `Result<_, HostError>`-shaped C ABI return code into a
    /// signed 32-bit value: `>= 0` means success (payload-specific
    /// meaning), `< 0` is one of the tagged host-error kinds. Kept
    /// small so the C ABI on Wasm stays scalar.
    #[must_use]
    pub fn to_c_code(&self) -> i32 {
        match self {
            HostError::NotFound => -1,
            HostError::PermissionDenied => -2,
            HostError::InvalidArgument => -3,
            HostError::Io(_) => -4,
            HostError::Internal(_) => -5,
            HostError::WouldBlock => -6,
        }
    }

    /// Inverse of [`Self::to_c_code`] for the common tag-only case.
    /// String-carrying variants become the empty-string form because
    /// the underlying C ABI has no room for the message; higher-level
    /// wasi-p2-* code that needs the message should use the
    /// wide-return primitives instead.
    #[must_use]
    pub fn from_c_code(code: i32) -> Self {
        match code {
            -1 => HostError::NotFound,
            -2 => HostError::PermissionDenied,
            -3 => HostError::InvalidArgument,
            -4 => HostError::Io(String::new()),
            -6 => HostError::WouldBlock,
            _ => HostError::Internal(String::new()),
        }
    }
}

/// A `(name, value)` pair, as returned by the environment accessors.
#[derive(Debug, Clone)]
pub struct EnvPair {
    /// Variable name.
    pub name: String,
    /// Variable value.
    pub value: String,
}

/// Simple owned byte buffer helper for host-primitive round-trips.
#[must_use]
pub fn read_bytes(len: usize) -> Vec<u8> {
    alloc::vec![0u8; len]
}
