//! Self-describing wire codec for [`ComponentValue`] argument /
//! result frames.
//!
//! Extracted from `wasmcm-runtime-guest` (2026-09-06) so native
//! embedders can lift/lower structured Component-Model values through
//! the `wasmos:runtime` `v-canonical` channel using the same wire
//! format as the guest runtime consumes at export dispatch time.
//!
//! See the `codec` module docs for the wire format itself.

#![no_std]
// Workspace [lints] deny unsafe_code; the extracted codec module
// contains a `static mut LARGE_BYTES_CACHE` fast-path used from the
// wasm-guest side (single-threaded by construction — wasm has no
// threads today). Same escape wasmcm-runtime-guest already uses at
// its own crate root.
#![allow(unsafe_code)]

extern crate alloc;

pub mod codec;

// Re-export the types the codec operates on so downstream consumers
// don't need a separate wasmcm-canonical dep just to name them.
pub use wasmcm_canonical::{ComponentValue, ResourceHandle};

// Re-export the codec surface at the crate root — the common consumer
// pattern is `use wasmcm_value_codec::{encode_frame, decode_frame,
// ComponentValue}`.
pub use codec::{
    CodecError, decode_frame, decode_value, encode_frame, encode_value,
};
