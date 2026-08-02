// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 4 — Zenoh session component (wasm32-wasip2).
// See docs/milestone-5-p4-session-component.md for the design record
// and docs/milestone-5-p3-session-component-design.md for the P3
// design + P1 resolutions this crate implements.

//! WASI 0.2 component exporting `zenoh:runtime@0.1.0/session` — the
//! top-level Zenoh session surface, backed by patched upstream Zenoh
//! 1.9.0 running inside the component instance's own tokio runtime.
//!
//! # Flow (session::open)
//!
//! 1. Parse the caller's JSON5 config; extract the `connect.endpoints`
//!    array so we know which `ext/…` addresses to dial.
//! 2. Construct a per-session
//!    [`zenoh_link_external::ExternalLinkRegistry`] (patch 0019 — no
//!    more process-wide singleton, so two session components in the
//!    same wasm host see disjoint namespaces).
//! 3. For each `ext/…` endpoint:
//!    a. Invoke the imported `link-network::connect(address)` where
//!       `address` is the substring following `ext/`.
//!    b. Wrap the returned WIT link in [`WitLinkAdapter`] (lifts to
//!       our portable `zenoh_wasm_link::Link`).
//!    c. Wrap the portable link in `PortableLink` (M3 reverse adapter;
//!       lifts to upstream `LinkUnicastTrait`).
//!    d. Register the `Arc<dyn LinkUnicastTrait>` in the per-session
//!       registry under the full locator string (e.g. `ext/127.0.0.1:7447`).
//! 4. Feed the config to `zenoh::Config::insert_json5`, then call
//!    `zenoh::open(config).external_link_registry(reg).await` via
//!    `futures_executor::block_on` (NOT `tokio::Runtime::block_on` —
//!    see the m4b `wasip2_main.rs` module header for why the top-level
//!    executor must not establish a tokio runtime context).
//! 5. Store the resulting `zenoh::Session` in the exported `session`
//!    resource; hand the resource handle back to the caller.
//!
//! # Send/Sync story
//!
//! The imported WIT `link` resource type (`bindings::…::link::Link`)
//! is `!Send` by default in wit-bindgen. We need it `Send + Sync` to
//! wrap in `PortableLink` (upstream `LinkUnicastTrait` requires it).
//! The `unsafe impl Send/Sync for WitLinkNewtype {}` in the adapter
//! module is legitimate for this component because:
//!   - The session component runs on wasm32-wasip2 with no thread
//!     support; there is no cross-thread hand-off in practice.
//!   - The imported host's WIT call model is single-threaded from the
//!     guest's perspective (the host must not call back into the
//!     guest while a guest call is in flight on the same handle).
//!   - The wit-bindgen-generated code holds a resource handle number
//!     (integer), not a real reference — moving it across threads
//!     would be safe even under a hypothetical multi-thread runtime.
//!
//! # Nested `Handle::block_on` avoidance
//!
//! Every WIT export body's async work is driven by
//! `futures_executor::block_on`. Upstream Zenoh's internal
//! `ZRuntime::block_in_place` calls `Handle::block_on` on tokio
//! runtimes it owns; if OUR top-level `block_on` were tokio-backed,
//! that inner call would panic with "Cannot start a runtime from
//! within a runtime". `futures_executor::block_on` doesn't establish
//! a tokio context, so upstream's `Handle::block_on` calls are free
//! to enter their own runtimes. Same executor the wasi-tcp / memory /
//! ws-browser link components use for the same reason.
//!
//! # Milestone 14 — JS-driven pump + Runtime::block_on WIT bodies
//!
//! Cross-session pub/sub on wasm was M9/M11/M12/M13 friction. M13
//! confirmed H4 (router lease-expiry from missing KeepAlives) and
//! M14-verify-{unpark,jco} refuted the H6/H7 mechanism explanations
//! but validated the empirical fix: repeated short `Runtime::block_on`
//! parks re-compute a fresh min-deadline each cycle, bounding any
//! confused park to `park_ms`.
//!
//! **M14 landing shape** (see `docs/milestone-14-net-zruntime-pump.md`):
//!
//! 1. **`session.pump(park_ms)` WIT export** enters
//!    `ZRUNTIME_POOL.block_on(&ZRuntime::Application, sleep(park_ms))`.
//!    The JS wrapper (`crates/zenoh-wasm-npm-package/src/session.ts`)
//!    starts a `setInterval` on open that calls `pump(200)` every
//!    500ms, routed through the M10i mutex with skip-if-held so it
//!    never starves a consumer call.
//! 2. **WIT-export bodies for put/subscribe/declare-queryable/get/
//!    close/close-async** now run under
//!    `ZRUNTIME_POOL.block_on(&ZRuntime::Application, fut)`, giving
//!    upstream's per-link TX/RX tasks scheduler time on the same
//!    call. Patch 0023 §B's reentry-safe `block_in_place` covers
//!    any nested `.wait()` calls (M11 OpenBuilder hazard class).
//! 3. **`open` also runs under `Runtime::block_on`**, eliminating the
//!    10-second orphan-timer stall M12/M13 documented (§H9).
//!    OpenBuilder's internal `.wait()` chains reach
//!    `ResolveFuture::wait() → block_in_place`, whose patch-0023 §B
//!    reentry-safe path handles the nested case.
//!
//! The `next_sample` / `next_query` / `next_reply` polls stay pure
//! sync (no drive) — the persistent JS pump keeps Application's
//! scheduler drained continuously between wrapper polls, so these
//! WIT-exports don't need their own drive.

// cargo-component generates bindings for the `session-component`
// world into this module. See ../../wit/session.wit and the
// [package.metadata.component.target] entry in ../Cargo.toml.
#[allow(warnings)]
mod bindings;

mod adapter;
mod open;
mod sample_convert;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bindings::exports::zenoh::runtime::session::{
    CongestionControl as WitCongestionControl,
    DropsByReason as WitDropsByReason,
    DropsBySubscriberEntry as WitDropsBySubscriberEntry, Guest as SessionGuest, GuestPublisher,
    GuestQuery, GuestQueryable, GuestReplyStream, GuestSession, GuestSubscription,
    LivelinessToken as LivelinessTokenResourceHandle, GuestLivelinessToken,
    GuestMatchingListener, GuestQuerier, Locality as WitLocality,
    MatchingListener as MatchingListenerResourceHandle,
    Priority as WitPriority, Publisher as PublisherResourceHandle, PutStats as WitPutStats,
    Querier as QuerierResourceHandle,
    Query as QueryResourceHandle, QueryConsolidation as WitQueryConsolidation,
    QueryTarget as WitQueryTarget,
    Queryable as QueryableResourceHandle, Reliability as WitReliability,
    ReplyResult as WitReplyResult, ReplyStream as ReplyStreamResourceHandle,
    Sample as WitSample, Session as SessionResourceHandle, SessionError,
    Hello as WitHello, SessionInfo as WitSessionInfo,
    Subscription as SubscriptionResourceHandle,
    Timestamp as WitTimestamp, WhatAmI as WitWhatAmI,
};

use zenoh::handlers::FifoChannelHandler;
use zenoh::liveliness::LivelinessToken as ZenohLivelinessToken;
use zenoh::matching::{MatchingListener as ZenohMatchingListener, MatchingStatus};
use zenoh::pubsub::{Publisher as ZenohPublisher, Subscriber};
use zenoh::sample::Locality;
use zenoh::qos::{CongestionControl, Priority, Reliability};
use zenoh::query::{ConsolidationMode, Querier as ZenohQuerier, Query as ZenohQuery, QueryTarget, Queryable as ZenohQueryable, Reply as ZenohReply};
use zenoh::sample::Sample as ZenohSample;
use zenoh::Session as ZenohSession;
use zenoh_runtime::{ZRuntime, ZRUNTIME_POOL};

/// Milestone 14 — drive a WIT-export body under Application's
/// `Runtime::block_on`. Patch 0023 §A exposes `ZRuntimePool::block_on`
/// which reaches the concrete `&Runtime` (not just `&Handle`) —
/// `Runtime::block_on` polls both the outer future AND every task
/// queued via `Handle::spawn` (per-link TX/RX loops, KeepAlive
/// bg task, etc.), unlike `Handle::block_on` which parks.
///
/// Nested-block_on hazards inside the outer future (e.g.
/// `ResolveFuture::wait() → block_in_place`) are covered by patch
/// 0023 §B's reentry-safe `block_in_place` — it detects the outer
/// runtime context and manually polls with a noop waker instead of
/// panicking with "cannot start a runtime from within a runtime".
///
/// Deliberately no `yield_now × N` pump body here: any additional
/// yields inside a WIT-export drive give upstream's read_loop
/// scheduler runway to be polled, and its first-ever poll calls the
/// JSPI-suspending `socket.recv` — the entire WIT-export stack then
/// blocks (JSPI-suspended) until the WebSocket receives a message
/// or the router closes the transport at t≈10s (lease expiry).
/// M13 §H8 hypothesised this; the M14 empirical run confirmed it
/// (see landing doc §"read_loop JSPI-suspend blocks pump"). The
/// persistent JS-side pump remains the mechanism for driving
/// Application's scheduler between WIT calls, but pump ticks
/// suffer the same stall for the FIRST tick per session.
#[inline]
fn drive<F, R>(fut: F) -> R
where
    F: std::future::Future<Output = R>,
{
    ZRUNTIME_POOL.block_on(&ZRuntime::Application, fut)
}

// Re-export the sample conversion helper the resource impls need to
// name from `lib.rs`. The `source_info_to_wit` companion is used only
// from inside `sample_convert::sample_to_wit`.
use crate::sample_convert::{reply_to_wit, sample_to_wit};

