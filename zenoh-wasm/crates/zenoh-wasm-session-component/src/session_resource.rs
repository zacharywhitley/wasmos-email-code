// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — Session resource struct + shared-body helpers.
//
// Extracted from lib.rs during the M73 per-resource split. The
// `SessionResource` type owns the live upstream Zenoh session and
// this crate's per-session state (put counters, external-link
// registry keep-alive). The inherent-impl methods here are the
// "shared body" helpers referenced by both the no-options and
// with-options variants of session-level operations (put, subscribe,
// declare-queryable, declare-publisher, get) — the WIT `GuestSession`
// trait impl proper lives in `session_guest.rs`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use zenoh::query::ConsolidationMode;
use zenoh::Session as ZenohSession;

use crate::bindings::exports::zenoh::runtime::session::{
    CongestionControl as WitCongestionControl, Locality as WitLocality, Priority as WitPriority,
    Publisher as PublisherResourceHandle, QueryConsolidation as WitQueryConsolidation,
    QueryTarget as WitQueryTarget, Queryable as QueryableResourceHandle,
    Reliability as WitReliability, ReplyStream as ReplyStreamResourceHandle, SessionError,
    Subscription as SubscriptionResourceHandle,
};
use crate::converters::{
    wit_congestion_to_upstream, wit_locality_to_upstream, wit_priority_to_upstream,
    wit_query_target_to_upstream, wit_reliability_to_upstream,
};
use crate::drive;
use crate::publisher::PublisherResource;
use crate::queryable::QueryableResource;
use crate::reply_stream::ReplyStreamResource;
use crate::subscription::SubscriptionResource;

/// The Rust type wrapped by the WIT `resource session`. Owns the
/// upstream `zenoh::Session` plus a handle to this session's private
/// `ExternalLinkRegistry` (kept alive so it can't get GC'd while
/// upstream still holds `Arc<dyn LinkUnicastTrait>` references).
///
/// Fields are `pub(crate)` and the struct is deliberately not `Clone` — the
/// WIT resource is single-owner (Phase 1 §4 landing).
pub(crate) struct SessionResource {
    /// The live upstream Zenoh session. Wrapped in `Mutex<Option<...>>`
    /// so that `close` can take ownership and drop it explicitly
    /// (release the tokio runtime, signal transport close) while still
    /// letting subsequent method calls report `already-closed` rather
    /// than deadlocking. `Mutex` (sync) is fine — the WIT resource is
    /// single-owner and every call is synchronous from the guest's ABI
    /// perspective, so lock contention is impossible in practice.
    pub(crate) inner: Mutex<Option<ZenohSession>>,

    /// Kept-alive handle to the per-session external-link registry
    /// (patch 0019). Cloning is shallow; upstream's `TransportManager`
    /// holds another clone. Dropping this last clone drops the
    /// underlying `Arc<Mutex<HashMap<...>>>` — but only after
    /// `zenoh::Session` is closed and its transport-manager references
    /// go away.
    #[allow(dead_code)]
    pub(crate) registry: zenoh_link_external::ExternalLinkRegistry,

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
    pub(crate) put_total: AtomicU64,
    pub(crate) put_errors: AtomicU64,
    /// Nanoseconds since Unix epoch of the last successful put. 0
    /// sentinel means "no successful put yet" (0 is unreachable in
    /// practice — pre-1970 clocks don't fit the ABI story).
    pub(crate) last_put_ts_ns: AtomicU64,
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
    pub(crate) fn put_impl(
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
    pub(crate) fn subscribe_impl(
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
    pub(crate) fn declare_queryable_impl(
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
    pub(crate) fn declare_publisher_impl(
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
    pub(crate) fn get_impl(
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
