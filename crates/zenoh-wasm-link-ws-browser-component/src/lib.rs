// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2b-ws — component-model wrapping of a
// browser-supplied WebSocket via the bespoke `zenoh:host/websocket`
// import. See docs/milestone-5-p2b-ws-browser-component.md for the
// design record and docs/milestone-5-p2a-wasi-tcp-component.md for the
// structural template this mirrors.

//! WASI 0.2 component that exports the `zenoh:runtime@0.1.0`
//! `link-network-ws-browser-component` world.
//!
//! The world combines three interfaces:
//!
//! * `interface link` (exported) — the shared `resource link` type and
//!   its per-endpoint methods (`mtu`, `local-address`, ..., `write`,
//!   `read`, `close`). Same surface every backing link component exports.
//! * `interface link-network` (exported) — the address-based factory.
//!   Exports `connect(address: string) -> result<link, link-error>`.
//!   The `link` and `link-error` types in that signature are imported
//!   from `interface link` via `use link.{link, link-error}`, so at the
//!   canonical-ABI level the returned resource is indistinguishable from
//!   any other link the caller might hold.
//! * `zenoh:host/websocket` (imported) — the bespoke browser-supplied
//!   WebSocket capability. Satisfied by the JS reference impl at
//!   `host-impl/websocket.js` when the guest is instantiated under jco.
//!
//! ## Why this component doesn't depend on `zenoh-wasm-link-ws-browser`
//!
//! The M4c `zenoh-wasm-link-ws-browser` crate reaches
//! `web_sys::WebSocket` directly to implement the Rust `Link` trait on
//! `wasm32-unknown-unknown`. This component is on `wasm32-wasip2` and
//! cannot touch `web_sys` — it can only see the world through WIT
//! imports. So instead of a Rust-side dep, the component reimplements
//! the small state-machine (recv → leftover buffer, would-block →
//! error signal) directly on top of the imported
//! `zenoh:host/websocket` interface. The wire behaviour matches M4c
//! (message-preserving, is_reliable=true, is_streamed=false), only the
//! plumbing differs.
//!
//! ## Sync-in-async story
//!
//! Prior link components (memory, wasi-tcp) had async Rust methods
//! driven by `futures_executor::block_on` inside the sync WIT export
//! body. This one is different: the imported host calls
//! (`Socket::connect`, `send`, `recv`, `close`) are already synchronous
//! WIT imports — no `async fn`, no executor. The async lives on the
//! JS driver side, between guest invocations: `recv()` returns
//! `Ok(None)` when the JS inbound queue is empty, the guest turns that
//! into `LinkError::Other("would-block")`, and the JS driver's
//! `while (would_block) await setTimeout(...)` loop between guest
//! calls lets the JS event loop fire the callbacks that populate the
//! queue.
//!
//! ## Resource-lifetime decision
//!
//! Same as Phase 1 / Phase 2a — path (b), the WIT `resource link`
//! owns the underlying host `Socket` handle by value. The socket
//! itself is a resource on the *imported* side; wit-bindgen wraps it
//! in an owning Rust type that runs its drop on scope exit. We
//! forward `close` explicitly for callers that want to observe
//! close-time errors, but drop-without-close is safe: the imported
//! resource's own drop invokes the JS-side cleanup path.

// cargo-component generates bindings for the
// `link-network-ws-browser-component` world into this module. See
// ../../wit/link-network-ws-browser.wit and the
// [package.metadata.component.target] entry in ../Cargo.toml.
#[allow(warnings)]
mod bindings;

use core::cell::RefCell;

// Two `Guest` traits — one per exported interface. Aliased at the
// `use` line so the impls below don't have to fully-qualify them.
// Same aliasing pattern the wasi-tcp component uses.
use bindings::exports::zenoh::runtime::link::{
    Framing, Guest as LinkGuest, GuestLink, Link as LinkResource, LinkError, Reliability,
};
use bindings::exports::zenoh::runtime::link_network::Guest as LinkNetworkGuest;