/// Milestone 29-wrapper-update-config — recursively descend `value`
/// and emit `(path, leaf-json)` pairs. `path` is the slash-joined key
/// stack from the root; `leaf-json` is `serde_json::to_string(leaf)`
/// so upstream's `insert_json5` accepts it verbatim (JSON is a strict
/// subset of JSON5).
///
/// Objects walk recursively; arrays, strings, numbers, booleans, and
/// `null` are treated as leaves. This matches the shape upstream's
/// admin-space PUT path uses — every notification key is a slash-
/// joined path to a leaf value (see the M28 integration test in
/// `upstream/zenoh/zenoh/src/tests/live_config.rs` for the exact
/// example: `insert_json5("observability/drops_by_subscriber_cap",
/// "512")`).
fn flatten_leaves(prefix: &str, value: &serde_json::Value, out: &mut Vec<(String, String)>) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}/{k}")
                };
                flatten_leaves(&key, v, out);
            }
        }
        // Arrays are opaque leaves — the M28 hook only cares about
        // scalar knobs today, but a future observability knob whose
        // value is an array will just be inserted as-is at that path.
        _ => {
            let v_json = serde_json::to_string(value).unwrap_or_else(|_| "null".into());
            out.push((prefix.to_string(), v_json));
        }
    }
}

/// Zero-sized marker; wit-bindgen's `export!` needs a single type name
/// implementing every `Guest` trait for the world. Session state lives
/// on the resource types below.
struct Component;

/// The Rust type wrapped by the WIT `resource session`. Owns the
/// upstream `zenoh::Session` plus a handle to this session's private
/// `ExternalLinkRegistry` (kept alive so it can't get GC'd while
/// upstream still holds `Arc<dyn LinkUnicastTrait>` references).
///
/// Fields are private and the struct is deliberately not `Clone` — the
/// WIT resource is single-owner (Phase 1 §4 landing).
pub struct SessionResource {
    /// The live upstream Zenoh session. Wrapped in `Mutex<Option<...>>`
    /// so that `close` can take ownership and drop it explicitly
    /// (release the tokio runtime, signal transport close) while still
    /// letting subsequent method calls report `already-closed` rather
    /// than deadlocking. `Mutex` (sync) is fine — the WIT resource is
    /// single-owner and every call is synchronous from the guest's ABI
    /// perspective, so lock contention is impossible in practice.
    inner: Mutex<Option<ZenohSession>>,

    /// Kept-alive handle to the per-session external-link registry
    /// (patch 0019). Cloning is shallow; upstream's `TransportManager`
    /// holds another clone. Dropping this last clone drops the
    /// underlying `Arc<Mutex<HashMap<...>>>` — but only after
    /// `zenoh::Session` is closed and its transport-manager references
    /// go away.
    #[allow(dead_code)]
    registry: zenoh_link_external::ExternalLinkRegistry,

    // -------------------------------------------------------------
    // Milestone 17-bc — put-stats counters.
    //
    // Wrapper-only counters (upstream `zenoh::Session` exposes no
    // per-session queue-depth or drop stats on 1.9.0 — see the
    // subagent finding + the WIT record's doc-comment for what
    // upstream would need to change to make these fields real).
    //
    // Atomic so `put_stats()` is a lock-free read; the mutex-guarded
    // `inner` field is deliberately NOT touched by `put_stats()` so
    // the accessor never contends with a live `put()` call.
    // -------------------------------------------------------------
    put_total: AtomicU64,
    put_errors: AtomicU64,
    /// Nanoseconds since Unix epoch of the last successful put. 0
    /// sentinel means "no successful put yet" (0 is unreachable in
    /// practice — pre-1970 clocks don't fit the ABI story).
    last_put_ts_ns: AtomicU64,
}

impl SessionResource {
    /// Milestone 30-wit-observability — shared body for `put` and
    /// `put_with_options`. Increment counters, dispatch to upstream
    /// `Session::put(...)`, optionally applying a per-call
    /// `CongestionControl` override.
    ///
    /// `cc = None` matches upstream's default behaviour (Push traffic
    /// uses `CongestionControl::Drop` per
    /// `CongestionControl::DEFAULT_PUSH`); passing `Some(...)`
    /// selects the wire strategy for this one put. See
    /// wit/session.wit `congestion-control` variant doc for the
    /// per-variant semantics and the ObservationPath through
    /// `put-stats.drops-by-reason.timeout` for the BlockFirst
    /// deadline case.
    fn put_impl(
        &self,
        key_expr: String,
        payload: Vec<u8>,
        cc: Option<WitCongestionControl>,
        attachment: Option<Vec<u8>>,
        priority: Option<WitPriority>,
        reliability: Option<WitReliability>,
        express: Option<bool>,
        encoding: Option<String>,
    ) -> Result<(), SessionError> {
        // Milestone 17-bc — increment total_puts BEFORE we take the
        // mutex/dispatch. Every call that reached this method counts,
        // whether or not the session is still open. This matches the
        // WIT record's contract: `total-puts` is "every call that
        // reached this component".
        self.put_total.fetch_add(1, Ordering::Relaxed);

        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => {
                // Closed session: record as an error and short-circuit.
                self.put_errors.fetch_add(1, Ordering::Relaxed);
                return Err(SessionError::AlreadyClosed);
            }
        };
        let cc_upstream = cc.map(wit_congestion_to_upstream);
        // Milestone 14 — Runtime::block_on so the per-link write_loop
        // task actually gets polled during this WIT call.
        let result: Result<(), SessionError> = drive(async {
            let mut builder = session.put(key_expr.as_str(), payload);
            if let Some(cc) = cc_upstream {
                builder = builder.congestion_control(cc);
            }
            // Milestone 46 — pass attachment through when the caller
            // supplied one; upstream builder accepts anything Into<ZBytes>.
            if let Some(att) = attachment {
                builder = builder.attachment(att);
            }
            // Milestone 47 — QoS knobs.
            if let Some(p) = priority {
                builder = builder.priority(wit_priority_to_upstream(p));
            }
            if let Some(r) = reliability {
                builder = builder.reliability(wit_reliability_to_upstream(r));
            }
            if let Some(x) = express {
                builder = builder.express(x);
            }
            if let Some(enc) = encoding {
                if !enc.is_empty() {
                    builder = builder.encoding(enc.as_str());
                }
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("put failed: {e}")))
        });
        match &result {
            Ok(()) => {
                // Stamp last-put wall-clock so callers can detect
                // "puts stopped flowing" without diffing counters
                // across their own timer. Use SystemTime::now — the
                // WASI-Preview 2 wall-clock is fine here (nanos
                // precision).
                let now_ns = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0);
                if now_ns > 0 {
                    self.last_put_ts_ns.store(now_ns, Ordering::Relaxed);
                }
            }
            Err(_) => {
                self.put_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
        result
    }

    /// Milestone 56 — shared body for subscribe variants.
    fn subscribe_impl(
        &self,
        key_expr: String,
        allowed_origin: Option<WitLocality>,
    ) -> Result<SubscriptionResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        let sub = drive(async {
            let mut builder = session.declare_subscriber(key_expr.as_str());
            if let Some(o) = allowed_origin {
                builder = builder.allowed_origin(wit_locality_to_upstream(o));
            }
            builder
                .await
                .map_err(|e| SessionError::InvalidKeyExpr(format!("subscribe failed: {e}")))
        })?;
        Ok(SubscriptionResourceHandle::new(SubscriptionResource {
            inner: Mutex::new(Some(sub)),
        }))
    }

    /// Milestone 56 — shared body for declare-queryable variants.
    fn declare_queryable_impl(
        &self,
        key_expr: String,
        complete: Option<bool>,
        allowed_origin: Option<WitLocality>,
    ) -> Result<QueryableResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        let queryable = drive(async {
            let mut builder = session.declare_queryable(key_expr.as_str());
            if let Some(c) = complete {
                builder = builder.complete(c);
            }
            if let Some(o) = allowed_origin {
                builder = builder.allowed_origin(wit_locality_to_upstream(o));
            }
            builder
                .await
                .map_err(|e| SessionError::InvalidKeyExpr(format!("declare-queryable failed: {e}")))
        })?;
        Ok(QueryableResourceHandle::new(QueryableResource {
            inner: Mutex::new(Some(queryable)),
        }))
    }

    /// Milestone 51/57 — shared body for declare-publisher variants.
    fn declare_publisher_impl(
        &self,
        key_expr: String,
        cc: Option<WitCongestionControl>,
        priority: Option<WitPriority>,
        reliability: Option<WitReliability>,
        express: Option<bool>,
        encoding: Option<String>,
        allowed_destination: Option<WitLocality>,
    ) -> Result<PublisherResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        let publisher = drive(async {
            let mut builder = session.declare_publisher(key_expr);
            if let Some(c) = cc {
                builder = builder.congestion_control(wit_congestion_to_upstream(c));
            }
            if let Some(p) = priority {
                builder = builder.priority(wit_priority_to_upstream(p));
            }
            if let Some(r) = reliability {
                builder = builder.reliability(wit_reliability_to_upstream(r));
            }
            if let Some(x) = express {
                builder = builder.express(x);
            }
            if let Some(enc) = encoding {
                if !enc.is_empty() {
                    builder = builder.encoding(enc.as_str());
                }
            }
            if let Some(d) = allowed_destination {
                builder = builder.allowed_destination(wit_locality_to_upstream(d));
            }
            builder
                .await
                .map_err(|e| SessionError::InvalidKeyExpr(format!("declare-publisher failed: {e}")))
        })?;
        Ok(PublisherResourceHandle::new(PublisherResource {
            inner: Mutex::new(Some(publisher)),
        }))
    }

    /// Milestone 49/57 — shared body for `get` and `get_with_options`.
    /// All extended params optional; `None` keeps upstream defaults.
    fn get_impl(
        &self,
        selector: String,
        payload: Option<Vec<u8>>,
        consolidation: WitQueryConsolidation,
        target: Option<WitQueryTarget>,
        timeout_ms: Option<u64>,
        attachment: Option<Vec<u8>>,
        priority: Option<WitPriority>,
        cc: Option<WitCongestionControl>,
        express: Option<bool>,
        encoding: Option<String>,
        allowed_destination: Option<WitLocality>,
    ) -> Result<ReplyStreamResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        let mode = match consolidation.mode.to_ascii_lowercase().as_str() {
            "none" => ConsolidationMode::None,
            "monotonic" => ConsolidationMode::Monotonic,
            "latest" => ConsolidationMode::Latest,
            _ => ConsolidationMode::Auto,
        };
        let replies = drive(async {
            let mut builder = session.get(selector.as_str()).consolidation(mode);
            if let Some(p) = payload {
                builder = builder.payload(p);
            }
            if let Some(t) = target {
                builder = builder.target(wit_query_target_to_upstream(t));
            }
            if let Some(ms) = timeout_ms {
                builder = builder.timeout(std::time::Duration::from_millis(ms));
            }
            if let Some(att) = attachment {
                builder = builder.attachment(att);
            }
            if let Some(p) = priority {
                builder = builder.priority(wit_priority_to_upstream(p));
            }
            if let Some(c) = cc {
                builder = builder.congestion_control(wit_congestion_to_upstream(c));
            }
            if let Some(x) = express {
                builder = builder.express(x);
            }
            if let Some(enc) = encoding {
                if !enc.is_empty() {
                    builder = builder.encoding(enc.as_str());
                }
            }
            if let Some(d) = allowed_destination {
                builder = builder.allowed_destination(wit_locality_to_upstream(d));
            }
            builder
                .await
                .map_err(|e| SessionError::InvalidKeyExpr(format!("get failed: {e}")))
        })?;
        Ok(ReplyStreamResourceHandle::new(ReplyStreamResource {
            inner: Mutex::new(Some(replies)),
        }))
    }
}

