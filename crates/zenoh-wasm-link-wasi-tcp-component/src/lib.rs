// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2a — component-model wrapping of WasiTcpLink.
// Milestone 5 Phase 2b — retargeted at `link-network-component` world
// after the WIT split (three interfaces + two worlds). See
// docs/milestone-5-p2a-wasi-tcp-component.md for the Phase 2a design
// record and docs/milestone-5-p2b-wit-split.md for the split rationale.

//! WASI 0.2 component that exports the `zenoh:runtime@0.1.0`
//! `link-network-component` world, backed by
//! [`zenoh_wasm_link_wasi_tcp::WasiTcpLink`].
//!
//! The world combines two interfaces from the same package:
//!
//! * `interface link` — the shared `resource link` type and its methods
//!   (`mtu`, `local-address`, ..., `write`, `read`, `close`). Same
//!   surface every backing link component exports.
//! * `interface link-network` — the address-based factory. Exports
//!   `connect(address: string) -> result<link, link-error>`. The
//!   `link` and `link-error` types in that signature are imported
//!   from `interface link` via `use link.{link, link-error}`, so at
//!   the canonical-ABI level the returned resource is indistinguishable
//!   from any other link the caller might hold — including one minted
//!   by the memory component in a hypothetical composition where both
//!   are wired into the same session component.
//!
//! The component does NOT declare or export `interface link-memory`.
//! Under the Phase 2b split (see docs/milestone-5-p2b-wit-split.md §2)
//! this is the whole point: TCP has no in-process pair story, so the
//! wasi-tcp component belongs to `world link-network-component` and
//! is absent from `world link-memory-component` entirely. This
//! deletes the Phase 2a `create-pair` trap — which was the least-bad
//! signal for "this transport can't do that" while the WIT tuple
//! return had no error channel, but was still ceremony the caller
//! could crash on.
//!
//! ## Async-to-sync bridge
//!
//! `Link::write` / `Link::read` are `async fn` on the Rust side (via
//! `async_trait`), but WIT 0.2 exports are synchronous from the guest's
//! perspective. Unlike the memory component, the futures here wrap
//! *blocking* wasip2 syscalls (`std::net::TcpStream::read` /
//! `TcpStream::write`) inside an `async fn` body — the futures resolve
//! on first poll and never register a waker. See the wasi-tcp crate's
//! src/wasi_impl.rs "Sync-vs-async trade-off" note for the M2d design
//! decision and docs/milestone-4b-wasip2-tcp-interop.md §3.2 for the
//! upstream-facing consequences.
//!
//! `futures_executor::block_on` drives each async fn to completion
//! within the synchronous WIT export body. Same driver as Phase 1;
//! same "resolves on first poll" property means no waker plumbing is
//! required.
//!
//! ## Resource-lifetime decision
//!
//! Reuses Phase 1's landing (§4 of the memory record): path (b), the
//! WIT `resource link` owns the `WasiTcpLink` by value. No `Arc`, no
//! aliasing. `wit-bindgen` stores the boxed value in the component-
//! instance's resource table; dropping the resource drops the
//! `WasiTcpLink`, which drops its `TcpStream`, which closes the socket
//! at the wasi:sockets level. The trait's `close()` contract (the
//! peer's next read sees `Closed`) is satisfied by the underlying
//! socket shutdown, both on explicit `close` and on drop.

// cargo-component generates bindings for the `link-network-component`
// world into this module. See ../wit/link-network.wit and the
// [package.metadata.component.target] entry in ../Cargo.toml.
#[allow(warnings)]
mod bindings;

// Two `Guest` traits now — one per exported interface. Aliased at the
// `use` line so the impls below don't have to fully-qualify them.
use bindings::exports::zenoh::runtime::link::{
    Framing, Guest as LinkGuest, GuestLink, Link as LinkResource, LinkError, Reliability,
};
use bindings::exports::zenoh::runtime::link_network::Guest as LinkNetworkGuest;

use futures_executor::block_on;
use zenoh_wasm_link::Link as _;
use zenoh_wasm_link_wasi_tcp::WasiTcpLink;

/// Zero-sized marker; wit-bindgen's `export!` needs a single type name
/// implementing every `Guest` trait for the world. All state lives on
/// [`WasiTcpLinkResource`], the type behind the resource handle. With
/// the Phase 2b split this type now implements two `Guest` traits
/// (one per exported interface) instead of one; the trait bodies
/// below are separate `impl` blocks — Rust namespaces them by the
/// generated module path so there's no method-name ambiguity.
struct Component;

/// The concrete Rust type wrapped by the WIT `resource link`. Owns
/// exactly one [`WasiTcpLink`]; dropping this drops the link, which
/// drops the underlying `wasi:sockets/tcp` socket handle. Per the
/// [`zenoh_wasm_link::Link`] contract, that signals end-of-stream to
/// the peer.
///
/// Fields are private and the struct is deliberately not `Clone`. The
/// WIT resource is single-owner and the Rust type matches that. See
/// the Phase 1 record §4 for the multi-owner (Arc) alternative — path
/// (a) — which is available per-provider if a future consumer needs
/// aliasing semantics inside the component boundary, but is not what
/// Phase 2a needs.
pub struct WasiTcpLinkResource {
    inner: WasiTcpLink,
}

impl WasiTcpLinkResource {
    fn new(inner: WasiTcpLink) -> Self {
        Self { inner }
    }

