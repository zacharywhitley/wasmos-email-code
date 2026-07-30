// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 4 — wasmtime host that round-trips the composed
// session component. See docs/milestone-5-p4-session-component.md.
//
// The host does the minimum needed to prove the loop:
//
//   1. Load the pre-composed .wasm (session + wasi-tcp link provider,
//      composed by wac at scripts/m5p4-session-e2e.sh time — see the
//      script header).
//   2. Instantiate under wasmtime with WASI 0.2 host bindings +
//      TCP/network grants.
//   3. Call `session.open("...")` with a client-mode config pointing
//      at a running zenohd via `ext/127.0.0.1:7447` — the session
//      component's `open` body invokes the imported
//      `link-network::connect("127.0.0.1:7447")`, dials via
//      `wasi:sockets/tcp`, wraps as portable Link, registers in the
//      per-session ExternalLinkRegistry, and opens the Zenoh session.
//   4. Call `session.subscribe("demo/m5p4/**")`.
//   5. Call `session.put("demo/m5p4/echo", b"hello-p4")`. Zenoh's
//      client-mode session echoes local publications back to local
//      subscribers on matching key expressions — same shape m4b_demo
//      relies on.
//   6. Poll `subscription.next-sample()` up to N times with a small
//      sleep between; expect the echo within the budget.
//   7. Call `subscription.close()`; call `session.close()`.
//   8. Print `session roundtrip OK`, exit 0.
//
// Failures print `[m5p4] error: …` and exit 1.

use std::thread;
use std::time::Duration;

use wasmtime::component::{Component, Linker};
use wasmtime::error::Context;
use wasmtime::{bail, Config, Engine, Result, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// Generate bindings for the exported world of the COMPOSED component.
// After `wac plug`, the composed component has NO imports of
// `zenoh:runtime/link*` (the wasi-tcp component satisfied them) — its
// world is just `export zenoh:runtime/session`. So we bind against
// `session-component` world's *exported* interface set. The bindgen
// macro accepts a bare `world: "session-component"` — cargo-component
// resolves it against the workspace-root WIT package.
wasmtime::component::bindgen!({
    path: "../../wit",
    world: "session-component",
});

/// Wasmtime store data — WASI ctx + resource table.
struct HostState {
    ctx: WasiCtx,
    table: ResourceTable,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.ctx,
            table: &mut self.table,
        }
    }
}

const DEFAULT_ADDR: &str = "127.0.0.1:7447";
const KEY_EXPR: &str = "demo/m5p4/echo";
const KEY_SEL: &str = "demo/m5p4/**";
const PAYLOAD: &[u8] = b"hello-p4";
const POLL_LIMIT: u32 = 200;
const POLL_INTERVAL: Duration = Duration::from_millis(50);