/// M30-wit-observability — map the WIT `congestion-control` variant
/// onto upstream Zenoh's `CongestionControl` enum. The `u32` payload
/// on `BlockFirst` is documented as a hint on the WIT side; upstream
/// 1.9.0 does not consume it (the wait budget lives on the transport
/// manager as a session-wide config knob). Kept in the ABI so a
/// future upstream extension that promotes `wait_before_drop` to a
/// per-put override lands without an ABI bump.
///
/// The `BlockFirst` variant is only present with the `unstable`
/// feature — this crate carries it, so no `#[cfg]` gate is needed
/// here.
fn wit_congestion_to_upstream(cc: WitCongestionControl) -> CongestionControl {
    match cc {
        WitCongestionControl::Block => CongestionControl::Block,
        WitCongestionControl::Drop => CongestionControl::Drop,
        WitCongestionControl::BlockFirst(_wait_hint_ms) => CongestionControl::BlockFirst,
    }
}

/// Milestone 47 — WIT priority enum -> upstream `Priority`.
fn wit_priority_to_upstream(p: WitPriority) -> Priority {
    match p {
        WitPriority::RealTime => Priority::RealTime,
        WitPriority::InteractiveHigh => Priority::InteractiveHigh,
        WitPriority::InteractiveLow => Priority::InteractiveLow,
        WitPriority::DataHigh => Priority::DataHigh,
        WitPriority::Data => Priority::Data,
        WitPriority::DataLow => Priority::DataLow,
        WitPriority::Background => Priority::Background,
    }
}

/// Milestone 47 — WIT reliability enum -> upstream `Reliability`.
fn wit_reliability_to_upstream(r: WitReliability) -> Reliability {
    match r {
        WitReliability::BestEffort => Reliability::BestEffort,
        WitReliability::Reliable => Reliability::Reliable,
    }
}

/// Milestone 56 — WIT locality enum -> upstream `Locality`.
fn wit_locality_to_upstream(l: WitLocality) -> Locality {
    match l {
        WitLocality::SessionLocal => Locality::SessionLocal,
        WitLocality::Remote => Locality::Remote,
        WitLocality::Any => Locality::Any,
    }
}

/// Milestone 49 — WIT query-target enum -> upstream `QueryTarget`.
fn wit_query_target_to_upstream(t: WitQueryTarget) -> QueryTarget {
    match t {
        WitQueryTarget::BestMatching => QueryTarget::BestMatching,
        WitQueryTarget::All => QueryTarget::All,
        WitQueryTarget::AllComplete => QueryTarget::AllComplete,
    }
}

/// The Rust type wrapped by the WIT `resource subscription`. Owns the
/// upstream `Subscriber` and drains samples via the handler's
/// `try_recv` (non-blocking, matches WIT `next-sample: option<sample>`).
pub struct SubscriptionResource {
    /// The upstream subscriber. `Mutex<Option<...>>` so `close` can
    /// undeclare and drop it early; dropping the resource without
    /// calling `close` still cleans up via `Subscriber::Drop`.
    inner: Mutex<Option<Subscriber<FifoChannelHandler<ZenohSample>>>>,
}

// -------------------------------------------------------------------
// Milestone 7 — Get/Queryable resources.
//
// Shape mirrors `SubscriptionResource` above: an inner `Mutex<Option<
// upstream-handle >>` gives us the same close/drop story and the same
// try_recv poll model. The three new resources are:
//
//   * `QueryableResource`  — one live queryable, fifo handler
//     surfaces inbound queries.
//   * `ReplyStreamResource` — one outstanding `session.get(...)` call;
//     fifo handler surfaces inbound replies.
//   * `QueryResource`      — one inbound query, owned single-writer;
//     `reply` / `reply-error` calls forward to the upstream `Query`.
//
// See docs/milestone-7-get-queryable.md for the design record.
// -------------------------------------------------------------------

/// The Rust type wrapped by the WIT `resource queryable`. Owns the
/// upstream `Queryable<FifoChannelHandler<Query>>` and drains queries
/// via the handler's `try_recv` (non-blocking, matches
/// `next-query: option<query>`).
pub struct QueryableResource {
    /// The upstream queryable + its fifo channel handler. `Mutex<Option<
    /// ... >>` so `close` can undeclare + drop early; drop of the
    /// resource without close also undeclares via
    /// `Queryable::Drop`.
    inner: Mutex<Option<ZenohQueryable<FifoChannelHandler<ZenohQuery>>>>,
}

/// The Rust type wrapped by the WIT `resource reply-stream`. Owns the
/// fifo receiver returned by `session.get(...).await`. Note the
/// receiver isn't tied to a live subscriber-shape resource — dropping
/// it just tears down the channel; the upstream query itself is
/// oneshot and cancels when the last channel handle goes away.
pub struct ReplyStreamResource {
    inner: Mutex<Option<FifoChannelHandler<ZenohReply>>>,
}

/// The Rust type wrapped by the WIT `resource query`. Holds the
/// upstream `Query`. `reply` / `reply-error` forward to the upstream
/// Query and are permitted more than once (multi-reply queryables).
/// `finish` and Drop are both fire-and-forget — upstream `Query::Drop`
/// is a no-op when no replies were sent, which is a legitimate "no
/// answer" outcome per the P4 doc's precedent for sub-resource drops.
///
/// The Mutex<Option<...>> mirrors the other resources' close story:
/// after `finish` (or an explicit drop), the query handle is None and
/// subsequent reply / reply-error calls surface `already-closed`. This
/// is stricter than upstream (upstream lets you call `.reply(...)`
/// after `.finish()` — Drop just marks the query as consumed) but the
/// WIT contract is clearer with a monotonic close.
pub struct QueryResource {
    inner: Mutex<Option<ZenohQuery>>,
}

/// Milestone 44 — Rust type wrapped by the WIT `resource publisher`.
/// Owns the upstream `zenoh::pubsub::Publisher`. `put` / `delete`
/// forward to the upstream builder + `.await`. `undeclare` and Drop
/// both drop the inner Publisher, which upstream's `Publisher::Drop`
/// treats as an implicit undeclare (matches QueryableResource's
/// `close` shape).
///
/// Publisher-scoped builder options (congestion-control, priority,
/// express, reliability, encoding, allowed-destination) are followup
/// milestones — this MVP forwards raw put/delete and inherits
/// upstream Zenoh defaults for everything else.
pub struct PublisherResource {
    inner: Mutex<Option<ZenohPublisher<'static>>>,
}

/// Milestone 67 — Rust type wrapped by the WIT `resource matching-listener`.
/// Wraps `ZenohMatchingListener<FifoChannelHandler<MatchingStatus>>`;
/// `next-status` polls the fifo non-blockingly.
pub struct MatchingListenerResource {
    inner: Mutex<Option<ZenohMatchingListener<FifoChannelHandler<MatchingStatus>>>>,
}

/// Milestone 60 — Rust type wrapped by the WIT `resource querier`.
/// Owns the upstream `zenoh::query::Querier`. `get` returns a fresh
/// `ReplyStreamResourceHandle` per call; `undeclare` drops the inner.
pub struct QuerierResource {
    inner: Mutex<Option<ZenohQuerier<'static>>>,
}

/// Milestone 50 — Rust type wrapped by the WIT `resource liveliness-token`.
/// Owns the upstream `zenoh::liveliness::LivelinessToken`. `undeclare`
/// takes the inner token out and drops it; upstream's Drop impl
/// publishes the terminating Delete sample to liveliness subscribers.
pub struct LivelinessTokenResource {
    inner: Mutex<Option<ZenohLivelinessToken>>,
}

// ---------------------------------------------------------------------------
// Guest impl for the `session` interface.
// ---------------------------------------------------------------------------

impl SessionGuest for Component {
    // Five associated types — one per WIT resource declared inside
    // `interface session`. wit-bindgen threads the concrete Rust
    // implementers through the exported vtable via these type aliases.
    // The three added in Milestone 7 (Query / Queryable / ReplyStream)
    // mirror the poll-model shape of Subscription — see the resource
    // struct doc-blocks above for the layout rationale.
    type Session = SessionResource;
    type Subscription = SubscriptionResource;
    type Queryable = QueryableResource;
    type Query = QueryResource;
    type ReplyStream = ReplyStreamResource;
    type Publisher = PublisherResource;
    type LivelinessToken = LivelinessTokenResource;
    type Querier = QuerierResource;
    type MatchingListener = MatchingListenerResource;

    /// Top-level static function on `interface session`. Delegated to
    /// `open::open_session` for readability.
    fn open(config_json5: String) -> Result<SessionResourceHandle, SessionError> {
        open::open_session(&config_json5)
            .map(|s| SessionResourceHandle::new(s))
    }

