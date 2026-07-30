// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 7 — component-model wrapping of a browser-supplied
// RTCDataChannel via the bespoke `zenoh:host/webrtc` import. See
// docs/milestone-7-webrtc-transport.md for the design record and
// crates/zenoh-wasm-link-ws-browser-component/src/lib.rs for the
// structural template this mirrors (M5 P2b-ws).

//! WASI 0.2 component that exports the `zenoh:runtime@0.1.0`
//! `link-network-webrtc-component` world.
//!
//! The world combines three interfaces:
//!
//! * `interface link` (exported) — the shared `resource link` type
//!   and its per-endpoint methods (`mtu`, `local-address`, ...,
//!   `write`, `read`, `close`). Same surface every backing link
//!   component exports.
//! * `interface link-network` (exported) — the address-based
//!   factory. Exports `connect(address: string) -> result<link,
//!   link-error>`. The `link` and `link-error` types in that
//!   signature are imported from `interface link` via `use
//!   link.{link, link-error}`, so at the canonical-ABI level the
//!   returned resource is indistinguishable from any other link the
//!   caller might hold.
//! * `zenoh:host/webrtc` (imported) — the bespoke browser-supplied
//!   RTCDataChannel capability. Satisfied by the JS reference impl
//!   at `host-impl/webrtc.js` when the guest is instantiated under
//!   jco.
//!
//! ## Why this component mirrors ws-browser almost verbatim
//!
//! From the guest's point of view, an RTCDataChannel and a
//! WebSocket are shape-identical: both are message-oriented,
//! bidirectional, reliable-when-configured, and callback-driven at
//! the JS event-loop level. The M5 P2b-ws component reduces its
//! JS callbacks to a synchronous WIT surface (`recv` returns
//! `option<list<u8>>`, `None` means "no data yet"). The exact same
//! reduction works for RTCDataChannel — the only change is the
//! import path.
//!
//! What's genuinely different lives in the JS host-impl, not the
//! Rust guest: the driver has to run a signalling handshake before
//! `registerPreconnected` is called. Once the data channel is open,
//! the guest side is identical byte-for-byte to the ws-browser
//! path. That's the whole point of hiding the signalling ceremony
//! behind the preconnect-by-token contract.
//!
//! ## Sync-in-async story
//!
//! Same shape as ws-browser: the imported host calls
//! (`DataChannel::connect`, `send`, `recv`, `close`) are already
//! synchronous WIT imports — no `async fn`, no executor. The async
//! lives on the JS driver side, either between guest invocations
//! (shape-(b) with the driver's setTimeout loop) or transparently
//! inside a single guest call (shape-(a) with JSPI + the JSPI-aware
//! host-impl). The Rust code below neither knows nor cares which
//! shape the host chose; both work with the sync `recv() ->
//! option<list<u8>>` surface.
//!
//! ## Resource-lifetime decision
//!
//! Same as Phase 1 / Phase 2a / Phase 2b-ws — path (b), the WIT
//! `resource link` owns the underlying host `DataChannel` handle by
//! value. The data channel itself is a resource on the *imported*
//! side; wit-bindgen wraps it in an owning Rust type that runs its
//! drop on scope exit. We forward `close` explicitly for callers
//! that want to observe close-time errors, but drop-without-close
//! is safe: the imported resource's own drop invokes the JS-side
//! cleanup path.

// cargo-component generates bindings for the
// `link-network-webrtc-component` world into this module. See
// ../wit/link-network-webrtc.wit and the
// [package.metadata.component.target] entry in ../Cargo.toml.
#[allow(warnings)]
mod bindings;

use core::cell::RefCell;

// Two `Guest` traits — one per exported interface. Aliased at the
// `use` line so the impls below don't have to fully-qualify them.
// Same aliasing pattern the ws-browser component uses.
use bindings::exports::zenoh::runtime::link::{
    Framing, Guest as LinkGuest, GuestLink, Link as LinkResource, LinkError, Reliability,
};
use bindings::exports::zenoh::runtime::link_network::Guest as LinkNetworkGuest;

// Imports from the bespoke `zenoh:host/webrtc` capability.
use bindings::zenoh::host::webrtc::{DataChannel as HostDataChannel, RtcError as HostRtcError};

