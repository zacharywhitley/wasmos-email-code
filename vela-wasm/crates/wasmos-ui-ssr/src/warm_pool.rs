//! `RetainPolicy::HoldWarm` warm-pool.
//!
//! Per D-008 §3, `HoldWarm` keeps a mounted view-session alive after
//! the initial render pass so a subsequent render (a repeat SSR pass
//! for the same `(component_ident, instance_name)` pair, or a
//! hydrate-flow that re-issues a snapshot request) can pull a fresh
//! snapshot without paying the wasmtime instantiate + guest mount
//! cost again.
//!
//! ## Shape
//!
//! One warm entry = one background tokio task that owns a `Store` and
//! stays inside `store.run_concurrent(...)`. The task keeps the
//! mount's resource-handle live and serves snapshot requests off an
//! mpsc channel:
//!
//! ```text
//! render request ─┐
//!                 │ (oneshot)
//!                 ▼
//!        [request_tx] ── warm actor ── snapshot(resource) → reply.send(...)
//!                                 │
//!                                 └── request_tx dropped ⇒ actor calls
//!                                     view_session.detach(resource), exits
//! ```
//!
//! On the first render pass for a `HoldWarm` request, the render
//! function spawns the actor, waits for the first snapshot via a
//! `ready_tx` oneshot, serializes it into HTML + descriptor, and
//! inserts the actor handle into the pool. On subsequent renders that
//! find the key in the pool the render function just sends a snapshot
//! request to the actor — no wasmtime instantiate, no guest mount.
//!
//! ## Bounds
//!
//! - **TTL**: [`WARM_POOL_TTL`] (30s, matching the SDK's
//!   `RETAIN_AFTER_DETACH_MS` in `packages/sdk/src/handle.ts:149`).
//!   Expiration is checked lazily on `get` and `insert`; no background
//!   sweeper task.
//! - **Capacity**: [`WARM_POOL_MAX_ENTRIES`] (32). When `insert` would
//!   exceed the cap, the least-recently-accessed entry is evicted —
//!   dropping its handle closes the actor's request channel, the
//!   actor detaches and exits.
//! - **True LRU** — every `get` refreshes `last_access`; eviction
//!   picks the entry with the smallest `last_access` timestamp. This
//!   is O(n) per eviction which is acceptable at n ≤ 32; if the cap
//!   grows a linked-hash-map is the obvious upgrade.
//!
//! ## Metrics
//!
//! Every `get` records a `tracing::info!(target: "wasmos_ui_ssr::warm_pool", ...)`
//! event with `outcome = "hit" | "miss"` and the pool's running
//! counters. Callers that need structured counters can subscribe to
//! the tracing target.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

use wasmos_ui_runtime_core::bindings::exports::wasmos::ui::reactive_view::{
    MountRequest, ViewMetadata, ViewSnapshot,
};
use wasmos_ui_runtime_core::{BrowserUiPre, CapabilityGrant, HostState, RuntimeError};

/// Time-to-live for a warm entry. Matches the SDK's
/// `RETAIN_AFTER_DETACH_MS` — a hydrate call arriving within this
/// window is what the pool exists to serve.
pub(crate) const WARM_POOL_TTL: Duration = Duration::from_secs(30);

/// Maximum number of warm entries kept per `SsrRuntime`. Beyond this
/// the LRU entry is evicted (its actor detaches and exits) on the
/// next `insert`.
pub(crate) const WARM_POOL_MAX_ENTRIES: usize = 32;

/// Composite key. Two SSR passes on the same `(component, instance)`
/// share a warm entry — hydrations converge on the same capsule-side
/// instance per D-006 so a shared server-side session is the natural
/// dual of that.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WarmKey {
    pub component_ident: String,
    pub instance_name: String,
}

/// One snapshot pulled off a warm session.
#[derive(Debug, Clone)]
pub(crate) struct WarmSnapshot {
    pub metadata: ViewMetadata,
    pub snapshot: ViewSnapshot,
}

/// Request sent to a warm actor asking for a fresh snapshot.
pub(crate) struct WarmSnapshotRequest {
    pub reply: oneshot::Sender<Result<WarmSnapshot, RuntimeError>>,
}

/// Handle to a running warm-session actor task. Dropping every clone
/// of `request_tx` (which happens when the entry is removed from the
/// pool) signals the actor to detach and exit.
pub(crate) struct WarmSessionHandle {
    request_tx: mpsc::UnboundedSender<WarmSnapshotRequest>,
    /// Task handle — held so the actor can be aborted on shutdown /
    /// eviction if it wedges. Not otherwise polled.
    _task: JoinHandle<()>,
}