fn main() -> Result<()> {
    let addr = std::env::var("ZENOH_M5P4_ADDR").unwrap_or_else(|_| DEFAULT_ADDR.to_string());
    let composed_path = std::env::var("ZENOH_M5P4_COMPOSED").unwrap_or_else(|_| {
        // Default location the e2e script writes to.
        format!(
            "{}/../../target/m5p4/session-composed.wasm",
            env!("CARGO_MANIFEST_DIR")
        )
    });
    eprintln!("[m5p4] composed .wasm: {composed_path}");
    eprintln!("[m5p4] zenohd address: {addr}");

    // -------------------------------------------------------------
    // Wasmtime setup.
    // -------------------------------------------------------------
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config).context("Engine::new")?;
    let component =
        Component::from_file(&engine, &composed_path).context("Component::from_file")?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    // Adds ALL of wasi 0.2 (cli, io, filesystem, clocks, random,
    // sockets) — the composed component imports each incidentally
    // via std, so we can't be selective.
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
        .context("add wasmtime-wasi to linker")?;

    // -------------------------------------------------------------
    // WASI context: inherit network / stdout / stderr and grant TCP
    // + DNS. Same grant set as the Phase 2a wasi-tcp host, so the
    // guest's `link-network::connect(...)` can reach the zenohd
    // listening on ${addr}.
    // -------------------------------------------------------------
    let ctx = WasiCtxBuilder::new()
        .inherit_stdout()
        .inherit_stderr()
        .inherit_network()
        .allow_tcp(true)
        .allow_ip_name_lookup(true)
        .build();
    let mut store = Store::new(
        &engine,
        HostState {
            ctx,
            table: ResourceTable::new(),
        },
    );

    // -------------------------------------------------------------
    // Instantiate. `SessionComponent` is the generated bindings for
    // the `session-component` world; its `session()` accessor
    // returns the exported `zenoh:runtime/session` surface.
    // -------------------------------------------------------------
    let bindings = SessionComponent::instantiate(&mut store, &component, &linker)
        .context("instantiate session-component")?;

    // -------------------------------------------------------------
    // Step 1: open. Build a client-mode config with the ext/… endpoint.
    // -------------------------------------------------------------
    let config_json5 = format!(
        r#"{{ mode: "client", connect: {{ endpoints: ["ext/{addr}"] }} }}"#
    );
    eprintln!("[m5p4] session::open config: {config_json5}");
    let session_iface = bindings.zenoh_runtime_session();
    let session = match session_iface.call_open(&mut store, &config_json5)? {
        Ok(s) => s,
        Err(e) => {
            bail!("[m5p4] session::open failed: {e:?}");
        }
    };
    eprintln!("[m5p4] session opened");

    // -------------------------------------------------------------
    // Step 2: subscribe BEFORE put (so the put is guaranteed to be
    // observed).
    // -------------------------------------------------------------
    let session_ops = session_iface.session();
    let subscription = match session_ops.call_subscribe(&mut store, session, KEY_SEL)? {
        Ok(sub) => sub,
        Err(e) => bail!("[m5p4] subscribe failed: {e:?}"),
    };
    eprintln!("[m5p4] subscribed to {KEY_SEL}");

    // -------------------------------------------------------------
    // Step 3: publish.
    // -------------------------------------------------------------
    match session_ops.call_put(&mut store, session, KEY_EXPR, PAYLOAD)? {
        Ok(()) => eprintln!("[m5p4] put {} bytes on {KEY_EXPR}", PAYLOAD.len()),
        Err(e) => bail!("[m5p4] put failed: {e:?}"),
    }

    // -------------------------------------------------------------
    // Step 4: poll next-sample. Zenoh's client-mode session echoes
    // local publications back on matching subscriptions (same
    // shape m4b_demo relies on); the router doesn't have to be
    // involved for local echo, but it IS involved to close the loop
    // through a real Zenoh handshake. Give the whole thing up to
    // POLL_LIMIT * POLL_INTERVAL to land.
    // -------------------------------------------------------------
    let subscription_ops = session_iface.subscription();
    let mut got: Option<Vec<u8>> = None;
    for i in 0..POLL_LIMIT {
        if let Some(sample) =
            subscription_ops.call_next_sample(&mut store, subscription)?
        {
            eprintln!(
                "[m5p4] got sample after {i} polls: key={} payload_len={}",
                sample.key_expr,
                sample.payload.len()
            );
            got = Some(sample.payload);
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    let payload = match got {
        Some(p) => p,
        None => bail!(
            "[m5p4] no sample after {} polls ({}s)",
            POLL_LIMIT,
            POLL_LIMIT as u64 * POLL_INTERVAL.as_millis() as u64 / 1000
        ),
    };
    if payload.as_slice() != PAYLOAD {
        bail!(
            "[m5p4] payload mismatch: expected {:?}, got {:?}",
            PAYLOAD,
            payload
        );
    }
    eprintln!("[m5p4] payload matches");

    // -------------------------------------------------------------
    // Step 5: teardown.
    // -------------------------------------------------------------
    subscription_ops.call_close(&mut store, subscription)?;
    subscription.resource_drop(&mut store)?;
    eprintln!("[m5p4] subscription closed + dropped");

    match session_ops.call_close(&mut store, session)? {
        Ok(()) => eprintln!("[m5p4] session closed"),
        Err(e) => bail!("[m5p4] session close failed: {e:?}"),
    }
    session.resource_drop(&mut store)?;
    eprintln!("[m5p4] session dropped");

    println!("session roundtrip OK");
    Ok(())
}
