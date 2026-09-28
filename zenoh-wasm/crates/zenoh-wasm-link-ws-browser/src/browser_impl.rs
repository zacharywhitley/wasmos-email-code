// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// wasm32-unknown-unknown-only implementation of the Link trait over
// browser WebSocket (`web_sys::WebSocket`). Reached from src/lib.rs
// behind `cfg(all(target_family = "wasm", not(target_os = "wasi")))`;
// the rest of the crate is empty on non-browser targets.
//
// Design record: docs/milestone-4c-browser-websocket-link.md.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};
use std::rc::Rc;

use async_channel::{Receiver as MpscRx, Sender as MpscTx};
use async_lock::Mutex;
use async_trait::async_trait;
use futures_channel::oneshot;
use js_sys::{ArrayBuffer, Uint8Array};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::spawn_local;
use web_sys::{BinaryType, CloseEvent, Event, MessageEvent, WebSocket};
use zenoh_wasm_link::{Link, LinkError};

/// MTU advertised by the browser WebSocket link. Matches upstream
/// Zenoh's `BatchSize::MAX` for unicast (u16::MAX) — WebSocket has no
/// meaningful MTU visible to JS, and the trait's `u16` return type is
/// its own maximum. Same choice as MemoryLink (sec 5.1 of M2a) and
/// WasiTcpLink (M2d). Callers who want a smaller effective max split
/// their own writes.
const WS_BROWSER_LINK_MTU: u16 = u16::MAX;

// ---------------------------------------------------------------------------
// Worker command channel payload
// ---------------------------------------------------------------------------

// Commands sent from the outer `BrowserWsLink` to the spawn_local
// worker task that owns the `WebSocket` handle. Each variant carries
// a oneshot reply channel so the outer async fn can await the JS-side
// result.
//
// This shape is the callback-to-async bridge: everything `!Send`
// (WebSocket, closures capturing Rc, JsValue errors) stays behind the
// spawn_local wall; the outer API only shuttles `Send` payloads
// (Vec<u8>, Result<(), LinkError>) across the channel boundary. That
// is what lets `BrowserWsLink` be `Send + Sync` under the `send`
// Cargo feature despite the browser-side machinery being `!Send`.
enum Command {
    Send {
        bytes: Vec<u8>,
        reply: oneshot::Sender<Result<(), LinkError>>,
    },
    Close {
        reply: oneshot::Sender<Result<(), LinkError>>,
    },
}

// ---------------------------------------------------------------------------
// Public struct
// ---------------------------------------------------------------------------

/// Browser WebSocket-backed [`Link`] for `wasm32-unknown-unknown`.
///
/// Construct with [`connect`]. Both directions are symmetric: the peer
/// endpoint is a WebSocket server (native `zenohd`, another wasm guest
/// behind a bridge, or any WS server that speaks the framing Zenoh
/// expects on top). There is no listener half — inbound browser
/// WebSocket accept is not exposed by the browser JS API.
///
/// # Semantics
///
/// - `is_reliable() == true` — WebSocket delivers every message in
///   order over an underlying TCP connection.
/// - `is_streamed() == false` — WebSocket preserves message
///   boundaries. See the crate docs and the design record for how
///   the leftover-buffer inside `read` preserves the boundary even
///   when the caller's buffer is smaller than the incoming message.
/// - `local_addr() == "ws-browser://local"` — the browser JS API does
///   not expose the local socket 4-tuple to the guest for privacy
///   reasons. The opaque string matches the trait's docstring saying
///   the format is impl-defined.
/// - `remote_addr()` — the URL passed to [`connect`], unmodified.
pub struct BrowserWsLink {
    // Outbound command channel (this side sends, worker receives).
    // Bounded intentionally: an unbounded outbound queue on top of an
    // unbounded browser buffered-amount is two layers of unboundedness
    // with no visible feedback. `unbounded` here lets the caller keep
    // pushing writes even if the JS-side WebSocket buffer is filling —
    // that's the browser's problem to eventually surface. See open
    // question 2 in the design record.
    cmd_tx: MpscTx<Command>,

