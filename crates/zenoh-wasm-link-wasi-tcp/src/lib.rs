// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// WASI Preview 2 TCP-backed implementation of zenoh-wasm-link::Link.
// See docs/milestone-2d-wasi-tcp-link.md for the design record.

#![deny(missing_docs)]

//! WASI Preview 2 TCP [`Link`] implementation.
//!
//! This crate provides [`WasiTcpLink`] and [`WasiTcpListener`], a
//! `wasi:sockets/tcp`-backed [`Link`] pair for guests compiled to
//! `wasm32-wasip2`. On every other target the crate is deliberately
//! empty: the surface below only exists behind
//! `cfg(all(target_family = "wasm", target_os = "wasi"))`, so that
//! `cargo check --workspace` on native still succeeds once the parent
//! workspace adds this crate to `[workspace.members]`.
//!
//! ```ignore
//! // Only compiles on wasm32-wasip2.
//! use zenoh_wasm_link::Link;
//! use zenoh_wasm_link_wasi_tcp::{WasiTcpLink, WasiTcpListener};
//!
//! # futures_executor::block_on(async {
//! let listener = WasiTcpListener::bind("127.0.0.1:0").unwrap();
//! let addr = listener.local_addr().to_owned();
//! let client = WasiTcpLink::connect(&addr).unwrap();
//! let server = listener.accept().await.unwrap();
//! client.write_all(b"ping").await.unwrap();
//! let mut buf = [0u8; 4];
//! server.read_exact(&mut buf).await.unwrap();
//! assert_eq!(&buf, b"ping");
//! # });
//! ```
//!
//! # Sync-vs-async trade-off
//!
//! WASI Preview 2's TCP surface, as exposed through the guest's
//! `std::net::TcpStream`, is **synchronous**: `read` and `write` block
//! the calling wasm instance. The [`Link`] trait is async, so this
//! impl bridges the two by performing the blocking call inside the
//! `async fn` body. The returned future resolves on first poll — no
//! `Pollable` is observed and no waker is registered.
//!
//! Consequence: on a wasip2 executor two [`WasiTcpLink`]s cannot make
//! concurrent progress on a single task, because a blocking `read` on
//! one holds the executor. That is acceptable for this milestone
//! because: (1) wasip2 is single-threaded from tokio's perspective;
//! (2) the primary consumer today is one-link-per-task; (3) a
//! genuinely async surface requires either WASI 0.3's native async
//! streams or a hand-rolled `Pollable` reactor sitting on top of
//! `wasi:io/poll`, neither of which is in scope for the first
//! non-memory Link impl. See the design doc for the follow-up plan.

#[cfg(all(target_family = "wasm", target_os = "wasi"))]
mod wasi_impl;
#[cfg(all(target_family = "wasm", target_os = "wasi"))]
pub use wasi_impl::*;

// Compile-time smoke test: on any non-wasip2 target the crate exports
// nothing but must still parse. A no-op public function used to give
// the item list at least one entry would violate `deny(missing_docs)`
// via forgetful future edits; leaving the module empty is the safest
// long-term shape and matches what `#[cfg(any(…))] pub use` produces
// when the cfg is false.
