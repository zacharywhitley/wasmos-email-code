// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Wasip2 end-to-end demo body — reached from `src/main.rs` only under
// `cfg(all(feature = "wasip2", target_family = "wasm", target_os = "wasi"))`.
//
// Flow (matches docs/milestone-4b-wasip2-tcp-interop.md §2):
//
//   1. Read the target zenohd address from ZENOH_M4B_ADDR (default
//      `127.0.0.1:7447`).
//   2. Open a wasi:sockets/tcp connection via
//      `WasiTcpLink::connect(addr)` — a *sync* call producing our
//      portable `Link`.
//   3. Wrap the resulting link via `zenoh_wasm_link_external::PortableLink`
//      (M3-outer's reverse adapter, imported directly now that its
//      wasm-blocking `compile_error!` has been relaxed — see
//      `docs/milestone-4b-wasip2-tcp-interop.md` §3.1).
//   4. Register the wrapped `Arc<dyn LinkUnicastTrait>` with
//      `zenoh_link_external::ExternalLinkRegistry::shared()` under the
//      key `ext/zenohd-wasi-tcp`.
//   5. Build a `zenoh::Config` for client mode with that endpoint,
//      `open` a session, declare a subscriber and publisher on
//      `demo/m4b/echo`, put a payload, wait for the echo, assert
//      equality, exit.
//
// If the TCP connect step fails (nothing listening, denied by the
// wasmtime capability set, address invalid, etc.) we print a clean
// diagnostic and exit(1) so the wasmtime run is easy to interpret from a
// script or CI job.
//
// The top-level executor is `futures_executor::block_on` — deliberately
// NOT a tokio runtime. On wasm, zenoh's internal `ZRuntime::block_in_place`
// (used from several sync callsites in `zenoh/src/net/runtime/mod.rs`)
// delegates to `Handle::block_on` on one of its own tokio runtimes. If our
// top-level were a `tokio::runtime::Runtime::block_on`, that inner
// `Handle::block_on` would panic with "Cannot start a runtime from within
// a runtime". `futures_executor::block_on` doesn't establish a tokio
// runtime context, so zenoh's ZRuntimes are free to `block_on` their own
// handles. This is the same executor `WasiTcpLink`'s tests use — see M2d
// design record §2 and this crate's doc for the full discussion.

use std::sync::Arc;

use zenoh::Config;
use zenoh_link_commons::LinkUnicastTrait;
use zenoh_link_external::ExternalLinkRegistry;
use zenoh_wasm_link::Link;
use zenoh_wasm_link_external::PortableLink;
use zenoh_wasm_link_wasi_tcp::WasiTcpLink;

// Deliberate: use `zenoh::Config`'s stable public API only (no `zenoh`
// `unstable` feature). `insert_json5` accepts JSON5 path/value pairs on
// the same config tree the deep zenoh_config API exposes, so it can
// express `mode` and `connect.endpoints` without importing
// `zenoh_config` types (`Deref`/`DerefMut` on `zenoh::Config` are
// `#[unstable]`-gated at `upstream/zenoh/zenoh/src/api/config.rs:161`).

// Registry key + key-expression + payload. Constants so a follow-up
// diagnostic reader can spot them at a glance.
const REGISTRY_KEY: &str = "ext/zenohd-wasi-tcp";
const KEY_EXPR: &str = "demo/m4b/echo";
const PAYLOAD: &[u8] = b"hello from wasip2 via zenoh::open";
const DEFAULT_ADDR: &str = "127.0.0.1:7447";

/// Entry-point invoked from `main.rs` under the wasip2 cfg. Drives the
/// async body via `futures_executor::block_on` (see the module header
/// for why NOT tokio).
pub fn main() {
    // Non-panicking startup diagnostics first, so a failed dep in the
    // dep graph doesn't hide behind a stack trace.
    let addr = std::env::var("ZENOH_M4B_ADDR").unwrap_or_else(|_| DEFAULT_ADDR.to_string());
    eprintln!("[m4b] target zenohd address: {addr}");
    eprintln!("[m4b] registry key: {REGISTRY_KEY}");

    let exit_code = futures_executor::block_on(async move { run(&addr).await });

    // Exit before any static-storage drop code runs, so
    // `ZRuntimePool::drop`'s `std::thread::spawn` (unsupported on wasip2
    // without wasi-threads) is never reached. This mirrors what a
    // production wasip2 embedding would do — atexit-driven cleanup is a
    // native concept only.
    std::process::exit(exit_code);
}

