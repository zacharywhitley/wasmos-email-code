// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Native adapter for upstream Zenoh's LinkUnicastTrait -> our portable Link.
// See docs/milestone-2c-native-link-adapter.md for the decision record.

#![deny(missing_docs)]

//! Native adapter that exposes upstream Zenoh's [`LinkUnicastTrait`] impls
//! (TCP, TLS, QUIC, WebSocket, UnixSocket, Vsock, Serial, Unixpipe, ...)
//! through the portable [`zenoh_wasm_link::Link`] trait defined by
//! Milestone 2a.
//!
//! # Scope and features
//!
//! Two Cargo features gate what this crate does:
//!
//! - `native` (default on) — pulls in upstream `zenoh-link-commons` and
//!   materializes the [`UpstreamLink`] wrapper.
//! - `send` (default on) — forwarded to `zenoh-wasm-link`; selects the
//!   Send-flavored `async_trait` futures. Upstream's `LinkUnicastTrait`
//!   is unconditionally `Send + Sync`, so the adapter requires it.
//!
//! On any `target_family = "wasm"` build, consumers should disable both:
//! `default-features = false, features = ["send"]`. The crate then
//! compiles as an empty doc-only lib, because upstream `zenoh-link-commons`
//! currently pulls `socket2`, `tokio-util`, and `tokio`'s `net` feature
//! unconditionally — none of which build on wasm (audit sec 9.4).
//!
//! [`LinkUnicastTrait`]: zenoh_link_commons::LinkUnicastTrait

// ---------------------------------------------------------------------------
// Feature-flag sanity checks.
//
// Upstream's LinkUnicastTrait is unconditionally `Send + Sync`. If a caller
// enables `native` but disables `send`, the adapter's `#[async_trait]`
// (which produces Send futures) will not match the trait's `?Send` shape,
// producing a confusing "method signature does not match" error deep in
// adapter.rs. Surface the real cause here instead.
// ---------------------------------------------------------------------------
#[cfg(all(feature = "native", not(feature = "send")))]
compile_error!(
    "zenoh-native-link-adapter with `native` requires `send`. Upstream \
     LinkUnicastTrait is unconditionally Send + Sync, so a !Send adapter \
     has no meaningful use case. Enable the `send` feature."
);

// Reject the combination of `native` + a wasm target early with a clear
// message, rather than letting cargo fail deep inside `socket2` or
// `tokio-util`. Wasm consumers should build with
// `--no-default-features --features send`.
#[cfg(all(feature = "native", target_family = "wasm"))]
compile_error!(
    "zenoh-native-link-adapter's `native` feature depends on upstream \
     zenoh-link-commons, which does not compile on wasm (audit sec 9.4). \
     Build this crate with `--no-default-features --features send` on \
     wasm targets. The resulting lib is empty and safe to depend on."
);

#[cfg(feature = "native")]
mod adapter;

#[cfg(feature = "native")]
pub use adapter::{map_upstream_err, UpstreamLink};
