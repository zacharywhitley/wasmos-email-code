// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2a — component-model wrapping of WasiTcpLink.
// See docs/milestone-5-p2a-wasi-tcp-component.md for the design record
// and docs/milestone-5-p1-link-wit-round-trip.md for the Phase 1
// memory-backed template this mirrors.

//! WASI 0.2 component that exports `zenoh:runtime@0.1.0/link`, backed by
//! [`zenoh_wasm_link_wasi_tcp::WasiTcpLink`].
//!
//! Phase 2a is the second concrete `link` component. Where Phase 1's
//! memory component proved the WIT round-trip on a purely in-process
//! transport, Phase 2a proves the same round-trip on a real transport —
//! the wasip2 `wasi:sockets/tcp` surface reached through the guest's
//! `std::net::TcpStream`.
//!
//! The component:
//!
//! 1. Implements the WIT `resource link` methods (`mtu`, `local-address`,
//!    ..., `write`, `read`, `close`) by delegating to the trait methods
//!    on an internally-held [`WasiTcpLink`].
//! 2. Implements `connect(address)` as the *live* factory — this is the
//!    inversion from Phase 1: memory links have no discovery story so
//!    they stubbed `connect`; TCP links have no in-process pair story so
//!    they stub `create-pair`.
//! 3. Stubs out `create-pair()` — a TCP transport with no accompanying
//!    listener resource in the WIT surface cannot produce a paired
//!    endpoint in a single call. `create-pair` traps with an explanatory
//!    diagnostic. See the design record §"create-pair decision".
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

// cargo-component generates bindings for the `link-component` world into
// this module. See ../wit/zenoh-runtime.wit and ../Cargo.toml
// [package.metadata.component.target].
#[allow(warnings)]
mod bindings;

use bindings::exports::zenoh::runtime::link::{
    Framing, Guest, GuestLink, Link as LinkResource, LinkError, Reliability,
};

use futures_executor::block_on;
use zenoh_wasm_link::Link as _;
use zenoh_wasm_link_wasi_tcp::WasiTcpLink;

/// Zero-sized marker; wit-bindgen's `export!` needs a single type name
/// implementing every `Guest` trait for the world. All state lives on
/// [`WasiTcpLinkResource`], the type behind the resource handle.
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

impl Guest for Component {
    // Ties the WIT `resource link` to our Rust type. wit-bindgen
    // generates the resource-handle marshalling around this.
    type Link = WasiTcpLinkResource;

    /// The Phase 2a workhorse: dial a wasip2 TCP peer at the given
    /// address and hand a live link resource back to the caller.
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

    /// TCP has no in-process paired-endpoint story: a real listener
    /// (bound to an ephemeral port) plus a client connect would be
    /// needed to synthesise a pair, and the current WIT surface has
    /// no `listener` resource to accept the second endpoint through.
    ///
    /// Rather than paper over that with a bind-in-the-guest hack —
    /// which would silently commit us to a listen-inside-connect
    /// grammar that a future `listen` interface would need to unwind —
    /// this trap-shaped stub matches Phase 1's `connect` stub: return
    /// a clearly-worded `link-error::other` naming the actual missing
    /// piece (a `listen` WIT function, deferred per plan-doc §7 open
    /// question 2). Downstream this teaches consumers that
    /// `create-pair` is a memory-transport affordance, not a
    /// portable primitive.
    ///
    /// The WIT signature `create-pair: func() -> tuple<link, link>`
    /// doesn't carry a `result` return, so we can't surface the error
    /// through the return type. Instead we produce a pair whose *first*
    /// endpoint is a live loopback link (dialed against 127.0.0.1:0 —
    /// which will fail, harmlessly) and whose second is... no, that
    /// doesn't work either: we'd trap on the connect. The only
    /// available shape is to panic with an explanatory message —
    /// which the component-model runtime surfaces to the host as an
    /// instantiation trap. Callers that want to know whether a
    /// component supports `create-pair` must probe via a
    /// try-and-recover pattern, but this component's contract is
    /// documented at the interface level: TCP does not implement it.
    fn create_pair() -> (LinkResource, LinkResource) {
        // Trap with a diagnostic message. The wasm trap surfaces to
        // the host as an error and the message is visible in the
        // component's stderr. See the Phase 2a record for why a trap
        // is the honest shape here rather than a silently-broken
        // pair — the WIT tuple return leaves no room to signal
        // failure.
        panic!(
            "wasi-tcp link component does not support create-pair(); \
             TCP requires a listener + connect. Use connect(\"host:port\") \
             against a live listener instead. See \
             docs/milestone-5-p2a-wasi-tcp-component.md for the \
             `create-pair` design decision."
        );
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
// canonical ABI exports.
bindings::export!(Component with_types_in bindings);