// The demo body. Returns a process exit code (0 = success, 1 = failure).
// Every failure path prints a `[m4b] error: …` diagnostic before
// returning so the wasmtime run output is self-describing.
async fn run(addr: &str) -> i32 {
    // ---------------------------------------------------------------
    // Step 1: open the wasi:sockets/tcp connection.
    //
    // `WasiTcpLink::connect` is intentionally SYNC (see M2d design doc
    // §2/§3): the wasip2 std::net::TcpStream::connect it wraps blocks the
    // whole wasm instance until the three-way handshake completes or
    // fails. That block happens right here inside the async body — the
    // returned future resolves on first poll (identical shape to what
    // `WasiTcpLink::read/write` do later; the ceiling is single-link
    // concurrency, which upstream Zenoh's task-per-link design tolerates).
    // ---------------------------------------------------------------
    let link = match WasiTcpLink::connect(addr) {
        Ok(link) => {
            eprintln!(
                "[m4b] wasi:sockets/tcp connected: local={} remote={}",
                link.local_addr(),
                link.remote_addr()
            );
            link
        }
        Err(e) => {
            // Common causes:
            //   - `zenohd` not running at the given address
            //   - wasmtime not run with `-S inherit-network -S tcp`
            //   - the address is malformed
            // Report all three possibilities so the reader doesn't have
            // to squint at the LinkError to guess which one bit them.
            eprintln!("[m4b] error: wasi:sockets/tcp connect to {addr} failed: {e}");
            eprintln!("[m4b] hints:");
            eprintln!("[m4b]   - is a native zenohd listening on {addr}?");
            eprintln!("[m4b]     (start it via `zenohd --listen tcp/{addr}` on the host)");
            eprintln!(
                "[m4b]   - is wasmtime run with `-S inherit-network -S tcp`? \
                 The crate-local .cargo/config.toml wires that up for \
                 `cargo run --target wasm32-wasip2` automatically."
            );
            eprintln!("[m4b]   - is ZENOH_M4B_ADDR a valid host:port?");
            return 1;
        }
    };

    // ---------------------------------------------------------------
    // Step 2: wrap the portable Link as an upstream LinkUnicastTrait.
    //
    // `PortableLink::new` builds `ext/…` locators from the underlying
    // link's local/remote address strings; those locators are what
    // `LinkManagerUnicastExternal` will read back via `get_src` /
    // `get_dst` after registry lookup. The registry key we register
    // under (REGISTRY_KEY) is what the Session's `connect.endpoints`
    // configuration point at — see step 5.
    //
    // The `Arc<dyn LinkUnicastTrait>` cast is what
    // `ExternalLinkRegistry::register` takes. `Arc<PortableLink>`
    // coerces to that trait object because `LinkUnicastTrait: Send +
    // Sync` and `PortableLink` satisfies both (asserted by the
    // static_assertions test on M3-outer's own copy).
    // ---------------------------------------------------------------
    let wrapped = match PortableLink::new(link) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[m4b] error: wrapping link as PortableLink failed: {e}");
            eprintln!(
                "[m4b] hint: this usually means the wasi:sockets/tcp \
                 local_addr or remote_addr contained a `?` or `#` — see \
                 `crates/zenoh-wasm-link-external/src/adapter.rs` for \
                 the Locator constraint (upstream `Locator::new` rejects \
                 those characters as metadata / config separators)."
            );
            return 1;
        }
    };
    let arc: Arc<dyn LinkUnicastTrait> = Arc::new(wrapped);
    eprintln!("[m4b] wrapped as PortableLink; src={} dst={}", arc.get_src(), arc.get_dst());

    // ---------------------------------------------------------------
    // Step 3: register the wrapped link with the shared registry.
    //
    // `ExternalLinkRegistry::shared()` is a `OnceLock` process-wide
    // singleton (patch 0007). We register BEFORE calling `zenoh::open`
    // because `LinkManagerUnicastExternal::new_link` will take the entry
    // out of the map when the session dials our endpoint — a
    // consume-on-lookup contract; re-dial would need re-registration.
    // For a one-shot demo this is exactly the shape we want.
    // ---------------------------------------------------------------
    ExternalLinkRegistry::shared().register(REGISTRY_KEY, arc);
    eprintln!("[m4b] registered under {REGISTRY_KEY}");

    // ---------------------------------------------------------------
    // Step 4: build the client-mode Config.
    //
    // `zenoh::Config` derefs to `zenoh_config::Config`, so we manipulate
    // the mode and the connect-endpoints list through that. Client mode
    // is what pulls the wasm-side `orchestrator::start_client` (patch
    // 0011) which skips multicast scouting and goes straight to
    // `connect_peers`. `EndPoint::from_str("ext/zenohd-wasi-tcp")`
    // parses under upstream's Endpoint grammar (protocol="ext",
    // address="zenohd-wasi-tcp", no metadata / config).
    // ---------------------------------------------------------------
    let mut config = Config::default();
    if let Err(e) = config.insert_json5("mode", "\"client\"") {
        eprintln!("[m4b] error: set mode=client failed: {e}");
        return 1;
    }
    // `connect.endpoints` accepts either a single Unique list (all modes
    // share it) or a per-mode map. Setting a plain JSON array puts the
    // list in `ModeDependentValue::Unique(_)` — fine here because only
    // client mode reads `connect.endpoints.client()` on the wasm
    // start-client path (patched at `orchestrator.rs:219`). JSON escaping
    // for the endpoint string is minimal (no `?`/`#`/`\`/`"` in
    // REGISTRY_KEY), so `format!(r#"[..]"#)` is sufficient.
    let endpoints_json = format!("[\"{REGISTRY_KEY}\"]");
    if let Err(e) = config.insert_json5("connect/endpoints", &endpoints_json) {
        eprintln!("[m4b] error: set connect.endpoints failed: {e}");
        return 1;
    }
    eprintln!("[m4b] config built: mode=Client connect.endpoints=[{REGISTRY_KEY}]");

    // ---------------------------------------------------------------
    // Step 5: open the session. This is where the External path gets
    // exercised end-to-end.
    //
    //   Session::new
    //     → RuntimeBuilder::build (TransportManager built)
    //     → Runtime::start (patched wasm start_client)
    //     → connect_peers → peer_connector
    //     → TransportManager::open_transport_unicast
    //     → LinkManagerUnicastExternal::new_link
    //     → registry.take("ext/zenohd-wasi-tcp") → our Arc<PortableLink>
    //     → open_link → Init/Open handshake FSM
    //     → TransportUnicast handed back → Session ready.
    // ---------------------------------------------------------------
    let session = match zenoh::open(config).await {
        Ok(s) => {
            eprintln!("[m4b] zenoh::open succeeded; session ready");
            s
        }
        Err(e) => {
            eprintln!("[m4b] error: zenoh::open failed: {e}");
            eprintln!(
                "[m4b] hint: the wasi:sockets/tcp connection succeeded but the \
                 Zenoh Init/Open handshake did not complete. Common causes:"
            );
            eprintln!("[m4b]   - the peer is not a Zenoh node (wrong port?)");
            eprintln!(
                "[m4b]   - the peer speaks a version incompatible with 1.9.0"
            );
            eprintln!(
                "[m4b]   - the WasiTcpLink's sync-in-async bridge deadlocked \
                 with the transport's task scheduling (see M2d design doc \
                 §3.2 for the single-link-per-task constraint)"
            );
            return 1;
        }
    };

    // ---------------------------------------------------------------
    // Step 6: declare subscriber before publisher; put; recv; assert.
    //
    // Subscriber default handler is a flume channel of Samples; the
    // canonical wasip2-friendly shape is `subscriber.recv_async().await`
    // wrapped in `tokio::time::timeout` so the test doesn't hang
    // indefinitely if the peer never echoes.
    // ---------------------------------------------------------------
    let subscriber = match session.declare_subscriber(KEY_EXPR).await {
        Ok(sub) => sub,
        Err(e) => {
            eprintln!("[m4b] error: declare_subscriber({KEY_EXPR}) failed: {e}");
            return 1;
        }
    };
    eprintln!("[m4b] subscriber declared on {KEY_EXPR}");

    if let Err(e) = session.put(KEY_EXPR, PAYLOAD).await {
        eprintln!("[m4b] error: put on {KEY_EXPR} failed: {e}");
        return 1;
    }
    eprintln!("[m4b] put {} bytes on {KEY_EXPR}", PAYLOAD.len());

    // The subscriber sees our own put here because Zenoh's client-mode
    // session echoes local publications back to local subscribers on
    // matching key expressions. That is exactly the observation this
    // demo wants: the transport-external path carried a real put and
    // its echo back through a real zenohd via `wasi:sockets/tcp`.
    //
    // No `tokio::time::timeout` wrapper — we're not in a tokio runtime
    // (see module header). A hang here (subscriber never receives)
    // means the router did not route the put back to us, likely a
    // routing / whatami mismatch. Operators can Ctrl-C and check the
    // zenohd side; a deferred follow-up may re-add a bounded wait via
    // a hand-rolled `wasi:io/poll`-driven timer once one exists in the
    // codebase.
    let sample = match subscriber.recv_async().await {
        Ok(sample) => sample,
        Err(e) => {
            eprintln!("[m4b] error: subscriber.recv_async failed: {e}");
            return 1;
        }
    };

    let payload_bytes = sample.payload().to_bytes();
    if payload_bytes.as_ref() == PAYLOAD {
        eprintln!(
            "[m4b] echo received on {}: {} bytes, payload matches",
            sample.key_expr(),
            payload_bytes.len()
        );
        eprintln!("[m4b] demo complete: PASS");
        0
    } else {
        eprintln!(
            "[m4b] error: payload mismatch: expected {:?}, got {:?}",
            PAYLOAD,
            payload_bytes.as_ref()
        );
        1
    }
}