    // -----------------------------------------------------------------
    // Milestone 55 — KeyExpr helpers (pure, no session required).
    // -----------------------------------------------------------------

    /// Milestone 64 — scout for peers via multicast discovery.
    /// Upstream gates `zenoh::scouting` on `#[cfg(not(target_family
    /// = "wasm"))]` — UDP multicast is unavailable in wasm hosts
    /// (browsers can't do it; wasip2 UDP is limited). Returns a
    /// clear error on the wasm target; the WIT surface is kept for
    /// API completeness on future non-wasm compositions.
    fn scout(
        _what: Option<WitWhatAmI>,
        _config_json5: Option<String>,
        _timeout_ms: u64,
    ) -> Result<Vec<WitHello>, SessionError> {
        Err(SessionError::Other(
            "scouting unavailable in wasm target — upstream zenoh::scouting is \
             gated on #[cfg(not(target_family = \"wasm\"))]. Use explicit \
             `connect.endpoints` in session config instead.".to_string(),
        ))
    }

    /// Milestone 65 — upstream Zenoh git-version + features constants.
    fn zenoh_git_version() -> String {
        zenoh::GIT_VERSION.to_string()
    }

    fn zenoh_features() -> String {
        zenoh::FEATURES.to_string()
    }

    fn keyexpr_is_valid(key: String) -> bool {
        zenoh::key_expr::keyexpr::new(key.as_str()).is_ok()
    }

    fn keyexpr_canonize(key: String) -> Result<String, SessionError> {
        let mut owned = key;
        match zenoh::key_expr::keyexpr::autocanonize(&mut owned) {
            Ok(_) => Ok(owned),
            Err(e) => Err(SessionError::InvalidKeyExpr(format!("canonize failed: {e}"))),
        }
    }

    fn keyexpr_intersects(a: String, b: String) -> bool {
        let Ok(ke_a) = zenoh::key_expr::keyexpr::new(a.as_str()) else { return false };
        let Ok(ke_b) = zenoh::key_expr::keyexpr::new(b.as_str()) else { return false };
        ke_a.intersects(ke_b)
    }

    fn keyexpr_includes(a: String, b: String) -> bool {
        let Ok(ke_a) = zenoh::key_expr::keyexpr::new(a.as_str()) else { return false };
        let Ok(ke_b) = zenoh::key_expr::keyexpr::new(b.as_str()) else { return false };
        ke_a.includes(ke_b)
    }
}

// ---------------------------------------------------------------------------
// Guest impl for the `session` resource itself.
// ---------------------------------------------------------------------------

impl GuestSession for SessionResource {
    fn put(&self, key_expr: String, payload: Vec<u8>) -> Result<(), SessionError> {
        self.put_impl(key_expr, payload, None, None, None, None, None, None)
    }

