// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 4 — wasmos host that round-trips the composed
// session component. See docs/milestone-5-p4-session-component.md.
//
// 2026-09-28 — migrated off wasmtime::component::bindgen! + direct
// wasmtime types onto wasmos-runtime-api per the wasmos-bindgen arc
// (docs/design/runtime-abstraction/wasmos-bindgen-arc.md Slice 7).
// Exercises Slice 3d (imports-side resource-method dispatch — the
// composed component still declares link/link-network as imports in
// its WIT world) and Slice 3c (exports-side resource-method dispatch
// — session, subscription, queryable, query, reply-stream) together.

//! End-to-end round-trip against the composed session component:
//!
//! 1-6.  Pub/sub round-trip (Milestone 5 Phase 4).
//! 7-11. Get/queryable round-trip (Milestone 7).
//! 12.   Session teardown via close-async (Milestone 8).

use std::time::Duration;

use anyhow::{Context, Result, bail};
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, WasiEnvironment};
use wasmos_runtime_select::{RuntimeConfig, SelectedRuntime};

wasmos_runtime_bindgen_macro::bindgen!({
    path: "../../wit",
    world: "session-component",
});

const DEFAULT_ADDR: &str = "127.0.0.1:7447";
const KEY_EXPR: &str = "demo/m5p4/echo";
const KEY_SEL: &str = "demo/m5p4/**";
const PAYLOAD: &[u8] = b"hello-p4";
const POLL_LIMIT: u32 = 200;
const POLL_INTERVAL: Duration = Duration::from_millis(50);

// Milestone 7 additions (Get/Queryable).
const M7_QUERYABLE_KEY: &str = "demo/m7/query/*";
const M7_QUERY_SEL: &str = "demo/m7/query/answer";
const M7_REPLY_KEY: &str = "demo/m7/query/answer";
const M7_REPLY_PAYLOAD: &[u8] = b"pong";
const M7_REPLY_ENCODING: &str = "text/plain";

