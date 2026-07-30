// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Browser WebSocket-backed implementation of zenoh-wasm-link::Link.
// See docs/milestone-4c-browser-websocket-link.md for the design record
// and docs/milestone-2-link-abstraction.md sec 5.3 for the reservation
// this milestone satisfies.

#![deny(missing_docs)]

//! Browser [`WebSocket`]-backed [`Link`] implementation.
//!
//! This crate provides [`BrowserWsLink`] and its [`connect`] async
//! factory, a [`web_sys::WebSocket`]-backed [`Link`] for guests compiled
//! to `wasm32-unknown-unknown`. On every other target the crate is
//! deliberately empty: the surface below only exists behind
//! `cfg(all(target_family = "wasm", not(target_os = "wasi")))`, matching
//! the M2d wasi-tcp pattern so that a native `cargo check --workspace`
//! still succeeds with this crate in `[workspace.members]`.
//!
//! ```ignore
//! // Only compiles on wasm32-unknown-unknown.
//! use zenoh_wasm_link::Link;
//! use zenoh_wasm_link_ws_browser::connect;
//!
//! # wasm_bindgen_futures::spawn_local(async {
//! let link = connect("wss://example.org/zenoh").await.unwrap();
//! link.write_all(b"ping").await.unwrap();
//! let mut buf = [0u8; 4];
//! link.read_exact(&mut buf).await.unwrap();
//! assert_eq!(&buf, b"pong");
//! # });
//! ```
//!
//! # Callback-to-async bridging
//!
//! Browser WebSocket is fundamentally callback-driven — `onopen`,
//! `onmessage`, `onclose`, `onerror` fire asynchronously from the JS
//! event loop. To fit our `async fn`-shaped [`Link`] trait we bridge
//! callbacks to async by:
//!
//! - Running the entire [`web_sys::WebSocket`] lifetime inside a single
//!   [`wasm_bindgen_futures::spawn_local`] "worker" task, which owns
//!   the WebSocket handle, all callback closures, and the sending half
//!   of the inbound message queue.
//! - Exposing a command channel (outer sender → worker receiver) for
//!   `write` and `close`, and the inbound message channel's receiver
//!   for `read`. Both channels' Sender/Receiver halves are `Send` as
//!   long as the payloads they carry are `Send`, so [`BrowserWsLink`]
//!   itself is `Send + Sync` under the `send` feature — even though
//!   `web_sys::WebSocket` and `js_sys::Function` are inherently `!Send`.
//!
//! This mirrors the trick [`zenoh_wasm_runtime`]'s `BrowserRuntime`
//! uses for `Clock::sleep`: keep `!Send` values behind a `spawn_local`
//! wall and shuttle only `Send` data across.
//!
//! # `is_streamed = false`
//!
//! Unlike TCP, WebSocket preserves message boundaries: one `send()`
//! from the peer surfaces as one `onmessage` fire. This impl honors
//! that — a single `read` call never coalesces bytes from two different
//! inbound messages, though a message larger than the read buffer may
//! be drained across multiple `read` calls (leftover state matches
//! MemoryLink's). See the design doc sec 4 for why the trait's
//! `is_streamed` bit is the right signal for Zenoh's fragmentation
//! path.

#[cfg(all(target_family = "wasm", not(target_os = "wasi")))]
mod browser_impl;
#[cfg(all(target_family = "wasm", not(target_os = "wasi")))]
pub use browser_impl::*;

// Compile-time smoke check for the non-browser targets: the crate must
// still parse and the empty item list must compile against the (native
// or wasip2) toolchain. Mirrors the M2d wasi-tcp crate's empty-shim
// note verbatim so future edits keep the shape.