/// Fixed MTU advertisement. Matches MemoryLink, WasiTcpLink, and
/// WsBrowserLinkResource. RTCDataChannel actually has a real MTU
/// (SCTP fragment size, typically 65535 or smaller depending on the
/// underlying transport), but `u16::MAX` is the widest advertise-
/// value the WIT surface allows and there's no cheap way to
/// interrogate the underlying MTU through the JS API. Advertising
/// the max is safe: the message-preserving framing on top means the
/// guest never has to worry about MTU-shaped splits.
const WEBRTC_LINK_MTU: u16 = u16::MAX;

/// Zero-sized marker; wit-bindgen's `export!` needs a single type
/// name implementing every `Guest` trait for the world. All state
/// lives on [`WebrtcLinkResource`], the type behind the resource
/// handle.
struct Component;

/// The concrete Rust type wrapped by the WIT `resource link`. Owns
/// exactly one imported [`HostDataChannel`] plus a small amount of
/// read bookkeeping (the leftover-buffer that preserves data-
/// channel message boundaries when the caller's read buffer is
/// smaller than an inbound message).
///
/// Fields are private and the struct is deliberately not `Clone` —
/// the WIT resource is single-owner and the Rust type matches that.
pub struct WebrtcLinkResource {
    /// The imported host data channel. Its drop invokes the JS-side
    /// cleanup; explicit `close` is here for callers that want to
    /// observe close-time errors.
    inner: HostDataChannel,

    /// The signalling-token the caller passed to `connect`. Exposed
    /// via `remote-address()`. `local-address()` is a fixed
    /// placeholder because the browser JS API hides the local
    /// ICE-candidate 4-tuple (and even where it doesn't, the info
    /// is more useful in devtools than in a Rust `String`).
    remote: String,

    /// Message-boundary preservation. RTCDataChannel is message-
    /// oriented (SCTP), but the `Link` trait's `read` is byte-
    /// oriented. If a message doesn't fit in the caller's buffer,
    /// we buffer the tail here and drain it on subsequent `read`s
    /// before pulling another message from the queue. Same pattern
    /// MemoryLink, WasiTcpLink (over a message frame), and
    /// WsBrowserLinkResource all use.
    ///
    /// `RefCell` is safe on wasm32-wasip2 (single-threaded) and lets
    /// `read` mutate the buffer through `&self` — the WIT-bindgen
    /// resource-method signature takes `&self`, not `&mut self`.
    leftover: RefCell<Vec<u8>>,
}

impl WebrtcLinkResource {
    fn new(inner: HostDataChannel, remote: String) -> Self {
        Self {
            inner,
            remote,
            leftover: RefCell::new(Vec::new()),
        }
    }

    /// Map an imported `zenoh:host/webrtc.rtc-error` into the
    /// exported `zenoh:runtime/link.link-error`. Distinct variant
    /// sets so we can't just cast; the mapping is deliberately lossy
    /// on `signalling-failed`, `connection-failed`, and
    /// `invalid-state` (folded into `other` with a prefix, since the
    /// guest's outer contract has no equivalent). The two
    /// setup-time errors (`signalling-failed`, `connection-failed`)
    /// are only observable through `connect`, so the folding into
    /// `other` there is on the initial error-return path, not on a
    /// per-read basis.
    fn map_rtc_err(err: HostRtcError) -> LinkError {
        match err {
            HostRtcError::Closed => LinkError::Closed,
            HostRtcError::SignallingFailed(msg) => {
                LinkError::Io(format!("webrtc signalling failed: {msg}"))
            }
            HostRtcError::ConnectionFailed(msg) => {
                LinkError::Io(format!("webrtc connection failed: {msg}"))
            }
            HostRtcError::InvalidState(msg) => LinkError::Other(format!("invalid-state: {msg}")),
            HostRtcError::Other(msg) => LinkError::Other(msg),
        }
    }
}

/// Wire up the shared `interface link` — the resource-type binding.
/// The per-endpoint methods live on [`GuestLink`] below.
impl LinkGuest for Component {
    // Ties the WIT `resource link` to our Rust type. Same
    // marshalling on both interfaces (`link` and `link-network`)
    // because the `use link.{link, link-error}` re-export in
    // link-network.wit makes them the same canonical-ABI resource.
    type Link = WebrtcLinkResource;
}