// Imports from the bespoke `zenoh:host/websocket` capability.
use bindings::zenoh::host::websocket::{Socket as HostSocket, WsError as HostWsError};

/// Fixed MTU advertisement. Matches MemoryLink and WasiTcpLink; the
/// underlying WebSocket has no meaningful MTU visible to the guest,
/// and `u16` is the widest advertise-value the WIT surface allows.
const WS_BROWSER_LINK_MTU: u16 = u16::MAX;

/// Zero-sized marker; wit-bindgen's `export!` needs a single type name
/// implementing every `Guest` trait for the world. All state lives on
/// [`WsBrowserLinkResource`], the type behind the resource handle.
struct Component;

/// The concrete Rust type wrapped by the WIT `resource link`. Owns
/// exactly one imported [`HostSocket`] plus a small amount of read
/// bookkeeping (the leftover-buffer that preserves WebSocket message
/// boundaries when the caller's read buffer is smaller than an inbound
/// message).
///
/// Fields are private and the struct is deliberately not `Clone` — the
/// WIT resource is single-owner and the Rust type matches that.
pub struct WsBrowserLinkResource {
    /// The imported host socket. Its drop invokes the JS-side cleanup;
    /// explicit `close` is here for callers that want to observe close-
    /// time errors.
    inner: HostSocket,

    /// The URL the caller passed to `connect`. Exposed via
    /// `remote-address()`. `local-address()` is a fixed placeholder
    /// because the browser JS API hides the local 4-tuple.
    remote: String,

    /// Message-boundary preservation. WebSocket is a message-oriented
    /// transport (see M4c design doc §4), but the `Link` trait's `read`
    /// is byte-oriented. If a message doesn't fit in the caller's
    /// buffer, we buffer the tail here and drain it on subsequent
    /// `read`s before pulling another message from the queue. Same
    /// pattern MemoryLink and the M4c BrowserWsLink use.
    ///
    /// `RefCell` is safe on wasm32-wasip2 (single-threaded) and lets
    /// `read` mutate the buffer through `&self` — the WIT-bindgen
    /// resource-method signature takes `&self`, not `&mut self`.
    leftover: RefCell<Vec<u8>>,
}

impl WsBrowserLinkResource {
    fn new(inner: HostSocket, remote: String) -> Self {
        Self {
            inner,
            remote,
            leftover: RefCell::new(Vec::new()),
        }
    }

    /// Map an imported `zenoh:host/websocket.ws-error` into the
    /// exported `zenoh:runtime/link.link-error`. Distinct variant sets
    /// so we can't just cast; the mapping is deliberately lossy on
    /// `invalid-state` (folded into `other` with a prefix, since the
    /// guest's outer contract has no equivalent).
    fn map_ws_err(err: HostWsError) -> LinkError {
        match err {
            HostWsError::Closed => LinkError::Closed,
            HostWsError::Io(msg) => LinkError::Io(msg),
            HostWsError::InvalidState(msg) => LinkError::Other(format!("invalid-state: {msg}")),
            HostWsError::Other(msg) => LinkError::Other(msg),
        }
    }
}

/// Wire up the shared `interface link` — the resource-type binding.
/// The per-endpoint methods live on [`GuestLink`] below.
impl LinkGuest for Component {
    // Ties the WIT `resource link` to our Rust type. Same marshalling
    // on both interfaces (`link` and `link-network`) because the
    // `use link.{link, link-error}` re-export in link-network.wit
    // makes them the same canonical-ABI resource.
    type Link = WsBrowserLinkResource;
}

/// Wire up `interface link-network` — the address-based factory.
///
/// `connect(address)` delegates to the imported
/// `zenoh:host/websocket::Socket::connect(address)`. Per the host
/// interface's preconnect-by-URL contract (see
/// wit/deps/host/websocket.wit), the JS driver is expected to have
/// preregistered a live `WebSocket` under `address` before this call
/// — the host does NOT initiate a fresh handshake here.
impl LinkNetworkGuest for Component {
    fn connect(address: String) -> Result<LinkResource, LinkError> {
        match HostSocket::connect(&address) {
            Ok(sock) => Ok(LinkResource::new(WsBrowserLinkResource::new(
                sock, address,
            ))),
            Err(err) => Err(WsBrowserLinkResource::map_ws_err(err)),
        }
    }
}