    /// Milestone 59 — this session's ZenohId.
    fn zid(&self) -> Result<String, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        Ok(session.zid().to_string())
    }

    /// Milestone 59 — is-closed helper.
    fn is_closed(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        match inner.as_ref() {
            Some(s) => s.is_closed(),
            None => true,
        }
    }

    /// Milestone 61 — read current config as JSON. Empty `key`
    /// returns the whole config (upstream's Display impl calls
    /// `.to_json()`); a dotted-path returns the subtree at that key.
    fn get_config(&self, key: String) -> Result<String, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        let cfg = session.config();
        if key.is_empty() {
            Ok(cfg.to_string())
        } else {
            cfg.get(key.as_str())
                .map_err(|e| SessionError::Other(format!("get-config({key}) failed: {e}")))
        }
    }

    /// Milestone 59 — pre-warm the KE cache with a compiled key.
    fn declare_keyexpr(&self, key_expr: String) -> Result<String, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            session
                .declare_keyexpr(key_expr.as_str())
                .await
                .map(|ke| ke.as_str().to_string())
                .map_err(|e| SessionError::InvalidKeyExpr(format!("declare-keyexpr failed: {e}")))
        })
    }

    /// Milestone 53 — mint a fresh HLC timestamp from this session's
    /// Hybrid Logical Clock. Returns Err when timestamping is disabled
    /// on the runtime (upstream falls back to UNIX_EPOCH silently; we
    /// surface it as an error).
    fn new_timestamp(&self) -> Result<WitTimestamp, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        let ts = session.new_timestamp();
        Ok(WitTimestamp {
            ntp64: ts.get_time().as_u64(),
            zid: ts.get_id().to_string(),
        })
    }

    /// Milestone 48 — session info snapshot. Awaits upstream
    /// `SessionInfo::zid()`, `.routers_zid()`, `.peers_zid()` and
    /// flattens the results into a single WIT record.
    fn info(&self) -> Result<WitSessionInfo, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            let info = session.info();
            let zid = info.zid().await.to_string();
            // routers_zid()/peers_zid() await to Box<dyn Iterator<Item=ZenohId>>
            // (sync iterator, not async stream) — collect directly.
            let routers: Vec<String> = info
                .routers_zid()
                .await
                .map(|z| z.to_string())
                .collect();
            let peers: Vec<String> = info
                .peers_zid()
                .await
                .map(|z| z.to_string())
                .collect();
            Ok(WitSessionInfo { zid, routers, peers })
        })
    }

    /// Milestone 45 — Session::delete forwards to upstream
    /// `Session::delete(key_expr).await`. Publishes a Delete sample
    /// (SampleKind::Delete) on the key; subscribers on matching
    /// key-exprs observe it as a `sample` with `kind: delete`.
    fn delete(&self, key_expr: String) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            session
                .delete(key_expr.as_str())
                .await
                .map_err(|e| SessionError::Other(format!("session.delete failed: {e}")))
        })
    }

    /// Milestone 30-wit-observability — companion to `put` with a
    /// per-call `congestion-control` override. Shared body with
    /// `put` via `SessionResource::put_impl`; the only difference is
    /// whether the builder gets a `.congestion_control(...)` applied.
    /// See wit/session.wit `session.put-with-options` for the ABI
    /// contract and the design note explaining why this is a
    /// dedicated method rather than a widened `put`.
    fn put_with_options(
        &self,
        key_expr: String,
        payload: Vec<u8>,
        congestion_control: Option<WitCongestionControl>,
        attachment: Option<Vec<u8>>,
        priority: Option<WitPriority>,
        reliability: Option<WitReliability>,
        express: Option<bool>,
        encoding: Option<String>,
    ) -> Result<(), SessionError> {
        self.put_impl(
            key_expr,
            payload,
            congestion_control,
            attachment,
            priority,
            reliability,
            express,
            encoding,
        )
    }

    /// Milestone 17-bc — snapshot the wrapper-side put counters plus
    /// (Milestone 18-upstream) the real upstream `push_drop_count()`
    /// pulled through patch 0026 (`Face::push_drops` counter).
    ///
    /// Cheap: three atomic reads on wrapper-owned counters + one
    /// non-blocking `RwLock::read` inside `session.push_drop_count()`
    /// that never contends with a live `put()` (put takes a `zwrite!`
    /// only in the closed-session bail path). If the session has
    /// been closed the upstream call returns `Err(SessionClosedError)`
    /// and we surface 0 for `dropped` — the caller already has
    /// `put_errors` as the "session unhealthy" signal.
    fn put_stats(&self) -> WitPutStats {
        let total = self.put_total.load(Ordering::Relaxed);
        let errors = self.put_errors.load(Ordering::Relaxed);
        let ts = self.last_put_ts_ns.load(Ordering::Relaxed);
        // Milestone 18-upstream / 19-upstream — pull the real
        // push-drop AND re-broadcast-drop counters through patches
        // 0026 / 0027 (`Session::push_drop_count` /
        // `Session::rebroadcast_drop_count`). Both accessors read
        // the same `Arc<AtomicU64>` counters on the source-side
        // `FaceState`; both are lock-free once inside the upstream
        // Session::* call. We hold the `inner` mutex once and issue
        // both reads back-to-back to keep the snapshot atomic
        // relative to session close (if `inner` transitioned to
        // `None` between reads we would return an inconsistent
        // partial snapshot). The mutex is uncontended in the
        // observability polling shape (see the WIT record's design
        // note on why `putStats()` sits outside the wrapper-level
        // mutex).
        // Milestone 20-upstream — pull the M18 flat + M19 flat +
        // the new M20 per-reason array and per-subscriber map under
        // a single mutex acquisition, so the snapshot is atomic vs.
        // session close. Each Session::* call is lock-free once
        // inside (Relaxed AtomicU64 loads, an Arc<RwLock<HashMap>>
        // read-lock briefly acquired for the per-subscriber
        // materialization). If the session was closed we return
        // zeroed / empty counters — the caller already has
        // put_errors as the "session unhealthy" signal.
        // Milestone 23-lru — pull the bounded per-subscriber
        // map's eviction counter (patch 0031
        // `Session::drops_by_subscriber_evicted`).
        // Milestone 23-epoch-reset — pull the source face's
        // reset-cursor slot (patch 0032 `Session::reset_epoch`).
        // Both are included in the same mutex acquisition as the
        // counters so the whole snapshot is atomic vs session close
        // and a consumer that observes a delta on `dropped` can
        // tell which epoch that delta was measured against.
        let (
            dropped,
            subscriber_drops,
            drops_by_reason_arr,
            drops_by_subscriber_vec,
            drops_by_subscriber_evicted,
            reset_epoch,
            drops_by_subscriber_cap,
        ) = match self.inner.lock().unwrap().as_ref() {
            Some(session) => (
                session.push_drop_count().unwrap_or(0),
                session.rebroadcast_drop_count().unwrap_or(0),
                session.drops_by_reason().unwrap_or([0u64; 5]),
                session.drops_by_subscriber().unwrap_or_default(),
                session.drops_by_subscriber_evicted().unwrap_or(0),
                session.reset_epoch().unwrap_or(0),
                // M30-wit-observability — effective total cap on the
                // source face's per-subscriber drop LRU container.
                // Rounded to `cap_per_shard * SHARDS` upstream (see
                // the `push_drops_by_subscriber_cap` doc on
                // `zenoh::Session`). Zero when the session is closed
                // or the container returns 0 (defensive; the trait
                // default returns 0 on non-Face primitives).
                session.push_drops_by_subscriber_cap().unwrap_or(0),
            ),
            None => (0, 0, [0u64; 5], Vec::new(), 0, 0, 0),
        };
        // Map upstream `[u64; DropReason::COUNT]` -> WIT record slot
        // by array position. The DropReason discriminant order in
        // primitives/mod.rs is (QueueFull=0, FaceClosed=1,
        // UnknownSubscriber=2, Timeout=3, Other=4), matched by the
        // wit record field order in wit/session.wit — see the WIT
        // record's doc-comment for the invariant.
        let drops_by_reason = WitDropsByReason {
            queue_full: drops_by_reason_arr[0],
            face_closed: drops_by_reason_arr[1],
            unknown_subscriber: drops_by_reason_arr[2],
            timeout: drops_by_reason_arr[3],
            other: drops_by_reason_arr[4],
        };
        // Map upstream `Vec<(ZenohIdProto, u64)>` -> WIT list of
        // entries. `ZenohIdProto`'s Display impl produces the
        // canonical lowercase-hex string; that's the shape the WIT
        // record documents.
        let drops_by_subscriber = drops_by_subscriber_vec
            .into_iter()
            .map(|(zid, count)| WitDropsBySubscriberEntry {
                zid: zid.to_string(),
                count,
            })
            .collect();
        WitPutStats {
            total_puts: total,
            put_errors: errors,
            // 0 sentinel → None. See the AtomicU64 field's doc-comment
            // for why we use 0-as-sentinel instead of an Option (atomic
            // types don't compose with Option without a Mutex).
            last_put_timestamp_ns: if ts == 0 { None } else { Some(ts) },
            dropped,
            subscriber_drops,
            drops_by_reason,
            drops_by_subscriber,
            drops_by_subscriber_evicted,
            reset_epoch,
            drops_by_subscriber_cap,
        }
    }

    /// Milestone 20-upstream — zero every upstream-sourced push-drop
    /// counter on this session's source face. Wrapper-only counters
    /// (`total_puts`, `put_errors`, `last_put_ts_ns`) are
    /// deliberately preserved — they mean "since session open" and
    /// consumers expect them monotonic across the session lifetime.
    /// See the WIT `reset-put-stats` doc-comment for the race
    /// semantics note.
    fn reset_put_stats(&self) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        // Session::reset_put_stats is synchronous (all counter
        // stores are `AtomicU64::store(Relaxed)` + a brief RwLock
        // write-clear on the per-subscriber map), so no `drive`
        // wrapper is needed.
        session
            .reset_put_stats()
            .map_err(|e| SessionError::Other(format!("reset-put-stats failed: {e}")))
    }

    /// Milestone 23-epoch-reset — cursor-anchored variant of
    /// `reset_put_stats`. Performs the same counter clear AND
    /// stamps `epoch` on the source face's monotonic reset-cursor
    /// slot (patch 0031). Same-shape sync body as
    /// `reset_put_stats` — the underlying upstream call is a pair
    /// of Relaxed atomic stores + a brief RwLock write-clear on
    /// the per-subscriber map + one more Relaxed store for the
    /// epoch; no `drive` needed. See wit/session.wit
    /// `reset-put-stats-at-epoch` for epoch semantics and the
    /// `put-stats.reset-epoch` read-back path.
    fn reset_put_stats_at_epoch(&self, epoch: u64) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        session
            .reset_put_stats_at_epoch(epoch)
            .map_err(|e| SessionError::Other(format!("reset-put-stats-at-epoch failed: {e}")))
    }

    fn subscribe(&self, key_expr: String) -> Result<SubscriptionResourceHandle, SessionError> {
        self.subscribe_impl(key_expr, None)
    }

    /// Milestone 56 — subscribe with builder options.
    fn subscribe_with_options(
        &self,
        key_expr: String,
        allowed_origin: Option<WitLocality>,
    ) -> Result<SubscriptionResourceHandle, SessionError> {
        self.subscribe_impl(key_expr, allowed_origin)
    }

    /// Milestone 14 — persistent scheduler pump. See module docs.
    ///
    /// Enter Application's `Runtime::block_on` with a bounded pump
    /// body that yields cooperatively for `park_ms` wall-clock
    /// milliseconds (roughly). Each iteration reads
    /// `Instant::now()` and breaks when elapsed >= `park_ms`;
    /// between reads we `sleep(1ms)` to give the JSPI event loop
    /// a chance to resolve socket-recv promises AND let tokio's
    /// wheel process keep-alive-tracker deadlines.
    ///
    /// Design rationale: the orphan-Sleep from `Session.open`
    /// (see M13 §H4 / M12 §"orphan-timer stall") makes any
    /// SINGLE `Runtime::block_on(sleep(N))` on wasip2 park for
    /// up to 10s regardless of `N`. But cooperative `yield_now`
    /// / `sleep(1ms)` inside the outer future returns to the
    /// scheduler between polls — the outer's `Instant::now()`
    /// bound is checked on every re-entry, so wall-clock runtime
    /// is bounded by `park_ms` even when a single sleep call is
    /// perturbed.
    ///
    /// Trade-off vs. plain `sleep(park_ms)`: this variant yields
    /// more often, giving Zenoh's per-link tasks more granular
    /// poll slots. CPU cost is ~1 poll per ms of `park_ms`
    /// (400 ns per poll on wasip2 measured); ~0.04% CPU at rest
    /// for 200 ms/500 ms pumping.
    /// Milestone 29-wrapper-update-config — flatten a JSON5 payload
    /// into `<path>/<leaf>` pairs and feed each to
    /// `Session::config().insert_json5(...)`. See the WIT method's
    /// doc-comment (wit/session.wit `session::update-config`) for the
    /// payload shape, the accepted prefixes, and the error contract.
    ///
    /// Design notes:
    ///
    /// * We hold the `inner` mutex only long enough to obtain the
    ///   `GenericConfig` handle (a cheap `Arc` clone under the hood).
    ///   Every `insert_json5` runs OUTSIDE the mutex so concurrent
    ///   `put_stats` / `put` calls on the same session are not blocked
    ///   by a config-update walk.
    /// * `insert_json5` is a lock-guarded write on the notifier's
    ///   `ExpandedConfig` — synchronous, no async work, no
    ///   `drive(...)` wrapper needed. The observability subscriber task
    ///   installed by patch 0043 receives the notification on
    ///   `ZRuntime::Net` and applies the change asynchronously; that
    ///   task's completion is out of scope for this WIT call.
    /// * Empty payload (`{}`) is a no-op that returns `Ok(())`, matching
    ///   what upstream would do — no leaves means no `insert_json5`
    ///   calls, no errors.
    fn update_config(&self, config_json5: String) -> Result<(), SessionError> {
        // Parse JSON5 payload up-front so a bad document errors out
        // before we touch the session state.
        let value: serde_json::Value = json5::from_str(&config_json5)
            .map_err(|e| SessionError::ConfigParse(format!("update-config json5 parse: {e}")))?;
        // Grab the GenericConfig handle under the mutex, then release
        // the mutex before iterating leaves. `Session::config()` returns
        // a new `GenericConfig` wrapping the same inner `Arc<dyn IConfig>`;
        // cheap and doesn't need the mutex held across the walk.
        let cfg = {
            let inner = self.inner.lock().unwrap();
            match inner.as_ref() {
                Some(s) => s.config(),
                None => return Err(SessionError::AlreadyClosed),
            }
        };
        // Walk to leaves. Non-object values at the root are treated as
        // a single leaf under the empty path — upstream's `insert_json5`
        // will reject "" as a key, so that path surfaces the same error
        // it would if the caller had reached upstream directly.
        let mut leaves: Vec<(String, String)> = Vec::new();
        flatten_leaves("", &value, &mut leaves);
        for (path, value_json) in leaves {
            cfg.insert_json5(&path, &value_json)
                .map_err(|e| SessionError::Other(format!("update-config {path}: {e}")))?;
        }
        Ok(())
    }

    fn pump(&self, park_ms: u32) -> Result<(), SessionError> {
        // Session may have been closed between the JS pump's setInterval
        // callback and the WIT crossing — silently no-op in that case.
        // Returning already-closed would surface as noisy errors in the
        // JS pump loop; the wrapper clears the interval on close but
        // there's a race window.
        if self.inner.lock().unwrap().is_none() {
            return Ok(());
        }
        // Bounded-iteration yield pump. Give Application's scheduler
        // ~park_ms/2 poll cycles (empirically each yield_now round
        // takes ~10us on wasip2, so 200 yields ≈ 2ms of scheduler
        // runtime — enough to drain a few write_loop iterations,
        // check keep_alive_tracker's has_timed_out flag, and let
        // any Ready-first-poll futures resolve without ever
        // parking on a tokio timer. Since we don't touch the
        // time wheel, the Session.open orphan-Sleep can't
        // perturb us.
        let iterations = park_ms.max(1) as usize;
        drive(async move {
            for _ in 0..iterations {
                tokio::task::yield_now().await;
            }
        });
        Ok(())
    }

    // -----------------------------------------------------------------
    // Milestone 7 — declare-queryable + get.
    // -----------------------------------------------------------------

    fn declare_queryable(
        &self,
        key_expr: String,
    ) -> Result<QueryableResourceHandle, SessionError> {
        self.declare_queryable_impl(key_expr, None, None)
    }

    /// Milestone 56 — declare queryable with builder options.
    fn declare_queryable_with_options(
        &self,
        key_expr: String,
        complete: Option<bool>,
        allowed_origin: Option<WitLocality>,
    ) -> Result<QueryableResourceHandle, SessionError> {
        self.declare_queryable_impl(key_expr, complete, allowed_origin)
    }

    /// Milestone 60 — declare a querier with builder defaults.
    fn declare_querier(
        &self,
        key_expr: String,
        target: Option<WitQueryTarget>,
        consolidation: Option<WitQueryConsolidation>,
        timeout_ms: Option<u64>,
        cc: Option<WitCongestionControl>,
        priority: Option<WitPriority>,
        express: Option<bool>,
        allowed_destination: Option<WitLocality>,
    ) -> Result<QuerierResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        let querier = drive(async {
            let mut builder = session.declare_querier(key_expr);
            if let Some(t) = target {
                builder = builder.target(wit_query_target_to_upstream(t));
            }
            if let Some(c) = consolidation {
                let mode = match c.mode.to_ascii_lowercase().as_str() {
                    "none" => ConsolidationMode::None,
                    "monotonic" => ConsolidationMode::Monotonic,
                    "latest" => ConsolidationMode::Latest,
                    _ => ConsolidationMode::Auto,
                };
                builder = builder.consolidation(mode);
            }
            if let Some(ms) = timeout_ms {
                builder = builder.timeout(std::time::Duration::from_millis(ms));
            }
            if let Some(c) = cc {
                builder = builder.congestion_control(wit_congestion_to_upstream(c));
            }
            if let Some(p) = priority {
                builder = builder.priority(wit_priority_to_upstream(p));
            }
            if let Some(x) = express {
                builder = builder.express(x);
            }
            if let Some(d) = allowed_destination {
                builder = builder.allowed_destination(wit_locality_to_upstream(d));
            }
            builder
                .await
                .map_err(|e| SessionError::InvalidKeyExpr(format!("declare-querier failed: {e}")))
        })?;
        Ok(QuerierResourceHandle::new(QuerierResource {
            inner: Mutex::new(Some(querier)),
        }))
    }

    /// Milestone 50 — declare a liveliness token. Forwards to
    /// `session.liveliness().declare_token(key).await`.
    fn liveliness_declare_token(
        &self,
        key_expr: String,
    ) -> Result<LivelinessTokenResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        let token = drive(async {
            session
                .liveliness()
                .declare_token(key_expr.as_str())
                .await
                .map_err(|e| SessionError::InvalidKeyExpr(format!("liveliness-declare-token failed: {e}")))
        })?;
        Ok(LivelinessTokenResourceHandle::new(LivelinessTokenResource {
            inner: Mutex::new(Some(token)),
        }))
    }

    /// Milestone 50 — declare a liveliness subscriber. Returns the
    /// same `subscription` resource shape as `subscribe`; consumers
    /// distinguish alive/dead-token events via the sample's `kind`.
    fn liveliness_declare_subscriber(
        &self,
        key_expr: String,
    ) -> Result<SubscriptionResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        let sub = drive(async {
            session
                .liveliness()
                .declare_subscriber(key_expr.as_str())
                .await
                .map_err(|e| SessionError::InvalidKeyExpr(format!("liveliness-declare-subscriber failed: {e}")))
        })?;
        Ok(SubscriptionResourceHandle::new(SubscriptionResource {
            inner: Mutex::new(Some(sub)),
        }))
    }

    /// Milestone 50 — enumerate currently-alive liveliness tokens
    /// matching `key_expr`. Returns a `reply-stream` that completes
    /// once every reachable token has been reported.
    fn liveliness_get(
        &self,
        key_expr: String,
        timeout_ms: Option<u64>,
    ) -> Result<ReplyStreamResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let session = match inner.as_ref() {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        let replies = drive(async {
            let mut builder = session.liveliness().get(key_expr.as_str());
            if let Some(ms) = timeout_ms {
                builder = builder.timeout(std::time::Duration::from_millis(ms));
            }
            builder
                .await
                .map_err(|e| SessionError::InvalidKeyExpr(format!("liveliness-get failed: {e}")))
        })?;
        Ok(ReplyStreamResourceHandle::new(ReplyStreamResource {
            inner: Mutex::new(Some(replies)),
        }))
    }

    /// Milestone 44 — declare a publisher on `key_expr`. Forwards to
    /// upstream `Session::declare_publisher(key).await`.
    fn declare_publisher(
        &self,
        key_expr: String,
    ) -> Result<PublisherResourceHandle, SessionError> {
        self.declare_publisher_impl(key_expr, None, None, None, None, None, None)
    }

    /// Milestone 51 — declare a publisher with full builder defaults.
    /// Milestone 57 — added `allowed_destination` (Locality) restriction.
    fn declare_publisher_with_options(
        &self,
        key_expr: String,
        congestion_control: Option<WitCongestionControl>,
        priority: Option<WitPriority>,
        reliability: Option<WitReliability>,
        express: Option<bool>,
        encoding: Option<String>,
        allowed_destination: Option<WitLocality>,
    ) -> Result<PublisherResourceHandle, SessionError> {
        self.declare_publisher_impl(
            key_expr,
            congestion_control,
            priority,
            reliability,
            express,
            encoding,
            allowed_destination,
        )
    }

    fn get(
        &self,
        selector: String,
        payload: Option<Vec<u8>>,
        consolidation: WitQueryConsolidation,
    ) -> Result<ReplyStreamResourceHandle, SessionError> {
        self.get_impl(selector, payload, consolidation, None, None, None, None, None, None, None, None)
    }

    /// Milestone 49/57 — extended `get` with full builder options.
    fn get_with_options(
        &self,
        selector: String,
        payload: Option<Vec<u8>>,
        consolidation: WitQueryConsolidation,
        target: Option<WitQueryTarget>,
        timeout_ms: Option<u64>,
        attachment: Option<Vec<u8>>,
        priority: Option<WitPriority>,
        congestion_control: Option<WitCongestionControl>,
        express: Option<bool>,
        encoding: Option<String>,
        allowed_destination: Option<WitLocality>,
    ) -> Result<ReplyStreamResourceHandle, SessionError> {
        self.get_impl(
            selector, payload, consolidation, target, timeout_ms,
            attachment, priority, congestion_control, express, encoding,
            allowed_destination,
        )
    }

    fn close(&self) -> Result<(), SessionError> {
        // Take the session out of the mutex so subsequent method calls
        // report `already-closed`.
        let taken = self.inner.lock().unwrap().take();
        let session = match taken {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };
        // Route the close through `Session::Drop` (patched by 0012 for
        // wasm — fire-and-forget spawn onto the current tokio Handle so
        // the close message gets driven while our top-level executor is
        // still alive). Dropping the session inside a `block_on` gives
        // the drop's `Handle::spawn` a live handle to attach to.
        //
        // We deliberately DON'T use `session.close().wait()` or
        // `block_on(session.close().await)` — both routes end up in
        // `Handle::block_on` inside a wasip2 tokio current-thread
        // runtime that then tries to `std::thread::park` (via
        // `CachedParkThread`) on a `Condvar::wait` — which panics on
        // wasip2 (no-threads). See the P4 landing doc "nested-
        // block_on" section for the full analysis; the short story is
        // that patch 0012's fire-and-forget Drop is the right path
        // even for explicit close on wasm because it's the only path
        // that doesn't block, and blocking-on-close is the operation
        // wasm can't do.
        //
        // Trade-off: the WIT close returns Ok(()) as soon as the drop
        // is scheduled, NOT after the peer's close-ack lands. That
        // matches upstream's Drop-based cleanup for wasm and
        // preserves single-session-per-instance liveness (the driver
        // still gets a clean "session is torn down" signal at the WIT
        // ABI level).
        //
        // Callers that need peer-ack semantics should use
        // `close_async` (Milestone 8) instead of `close`.
        //
        // Milestone 14 — routed through `drive` so patch 0012's Drop
        // fire-and-forget spawn lands on an actively-polled runtime
        // (the outer Runtime::block_on is Application). Prior shape
        // relied on `Handle::current()` being valid inside the drop;
        // with drive() that guarantee is even stronger — we're
        // literally inside Application's block_on when drop runs.
        drive(async move {
            drop(session);
            Ok(())
        })
    }

    // ---------------------------------------------------------------
    // Milestone 8 — `close-async`.
    //
    // Design decision: additive, NOT a replacement. `close` stays as
    // the fast-path (fire-and-forget drop, matches the M5..M7 shape).
    // `close-async` is the peer-ack-aware companion — it drives the
    // upstream `Session::close()` future to completion under a
    // wall-clock budget, so a caller who cares about "did the peer
    // observe the close frame?" has one call that answers the
    // question deterministically.
    //
    // ---- Why the ZRuntime Handle enter() guard is needed ----
    //
    // `CloseBuilder::IntoFuture` (upstream/zenoh/zenoh/src/api/builders/
    // close.rs::113) wraps the close-inner future in
    // `tokio::time::timeout(self.timeout, ...)`. `tokio::time::timeout`
    // needs the tokio time driver, which is looked up via tokio TLS
    // (`Handle::current()` inside `tokio::time::Sleep::new_timeout`).
    //
    // Our top-level executor is `futures_executor::block_on`, which
    // deliberately does NOT establish a tokio runtime context (see
    // the P4 landing doc's "nested block_on" analysis — that's what
    // keeps put / subscribe / open unpanicked). So without a Handle
    // guard, `session.close().await` panics on `<Sleep>::new_timeout`
    // with "no reactor running".
    //
    // Enter the `ZRuntime::Application` handle scope BEFORE the
    // top-level block_on so tokio TLS is set. The ZRuntime pool has
    // been alive since `session::open`, so the handle is valid.
    //
    // ---- Why the timeout parameter matters ----
    //
    // Upstream `CloseBuilder`'s internal timeout is 10s and is only
    // configurable behind `#[cfg(all(feature = "unstable", feature =
    // "internal"))]`. Rather than pulling in the `internal` feature
    // (bigger blast radius), we wrap the close future in our OWN
    // `tokio::time::timeout(timeout_ms, ...)` when the caller passes
    // a non-zero budget. `timeout_ms == 0` means "no wrapper — take
    // upstream's default 10s budget".
    //
    // The distinction matters because a caller of `close-async(5000)`
    // wants an ABI-visible timeout of 5s. Upstream's own timeout
    // returns `close operation timed out!` (a stringified error);
    // we surface our wrapper's timeout as
    // `session-error::other("close-timeout")` for a machine-parseable
    // signal.
    fn close_async(&self, timeout_ms: u32) -> Result<(), SessionError> {
        let taken = self.inner.lock().unwrap().take();
        let session = match taken {
            Some(s) => s,
            None => return Err(SessionError::AlreadyClosed),
        };

        // Route through patch 0020's `close_wasm_sync` — the
        // wasm-only synchronous entry that performs the same body as
        // `close_inner`'s wasm branch but without any `.await`. See
        // `patches/0020-zenoh-session-close-wasm-fire-and-signal.patch`
        // for why the async path (`session.close().await`) can't work
        // on wasm current-thread — short story: `CloseBuilder::
        // IntoFuture` wraps in `tokio::time::timeout` whose `Sleep`
        // state machine needs an actively-driven runtime, which
        // `futures_executor::block_on` doesn't provide, and
        // `Handle::block_on` hits `CachedParkThread → Condvar::wait
        // → panic` the moment the future returns Pending.
        //
        // The `timeout_ms` argument is retained in the ABI for
        // forward-compat with a future async close on WASI-Preview 3
        // (which will introduce native async stream/future types
        // that don't need this workaround). Today, on wasm, the
        // sync steps are infallible; the timeout parameter is
        // documented on the WIT method as "0 = no timeout" and any
        // non-zero value is a caller-side upper bound that our sync
        // impl never approaches. See
        // docs/milestone-8-cleanup-close-reconnect.md.
        let _ = timeout_ms;

        let result = session.close_wasm_sync();

        // After the sync close signals, drop the session. Patch
        // 0012's Drop impl still runs — it fires-and-forgets a
        // spawned close_future via Handle::current(), which is a
        // no-op if primitives are already None (idempotent close).
        // The main peer-observable signal is the TCP FIN when the
        // session's internal transport manager unwinds during Drop.
        drop(session);

        match result {
            Ok(()) => Ok(()),
            Err(e) => Err(SessionError::Other(format!("close-async failed: {e}"))),
        }
    }
}