impl WarmSessionHandle {
    /// Send a snapshot request, await the reply. Returns an
    /// `RuntimeError::internal` if the actor died before replying.
    pub(crate) async fn snapshot(&self) -> Result<WarmSnapshot, RuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .request_tx
            .send(WarmSnapshotRequest { reply: reply_tx })
            .is_err()
        {
            return Err(RuntimeError::internal(
                "warm-pool: actor exited before snapshot request delivered",
            ));
        }
        reply_rx.await.map_err(|_| {
            RuntimeError::internal("warm-pool: actor dropped snapshot reply channel")
        })?
    }
}

/// One entry parked in the pool.
struct WarmEntry {
    handle: Arc<WarmSessionHandle>,
    last_access: Instant,
    expires_at: Instant,
}

/// Per-`SsrRuntime` pool of warm view-sessions.
pub(crate) struct WarmPool {
    entries: Mutex<HashMap<WarmKey, WarmEntry>>,
    max_entries: usize,
    ttl: Duration,
    hit_counter: AtomicU64,
    miss_counter: AtomicU64,
}

impl WarmPool {
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            max_entries: WARM_POOL_MAX_ENTRIES,
            ttl: WARM_POOL_TTL,
            hit_counter: AtomicU64::new(0),
            miss_counter: AtomicU64::new(0),
        }
    }

    /// Look up a warm entry. On hit, refresh its `last_access` so
    /// subsequent evictions see it as recent. Expired entries are
    /// removed as a side-effect and counted as misses.
    pub(crate) fn get(&self, key: &WarmKey) -> Option<Arc<WarmSessionHandle>> {
        let now = Instant::now();
        let mut entries = self.entries.lock().unwrap();
        let outcome = if let Some(entry) = entries.get_mut(key) {
            if entry.expires_at <= now {
                entries.remove(key);
                None
            } else {
                entry.last_access = now;
                Some(entry.handle.clone())
            }
        } else {
            None
        };
        let counters = if outcome.is_some() {
            let hits = self.hit_counter.fetch_add(1, Ordering::Relaxed) + 1;
            let misses = self.miss_counter.load(Ordering::Relaxed);
            (hits, misses, "hit")
        } else {
            let misses = self.miss_counter.fetch_add(1, Ordering::Relaxed) + 1;
            let hits = self.hit_counter.load(Ordering::Relaxed);
            (hits, misses, "miss")
        };
        tracing::info!(
            target: "wasmos_ui_ssr::warm_pool",
            component = %key.component_ident,
            instance = %key.instance_name,
            outcome = counters.2,
            hits = counters.0,
            misses = counters.1,
            "warm pool lookup",
        );
        outcome
    }

    /// Insert a fresh warm entry. Sweeps expired entries first, then
    /// (if still over capacity) evicts the least-recently-accessed
    /// entry; dropping its handle triggers the actor's detach path.
    pub(crate) fn insert(&self, key: WarmKey, handle: Arc<WarmSessionHandle>) {
        let now = Instant::now();
        let mut entries = self.entries.lock().unwrap();

        // Sweep expired.
        entries.retain(|_, e| e.expires_at > now);

        // If still over capacity (>= max after we add one), evict LRU.
        while entries.len() >= self.max_entries {
            let oldest_key = entries
                .iter()
                .min_by_key(|(_, e)| e.last_access)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest_key {
                entries.remove(&k);
            } else {
                break;
            }
        }

        entries.insert(
            key,
            WarmEntry {
                handle,
                last_access: now,
                expires_at: now + self.ttl,
            },
        );
    }

    /// Snapshot the running `(hits, misses)` counters. Increments
    /// happen on every `get` call — external observers can use these
    /// to confirm warm-attach behavior in tests and dashboards.
    pub(crate) fn counters(&self) -> (u64, u64) {
        (
            self.hit_counter.load(Ordering::Relaxed),
            self.miss_counter.load(Ordering::Relaxed),
        )
    }

    /// Current number of entries in the pool.
    pub(crate) fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    /// Clear every entry. Runs on `SsrRuntime::shutdown`; each dropped
    /// handle causes its actor to detach + exit.
    pub(crate) fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }
}

impl Default for WarmPool {
    fn default() -> Self {
        Self::new()
    }
}

