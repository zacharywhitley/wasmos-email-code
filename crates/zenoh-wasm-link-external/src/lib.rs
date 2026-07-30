// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Reverse adapter for zenoh-wasm: expose our portable `Link` as upstream
// Zenoh's `LinkUnicastTrait`. Milestone 3.
// See docs/milestone-3-outer-reverse-adapter.md for the decision record.

#![deny(missing_docs)]

//! Reverse of [`zenoh_native_link_adapter`]: wraps a portable
//! [`zenoh_wasm_link::Link`] as an upstream Zenoh
//! [`LinkUnicastTrait`](zenoh_link_commons::LinkUnicastTrait), so links
//! constructed in the outer workspace (e.g.
//! [`zenoh_wasm_link_memory::MemoryLink`](https://docs.rs/zenoh-wasm-link-memory))
//! can be registered with patch 0007's `zenoh_link_external::
//! ExternalLinkRegistry` and consumed by upstream's transport layer.
//!
//! # Scope and features
//!
//! Two Cargo features gate what this crate does:
//!
//! - `native` (default on) — pulls in upstream `zenoh-link-commons`,
//!   `zenoh-protocol`, `zenoh-result` and materializes the [`PortableLink`]
//!   wrapper.
//! - `send` (default on) — forwarded to `zenoh-wasm-link`. Upstream's
//!   [`LinkUnicastTrait`](zenoh_link_commons::LinkUnicastTrait) is
//!   unconditionally `Send + Sync`; the adapter's `#[async_trait]` impl
//!   therefore requires that our portable `Link`'s futures also be
//!   `Send`. The compile-error below fires if the combination is wrong.
//!
//! Historically, this crate refused to build with `native` on any
//! `target_family = "wasm"` target because upstream `zenoh-link-commons`
//! pulled `socket2`, `tokio-util`, and `tokio`'s `net` feature
//! unconditionally — none of which built on wasm (audit sec 9.4).
//! Patches `0003-zenoh-link-commons-wasm-featureset` (splits the wasm-
//! toxic bits behind a `native` feature that's off on wasm),
//! `0007-zenoh-link-external` (introduces the caller-supplied
//! registry) and `0008-socket2-wasm-cfg` (drops the socket2 dep on
//! wasm) removed that blocker. The crate now compiles with `native`
//! on `wasm32-wasip2` and `wasm32-unknown-unknown` too, and is the
//! canonical shape for reverse-adapter uses (see M4b §5 open question 2
//! for the follow-up cleanup on `zenoh-wasm-m4b-demo`'s in-tree copy).
//!
//! # Direction of adaptation
//!
//! Milestone 2c's `zenoh_native_link_adapter::UpstreamLink` goes
//! *upstream → portable*: wraps `Arc<dyn LinkUnicastTrait>` as an impl of
//! our simpler `Link` trait, so the outer workspace can consume upstream
//! sockets without importing upstream's dep set.
//!
//! This crate goes *portable → upstream*: wraps `Arc<dyn Link + Send +
//! Sync>` as an impl of `LinkUnicastTrait`, so the upstream transport
//! layer can consume our portable links (memory, wasi-tcp, browser-ws,
//! ...) without knowing they aren't real sockets. The two adapters close
//! the loop: with both in play, any `Link` impl anywhere can talk to any
//! `LinkUnicastTrait` impl anywhere.
//!
//! [`zenoh_native_link_adapter`]: https://docs.rs/zenoh-native-link-adapter
//! [`zenoh_wasm_link_memory::MemoryLink`]: https://docs.rs/zenoh-wasm-link-memory

// ---------------------------------------------------------------------------
// Feature-flag sanity checks.
//
// Upstream's LinkUnicastTrait is unconditionally `Send + Sync` and its
// `#[async_trait]` produces Send futures. If we impl it from a `?Send` inner
// `Link`, the method signatures won't match — the failure would land deep
// in adapter.rs as a "method signature does not match" error. Surface the
// real cause here.
// ---------------------------------------------------------------------------
#[cfg(all(feature = "native", not(feature = "send")))]
compile_error!(
    "zenoh-wasm-link-external with `native` requires `send`. Upstream \
     LinkUnicastTrait is unconditionally Send + Sync, so wrapping a \
     !Send portable Link in it has no coherent shape. Enable the `send` \
     feature (default) or turn `native` off on non-Send targets."
);

// Historical note: an `#[cfg(all(feature = "native", target_family =
// "wasm"))] compile_error!` used to sit here. Its premise — that
// upstream `zenoh-link-commons` (and transitively `socket2` / `tokio-
// util` / `tokio::net`) can't build on wasm — was true against pinned
// 1.9.0 but is no longer true against 1.9.0 + our patches 0003
// (link-commons wasm featureset), 0007 (external registry) and 0008
// (socket2 wasm cfg). See `docs/milestone-4b-wasip2-tcp-interop.md`
// §5 open question 2 for the removal decision. The crate now builds
// with `native` on wasm32-wasip2 and wasm32-unknown-unknown; a
// downstream that inherits the wasm build without configuring an
// executor won't be able to use the resulting `PortableLink` at
// runtime, but that's an application concern, not a fatal compile.

#[cfg(feature = "native")]
mod adapter;

#[cfg(feature = "native")]
pub use adapter::{map_link_err, PortableLink, EXTERNAL_LOCATOR_PREFIX};