    // Inbound message queue. JS onmessage callback (running in a
    // spawn_local task) is the producer; async `read` is the consumer.
    // Guarded by an async lock because `read` maintains leftover state
    // across calls (when the caller's buf is smaller than a whole
    // inbound message), same pattern as MemoryLink.
    rx: Mutex<ReceiveState>,

    // Cached metadata. `local` is a fixed placeholder (browser JS
    // hides the local 4-tuple); `remote` is the URL from `connect`.
    local: String,
    remote: String,

    // Idempotent-close guard. First call sends the Command::Close;
    // subsequent calls short-circuit to `Ok(())`, matching the trait
    // contract (§ Link::close doc: "Calling `close` more than once is
    // legal and returns `Ok(())`").
    closed: AtomicBool,
}

// Receive-side state — a receiver of whole inbound messages plus a
// leftover slice from a message that was too big for the last read.
// Shape identical to MemoryLink's `ReceiveState`; kept private so the
// two impls can diverge later without a public API break.
struct ReceiveState {
    rx: MpscRx<Vec<u8>>,
    leftover: Vec<u8>,
    consumed: usize,
}

impl ReceiveState {
    fn leftover_len(&self) -> usize {
        self.leftover.len().saturating_sub(self.consumed)
    }

    fn drain_leftover_into(&mut self, dst: &mut [u8]) -> usize {
        let n = self.leftover_len().min(dst.len());
        dst[..n].copy_from_slice(&self.leftover[self.consumed..self.consumed + n]);
        self.consumed += n;
        if self.consumed >= self.leftover.len() {
            self.leftover.clear();
            self.consumed = 0;
        }
        n
    }
}

// ---------------------------------------------------------------------------
// connect
// ---------------------------------------------------------------------------