// ---------------------------------------------------------------------------
// Guest impl for the `subscription` resource.
// ---------------------------------------------------------------------------

impl GuestSubscription for SubscriptionResource {
    fn next_sample(&self) -> Option<WitSample> {
        let inner = self.inner.lock().unwrap();
        let sub = inner.as_ref()?;
        // try_recv is non-blocking: Ok(Some) = a sample landed, Ok(None)
        // = channel empty right now, Err = disconnected (session closed
        // or subscriber undeclared upstream). We treat all "no sample
        // right now" cases as `None` — the WIT contract says the caller
        // polls; distinguishing empty from disconnected doesn't buy the
        // caller anything at this layer, and the design record (§G)
        // documents that observing close is a caller-side deadline
        // policy.
        match sub.handler().try_recv() {
            Ok(Some(sample)) => Some(sample_to_wit(&sample)),
            Ok(None) => None,
            Err(_) => None,
        }
    }

    /// Milestone 17-bc — bounded batch drain. See wit/session.wit's
    /// `subscription::next-sample-batch` doc for the contract.
    ///
    /// Implementation: loops `FifoChannelHandler::try_recv()` up to
    /// `max_count` times, appending each `Some(sample)` to the output
    /// vector; stops on the first `Ok(None)` (channel empty right now)
    /// or on `Err(_)` (disconnected/closed). The upstream fifo handler
    /// backs onto a `flume::Receiver`; each try_recv is a single atomic
    /// dequeue, no async, no wait. This is bounded by `max_count`
    /// regardless of how many samples are actually buffered.
    ///
    /// Not using `handler.drain()` (upstream's snapshot-drain iterator)
    /// even though it would collapse to one lock acquisition, because
    /// `drain` takes EVERY buffered sample and we need to honor the
    /// caller's `max_count` cap. `flume::Receiver::drain` has no
    /// `.take(n)` short-circuit that avoids draining past N —
    /// `take(n)` on the iterator only limits what YOU iterate over,
    /// the drain still removes all messages atomically from the
    /// channel first. So the bounded try_recv loop is the correct
    /// primitive for a cap-honoring drain.
    fn next_sample_batch(&self, max_count: u32) -> Vec<WitSample> {
        // Short-circuit: caller asked for zero samples. Return
        // immediately without touching the channel. Documented on the
        // WIT method as an explicit contract.
        if max_count == 0 {
            return Vec::new();
        }
        let inner = self.inner.lock().unwrap();
        let sub = match inner.as_ref() {
            Some(s) => s,
            None => return Vec::new(),
        };
        // Cap the pre-allocation to a reasonable upper bound so a
        // caller passing max_count=u32::MAX doesn't blow the wasm
        // heap on a with_capacity that will never be filled. Actual
        // growth beyond this hint is fine — Vec::push amortizes.
        let hint = std::cmp::min(max_count as usize, 256);
        let mut out: Vec<WitSample> = Vec::with_capacity(hint);
        let handler = sub.handler();
        for _ in 0..max_count {
            match handler.try_recv() {
                Ok(Some(sample)) => out.push(sample_to_wit(&sample)),
                Ok(None) => break,       // channel empty — return what we have
                Err(_) => break,         // disconnected — return what we have
            }
        }
        out
    }

