// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 4 — session::open implementation.
//
// Parses the JSON5 config, invokes the imported `link-network::connect`
// for each `ext/…` endpoint (P1.2 resolution 2026-07-30), wraps each
// returned link through the WIT → portable → upstream chain, registers
// them in a fresh per-session `ExternalLinkRegistry` (patch 0019), and
// finally calls `zenoh::open(config).external_link_registry(reg).await`.
//
// See docs/milestone-5-p4-session-component.md for the full flow
// diagram and docs/milestone-5-p3-session-component-design.md §B for
// the M3/M4-lineage rationale (this crate is packaging what m4b_demo
// already runs end-to-end natively).

use std::sync::Arc;

use zenoh::Config;
use zenoh_link_commons::LinkUnicastTrait;
use zenoh_link_external::ExternalLinkRegistry;
use zenoh_runtime::{ZRuntime, ZRUNTIME_POOL};
use zenoh_wasm_link_external::PortableLink;
use zenoh_wasm_wit_link_adapter::WitLinkAdapter;

use crate::adapter::SessionLink;
use crate::bindings::exports::zenoh::runtime::session::SessionError;
use crate::bindings::zenoh::runtime::link_network;
use crate::session_resource::SessionResource;

/// The `ext` scheme prefix, matching patch 0007's
/// `EXTERNAL_LOCATOR_PREFIX`. When parsing `connect.endpoints`, any
/// entry whose scheme (up to the first `/`) matches this string is
/// dispatched through the WIT-imported link factory.
const EXTERNAL_LOCATOR_PREFIX: &str = "ext";