    fn map_err(err: zenoh_wasm_link::LinkError) -> LinkError {
        // `LinkError` is `#[non_exhaustive]` upstream — future variants
        // funnel to `other` so the WIT surface stays stable across
        // trait additions. Same shape as the memory component.
        match err {
            zenoh_wasm_link::LinkError::Closed => LinkError::Closed,
            zenoh_wasm_link::LinkError::Io(msg) => LinkError::Io(msg),
            zenoh_wasm_link::LinkError::Other(msg) => LinkError::Other(msg),
            other => LinkError::Other(other.to_string()),
        }
    }
}

/// Wire up the shared `interface link` — the resource-type binding.
/// The per-endpoint methods live on [`GuestLink`] below.
impl LinkGuest for Component {
    // Ties the WIT `resource link` to our Rust type. wit-bindgen
    // generates the resource-handle marshalling around this. Same
    // marshalling on both interfaces (`link` and `link-network`)
    // because the `use link.{link, link-error}` re-export makes them
    // the same canonical-ABI resource.
    type Link = WasiTcpLinkResource;
}

/// Wire up `interface link-network` — the address-based factory.
///
/// The Phase 2b split moves `connect` from the shared `interface link`
/// into its own `interface link-network`, so the memory component no
/// longer has to return `link-error::other` from a stub `connect`.
/// Nothing about the *implementation* changes here: `WasiTcpLink::
/// connect` still dials, and we still hand the live link back as a
/// WIT resource. Only the trait the method lives on changes.
impl LinkNetworkGuest for Component {
    /// Dial a wasip2 TCP peer at the given address and hand a live
    /// link resource back to the caller.
    ///
    /// Address format matches `std::net::ToSocketAddrs`: `host:port`
    /// (e.g. `127.0.0.1:7447`, `[::1]:7447`). The host must have been
    /// granted `wasi:sockets/tcp` (and network inheritance) by the
    /// component runner — see the host binary's cargo-config runner
    /// entry for the wasmtime flags.
    ///
    /// `WasiTcpLink::connect` is *synchronous* on the Rust side (not
    /// `async fn`) because the constructor can't return `Self` from
    /// an async body without a runtime — see the wasi-tcp crate's
    /// per-method doc comments. That means no `block_on` is needed
    /// here; the sync-in-async bridge only applies to the resource
    /// methods (`write` / `read` / `close`).
    fn connect(address: String) -> Result<LinkResource, LinkError> {
        match WasiTcpLink::connect(&address) {
            Ok(link) => Ok(LinkResource::new(WasiTcpLinkResource::new(link))),
            Err(err) => Err(WasiTcpLinkResource::map_err(err)),
        }
    }
}

impl GuestLink for WasiTcpLinkResource {
    fn mtu(&self) -> u16 {
        self.inner.mtu()
    }

    fn local_address(&self) -> String {
        self.inner.local_addr().to_string()
    }

    fn remote_address(&self) -> String {
        self.inner.remote_addr().to_string()
    }

    fn reliability(&self) -> Reliability {
        if self.inner.is_reliable() {
            Reliability::Reliable
        } else {
            Reliability::BestEffort
        }
    }

    fn framing(&self) -> Framing {
        if self.inner.is_streamed() {
            Framing::Streamed
        } else {
            Framing::Preserved
        }
    }

    fn write(&self, payload: Vec<u8>) -> Result<u32, LinkError> {
        // `WasiTcpLink::write` is an `async fn` in the trait, but its
        // body executes a blocking `std::net::TcpStream::write` — the
        // future resolves on first poll. Driving with `block_on` is
        // therefore safe: the executor never yields and no waker is
        // observed. See the wasi-tcp crate's crate-level trade-off
        // note for the "resolves on first poll" property this relies
        // on. Cast usize→u32 mirrors Phase 1's memory component.
        block_on(self.inner.write(&payload))
            .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
            .map_err(WasiTcpLinkResource::map_err)
    }

    fn read(&self, max_bytes: u32) -> Result<Vec<u8>, LinkError> {
        // Allocate exactly what the caller asked for, read into it,
        // truncate to what actually landed. Same shape as Phase 1;
        // the canonical ABI serializes the whole vec regardless, so
        // no zero-copy is available at this WIT-level surface. A
        // future Phase-N upgrade to `wasi:io/streams` would let the
        // host pull bytes directly without an intermediate copy — see
        // plan-doc §3.1 and the Phase 1 record §3.1 for the deferred
        // stream-shape discussion.
        let mut buf = vec![0u8; max_bytes as usize];
        match block_on(self.inner.read(&mut buf)) {
            Ok(n) => {
                buf.truncate(n);
                Ok(buf)
            }
            Err(err) => Err(WasiTcpLinkResource::map_err(err)),
        }
    }

    fn close(&self) -> Result<(), LinkError> {
        // Idempotent per the trait contract; WasiTcpLink's own
        // implementation guards a `swap(true)` atomic to swallow the
        // second and subsequent shutdown syscalls.
        block_on(self.inner.close()).map_err(WasiTcpLinkResource::map_err)
    }
}

// wit-bindgen `export!` wires the traits above into the WIT world's
// canonical ABI exports. The macro discovers both `Guest` impls on
// `Component` — one per interface in the world — from its
// `with_types_in` module scan.
bindings::export!(Component with_types_in bindings);
