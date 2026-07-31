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
//   7. Prints `session roundtrip OK` after step 6.
//
// Milestone 7 (Get/Queryable — extends this host per Option A of
// docs/milestone-7-get-queryable.md):
//   8. Declare a queryable on `demo/m7/query/*`.
//   9. Issue a `get` on `demo/m7/query/answer` from the SAME session
//      (zenohd routes locally-emitted queries back to the local
//      queryable through the router loopback — same shape as the
//      pub/sub echo above).
//   10. Poll the queryable's `next-query`; when the query lands, call
//       `query.reply("demo/m7/query/answer", b"pong", "text/plain")`.
//   11. Poll the reply-stream's `next-reply`; verify payload = b"pong".
//   12. Close the queryable + reply-stream, then close + drop the
//       session.
//   13. Print `get/queryable roundtrip OK` (in addition to the earlier
//       `session roundtrip OK`), exit 0.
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

// Milestone 7 additions (Get/Queryable). Kept as separate consts so
// the pub/sub round-trip's semantics stay untouched.
const M7_QUERYABLE_KEY: &str = "demo/m7/query/*";
const M7_QUERY_SEL: &str = "demo/m7/query/answer";
const M7_REPLY_KEY: &str = "demo/m7/query/answer";
const M7_REPLY_PAYLOAD: &[u8] = b"pong";
const M7_REPLY_ENCODING: &str = "text/plain";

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
    // Step 5: close subscription (pub/sub loop is done).
    // -------------------------------------------------------------
    subscription_ops.call_close(&mut store, subscription)?;
    subscription.resource_drop(&mut store)?;
    eprintln!("[m5p4] subscription closed + dropped");

    println!("session roundtrip OK");

    // -------------------------------------------------------------
    // Milestone 7 — Get/Queryable round-trip on the SAME session.
    // Rationale (see docs/milestone-7-get-queryable.md): the router
    // loopback routes locally-emitted queries to a locally-declared
    // queryable, same shape as the pub/sub echo above. Two-instance
    // isolation is not required to prove the loop end-to-end and
    // keeps the m5p4 host's structural template unchanged.
    // -------------------------------------------------------------
    eprintln!("[m5p4] ---- milestone 7: get/queryable ----");

    // Step 7: declare queryable on demo/m7/query/*.
    let queryable = match session_ops.call_declare_queryable(&mut store, session, M7_QUERYABLE_KEY)? {
        Ok(q) => q,
        Err(e) => bail!("[m5p4] declare-queryable failed: {e:?}"),
    };
    eprintln!("[m5p4] queryable declared on {M7_QUERYABLE_KEY}");

    // Step 8: issue a get on demo/m7/query/answer.
    //
    // Consolidation "none" — see the P4 landing doc's follow-up note and
    // milestone-7-get-queryable.md §"consolidation and single-session
    // routing" for the full analysis. Short story: Locality::Any (the
    // WIT default, matching upstream) sets `nb_final=2` in
    // `session.query(...)` because upstream expects BOTH a local and a
    // remote responder. On this single-session round-trip only the
    // local responder fires; the router doesn't forward the query back
    // to its source session, so `nb_final` never reaches 0. Consolidation
    // modes Auto/Latest hold replies until `nb_final=0`, so they'd
    // stall forever here. `None` fires each reply immediately as it
    // lands — matches this test's semantics and is upstream-idiomatic
    // for "small number of queryables, no dedup needed".
    let consolidation = exports::zenoh::runtime::session::QueryConsolidation {
        mode: "none".to_string(),
    };
    let reply_stream = match session_ops.call_get(
        &mut store,
        session,
        M7_QUERY_SEL,
        None, // no payload on this GET
        &consolidation,
    )? {
        Ok(rs) => rs,
        Err(e) => bail!("[m5p4] get failed: {e:?}"),
    };
    eprintln!("[m5p4] get issued on {M7_QUERY_SEL}");

    // Step 9: poll the queryable for the inbound query, reply with pong.
    let queryable_ops = session_iface.queryable();
    let query_ops = session_iface.query();
    let mut inbound_query = None;
    for i in 0..POLL_LIMIT {
        if let Some(q) = queryable_ops.call_next_query(&mut store, queryable)? {
            eprintln!("[m5p4] queryable got query after {i} polls");
            inbound_query = Some(q);
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    let query = match inbound_query {
        Some(q) => q,
        None => bail!(
            "[m5p4] queryable saw no query after {} polls ({}s)",
            POLL_LIMIT,
            POLL_LIMIT as u64 * POLL_INTERVAL.as_millis() as u64 / 1000
        ),
    };

    // Sanity: query.key-expr / parameters / payload / encoding
    let q_key = query_ops.call_key_expr(&mut store, query)?;
    let q_params = query_ops.call_parameters(&mut store, query)?;
    let q_payload = query_ops.call_payload(&mut store, query)?;
    let q_encoding = query_ops.call_encoding(&mut store, query)?;
    eprintln!(
        "[m5p4] query: key={q_key} params={q_params:?} payload={} encoding={q_encoding:?}",
        q_payload.as_ref().map(|p| p.len()).unwrap_or(0)
    );
    if q_key != M7_QUERY_SEL {
        bail!("[m5p4] query key mismatch: expected {M7_QUERY_SEL}, got {q_key}");
    }

    // Step 10: reply with pong.
    match query_ops.call_reply(
        &mut store,
        query,
        M7_REPLY_KEY,
        M7_REPLY_PAYLOAD,
        M7_REPLY_ENCODING,
    )? {
        Ok(()) => eprintln!(
            "[m5p4] query.reply {} bytes on {M7_REPLY_KEY} ({M7_REPLY_ENCODING})",
            M7_REPLY_PAYLOAD.len()
        ),
        Err(e) => bail!("[m5p4] query.reply failed: {e:?}"),
    }

    // Explicit finish + drop of the query resource.
    query_ops.call_finish(&mut store, query)?;
    query.resource_drop(&mut store)?;
    eprintln!("[m5p4] query finished + dropped");

    // Step 11: poll the reply-stream for the reply, verify payload.
    let reply_stream_ops = session_iface.reply_stream();
    let mut got_reply: Option<exports::zenoh::runtime::session::ReplyResult> = None;
    for i in 0..POLL_LIMIT {
        if let Some(rr) = reply_stream_ops.call_next_reply(&mut store, reply_stream)? {
            eprintln!("[m5p4] reply-stream got entry after {i} polls");
            got_reply = Some(rr);
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    let reply_result = match got_reply {
        Some(rr) => rr,
        None => bail!(
            "[m5p4] reply-stream saw no reply after {} polls ({}s)",
            POLL_LIMIT,
            POLL_LIMIT as u64 * POLL_INTERVAL.as_millis() as u64 / 1000
        ),
    };
    match reply_result {
        exports::zenoh::runtime::session::ReplyResult::Ok(reply) => {
            eprintln!(
                "[m5p4] reply ok: key={} payload_len={} encoding={:?}",
                reply.key_expr,
                reply.payload.len(),
                reply.encoding
            );
            if reply.payload.as_slice() != M7_REPLY_PAYLOAD {
                bail!(
                    "[m5p4] reply payload mismatch: expected {:?}, got {:?}",
                    M7_REPLY_PAYLOAD,
                    reply.payload
                );
            }
            if reply.key_expr != M7_REPLY_KEY {
                bail!(
                    "[m5p4] reply key mismatch: expected {M7_REPLY_KEY}, got {}",
                    reply.key_expr
                );
            }
            eprintln!("[m5p4] reply payload matches");
        }
        exports::zenoh::runtime::session::ReplyResult::Err(msg) => {
            bail!("[m5p4] reply was reply-error: {msg}");
        }
    }

    // Step 12: close reply-stream + queryable.
    reply_stream_ops.call_close(&mut store, reply_stream)?;
    reply_stream.resource_drop(&mut store)?;
    eprintln!("[m5p4] reply-stream closed + dropped");

    queryable_ops.call_close(&mut store, queryable)?;
    queryable.resource_drop(&mut store)?;
    eprintln!("[m5p4] queryable closed + dropped");

    // -------------------------------------------------------------
    // Step 13: session teardown via close-async (Milestone 8).
    //
    // Uses `call_close_async(5000)` — waits up to 5s for the peer to
    // observe the close frame. Compare with pre-M8, which used
    // `call_close()` (fire-and-forget). The m8-cleanup e2e script
    // verifies the zenohd log shows the peer's close-frame handling
    // ("Close" event, "session close" trace, or explicit terminate
    // message), rather than the "early eof" pattern the fire-and-
    // forget path produced.
    //
    // If the environment sets ZENOH_M5P4_USE_LEGACY_CLOSE=1 the old
    // `call_close()` path runs instead — useful for A/B comparison of
    // zenohd's log on close-async vs. close.
    // -------------------------------------------------------------
    let use_legacy = std::env::var("ZENOH_M5P4_USE_LEGACY_CLOSE")
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false);

    if use_legacy {
        eprintln!("[m5p4] tearing down via close() (legacy fire-and-forget)");
        match session_ops.call_close(&mut store, session)? {
            Ok(()) => eprintln!("[m5p4] session closed"),
            Err(e) => bail!("[m5p4] session close failed: {e:?}"),
        }
    } else {
        eprintln!("[m5p4] tearing down via close-async(5000)");
        match session_ops.call_close_async(&mut store, session, 5000)? {
            Ok(()) => eprintln!("[m5p4] session closed (close-async returned Ok)"),
            Err(e) => bail!("[m5p4] session close-async failed: {e:?}"),
        }
    }
    session.resource_drop(&mut store)?;
    eprintln!("[m5p4] session dropped");

    println!("get/queryable roundtrip OK");
    if !use_legacy {
        println!("close-async roundtrip OK");
    }
    Ok(())
}