/// Session::open body. Named so the top-level `impl SessionGuest`
/// stays readable.
pub fn open_session(config_json5: &str) -> Result<SessionResource, SessionError> {
    // -----------------------------------------------------------------
    // Step 1: parse config as JSON5 to a serde_json::Value. We use
    // json5 rather than serde_json to accept the same superset upstream
    // Zenoh does (trailing commas, unquoted keys, comments). The
    // caller's full config still gets forwarded to upstream via
    // `Config::insert_json5` below — we only walk it locally to find
    // `connect.endpoints`.
    // -----------------------------------------------------------------
    let value: serde_json::Value = json5::from_str(config_json5)
        .map_err(|e| SessionError::ConfigParse(format!("json5 parse: {e}")))?;

    // -----------------------------------------------------------------
    // Step 2: pull out the `connect.endpoints` array. Missing or
    // non-array is fine — the caller may have no endpoints at all
    // (unlikely for client-mode, but the failure mode belongs to
    // `zenoh::open` not to us).
    // -----------------------------------------------------------------
    let endpoints: Vec<String> = value
        .get("connect")
        .and_then(|c| c.get("endpoints"))
        .and_then(|e| e.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    tracing::debug!(count = endpoints.len(), "[m5p4] parsed connect.endpoints");

    // -----------------------------------------------------------------
    // Step 3: fresh per-session registry (patch 0019). No process-wide
    // singleton; two session components in the same host see disjoint
    // namespaces.
    // -----------------------------------------------------------------
    let registry = ExternalLinkRegistry::new();

    // -----------------------------------------------------------------
    // Step 4: for each ext/… endpoint, invoke the imported
    // `link-network::connect` and register the wrapped result. Any
    // failure aborts the whole open: partial-registration would leave
    // the process-wide (well, per-session) registry with stale entries
    // that can never be reclaimed by the session.
    // -----------------------------------------------------------------
    for endpoint in &endpoints {
        // Endpoint grammar per zenoh's EndPoint: "<protocol>/<address>[?…][#…]".
        // Extract the (protocol, address) pair using a simple split.
        let (proto, address) = match endpoint.split_once('/') {
            Some((p, a)) => (p, a),
            None => continue, // ill-formed; let zenoh::open surface the error
        };
        if proto != EXTERNAL_LOCATOR_PREFIX {
            // Not an ext/ endpoint — nothing for us to register. Upstream
            // Zenoh's scheme dispatch handles other schemes natively (or
            // fails cleanly).
            continue;
        }
        // Strip any `?metadata` / `#config` suffix from the address
        // before dialing — those are zenoh-side annotations, not host-
        // dialable characters. The host factory sees a clean address.
        let dial_address = address
            .split_once('?')
            .map(|(a, _)| a)
            .and_then(|a| Some(a.split_once('#').map(|(a, _)| a).unwrap_or(a)))
            .unwrap_or_else(|| address.split_once('#').map(|(a, _)| a).unwrap_or(address));
        tracing::debug!(endpoint = %endpoint, address = %dial_address, "[m5p4] dialing via imported link-network::connect");

        // 4a. imported connect(address) → WIT link resource handle
        let wit_link = match link_network::connect(dial_address) {
            Ok(l) => l,
            Err(e) => {
                return Err(SessionError::ConnectFailed(format!(
                    "connect({endpoint}) via link-network: {e:?}"
                )))
            }
        };

        // 4b. wrap as portable Link
        let portable = WitLinkAdapter::from_wit(SessionLink(wit_link));

        // 4c. wrap as upstream LinkUnicastTrait via M3 reverse adapter
        let wrapped = PortableLink::new(portable).map_err(|e| {
            SessionError::ConnectFailed(format!(
                "PortableLink wrap for {endpoint}: {e}"
            ))
        })?;
        let arc: Arc<dyn LinkUnicastTrait> = Arc::new(wrapped);

        // 4d. register in the per-session registry under the FULL
        //     locator (upstream's `LinkManagerUnicastExternal::new_link`
        //     looks up under `endpoint.to_locator().to_string()`, which
        //     for an "ext/…" endpoint yields the whole string).
        registry.register(endpoint, arc);
        tracing::debug!(endpoint = %endpoint, "[m5p4] registered external link");
    }

    // -----------------------------------------------------------------
    // Step 5: build the upstream Config from the raw JSON5 string. We
    // re-serialize as JSON so we can shove it into a single
    // `insert_json5("", ...)` slot? — no, actually the cleanest path is
    // to iterate the top-level keys and insert_json5 each one under
    // its dotted path. Simpler: use zenoh_config's from-string. If
    // that isn't a public API, fall back to insert_json5 per top-level
    // key. Let's check what's exposed via zenoh::Config.
    //
    // For now, use Config::default() + insert_json5 per top-level key.
    // That matches what m4b_demo does with `insert_json5("mode",
    // "\"client\"")` and `insert_json5("connect/endpoints", ...)`.
    // -----------------------------------------------------------------
    let mut config = Config::default();
    let value_obj = value
        .as_object()
        .ok_or_else(|| SessionError::ConfigParse("config root must be a JSON object".into()))?;
    for (k, v) in value_obj {
        let v_json = serde_json::to_string(v).map_err(|e| {
            SessionError::ConfigParse(format!("re-serialize config.{k}: {e}"))
        })?;
        config
            .insert_json5(k, &v_json)
            .map_err(|e| SessionError::ConfigParse(format!("insert {k}: {e}")))?;
    }

    // -----------------------------------------------------------------
    // Step 6: open the session with the per-session registry threaded
    // in via patch 0019's OpenBuilder setter.
    //
    // Milestone 14 — enter `Runtime::block_on(&ZRuntime::Application,
    // ...)` (patch 0023 §A) instead of the pre-M14
    // `futures_executor::block_on`. This eliminates the 10-second
    // orphan-timer stall documented in M12/M13:
    // `tokio::time::timeout(open_timeout=10s, open_link_future)`
    // wrapping in upstream `unicast/manager.rs::open_transport_unicast`
    // used to leave an unregistered Sleep entry in Application's
    // wheel (because `futures_executor::block_on` didn't establish a
    // tokio runtime context, so Sleep::drop couldn't deregister). The
    // first subsequent `Runtime::block_on(&Application, ...)` would
    // then park until that entry's absolute deadline elapsed.
    //
    // Nested-block_on hazards: OpenBuilder's internal `.wait()` chains
    // reach `ResolveFuture::wait() → block_in_place`. Patch 0023 §B's
    // reentry-safe `block_in_place` detects the outer runtime context
    // and manually polls with a noop waker instead of panicking. Same
    // primitive M12/M13 confirmed reachable in practice.
    let session = ZRUNTIME_POOL.block_on(&ZRuntime::Application, async {
        zenoh::open(config)
            .external_link_registry(registry.clone())
            .await
            .map_err(|e| SessionError::ConnectFailed(format!("zenoh::open: {e}")))
    })?;

    tracing::info!(
        endpoint_count = endpoints.len(),
        "[m5p4] session opened"
    );

    Ok(SessionResource {
        inner: std::sync::Mutex::new(Some(session)),
        registry,
        // M17-bc — put stats counters. Start at zero; last_put_ts_ns=0
        // is the "no successful put yet" sentinel (see the struct
        // doc-comment).
        put_total: std::sync::atomic::AtomicU64::new(0),
        put_errors: std::sync::atomic::AtomicU64::new(0),
        last_put_ts_ns: std::sync::atomic::AtomicU64::new(0),
    })
}
