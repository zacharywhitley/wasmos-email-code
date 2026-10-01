//! Cross-cutting state for the wasi-browser-* components.
//!
//! no_std.  Shared types that cli and io agree on for stream
//! handle representation + error reporting.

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