/// Connect to a WebSocket URL and return the resulting [`BrowserWsLink`].
///
/// Resolves when the browser fires `onopen`. If `onerror` fires before
/// `onopen`, resolves with [`LinkError::Io`] carrying the browser's
/// error text.
///
/// The `url` is any string the browser's [`WebSocket`] constructor
/// accepts — typically `wss://host[:port]/path` or `ws://…`. Invalid
/// URLs (unsupported scheme, malformed hostname, mixed-content
/// violations) surface synchronously as [`LinkError::Io`].
///
/// # Cargo feature interaction
///
/// The returned future is `Send` under the `send` Cargo feature. All
/// `!Send` browser-side work (WebSocket construction, callback
/// installation, JS event loop hooks) runs inside a
/// [`wasm_bindgen_futures::spawn_local`] worker task; the outer future
/// only awaits `Send` channels. This matches the same trick
/// [`zenoh_wasm_runtime::impls::BrowserRuntime`] uses for `Clock::sleep`.
pub async fn connect(url: &str) -> Result<BrowserWsLink, LinkError> {
    let url_owned = url.to_owned();

    // Channels the outer future keeps hold of.
    let (cmd_tx, cmd_rx) = async_channel::unbounded::<Command>();
    let (inbound_tx, inbound_rx) = async_channel::unbounded::<Vec<u8>>();
    // Handshake reply: `Ok(())` on `onopen`, `Err(_)` on early
    // `onerror` or synchronous WebSocket-construction failure.
    let (open_tx, open_rx) = oneshot::channel::<Result<(), LinkError>>();

    let url_for_worker = url_owned.clone();
    // Spawn the worker. Everything `!Send` (WebSocket, Closure, JS
    // functions) lives entirely inside the spawn_local task's future.
    // The outer future only awaits `open_rx`, which is `Send` because
    // its payload is `Send`.
    spawn_local(async move {
        run_worker(url_for_worker, open_tx, cmd_rx, inbound_tx).await;
    });

    // Await the open handshake. Three outcomes:
    //   - Ok(Ok(())):  onopen fired first, WebSocket is live.
    //   - Ok(Err(e)):  onerror fired first (or ctor failed), report
    //                  the JS-side reason.
    //   - Err(_):      worker dropped the sender before either fired.
    //                  Shouldn't happen in practice (spawn_local tasks
    //                  don't get cancelled unless the wasm instance
    //                  itself aborts), but map to a real error rather
    //                  than panic.
    match open_rx.await {
        Ok(Ok(())) => Ok(BrowserWsLink {
            cmd_tx,
            rx: Mutex::new(ReceiveState {
                rx: inbound_rx,
                leftover: Vec::new(),
                consumed: 0,
            }),
            local: "ws-browser://local".to_owned(),
            remote: url_owned,
            closed: AtomicBool::new(false),
        }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(LinkError::Io(
            "browser websocket worker dropped before onopen fired".to_owned(),
        )),
    }
}

// ---------------------------------------------------------------------------
// Worker task (owns WebSocket + closures)
// ---------------------------------------------------------------------------

// The worker owns the WebSocket handle for its entire lifetime. It:
//
//   1. Constructs the WebSocket and forces ArrayBuffer binary type.
//   2. Installs onopen / onmessage / onclose / onerror closures.
//      Closures capture `Rc<RefCell<...>>` clones so we can access
//      shared state from the JS side without needing Send.
//   3. Awaits the handshake completion (onopen or first onerror),
//      reports back through `open_reply`.
//   4. Loops on `cmd_rx.recv()` for outbound writes and close.
//   5. Cleans up (unset callbacks, drop WebSocket + closures) on exit.
//
// Exit conditions:
//   - Handshake failed: report Err, drop everything, return.
//   - cmd_rx closed (outer BrowserWsLink dropped): drop everything.
//   - Close command received: send close, drain until cmd_rx closes.
//
// A remote-initiated onclose does NOT trigger worker exit on its own;
// it just closes `inbound_tx` so subsequent `read` calls see
// `LinkError::Closed`. Any subsequent `write` will get a JS-side
// InvalidStateError which we map to LinkError::Io. The worker stays
// alive to accept and reply to those commands until the outer
// BrowserWsLink is dropped — cheaper than juggling a second
// notification path, and it preserves the "close is a caller-driven
// operation" symmetry with the wasi-tcp Link.
async fn run_worker(
    url: String,
    open_reply: oneshot::Sender<Result<(), LinkError>>,
    cmd_rx: MpscRx<Command>,
    inbound_tx: MpscTx<Vec<u8>>,
) {
    // Synchronous ctor. Fails on invalid URL, mixed-content violation,
    // or (in some browsers) security-policy denial.
    let ws = match WebSocket::new(&url) {
        Ok(ws) => ws,
        Err(e) => {
            let _ = open_reply.send(Err(js_err("WebSocket::new", &e)));
            return;
        }
    };

    // Force ArrayBuffer binary type so onmessage.data is an
    // ArrayBuffer (not a Blob, which would require an async
    // arrayBuffer() call). Setting must happen before any data
    // arrives, which for a freshly-constructed socket means
    // immediately after construction.
    ws.set_binary_type(BinaryType::Arraybuffer);

    // Handshake sender lives inside an Rc<RefCell<Option<_>>> so both
    // onopen and onerror closures can race for it. Whichever fires
    // first takes the sender; the other finds None.
    let handshake: Rc<RefCell<Option<oneshot::Sender<Result<(), LinkError>>>>> =
        Rc::new(RefCell::new(Some(open_reply)));

    // onopen: signal Ok on the handshake channel (if not already
    // fired). Argument is a plain Event.
    let onopen = {
        let handshake = handshake.clone();
        Closure::<dyn FnMut(Event)>::new(move |_evt: Event| {
            if let Some(tx) = handshake.borrow_mut().take() {
                let _ = tx.send(Ok(()));
            }
        })
    };
    ws.set_onopen(Some(onopen.as_ref().unchecked_ref()));

    // onmessage: convert the ArrayBuffer to Vec<u8> and push into the
    // inbound queue. If the receiver has been closed (outer link
    // dropped or peer already closed), silently drop the message.
    let onmessage = {
        let inbound_tx = inbound_tx.clone();
        Closure::<dyn FnMut(MessageEvent)>::new(move |evt: MessageEvent| {
            let data = evt.data();
            // We forced Arraybuffer binary type, but a defensive cast
            // keeps us tolerant of a peer that (somehow) sent text —
            // we simply drop non-binary frames. Zenoh WS framing is
            // binary end-to-end.
            if let Ok(buf) = data.dyn_into::<ArrayBuffer>() {
                let bytes = Uint8Array::new(&buf).to_vec();
                // try_send on an unbounded channel only errors when
                // the channel is closed — we cannot back-pressure the
                // JS event loop from here without something like a
                // pending-promise gate, so the intentional design is:
                // (a) the inbound channel is unbounded so we don't drop
                // messages under normal operation, (b) if the receiver
                // side has dropped, we silently drop.
                let _ = inbound_tx.try_send(bytes);
            }
        })
    };
    ws.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));

    // onclose: close the inbound queue so `read` returns Closed.
    // Argument is a CloseEvent with code + reason, which we don't
    // currently surface — Zenoh's transport layer treats any close
    // as end-of-stream, and the reason string isn't in the Link
    // trait's contract.
    let onclose = {
        let inbound_tx = inbound_tx.clone();
        Closure::<dyn FnMut(CloseEvent)>::new(move |_evt: CloseEvent| {
            inbound_tx.close();
        })
    };
    ws.set_onclose(Some(onclose.as_ref().unchecked_ref()));

    // onerror: pre-open, resolves the handshake with Err; post-open,
    // closes the inbound channel so `read` fails. Note the WebSocket
    // onerror event on all major browsers is a bare Event, not an
    // ErrorEvent (the ErrorEvent shape is used for the window's error
    // handler). We capture what little info the browser exposes.
    let onerror = {
        let handshake = handshake.clone();
        let inbound_tx = inbound_tx.clone();
        Closure::<dyn FnMut(Event)>::new(move |evt: Event| {
            // Browsers deliberately hide the underlying network error
            // for privacy. `type_()` at least distinguishes "error"
            // from other event types; that's about all we get.
            let msg = format!("browser websocket error event: type={}", evt.type_());
            if let Some(tx) = handshake.borrow_mut().take() {
                let _ = tx.send(Err(LinkError::Io(msg)));
            } else {
                // Post-open error: force reads to unblock with Closed.
                inbound_tx.close();
            }
        })
    };
    ws.set_onerror(Some(onerror.as_ref().unchecked_ref()));

    // Command loop. Runs until cmd_rx is closed (outer link dropped).
    // A Close command does NOT exit the loop — the outer side may
    // still hold the BrowserWsLink and expect subsequent close() calls
    // to be Ok (idempotent). We drop out when the link itself drops.
    while let Ok(cmd) = cmd_rx.recv().await {
        match cmd {
            Command::Send { bytes, reply } => {
                let r = ws
                    .send_with_u8_array(&bytes)
                    .map_err(|e| js_err("WebSocket.send", &e));
                let _ = reply.send(r);
            }
            Command::Close { reply } => {
                // 1000 is the WebSocket "Normal Closure" code (RFC 6455
                // §7.4.1). Matches upstream Zenoh's native WS link's
                // close. `close_with_code` on an already-closed socket
                // is a no-op per the browser spec, so we don't need a
                // pre-check — but our own AtomicBool guard in the outer
                // struct already ensures we only reach this arm once.
                let r = ws
                    .close_with_code(1000)
                    .map_err(|e| js_err("WebSocket.close", &e));
                // Close the inbound channel too so any pending read
                // unblocks with Closed rather than hanging on the
                // callback-triggered close (which the peer may not
                // acknowledge for some time).
                inbound_tx.close();
                let _ = reply.send(r);
            }
        }
    }

    // Cleanup on exit. Unset callbacks FIRST so any late JS-scheduled
    // callback doesn't fire into a dropped Closure and panic. Then
    // drop the Closures (freeing the wasm-bindgen glue) and finally
    // the WebSocket itself (which the browser will fully close).
    ws.set_onopen(None);
    ws.set_onmessage(None);
    ws.set_onclose(None);
    ws.set_onerror(None);
    drop(onopen);
    drop(onmessage);
    drop(onclose);
    drop(onerror);
    drop(ws);
}