impl GuestLink for WsBrowserLinkResource {
    fn mtu(&self) -> u16 {
        WS_BROWSER_LINK_MTU
    }

    fn local_address(&self) -> String {
        // Browser JS API hides the local 4-tuple for privacy. Matches
        // the M4c `BrowserWsLink::local_addr()` fixed placeholder.
        "ws-browser://local".to_string()
    }

    fn remote_address(&self) -> String {
        self.remote.clone()
    }

    fn reliability(&self) -> Reliability {
        // WebSocket runs over TCP (or QUIC when negotiated), both
        // reliable+ordered. Matches M4c `BrowserWsLink::is_reliable()`.
        Reliability::Reliable
    }

    fn framing(&self) -> Framing {
        // WebSocket preserves message boundaries — peer's send() maps
        // 1:1 to our recv(). `Preserved` mirrors M4c
        // `BrowserWsLink::is_streamed() = false`.
        Framing::Preserved
    }

    fn write(&self, payload: Vec<u8>) -> Result<u32, LinkError> {
        let n = payload.len();
        self.inner
            .send(&payload)
            .map(|()| u32::try_from(n).unwrap_or(u32::MAX))
            .map_err(WsBrowserLinkResource::map_ws_err)
    }

    fn read(&self, max_bytes: u32) -> Result<Vec<u8>, LinkError> {
        let max = max_bytes as usize;

        // Fast path: leftover bytes from a previous read where the
        // caller's buffer was smaller than the inbound message. Same
        // pattern MemoryLink and M4c BrowserWsLink use.
        {
            let mut leftover = self.leftover.borrow_mut();
            if !leftover.is_empty() {
                let take = leftover.len().min(max);
                let out: Vec<u8> = leftover.drain(..take).collect();
                return Ok(out);
            }
        }

        // Slow path: pull the next message from the JS-side queue via
        // the imported host recv().
        match self
            .inner
            .recv()
            .map_err(WsBrowserLinkResource::map_ws_err)?
        {
            Some(bytes) => {
                if bytes.len() <= max {
                    Ok(bytes)
                } else {
                    // Message bigger than the caller's buffer — hand
                    // back a slice and stash the rest in leftover so
                    // the boundary between this message and the next
                    // is preserved across reads.
                    let (head, tail) = bytes.split_at(max);
                    let head = head.to_vec();
                    *self.leftover.borrow_mut() = tail.to_vec();
                    Ok(head)
                }
            }
            None => {
                // No data ready right now. Surface as an "other" error
                // with a well-known would-block marker string. The JS
                // driver loops on this: it detects "would-block",
                // yields to the event loop via
                // `await new Promise(r => setTimeout(...))`, and calls
                // `read` again. Between the two guest invocations the
                // JS event loop drains any pending onmessage
                // callbacks, which enqueue into the host recv queue.
                //
                // This is the shape-(b) sync-in-async bridge from the
                // host WIT design doc — the async lives *outside* the
                // WIT boundary, in the driver's setTimeout loop,
                // rather than inside the guest via block_on (memory,
                // wasi-tcp) or via JSPI (deferred).
                Err(LinkError::Other("would-block".to_string()))
            }
        }
    }

    fn close(&self) -> Result<(), LinkError> {
        self.inner
            .close()
            .map_err(WsBrowserLinkResource::map_ws_err)
    }
}

// wit-bindgen `export!` wires the traits above into the WIT world's
// canonical ABI exports. The macro discovers both `Guest` impls on
// `Component` — one per interface in the world — from its
// `with_types_in` module scan.
bindings::export!(Component with_types_in bindings);
