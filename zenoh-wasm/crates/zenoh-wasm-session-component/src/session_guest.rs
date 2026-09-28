// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — GuestSession trait impl on SessionResource.
//
// Extracted from lib.rs during the M73 per-resource split. Everything
// that implements the WIT `session` resource's methods lives here;
// the shared-body inherent methods (`put_impl`, `subscribe_impl`,
// etc.) live on `SessionResource` in `session_resource.rs`.

use std::sync::atomic::Ordering;
use std::sync::Mutex;

use zenoh::query::ConsolidationMode;

use crate::bindings::exports::zenoh::runtime::session::{
    CongestionControl as WitCongestionControl, DropsByReason as WitDropsByReason,
    DropsBySubscriberEntry as WitDropsBySubscriberEntry, GuestSession,
    LivelinessToken as LivelinessTokenResourceHandle, Locality as WitLocality,
    Priority as WitPriority, Publisher as PublisherResourceHandle, PutStats as WitPutStats,
    Querier as QuerierResourceHandle, QueryConsolidation as WitQueryConsolidation,
    QueryTarget as WitQueryTarget, Queryable as QueryableResourceHandle,
    Reliability as WitReliability, ReplyStream as ReplyStreamResourceHandle, SessionError,
    SessionInfo as WitSessionInfo, Subscription as SubscriptionResourceHandle,
    Timestamp as WitTimestamp,
};
use crate::converters::{
    wit_congestion_to_upstream, wit_locality_to_upstream, wit_priority_to_upstream,
    wit_query_target_to_upstream,
};
use crate::drive;
use crate::liveliness::LivelinessTokenResource;
use crate::querier::QuerierResource;
use crate::reply_stream::ReplyStreamResource;
use crate::session_resource::SessionResource;
use crate::subscription::SubscriptionResource;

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