    fn close(&self) {
        // Drop the subscriber; upstream's Drop takes care of undeclare.
        // Idempotent — a second `close` is a no-op because `take` returns
        // None. We deliberately don't propagate errors: WIT signature
        // is `close: func()` (no return), matching subscribers with no
        // observable close error (there is no "peer close" event on the
        // subscription; only the session close cascades).
        if let Some(sub) = self.inner.lock().unwrap().take() {
            // Explicit drop for clarity; Drop::drop would run anyway.
            drop(sub);
        }
    }
}

// ---------------------------------------------------------------------------
// Guest impl for the `queryable` resource (Milestone 7).
// ---------------------------------------------------------------------------

impl GuestQueryable for QueryableResource {
    fn next_query(&self) -> Option<QueryResourceHandle> {
        let inner = self.inner.lock().unwrap();
        let queryable = inner.as_ref()?;
        // `Queryable` derefs to its handler — a
        // `FifoChannelHandler<Query>`. try_recv is non-blocking; empty
        // channel and disconnect both map to `None`, same as
        // subscription. Callers observe close via a caller-defined
        // deadline (documented on the WIT method).
        match queryable.handler().try_recv() {
            Ok(Some(query)) => Some(QueryResourceHandle::new(QueryResource {
                inner: Mutex::new(Some(query)),
            })),
            Ok(None) => None,
            Err(_) => None,
        }
    }

    fn close(&self) {
        // Same shape as SubscriptionResource::close — take the
        // Queryable out, dropping it undeclares upstream. Idempotent.
        if let Some(q) = self.inner.lock().unwrap().take() {
            drop(q);
        }
    }
}

// ---------------------------------------------------------------------------
// Guest impl for the `reply-stream` resource (Milestone 7).
// ---------------------------------------------------------------------------

impl GuestReplyStream for ReplyStreamResource {
    fn next_reply(&self) -> Option<WitReplyResult> {
        let inner = self.inner.lock().unwrap();
        let handler = inner.as_ref()?;
        // Same try_recv poll model as subscription / queryable.
        match handler.try_recv() {
            Ok(Some(reply)) => Some(reply_to_wit(&reply)),
            Ok(None) => None,
            Err(_) => None,
        }
    }

    fn close(&self) {
        // Drop the channel handler; the upstream query completes when
        // no more receivers remain. Idempotent.
        if let Some(h) = self.inner.lock().unwrap().take() {
            drop(h);
        }
    }
}

// ---------------------------------------------------------------------------
// Guest impl for the `query` resource (Milestone 7).
// ---------------------------------------------------------------------------

impl GuestQuery for QueryResource {
    fn key_expr(&self) -> String {
        // Return the CONCRETE key expression the querier addressed. See
        // the wit/session.wit `resource query` doc — it may differ from
        // the queryable's own glob.
        match self.inner.lock().unwrap().as_ref() {
            Some(q) => q.key_expr().as_str().to_string(),
            // Post-close/finish: return empty rather than panic.
            // Reflects "no query addressable" without complicating the
            // WIT ABI with an error variant on a pure getter.
            None => String::new(),
        }
    }

    fn parameters(&self) -> String {
        // Upstream `Parameters<'static>` Display impl produces the
        // URL-querystring form ("k=v&k2=v2"). Match that shape.
        match self.inner.lock().unwrap().as_ref() {
            Some(q) => q.parameters().to_string(),
            None => String::new(),
        }
    }

    fn payload(&self) -> Option<Vec<u8>> {
        let inner = self.inner.lock().unwrap();
        let q = inner.as_ref()?;
        q.payload().map(|zb| zb.to_bytes().into_owned())
    }

