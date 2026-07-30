// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Browser end-to-end demo body — reached from `src/lib.rs` only under
// `cfg(all(feature = "browser", target_family = "wasm",
//          not(target_os = "wasi")))`.
//
// Flow (mirrors docs/milestone-4b-end-to-end-run.md §2, but with the
// browser WebSocket link substituted for wasi:sockets/tcp):
//
//   1. Take the target zenohd URL as a parameter (e.g.
//      `ws://127.0.0.1:7448`) — env vars don't exist in the browser.
//      `zenohd` must be listening on a `ws/…` endpoint (built with
//      `transport_ws`, which is part of upstream `zenoh`'s default
//      feature set).
//   2. Open a browser WebSocket via
//      `zenoh_wasm_link_ws_browser::connect(url)` — an async call
//      producing our portable `Link`.
//   3. Wrap the resulting link via `zenoh_wasm_link_external::
//      PortableLink` (M3-outer's reverse adapter, same crate M4b uses).
//   4. Register the wrapped `Arc<dyn LinkUnicastTrait>` with
//      `zenoh_link_external::ExternalLinkRegistry::shared()` via
//      `register_endpoint(&endpoint, arc)`, so patch 0013's
//      `canonical_key` normalization is exercised end-to-end.
//   5. Build a `zenoh::Config` for client mode with the endpoint,
//      `open` a session, declare a subscriber and publisher on
//      `demo/m4c/echo`, put a payload, wait for the echo, assert
//      equality.
//
// If the WebSocket connect fails (nothing listening, TLS/CSP violation,
// mixed-content block), we return a `Fail` with a diagnostic — the
// caller (test or JS start()) surfaces it through the console or the
// test framework's panic mechanism.
//
// The top-level executor is `wasm-bindgen-futures::spawn_local` (either
// via the `#[wasm_bindgen_test]` runner or the JS-side `start()` binding).
// Deliberately NOT `futures_executor::block_on` — the browser executor
// is entirely cooperative; there is no "block a thread" primitive in
// wasm32-unknown-unknown. Every `.await` yields the current microtask
// and lets JS event-loop tasks (including WebSocket callbacks that feed
// our own `BrowserWsLink` worker) run.
//
// Zenoh's internal `ZRuntime::block_in_place` is patched on wasm
// (patch 0001) to call `Handle::block_on` on a tokio current-thread
// runtime, which on wasm32-unknown-unknown *may* still trip up under
// nested-runtime detection if we drove our top level with tokio.
// Because we don't, only the ZRuntime pool's tokio runtimes are in
// scope, and their `block_on` calls fire from a `poll` context that
// does NOT itself sit in a tokio runtime — exactly the same shape
// M4b works around by using `futures_executor::block_on` for its
// top level.
//
// See docs/milestone-4c-browser-websocket-run.md for the full
// discussion.

use std::str::FromStr;
use std::sync::Arc;

use wasm_bindgen::JsValue;
use web_sys::console;
use zenoh::Config;
use zenoh_link_commons::LinkUnicastTrait;
use zenoh_link_external::ExternalLinkRegistry;
use zenoh_protocol::core::EndPoint;
use zenoh_wasm_link::Link;
use zenoh_wasm_link_external::PortableLink;
use zenoh_wasm_link_ws_browser::connect as ws_connect;

// Registry key + key-expression + payload. Constants so a follow-up
// diagnostic reader can spot them at a glance. Match the M4b shape
// with the milestone tag swapped.
const REGISTRY_ENDPOINT: &str = "ext/zenohd-browser-ws";
const KEY_EXPR: &str = "demo/m4c/echo";
const PAYLOAD: &[u8] = b"hello from wasm32-unknown via zenoh::open";

/// Result surface for callers. `Fail` carries a human-readable reason
/// so the JS `start` binding and the `#[wasm_bindgen_test]` test can
/// each surface it appropriately (console.error / panic!).
pub enum DemoResult {
    /// Full round-trip: session opened, subscriber declared, put sent,
    /// echo received, payload matched.
    Pass,
    /// Failed at some step. The message names the step and includes
    /// the underlying error text.
    Fail(String),
}