// Map a `JsValue` (any error from web-sys) into `LinkError::Io` with
// a human-readable prefix. `format!("{:?}", ..)` on JsValue prints
// the JS-side toString(), which for browser errors is usually
// "Error: <message>" — enough for operator diagnostics.
fn js_err(op: &str, e: &JsValue) -> LinkError {
    LinkError::Io(format!("{op}: {e:?}"))
}

// ---------------------------------------------------------------------------
// Link impl
// ---------------------------------------------------------------------------

#[cfg_attr(feature = "send", async_trait)]
#[cfg_attr(not(feature = "send"), async_trait(?Send))]
impl Link for BrowserWsLink {
    fn mtu(&self) -> u16 {
        WS_BROWSER_LINK_MTU
    }

    fn local_addr(&self) -> &str {
        &self.local
    }

    fn remote_addr(&self) -> &str {
        &self.remote
    }

    fn is_reliable(&self) -> bool {
        // WebSocket runs over TCP (or QUIC when negotiated), both of
        // which are reliable+ordered. No datagram flavor.
        true
    }

    fn is_streamed(&self) -> bool {
        // WebSocket preserves message boundaries — peer's `send()`
        // maps 1:1 to our onmessage fire. Different from TCP's
        // byte-stream semantics; see docs/milestone-4c sec 4.
        false
    }