    fn encoding(&self) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        let q = inner.as_ref()?;
        q.encoding().map(|e| e.to_string())
    }

    fn reply(
        &self,
        key_expr: String,
        payload: Vec<u8>,
        encoding: String,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let query = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        // Upstream `Query::reply(key_expr, payload)` yields a
        // ReplyBuilder. Its `.encoding(...)` inherent method is emitted
        // by `#[zenoh_macros::internal_trait]` on the
        // `EncodingBuilderTrait` impl in
        // upstream/zenoh/zenoh/src/api/builders/reply.rs, so no trait
        // import is needed at the call site. Empty encoding string ⇒
        // upstream default (the initial `Encoding::default()` value
        // ReplyBuilder starts with).
        drive(async {
            let mut builder = query.reply(key_expr.as_str(), payload);
            if !encoding.is_empty() {
                builder = builder.encoding(encoding.as_str());
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("query.reply failed: {e}")))
        })
    }

    /// Milestone 52 — reply with full builder options.
    fn reply_with_options(
        &self,
        key_expr: String,
        payload: Vec<u8>,
        encoding: Option<String>,
        attachment: Option<Vec<u8>>,
        priority: Option<WitPriority>,
        cc: Option<WitCongestionControl>,
        express: Option<bool>,
        _timestamp_ns: Option<u64>,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let query = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            let mut builder = query.reply(key_expr.as_str(), payload);
            if let Some(enc) = encoding {
                if !enc.is_empty() {
                    builder = builder.encoding(enc.as_str());
                }
            }
            if let Some(att) = attachment {
                builder = builder.attachment(att);
            }
            // Upstream deprecates ReplyBuilder::priority and
            // ReplyBuilder::congestion_control (replies always inherit
            // from the originating query). Silently ignore these
            // overrides rather than throw, to preserve wire-compat
            // with M46-style options bags.
            let _ = priority;
            let _ = cc;
            if let Some(x) = express {
                builder = builder.express(x);
            }
            // timestamp: upstream ReplyBuilder accepts a uhlc::Timestamp
            // via `.timestamp(...)`. Constructing a valid Timestamp
            // requires the session's HLC context; skipping the wire
            // hookup here — reply-side timestamping is typically driven
            // by upstream's timestamping.enabled config, not per-call.
            builder
                .await
                .map_err(|e| SessionError::Other(format!("query.reply failed: {e}")))
        })
    }

    /// Milestone 52 — reply with a Delete sample.
    fn reply_del(
        &self,
        key_expr: String,
        attachment: Option<Vec<u8>>,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let query = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            let mut builder = query.reply_del(key_expr.as_str());
            if let Some(att) = attachment {
                builder = builder.attachment(att);
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("query.reply_del failed: {e}")))
        })
    }

    fn reply_error(&self, message: String) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let query = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            query
                .reply_err(message.into_bytes())
                .await
                .map_err(|e| SessionError::Other(format!("query.reply_err failed: {e}")))
        })
    }

    /// Milestone 52 — reply-error with explicit encoding.
    fn reply_error_with_encoding(
        &self,
        message: String,
        encoding: Option<String>,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let query = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            let mut builder = query.reply_err(message.into_bytes());
            if let Some(enc) = encoding {
                if !enc.is_empty() {
                    builder = builder.encoding(enc.as_str());
                }
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("query.reply_err failed: {e}")))
        })
    }

    fn finish(&self) {
        // Take the query out so subsequent reply / reply-error calls
        // report `already-closed`. Upstream `Query::Drop` is a no-op
        // in the "no replies sent" case; we don't need a separate
        // signalling call for finish. Documented on the WIT method.
        if let Some(q) = self.inner.lock().unwrap().take() {
            drop(q);
        }
    }
}

// ---------------------------------------------------------------------------
// Guest impl for the `publisher` resource (Milestone 44).
// ---------------------------------------------------------------------------

impl GuestPublisher for PublisherResource {
    /// Milestone 62 — this publisher's key expression.
    fn key_expr(&self) -> String {
        match self.inner.lock().unwrap().as_ref() {
            Some(p) => p.key_expr().as_str().to_string(),
            None => String::new(),
        }
    }

    /// Milestone 62 — this publisher's EntityGlobalId as "zid/eid".
    fn id(&self) -> String {
        match self.inner.lock().unwrap().as_ref() {
            Some(p) => {
                let eid = p.id();
                format!("{}/{}", eid.zid(), eid.eid())
            }
            None => String::new(),
        }
    }

    fn put(&self, payload: Vec<u8>) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            publisher
                .put(payload)
                .await
                .map_err(|e| SessionError::Other(format!("publisher.put failed: {e}")))
        })
    }

    /// Milestone 51 — publisher.put with per-call attachment + encoding.
    fn put_with_options(
        &self,
        payload: Vec<u8>,
        attachment: Option<Vec<u8>>,
        encoding: Option<String>,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            let mut builder = publisher.put(payload);
            if let Some(att) = attachment {
                builder = builder.attachment(att);
            }
            if let Some(enc) = encoding {
                if !enc.is_empty() {
                    builder = builder.encoding(enc.as_str());
                }
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("publisher.put failed: {e}")))
        })
    }

    fn delete(&self) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            publisher
                .delete()
                .await
                .map_err(|e| SessionError::Other(format!("publisher.delete failed: {e}")))
        })
    }

    /// Milestone 51 — publisher.delete with per-call attachment.
    fn delete_with_options(
        &self,
        attachment: Option<Vec<u8>>,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            let mut builder = publisher.delete();
            if let Some(att) = attachment {
                builder = builder.attachment(att);
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("publisher.delete failed: {e}")))
        })
    }

    /// Milestone 54 — snapshot publisher matching status.
    fn matching_status(&self) -> Result<bool, SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            publisher
                .matching_status()
                .await
                .map(|s| s.matching())
                .map_err(|e| SessionError::Other(format!("matching_status failed: {e}")))
        })
    }

    /// Milestone 67 — declare a matching-listener on this publisher.
    fn declare_matching_listener(&self) -> Result<MatchingListenerResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        let ml = drive(async {
            publisher
                .matching_listener()
                .await
                .map_err(|e| SessionError::Other(format!("declare-matching-listener failed: {e}")))
        })?;
        Ok(MatchingListenerResourceHandle::new(MatchingListenerResource {
            inner: Mutex::new(Some(ml)),
        }))
    }

    fn undeclare(&self) {
        // Same shape as QueryableResource::close. Take the Publisher
        // out; dropping it triggers upstream's `Publisher::Drop` which
        // implicitly undeclares. Idempotent — second call is a no-op.
        if let Some(p) = self.inner.lock().unwrap().take() {
            drop(p);
        }
    }
}

// ---------------------------------------------------------------------------
// Guest impl for the `querier` resource (Milestone 60).
// ---------------------------------------------------------------------------

impl GuestQuerier for QuerierResource {
    /// Milestone 62 — this querier's key expression.
    fn key_expr(&self) -> String {
        match self.inner.lock().unwrap().as_ref() {
            Some(q) => q.key_expr().as_str().to_string(),
            None => String::new(),
        }
    }

    /// Milestone 62 — this querier's EntityGlobalId as "zid/eid".
    fn id(&self) -> String {
        match self.inner.lock().unwrap().as_ref() {
            Some(q) => {
                let eid = q.id();
                format!("{}/{}", eid.zid(), eid.eid())
            }
            None => String::new(),
        }
    }

    fn get(&self, payload: Option<Vec<u8>>) -> Result<ReplyStreamResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let querier = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        let replies = drive(async {
            let mut builder = querier.get();
            if let Some(p) = payload {
                builder = builder.payload(p);
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("querier.get failed: {e}")))
        })?;
        Ok(ReplyStreamResourceHandle::new(ReplyStreamResource {
            inner: Mutex::new(Some(replies)),
        }))
    }

    fn matching_status(&self) -> Result<bool, SessionError> {
        let inner = self.inner.lock().unwrap();
        let querier = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            querier
                .matching_status()
                .await
                .map(|s| s.matching())
                .map_err(|e| SessionError::Other(format!("querier.matching_status failed: {e}")))
        })
    }

    /// Milestone 67 — declare a matching-listener on this querier.
    fn declare_matching_listener(&self) -> Result<MatchingListenerResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let querier = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        let ml = drive(async {
            querier
                .matching_listener()
                .await
                .map_err(|e| SessionError::Other(format!("declare-matching-listener failed: {e}")))
        })?;
        Ok(MatchingListenerResourceHandle::new(MatchingListenerResource {
            inner: Mutex::new(Some(ml)),
        }))
    }

    fn undeclare(&self) {
        if let Some(q) = self.inner.lock().unwrap().take() {
            drop(q);
        }
    }
}

// ---------------------------------------------------------------------------
// Guest impl for the `matching-listener` resource (Milestone 67).
// ---------------------------------------------------------------------------

impl GuestMatchingListener for MatchingListenerResource {
    fn next_status(&self) -> Option<bool> {
        let inner = self.inner.lock().unwrap();
        let listener = inner.as_ref()?;
        match listener.handler().try_recv() {
            Ok(Some(status)) => Some(status.matching()),
            _ => None,
        }
    }

    fn undeclare(&self) {
        if let Some(l) = self.inner.lock().unwrap().take() {
            drop(l);
        }
    }
}

// ---------------------------------------------------------------------------
// Guest impl for the `liveliness-token` resource (Milestone 50).
// ---------------------------------------------------------------------------

impl GuestLivelinessToken for LivelinessTokenResource {
    fn undeclare(&self) {
        // Take the token out; dropping it triggers upstream's
        // LivelinessToken::Drop which publishes the terminating
        // Delete sample. Idempotent.
        if let Some(t) = self.inner.lock().unwrap().take() {
            drop(t);
        }
    }
}

// ---------------------------------------------------------------------------
// Send/Sync assertion.
//
// Both resource types need Send + Sync so wit-bindgen can store them in
// the component instance's resource table. The upstream `zenoh::Session`
// and `Subscriber<...>` are Send; the Mutex + Arc-clone gives us Sync.
// If a future upstream change breaks the assertion, the compiler surfaces
// the failure right here instead of somewhere deep in wit-bindgen output.
// ---------------------------------------------------------------------------
#[allow(dead_code)]
fn _assert_send_sync<T: Send + Sync>() {}
#[allow(dead_code)]
fn _static_assertions() {
    _assert_send_sync::<SessionResource>();
    _assert_send_sync::<SubscriptionResource>();
    _assert_send_sync::<QueryableResource>();
    _assert_send_sync::<ReplyStreamResource>();
    _assert_send_sync::<QueryResource>();
    _assert_send_sync::<PublisherResource>();
    _assert_send_sync::<LivelinessTokenResource>();
    _assert_send_sync::<QuerierResource>();
    _assert_send_sync::<MatchingListenerResource>();
    _assert_send_sync::<Arc<SessionResource>>();
}

// wit-bindgen `export!` wires the traits above into the WIT world's
// canonical ABI exports. The macro discovers every `Guest` impl on
// `Component` from its `with_types_in` module scan.
bindings::export!(Component with_types_in bindings);