/// Drive the whole demo flow.
///
/// Returns [`DemoResult::Pass`] on success, [`DemoResult::Fail`] with a
/// human-readable diagnostic otherwise. Never panics for expected
/// failure modes; unrecoverable panics (e.g. inside upstream
/// `zenoh::open`'s internal `Handle::block_on`) surface through the
/// panic hook the caller installed.
///
/// `url` is any string the browser's `WebSocket` constructor accepts —
/// typically `ws://host:port` for loopback / same-origin dev, or
/// `wss://host[:port]/path` for TLS. Loopback numeric addresses
/// require no DNS.
pub async fn run_demo(url: &str) -> DemoResult {
    log(&format!("[m4c] target zenohd URL: {url}"));
    log(&format!("[m4c] registry endpoint: {REGISTRY_ENDPOINT}"));

    // -----------------------------------------------------------------
    // Step 1: open the browser WebSocket.
    //
    // `ws_connect` (from `zenoh-wasm-link-ws-browser`) resolves on
    // `onopen`. It fails early with `LinkError::Io` if `WebSocket::new`
    // throws synchronously (invalid URL, mixed-content violation, CSP
    // denial) or if `onerror` fires before `onopen` (TCP RST, TLS
    // rejection, closed port).
    // -----------------------------------------------------------------
    let link = match ws_connect(url).await {
        Ok(link) => {
            log(&format!(
                "[m4c] WebSocket connected: local={} remote={}",
                link.local_addr(),
                link.remote_addr()
            ));
            link
        }
        Err(e) => {
            let msg = format!("WebSocket connect to {url} failed: {e}");
            error(&msg);
            error("[m4c] hints:");
            error("[m4c]   - is a native zenohd listening at that URL?");
            error(
                "[m4c]     (start it via `zenohd --no-multicast-scouting -l ws/HOST:PORT`",
            );
            error("[m4c]      built with `--features transport_ws`)");
            error(
                "[m4c]   - if the URL is `wss://`, does the page origin allow the certificate?",
            );
            error(
                "[m4c]   - CSP `connect-src` in the embedding page must allow the target URL",
            );
            return DemoResult::Fail(msg);
        }
    };

    // -----------------------------------------------------------------
    // Step 2: wrap the portable Link as an upstream LinkUnicastTrait.
    //
    // `PortableLink::new` builds `ext/…` locators from the underlying
    // link's local/remote address strings; those are what the
    // registry's LinkManagerUnicastExternal will read back via
    // `get_src` / `get_dst` after registry lookup. Same shape as M4b
    // uses on the wasip2 side; the trait-object cast requires the
    // link to be Send+Sync, which BrowserWsLink is under the `send`
    // feature (see its browser_impl.rs assert_send_sync const check).
    // -----------------------------------------------------------------
    let wrapped = match PortableLink::new(link) {
        Ok(p) => p,
        Err(e) => {
            let msg = format!("PortableLink::new failed: {e}");
            error(&msg);
            error(
                "[m4c] hint: this usually means the BrowserWsLink's local or remote address \
                 contained a `?` or `#` — see crates/zenoh-wasm-link-external/src/adapter.rs \
                 for the Locator constraint (upstream `Locator::new` rejects those characters \
                 as metadata / config separators). Our BrowserWsLink returns `ws-browser://local` \
                 and the URL as-is; unusual characters in the connect URL are the culprit.",
            );
            return DemoResult::Fail(msg);
        }
    };
    let arc: Arc<dyn LinkUnicastTrait> = Arc::new(wrapped);
    log(&format!(
        "[m4c] wrapped as PortableLink; src={} dst={}",
        arc.get_src(),
        arc.get_dst()
    ));

    // -----------------------------------------------------------------
    // Step 3: register the wrapped link with the shared registry.
    //
    // `register_endpoint` runs `canonical_key(&endpoint)` internally
    // (patch 0013) so the string we register under matches exactly
    // what `LinkManagerUnicastExternal::new_link` will look up on the
    // session-open path. Using `register_endpoint` (instead of raw
    // `register`) commits us to whatever canonicalization upstream
    // may add in the future.
    //
    // The consume-on-lookup contract means a re-connect would need
    // a re-register. For this one-shot demo, one registration is
    // enough.
    // -----------------------------------------------------------------
    let endpoint = match EndPoint::from_str(REGISTRY_ENDPOINT) {
        Ok(ep) => ep,
        Err(e) => {
            let msg = format!("EndPoint::from_str({REGISTRY_ENDPOINT}) failed: {e}");
            error(&msg);
            return DemoResult::Fail(msg);
        }
    };
    ExternalLinkRegistry::shared().register_endpoint(&endpoint, arc);
    log(&format!("[m4c] registered under {REGISTRY_ENDPOINT}"));

    // -----------------------------------------------------------------
    // Step 4: build the client-mode Config.
    //
    // Same shape as M4b: `insert_json5` on the stable public API of
    // `zenoh::Config` — no `zenoh_config` types, no `unstable` cargo
    // feature. Client mode triggers the wasm-patched
    // `orchestrator::start_client` (patch 0011) which skips multicast
    // scouting and goes straight to `connect_peers` for our explicit
    // endpoint.
    // -----------------------------------------------------------------
    let mut config = Config::default();
    if let Err(e) = config.insert_json5("mode", "\"client\"") {
        let msg = format!("set mode=client failed: {e}");
        error(&msg);
        return DemoResult::Fail(msg);
    }
    let endpoints_json = format!("[\"{REGISTRY_ENDPOINT}\"]");
    if let Err(e) = config.insert_json5("connect/endpoints", &endpoints_json) {
        let msg = format!("set connect.endpoints failed: {e}");
        error(&msg);
        return DemoResult::Fail(msg);
    }
    log(&format!(
        "[m4c] config built: mode=Client connect.endpoints=[{REGISTRY_ENDPOINT}]"
    ));

    // -----------------------------------------------------------------
    // Step 5: open the session. This is where the External path is
    // exercised end-to-end on the browser side.
    //
    //   Session::new
    //     → RuntimeBuilder::build (TransportManager built)
    //     → Runtime::start (patched wasm start_client per patch 0011)
    //     → connect_peers → peer_connector
    //     → TransportManager::open_transport_unicast
    //     → LinkManagerUnicastExternal::new_link
    //     → registry.take(canonical_key("ext/zenohd-browser-ws"))
    //         → our Arc<PortableLink> → open_link → Init/Open FSM
    //     → TransportUnicast handed back → Session ready.
    //
    // If this call panics with "Cannot start a runtime from within a
    // runtime", we've discovered a browser-only nested-block_on site
    // that patch 0016 didn't cover — see `docs/milestone-4c-browser-
    // websocket-run.md` §6.1 for the follow-up doc/patch pattern.
    // -----------------------------------------------------------------
    let session = match zenoh::open(config).await {
        Ok(s) => {
            log("[m4c] zenoh::open succeeded; session ready");
            s
        }
        Err(e) => {
            let msg = format!("zenoh::open failed: {e}");
            error(&msg);
            error(
                "[m4c] hint: the WebSocket handshake succeeded but the Zenoh Init/Open FSM did not. \
                 Common causes:",
            );
            error("[m4c]   - the peer is not a Zenoh node (wrong port?)");
            error(
                "[m4c]   - the peer is not built with `--features transport_ws` — a naive \
                 `-l tcp/…` zenohd won't accept a WebSocket handshake",
            );
            error(
                "[m4c]   - subprotocol mismatch — future zenohd versions may require a specific \
                 subprotocol; see M4c design record open question 3",
            );
            return DemoResult::Fail(msg);
        }
    };

    // -----------------------------------------------------------------
    // Step 6: declare subscriber → publish → recv echo → assert.
    //
    // Same shape as M4b. Zenoh's client-mode session echoes local
    // publications back through the router when the router's routing
    // table announces the subscription — which happens as part of
    // declare_subscriber's return. No `tokio::time::timeout` wrapper
    // is available on wasm32-unknown-unknown (no rt-multi-thread on
    // wasm), so a hang here means the router did not deliver the
    // echo; operator inspects zenohd logs to diagnose.
    // -----------------------------------------------------------------
    let subscriber = match session.declare_subscriber(KEY_EXPR).await {
        Ok(sub) => sub,
        Err(e) => {
            let msg = format!("declare_subscriber({KEY_EXPR}) failed: {e}");
            error(&msg);
            return DemoResult::Fail(msg);
        }
    };
    log(&format!("[m4c] subscriber declared on {KEY_EXPR}"));

    if let Err(e) = session.put(KEY_EXPR, PAYLOAD).await {
        let msg = format!("put on {KEY_EXPR} failed: {e}");
        error(&msg);
        return DemoResult::Fail(msg);
    }
    log(&format!("[m4c] put {} bytes on {KEY_EXPR}", PAYLOAD.len()));

    let sample = match subscriber.recv_async().await {
        Ok(sample) => sample,
        Err(e) => {
            let msg = format!("subscriber.recv_async failed: {e}");
            error(&msg);
            return DemoResult::Fail(msg);
        }
    };

    let payload_bytes = sample.payload().to_bytes();
    if payload_bytes.as_ref() == PAYLOAD {
        log(&format!(
            "[m4c] echo received on {}: {} bytes, payload matches",
            sample.key_expr(),
            payload_bytes.len()
        ));
        log("[m4c] demo complete: PASS");
        DemoResult::Pass
    } else {
        let msg = format!(
            "payload mismatch: expected {:?}, got {:?}",
            PAYLOAD,
            payload_bytes.as_ref()
        );
        error(&msg);
        DemoResult::Fail(msg)
    }
}

// Small console helpers so every diagnostic goes through the same
// path. In a browser, `console::log_1` renders to the devtools
// console; `console::error_1` gets a red icon; both are stringified
// via JSON in the browser's console formatter, matching what a real
// developer would see when debugging.
fn log(s: &str) {
    console::log_1(&JsValue::from_str(s));
}

fn error(s: &str) {
    console::error_1(&JsValue::from_str(s));
}