    async fn write(&self, buf: &[u8]) -> Result<usize, LinkError> {
        if buf.is_empty() {
            return Ok(0);
        }
        // The write path: bundle the bytes into a Send command, hand
        // it to the worker, await the JS-side result.
        let (tx, rx) = oneshot::channel();
        // If cmd_tx is closed the worker has exited — treat as Closed.
        self.cmd_tx
            .send(Command::Send {
                bytes: buf.to_vec(),
                reply: tx,
            })
            .await
            .map_err(|_| LinkError::Closed)?;
        // Worker dropped the reply sender without answering ⇒ Closed.
        rx.await.map_err(|_| LinkError::Closed)??;
        // WebSocket.send accepts the whole buffer or fails — no short
        // writes on this transport, so on success we return buf.len().
        Ok(buf.len())
    }

    async fn write_all(&self, buf: &[u8]) -> Result<(), LinkError> {
        if buf.is_empty() {
            return Ok(());
        }
        // Same shape as `write` — WebSocket is atomic per message, so
        // there's no fragmentation loop to write.
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::Send {
                bytes: buf.to_vec(),
                reply: tx,
            })
            .await
            .map_err(|_| LinkError::Closed)?;
        rx.await.map_err(|_| LinkError::Closed)?
    }

    async fn read(&self, buf: &mut [u8]) -> Result<usize, LinkError> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut state = self.rx.lock().await;

        // Fast path: leftover bytes from a message that was too big
        // for a previous read. Preserves message-boundary semantics
        // because we only ever populate leftover from one message.
        if state.leftover_len() > 0 {
            return Ok(state.drain_leftover_into(buf));
        }

        // Slow path: await the next message. `recv` returns Err when
        // the sender side is closed (peer closed, we closed, or the
        // worker exited) — surface as Closed per the trait contract.
        let chunk = state.rx.recv().await.map_err(|_| LinkError::Closed)?;
        state.leftover = chunk;
        state.consumed = 0;
        Ok(state.drain_leftover_into(buf))
    }

    async fn read_exact(&self, buf: &mut [u8]) -> Result<(), LinkError> {
        // Loop over `read` until buf is full. Manual rather than using
        // AsyncReadExt::read_exact — we don't want the futures-util
        // dep just for one method, and the memory + wasi-tcp impls
        // both do the same.
        let mut filled = 0;
        while filled < buf.len() {
            let n = self.read(&mut buf[filled..]).await?;
            if n == 0 {
                // Only possible if a future edit lets `read` return
                // Ok(0) on a non-empty buf; today that's impossible
                // but the guard prevents an infinite loop.
                return Err(LinkError::Closed);
            }
            filled += n;
        }
        Ok(())
    }

    async fn close(&self) -> Result<(), LinkError> {
        // Idempotent per the trait contract. First call performs the
        // shutdown; every subsequent call is a no-op success.
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let (tx, rx) = oneshot::channel();
        // If the worker is gone the socket is already closed — treat
        // as success for idempotency.
        if self
            .cmd_tx
            .send(Command::Close { reply: tx })
            .await
            .is_err()
        {
            return Ok(());
        }
        match rx.await {
            Ok(r) => r,
            // Worker vanished mid-close — same idempotency reasoning.
            Err(_) => Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------
// Compile-time trait-shape assertions
// ---------------------------------------------------------------------------
//
// Static "does this compile" checks. If a future trait edit breaks the
// Link impl surface, the compiler catches it here rather than at a
// distant call site. Both cheap (zero runtime cost — the `const _:
// fn()` never runs) and self-documenting.

// The impl actually satisfies the Link trait.
const _: fn() = || {
    fn assert_link<T: Link>() {}
    assert_link::<BrowserWsLink>();
};

// Under the `send` feature, the struct is Send + Sync so downstream
// callers that spawn it onto a Send-requiring executor (or hold a
// `&BrowserWsLink` across await points on such an executor) compile.
// Not tautological: it would fail today if we accidentally added a
// `!Send` field (e.g. a `web_sys::WebSocket` directly on the struct).
#[cfg(feature = "send")]
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<BrowserWsLink>();
};

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
//
// These tests require a real browser to run — the browser globals
// (WebSocket, Event, MessageEvent, CloseEvent) do not exist under
// node.js unless polyfilled. They compile under `cargo test --target
// wasm32-unknown-unknown --no-run` without any runner installed.
//
// To execute:
//
//     # Match the wasm-bindgen version resolved by the workspace.
//     cargo install -f wasm-bindgen-cli \
//         --version "$(cargo tree -p wasm-bindgen \
//         --manifest-path crates/zenoh-wasm-link-ws-browser/Cargo.toml \
//         --depth 0 --target wasm32-unknown-unknown 2>/dev/null \
//         | head -n1 | awk '{print $2}' | sed 's/^v//')"
//
//     # Point at one of the two supported drivers.
//     export CHROMEDRIVER=$(which chromedriver)   # or:
//     export GECKODRIVER=$(which geckodriver)
//
//     # Wire in a runner via .cargo/config.toml (not committed —
//     # see docs/milestone-4c sec 5 for the exact snippet).
//     cargo test -p zenoh-wasm-link-ws-browser \
//         --target wasm32-unknown-unknown -- --nocapture
//
// The "roundtrip against a real WS server" test needs a peer. For
// browser-hosted CI, an echo server bound to localhost:8765 works;
// the test URL should be overridable via a fixed constant so an
// operator can swap it. Wiring that up (and setting up the echo
// server) is out of scope for this milestone.

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    // These tests need real browser WebSocket, MessageEvent, etc.
    // Node.js doesn't have them; pin to a browser runner.
    wasm_bindgen_test_configure!(run_in_browser);

    // Exercises `connect` end-to-end: we deliberately connect to a
    // non-routable URL so the test fails fast rather than hanging.
    // The assertion is on the error shape (LinkError::Io), not on a
    // successful roundtrip — that would need a live echo server.
    //
    // We match manually rather than `.expect_err()` because
    // `BrowserWsLink` doesn't (yet) implement `Debug` — see open
    // questions in the design record for whether it should.
    #[wasm_bindgen_test]
    async fn connect_bad_url_errors_cleanly() {
        // Reserved-doc IP + closed port — browser rejects with an
        // error event rather than hanging on the TCP handshake.
        match connect("ws://127.0.0.1:1/").await {
            Ok(_link) => panic!("connect to a closed port unexpectedly succeeded"),
            Err(LinkError::Io(_)) => { /* expected */ }
            Err(other) => panic!("expected Io error, got {other:?}"),
        }
    }

    // Metadata surface (no network activity): verify the fixed shape.
    // We can't easily construct a BrowserWsLink without connecting, so
    // we hit the same code path (LinkError::Io) then check that the
    // *would-be* remote URL and the fixed local placeholder line up
    // with the API's documented contract via a stub connection that
    // never succeeds. See open questions in docs/milestone-4c for
    // whether to add a testing-only constructor here.
    //
    // (Placeholder: a real metadata test needs either a testing-only
    // constructor or a running echo server, both out of scope.)
}