/// Spawn a warm-session actor. Instantiates the world, mounts the
/// resource, sends the first snapshot back through `ready_tx`, then
/// serves subsequent snapshot requests until `request_rx` closes.
///
/// The actor's task handle is returned in the `WarmSessionHandle`;
/// callers should keep the handle alive as long as they want the
/// session pinned. Dropping the handle drops `request_tx` which lets
/// the actor exit cleanly.
pub(crate) fn spawn_warm_session(
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    component: Arc<Component>,
    request: MountRequest,
    grant: CapabilityGrant,
) -> (Arc<WarmSessionHandle>, oneshot::Receiver<Result<WarmSnapshot, RuntimeError>>) {
    let (request_tx, request_rx) = mpsc::unbounded_channel::<WarmSnapshotRequest>();
    let (ready_tx, ready_rx) = oneshot::channel::<Result<WarmSnapshot, RuntimeError>>();

    let task = tokio::spawn(async move {
        let mut store = Store::new(&engine, HostState::new(grant));
        let run_result = store
            .run_concurrent(async move |accessor| {
                // Instantiate.
                let bindings = match accessor.with(|mut access| {
                    let pre = linker.instantiate_pre(&component).map_err(|e| {
                        RuntimeError::internal(format!("instantiate_pre: {e:#}"))
                    })?;
                    let pre = BrowserUiPre::new(pre).map_err(|e| {
                        RuntimeError::internal(format!("BrowserUiPre::new: {e:#}"))
                    })?;
                    pre.instantiate(&mut access).map_err(|e| {
                        RuntimeError::internal(format!("instantiate: {e:#}"))
                    })
                }) {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return Ok::<(), wasmtime::Error>(());
                    }
                };
                let provider = bindings.wasmos_ui_reactive_view();

                // Mount.
                let mount_res = match provider.call_mount(accessor, request).await {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = ready_tx.send(Err(RuntimeError::internal(format!(
                            "call_mount: {e:#}"
                        ))));
                        return Ok(());
                    }
                };
                let resource = match mount_res {
                    Ok(r) => r,
                    Err(view_err) => {
                        let _ = ready_tx.send(Err(RuntimeError::View(view_err)));
                        return Ok(());
                    }
                };

                let view_session = provider.view_session();

                // First metadata + snapshot — sent via ready_tx to
                // unblock the render() call that spawned us.
                let first_meta = view_session
                    .func_metadata()
                    .call_concurrent(accessor, (resource,))
                    .await;
                let first_snap = match first_meta {
                    Ok((metadata,)) => {
                        match view_session
                            .func_snapshot()
                            .call_concurrent(accessor, (resource,))
                            .await
                        {
                            Ok((snapshot,)) => Ok(WarmSnapshot { metadata, snapshot }),
                            Err(e) => Err(RuntimeError::internal(format!(
                                "call_snapshot: {e:#}"
                            ))),
                        }
                    }
                    Err(e) => Err(RuntimeError::internal(format!("call_metadata: {e:#}"))),
                };
                let ready_ok = first_snap.is_ok();
                let _ = ready_tx.send(first_snap);
                if !ready_ok {
                    // Best-effort detach + exit; the actor never
                    // reaches the request loop if the first snapshot
                    // failed.
                    let _ = view_session
                        .func_detach()
                        .call_concurrent(accessor, (resource,))
                        .await;
                    return Ok(());
                }

                // Request loop.
                let mut rx = request_rx;
                while let Some(req) = rx.recv().await {
                    let meta_res = view_session
                        .func_metadata()
                        .call_concurrent(accessor, (resource,))
                        .await;
                    let out = match meta_res {
                        Ok((metadata,)) => match view_session
                            .func_snapshot()
                            .call_concurrent(accessor, (resource,))
                            .await
                        {
                            Ok((snapshot,)) => Ok(WarmSnapshot { metadata, snapshot }),
                            Err(e) => Err(RuntimeError::internal(format!(
                                "call_snapshot: {e:#}"
                            ))),
                        },
                        Err(e) => {
                            Err(RuntimeError::internal(format!("call_metadata: {e:#}")))
                        }
                    };
                    let _ = req.reply.send(out);
                }

                // Channel closed — every handle clone dropped. Detach
                // and exit.
                if let Err(e) = view_session
                    .func_detach()
                    .call_concurrent(accessor, (resource,))
                    .await
                {
                    tracing::warn!(?e, "warm-pool detach errored (best-effort)");
                }
                Ok(())
            })
            .await;
        if let Err(e) = run_result {
            tracing::error!(?e, "warm-pool actor exited with wasmtime error");
        }
    });

    let handle = Arc::new(WarmSessionHandle {
        request_tx,
        _task: task,
    });
    (handle, ready_rx)
}