/// Wire up `interface link-network` — the address-based factory.
///
/// `connect(address)` delegates to the imported
/// `zenoh:host/webrtc::DataChannel::connect(address)`. Per the host
/// interface's preconnect-by-token contract (see
/// wit/deps/host/webrtc.wit), the JS driver is expected to have
/// preregistered a live `RTCDataChannel` under `address` before this
/// call — the host does NOT initiate a signalling handshake here.
impl LinkNetworkGuest for Component {
    fn connect(address: String) -> Result<LinkResource, LinkError> {
        match HostDataChannel::connect(&address) {
            Ok(dc) => Ok(LinkResource::new(WebrtcLinkResource::new(dc, address))),
            Err(err) => Err(WebrtcLinkResource::map_rtc_err(err)),
        }
    }
}

impl GuestLink for WebrtcLinkResource {
    fn mtu(&self) -> u16 {
        WEBRTC_LINK_MTU
    }

    fn local_address(&self) -> String {
        // Browser JS API hides the local ICE-candidate 4-tuple for
        // privacy. Matches the M4c/M5 P2b-ws fixed-placeholder
        // convention. Prefix distinguishes this from
        // `ws-browser://local` in trace output.
        "webrtc://local".to_string()
    }

    fn remote_address(&self) -> String {
        self.remote.clone()
    }

    fn reliability(&self) -> Reliability {
        // RTCDataChannel is reliable+ordered by default (`ordered:
        // true, maxRetransmits: null, maxPacketLifeTime: null`).
        // The M7 host-impl uses defaults, so this advertisement is
        // honest. A future variant with `ordered: false` or
        // `maxRetransmits: N` would need to lower this to
        // `Unreliable`.
        Reliability::Reliable
    }

    fn framing(&self) -> Framing {
        // RTCDataChannel preserves message boundaries (SCTP is
        // message-oriented, not byte-oriented): peer's send() maps
        // 1:1 to our recv(). `Preserved` mirrors the ws-browser
        // component's advertisement.
        Framing::Preserved
    }

    fn write(&self, payload: Vec<u8>) -> Result<u32, LinkError> {
        let n = payload.len();
        self.inner
            .send(&payload)
            .map(|()| u32::try_from(n).unwrap_or(u32::MAX))
            .map_err(WebrtcLinkResource::map_rtc_err)
    }

    fn read(&self, max_bytes: u32) -> Result<Vec<u8>, LinkError> {
        let max = max_bytes as usize;

        // Fast path: leftover bytes from a previous read where the
        // caller's buffer was smaller than the inbound message.
        // Same pattern MemoryLink and WsBrowserLinkResource use.
        {
            let mut leftover = self.leftover.borrow_mut();
            if !leftover.is_empty() {
                let take = leftover.len().min(max);
                let out: Vec<u8> = leftover.drain(..take).collect();
                return Ok(out);
            }
        }

        // Slow path: pull the next message from the JS-side queue
        // via the imported host recv().
        match self
            .inner
            .recv()
            .map_err(WebrtcLinkResource::map_rtc_err)?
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
                // No data ready right now. Surface as an "other"
                // error with a well-known would-block marker
                // string. The JS driver loops on this: it detects
                // "would-block", yields to the event loop via
                // `await new Promise(r => setTimeout(...))`, and
                // calls `read` again. Between the two guest
                // invocations the JS event loop drains any pending
                // onmessage callbacks, which enqueue into the host
                // recv queue.
                //
                // Under `--async-mode jspi` this branch is
                // unreachable — the JSPI-aware host-impl always
                // resolves the recv Promise with `Some(bytes)` or
                // rejects with a terminal error; it never resolves
                // with `undefined` (`None`).
                Err(LinkError::Other("would-block".to_string()))
            }
        }
    }

    fn close(&self) -> Result<(), LinkError> {
        self.inner
            .close()
            .map_err(WebrtcLinkResource::map_rtc_err)
    }
}

// wit-bindgen `export!` wires the traits above into the WIT world's
// canonical ABI exports. The macro discovers both `Guest` impls on
// `Component` — one per interface in the world — from its
// `with_types_in` module scan.
bindings::export!(Component with_types_in bindings);