#[tokio::main]
async fn main() -> Result<()> {
    let addr = std::env::var("ZENOH_M5P4_ADDR").unwrap_or_else(|_| DEFAULT_ADDR.to_string());
    let composed_path = std::env::var("ZENOH_M5P4_COMPOSED").unwrap_or_else(|_| {
        format!(
            "{}/../../target/m5p4/session-composed.wasm",
            env!("CARGO_MANIFEST_DIR")
        )
    });
    eprintln!("[m5p4] composed .wasm: {composed_path}");
    eprintln!("[m5p4] zenohd address: {addr}");

    // Pre-flight — check that the composed component imports
    // `wasi:sockets/tcp` before we bother instantiating. Under
    // `cargo component build --release --target wasm32-wasip2`
    // (2026-09-29, cargo-component 0.21) the build emits TWO
    // outputs — `target/wasm32-wasip1/release/*.wasm` (a wasip1-
    // adapted variant with std::net stubbed out) and
    // `target/wasm32-wasip2/release/*.wasm` (the native wasip2
    // build with real wasi:sockets/*). The final "Creating
    // component ..." log line points at the wasip1 path, which
    // is misleading. If someone points `--plug` / `wac plug` at
    // the wasip1 outputs by mistake, the composed component
    // silently loses `wasi:sockets/tcp` and the guest's later
    // dial fails deep inside with `LinkError::Io("operation not
    // supported on this platform")` — surface that here as a
    // build-flow diagnostic instead.
    validate_wasi_sockets_present(&composed_path).await?;

    // -------------------------------------------------------------
    // wasmos setup — WASI network access grants wasi:sockets + DNS
    // so the composed component's `link-network::connect(addr)` can
    // dial the zenohd.
    // -------------------------------------------------------------
    let runtime =
        SelectedRuntime::new(RuntimeConfig::default()).context("SelectedRuntime::new")?;

    let component = runtime
        .compile_component(
            ComponentSource::Path {
                path: composed_path.clone().into(),
                name: Some("session-composed".to_string()),
            },
            Default::default(),
        )
        .await
        .with_context(|| format!("compile_component({composed_path})"))?;

    let wasi = WasiEnvironment::sandboxed()
        .inherit_stdout()
        .inherit_stderr()
        .with_network();
    let ctx = ExecutionContext::new().with_wasi(wasi);
    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .context("instantiate session-component")?;

    let mut bindings = SessionComponent::new(&mut instance);

    // -------------------------------------------------------------
    // Step 1: open.
    // -------------------------------------------------------------
    let config_json5 = format!(
        r#"{{ mode: "client", connect: {{ endpoints: ["ext/{addr}"] }} }}"#
    );
    eprintln!("[m5p4] session::open config: {config_json5}");
    let mut session_iface = bindings.zenoh_runtime_session();
    let session = match session_iface.call_open(config_json5).await? {
        Ok(s) => s,
        Err(e) => bail!("[m5p4] session::open failed: {e:?}"),
    };
    eprintln!("[m5p4] session opened");

    // -------------------------------------------------------------
    // Step 2: subscribe before put.
    // -------------------------------------------------------------
    let subscription = match session_iface
        .call_session_subscribe(session.clone(), KEY_SEL.to_string())
        .await?
    {
        Ok(sub) => sub,
        Err(e) => bail!("[m5p4] subscribe failed: {e:?}"),
    };
    eprintln!("[m5p4] subscribed to {KEY_SEL}");

    // -------------------------------------------------------------
    // Step 3: publish.
    // -------------------------------------------------------------
    match session_iface
        .call_session_put(session.clone(), KEY_EXPR.to_string(), PAYLOAD.to_vec())
        .await?
    {
        Ok(()) => eprintln!("[m5p4] put {} bytes on {KEY_EXPR}", PAYLOAD.len()),
        Err(e) => bail!("[m5p4] put failed: {e:?}"),
    }

    // -------------------------------------------------------------
    // Step 4: poll next-sample.
    // -------------------------------------------------------------
    let mut got: Option<Vec<u8>> = None;
    for i in 0..POLL_LIMIT {
        if let Some(sample) = session_iface
            .call_subscription_next_sample(subscription.clone())
            .await?
        {
            eprintln!(
                "[m5p4] got sample after {i} polls: key={} payload_len={}",
                sample.key_expr,
                sample.payload.len()
            );
            got = Some(sample.payload);
            break;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    let payload = match got {
        Some(p) => p,
        None => bail!(
            "[m5p4] no sample after {POLL_LIMIT} polls ({}s)",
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
    // Step 5: close subscription.
    // -------------------------------------------------------------
    session_iface
        .call_subscription_close(subscription.clone())
        .await?;
    eprintln!("[m5p4] subscription closed");

    println!("session roundtrip OK");

    // -------------------------------------------------------------
    // Milestone 7 — Get/Queryable round-trip on the SAME session.
    // -------------------------------------------------------------
    eprintln!("[m5p4] ---- milestone 7: get/queryable ----");

    let queryable = match session_iface
        .call_session_declare_queryable(session.clone(), M7_QUERYABLE_KEY.to_string())
        .await?
    {
        Ok(q) => q,
        Err(e) => bail!("[m5p4] declare-queryable failed: {e:?}"),
    };
    eprintln!("[m5p4] queryable declared on {M7_QUERYABLE_KEY}");

    // `Locality::Any` (WIT default) requires `nb_final=2` — router
    // won't forward the query back to source session on this single-
    // session round-trip; use consolidation "none" so replies fire
    // immediately rather than waiting for the never-arriving final.
    let consolidation = QueryConsolidation {
        mode: "none".to_string(),
    };
    let reply_stream = match session_iface
        .call_session_get(
            session.clone(),
            M7_QUERY_SEL.to_string(),
            None,
            consolidation,
        )
        .await?
    {
        Ok(rs) => rs,
        Err(e) => bail!("[m5p4] get failed: {e:?}"),
    };
    eprintln!("[m5p4] get issued on {M7_QUERY_SEL}");

    // Poll queryable for inbound query, reply with pong.
    let mut inbound_query = None;
    for i in 0..POLL_LIMIT {
        if let Some(q) = session_iface
            .call_queryable_next_query(queryable.clone())
            .await?
        {
            eprintln!("[m5p4] queryable got query after {i} polls");
            inbound_query = Some(q);
            break;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    let query = match inbound_query {
        Some(q) => q,
        None => bail!(
            "[m5p4] queryable saw no query after {POLL_LIMIT} polls ({}s)",
            POLL_LIMIT as u64 * POLL_INTERVAL.as_millis() as u64 / 1000
        ),
    };

    let q_key = session_iface.call_query_key_expr(query.clone()).await?;
    let q_params = session_iface.call_query_parameters(query.clone()).await?;
    let q_payload = session_iface.call_query_payload(query.clone()).await?;
    let q_encoding = session_iface.call_query_encoding(query.clone()).await?;
    eprintln!(
        "[m5p4] query: key={q_key} params={q_params:?} payload={} encoding={q_encoding:?}",
        q_payload.as_ref().map(|p| p.len()).unwrap_or(0)
    );
    if q_key != M7_QUERY_SEL {
        bail!("[m5p4] query key mismatch: expected {M7_QUERY_SEL}, got {q_key}");
    }

    match session_iface
        .call_query_reply(
            query.clone(),
            M7_REPLY_KEY.to_string(),
            M7_REPLY_PAYLOAD.to_vec(),
            M7_REPLY_ENCODING.to_string(),
        )
        .await?
    {
        Ok(()) => eprintln!(
            "[m5p4] query.reply {} bytes on {M7_REPLY_KEY} ({M7_REPLY_ENCODING})",
            M7_REPLY_PAYLOAD.len()
        ),
        Err(e) => bail!("[m5p4] query.reply failed: {e:?}"),
    }

    session_iface.call_query_finish(query.clone()).await?;
    eprintln!("[m5p4] query finished");

    // Poll reply-stream for the reply, verify payload.
    let mut got_reply: Option<ReplyResult> = None;
    for i in 0..POLL_LIMIT {
        if let Some(rr) = session_iface
            .call_reply_stream_next_reply(reply_stream.clone())
            .await?
        {
            eprintln!("[m5p4] reply-stream got entry after {i} polls");
            got_reply = Some(rr);
            break;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    let reply_result = match got_reply {
        Some(rr) => rr,
        None => bail!(
            "[m5p4] reply-stream saw no reply after {POLL_LIMIT} polls ({}s)",
            POLL_LIMIT as u64 * POLL_INTERVAL.as_millis() as u64 / 1000
        ),
    };
    match reply_result {
        ReplyResult::Ok(reply) => {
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
        ReplyResult::Err(msg) => {
            bail!("[m5p4] reply was reply-error: {msg:?}");
        }
    }

    session_iface
        .call_reply_stream_close(reply_stream.clone())
        .await?;
    eprintln!("[m5p4] reply-stream closed");
    session_iface
        .call_queryable_close(queryable.clone())
        .await?;
    eprintln!("[m5p4] queryable closed");

    // -------------------------------------------------------------
    // Step 12: session teardown via close-async (Milestone 8).
    // -------------------------------------------------------------
    let use_legacy = std::env::var("ZENOH_M5P4_USE_LEGACY_CLOSE")
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false);

    if use_legacy {
        eprintln!("[m5p4] tearing down via close() (legacy fire-and-forget)");
        match session_iface.call_session_close(session.clone()).await? {
            Ok(()) => eprintln!("[m5p4] session closed"),
            Err(e) => bail!("[m5p4] session close failed: {e:?}"),
        }
    } else {
        eprintln!("[m5p4] tearing down via close-async(5000)");
        match session_iface
            .call_session_close_async(session.clone(), 5000)
            .await?
        {
            Ok(()) => eprintln!("[m5p4] session closed (close-async returned Ok)"),
            Err(e) => bail!("[m5p4] session close-async failed: {e:?}"),
        }
    }

    println!("get/queryable roundtrip OK");
    if !use_legacy {
        println!("close-async roundtrip OK");
    }
    Ok(())
}

/// Static pre-flight: scan the composed component's import section
/// and error out if `wasi:sockets/tcp` isn't there.
///
/// The check is a substring search on the raw wasm bytes for
/// `"wasi:sockets/tcp"`. That's technically over-broad (the string
/// could appear in a random data section) but the false-positive
/// rate for that on a component built from Rust source is
/// vanishingly small, and the diagnostic message the check protects
/// is the one that a fresh caller is most likely to hit —
/// worth trading a tiny risk of an over-optimistic pass for a very
/// clear over-pessimistic fail.
async fn validate_wasi_sockets_present(path: &str) -> Result<()> {
    let bytes = tokio::fs::read(path)
        .await
        .with_context(|| format!("reading composed .wasm at {path}"))?;
    // wasm-component import names are stored as plain UTF-8 in the
    // import section — a byte-level search is enough.
    if bytes
        .windows(b"wasi:sockets/tcp".len())
        .any(|w| w == b"wasi:sockets/tcp")
    {
        return Ok(());
    }
    bail!(
        "composed .wasm at {path} does NOT import wasi:sockets/tcp — the guest \
         has no way to dial zenohd. If the components were built with \
         `cargo component build --release --target wasm32-wasip2`, that command \
         also writes a wasip1-adapted variant to `target/wasm32-wasip1/release/` \
         whose std::net calls are stubbed. Point `wac plug` at the wasip2 \
         outputs specifically:\n\n  \
         wac plug \\\n    \
           .../session-component/target/wasm32-wasip2/release/zenoh_wasm_session_component.wasm \\\n    \
         --plug \\\n    \
           .../link-wasi-tcp-component/target/wasm32-wasip2/release/zenoh_wasm_link_wasi_tcp_component.wasm \\\n    \
         -o {path}\n\n(The `Creating component ... target/wasm32-wasip1/release/…` \
         line cargo-component prints on the console is misleading — the wasip2 \
         file is written silently at the wasip2 path.)"
    )
}
