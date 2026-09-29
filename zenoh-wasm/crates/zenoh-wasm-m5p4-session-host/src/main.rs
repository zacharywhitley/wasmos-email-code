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

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use wasmos_compose::{
    ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy, ResourceLimits,
    compose,
};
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
    eprintln!("[m5p4] zenohd address: {addr}");

    // Compose in-process via `wasmos-compose` — the wasmos-native
    // replacement for `wac plug` (ADR-0030). Loads the session +
    // wasi-tcp component bytes from their respective wasm32-wasip2
    // build outputs and wires session's `zenoh:runtime/link` +
    // `zenoh:runtime/link-network` imports onto the wasi-tcp
    // component's matching exports.
    //
    // Explicitly targeting the `wasm32-wasip2/release/` paths side-
    // steps the cargo-component 0.21 gotcha where the same
    // `--target wasm32-wasip2` invocation ALSO writes a stripped-
    // down wasip1 variant to `target/wasm32-wasip1/release/`. The
    // "Creating component …/wasm32-wasip1/release/…" line printed
    // on cargo-component's console is misleading — the wasip2
    // build is the one that carries `wasi:sockets/*`.
    let composed_bytes = compose_session_component().await?;
    eprintln!(
        "[m5p4] composed session + wasi-tcp in-process ({} bytes)",
        composed_bytes.len()
    );

    // -------------------------------------------------------------
    // wasmos setup — WASI network access grants wasi:sockets + DNS
    // so the composed component's `link-network::connect(addr)` can
    // dial the zenohd.
    // -------------------------------------------------------------
    let runtime =
        SelectedRuntime::new(RuntimeConfig::default()).context("SelectedRuntime::new")?;

    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: composed_bytes.into(),
                name: Some("session-composed".to_string()),
            },
            Default::default(),
        )
        .await
        .context("compile_component(session-composed)")?;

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

/// Compose the session + wasi-tcp components in-process via
/// `wasmos-compose` (ADR-0030). Returns the composed bytes.
///
/// This replaces the pre-migration `wac plug` shell-out — no
/// external binary needed. Sources are always the
/// `wasm32-wasip2/release/` outputs (see the module doc for why
/// wasip1 outputs get skipped).
async fn compose_session_component() -> Result<Vec<u8>> {
    let session_path = std::env::var("ZENOH_M5P4_SESSION_WASM").unwrap_or_else(|_| {
        format!(
            "{}/../zenoh-wasm-session-component/target/wasm32-wasip2/release/zenoh_wasm_session_component.wasm",
            env!("CARGO_MANIFEST_DIR")
        )
    });
    let wasi_tcp_path = std::env::var("ZENOH_M5P4_WASI_TCP_WASM").unwrap_or_else(|_| {
        format!(
            "{}/../zenoh-wasm-link-wasi-tcp-component/target/wasm32-wasip2/release/zenoh_wasm_link_wasi_tcp_component.wasm",
            env!("CARGO_MANIFEST_DIR")
        )
    });
    eprintln!("[m5p4] session wasm:  {session_path}");
    eprintln!("[m5p4] wasi-tcp wasm: {wasi_tcp_path}");

    let session_bytes = tokio::fs::read(&session_path)
        .await
        .with_context(|| format!("reading session .wasm at {session_path}"))?;
    let wasi_tcp_bytes = tokio::fs::read(&wasi_tcp_path)
        .await
        .with_context(|| format!("reading wasi-tcp .wasm at {wasi_tcp_path}"))?;

    // Pre-flight: cargo-component 0.21 with `--target wasm32-wasip2`
    // ALSO writes a stripped wasip1 variant to
    // `target/wasm32-wasip1/release/` whose std::net calls are
    // stubbed. If someone points `ZENOH_M5P4_WASI_TCP_WASM` at
    // that variant, the composed guest can't dial zenohd — surface
    // that here as a concrete diagnostic instead of failing deep
    // in `session::open` with `LinkError::Io("operation not
    // supported on this platform")`.
    let has_sockets = wasi_tcp_bytes
        .windows(b"wasi:sockets/tcp".len())
        .any(|w| w == b"wasi:sockets/tcp");
    if !has_sockets {
        bail!(
            "wasi-tcp component at {wasi_tcp_path} does NOT import \
             wasi:sockets/tcp — the guest has no way to dial zenohd.\n\n\
             cargo-component's `--target wasm32-wasip2` build writes TWO \
             outputs: a wasip1-adapted variant (std::net stubbed) and the \
             real wasip2 variant. Point ZENOH_M5P4_WASI_TCP_WASM at the \
             wasm32-wasip2 path specifically."
        )
    }

    let session_digest = sha256(&session_bytes);
    let wasi_tcp_digest = sha256(&wasi_tcp_bytes);

    // Plan: root = session, plug = wasi-tcp. Bind session's
    // `zenoh:runtime/link@0.1.0` + `zenoh:runtime/link-network@0.1.0`
    // imports onto wasi-tcp's matching exports.
    let plan = PlanV1 {
        version: "1".into(),
        root: "session".into(),
        components: vec![
            ComponentSpec {
                id: "session".into(),
                digest: session_digest.clone(),
                source: None,
            },
            ComponentSpec {
                id: "wasi-tcp".into(),
                digest: wasi_tcp_digest.clone(),
                source: None,
            },
        ],
        bindings: vec![
            ImportBinding {
                consumer_id: None, // root = session
                import_name: "zenoh:runtime/link@0.1.0".into(),
                provider_id: "wasi-tcp".into(),
                export_name: "zenoh:runtime/link@0.1.0".into(),
                rename: None,
            },
            ImportBinding {
                consumer_id: None,
                import_name: "zenoh:runtime/link-network@0.1.0".into(),
                provider_id: "wasi-tcp".into(),
                export_name: "zenoh:runtime/link-network@0.1.0".into(),
                rename: None,
            },
        ],
        secrets: vec![],
        policy: Policy {
            determinism: DeterminismMode::Strict,
            capabilities: vec![],
            tenant: None,
            limits: ResourceLimits::default(),
        },
        linkage: LinkageMode::Static,
        explicit_exports: vec![],
    };

    let mut blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
    blobs.insert(session_digest, session_bytes);
    blobs.insert(wasi_tcp_digest, wasi_tcp_bytes);

    let result = compose(&plan, &blobs)
        .map_err(|e| anyhow::anyhow!("wasmos-compose: {e:?}"))?;
    Ok(result.bytes)
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.finalize().to_vec()
}
