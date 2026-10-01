//! Cross-cutting state for the wasi-browser-* components.
//!
//! Each wasi:*-exporting component owns its own resource tables
//! internally; this crate defines the shared types + helpers that
//! let `wasi-browser-cli` and `wasi-browser-io` agree on stream
//! handle representation.  The full handle-sharing wire is
//! documented in Phase 2.4 of the plan.
//!
//! For Phase 2.{2,3} (clocks, random, cli with no stream integration
//! yet), only the small types below are used.

#![no_std]

extern crate alloc;

use alloc::string::String;

/// A monotonic sequence of u32 handles, starting at 1.  Zero is
/// reserved as the "no handle" sentinel to match the wasmcm wire
/// convention cognition uses today.
#[derive(Default, Debug)]
pub struct HandleGen {
    next: u32,
}

impl HandleGen {
    pub const fn new() -> Self {
        Self { next: 1 }
    }

    pub fn mint(&mut self) -> u32 {
        let h = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        h
    }
}

/// A WASI-style error description that components surface to their
/// callers.  The wasi:* implementor components map these to the
/// WIT-specific error-code variants their interface declares.
#[derive(Debug, Clone)]
pub struct WasiOpError {
    pub kind: WasiOpErrorKind,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasiOpErrorKind {
    NotFound,
    PermissionDenied,
    InvalidArg,
    IoError,
    BadHandle,
    Closed,
    Unsupported,
}

impl WasiOpError {
    pub fn new(kind: WasiOpErrorKind, detail: impl Into<String>) -> Self {
        Self { kind, detail: detail.into() }
    }
}
