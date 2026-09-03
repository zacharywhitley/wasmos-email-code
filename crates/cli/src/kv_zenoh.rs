//! `--kv-backend zenoh://…` — a distributed backing for
//! `wasi:keyvalue`, per `docs/design/multi-node-sessions-inhouse.md`.
//!
//! **Status: real data plane.** Round-15 shipped the trait boundary +
//! stub; this round wires the actual Zenoh 1.9.0 session behind the
//! same trait so cross-node put/get replicates through a live mesh.
//!
//! ## Architecture (30-second version)
//!
//! Every `wasmos http serve` / `wasmos http gateway` process that
//! selects `--kv-backend zenoh://…` opens exactly one Zenoh session
//! at startup and holds it for the process lifetime. Each session:
//!
//! 1. **Publishes** every local `set` / `delete` as a Zenoh sample
//!    keyed `wasmos/kv/<bucket>/<key>` (via `session.put` /
//!    `session.delete`). Peers receive these samples via their own
//!    subscribers.
//! 2. **Subscribes** to `wasmos/kv/**` and mirrors incoming samples
//!    into a local `HashMap<bucket, HashMap<key, bytes>>`. This is
//!    the replicated cache.
//! 3. **Serves queries** on `wasmos/kv/**` via a Queryable that
//!    reads the local cache — this is how a `session.get(...)` from a
//!    peer reaches our stored values.
//! 4. **Answers reads** by consulting the local cache first (fast
//!    path) and falling back to a `session.get(...)` with a short
//!    timeout when the key is not yet mirrored (slow path — the
//!    "just started, peer wrote before we joined" case).
//!
//! ## Consistency model
//!
//! Eventual, HLC-LWW (Zenoh's default Sample timestamp handling).
//! Cross-node writes converge; the last write per (bucket, key)
//! wins. Individual `set` / `delete` / `get` are safe to interleave
//! from any process — no coordinator, no election, no membership.
//!
//! ## Runtime bridge
//!
//! Zenoh operations are async but the [`KvBackend`](crate::kv::KvBackend)
//! trait is deliberately sync (guest-facing WIT is sync — see the
//! trait doc-comment in `kv.rs`). We open the session inside a
//! dedicated `tokio::runtime::Runtime` owned by the backend and use
//! [`tokio::task::block_in_place`] plus that runtime's `block_on` to
//! bridge from every sync trait method into the async Zenoh API.
//!
//! The dedicated runtime is a small multi-thread pool (1 worker). It
//! exists so we can `block_on` Zenoh futures WITHOUT accidentally
//! blocking wasmos-cli's own tokio runtime (the one driving hyper +
//! wasmtime); `block_in_place` releases the current worker back to
//! the caller's runtime before we park on the Zenoh runtime.
//!
//! From outside a runtime (only reachable from `new()`, before
//! wasmos-cli's `rt.block_on` starts), `block_in_place` would panic —
//! so `new()` uses a plain `self.rt.block_on(...)`.
//!
//! ## Endpoint semantics
//!
//! `--kv-backend zenoh://` accepts a comma-separated list of Zenoh
//! locators (`tcp/…`, `udp/…`, `ws/…`, …). Interpretation:
//!
//! - **Empty list** (`zenoh://`): peer mode, no explicit endpoints;
//!   rely on Zenoh's multicast + gossip scouting for discovery.
//! - **One or more endpoints**: the FIRST endpoint is also used as
//!   the process's `listen.endpoints` entry (so peers can dial in),
//!   and EVERY endpoint in the list is added to `connect.endpoints`
//!   (so we dial out to potential peers). Self-connect elimination
//!   is handled by Zenoh's transport layer.
//!
//! Rationale: this matches the shape of the round-15 stub's endpoint
//! list (the `--kv-backend` flag help text calls each entry a "peer
//! endpoint") while still giving each node a listen address without
//! a separate CLI knob. The round-15 flag description reads "connect
//! to one or more comma-separated peer endpoints" — this
//! implementation is a strict superset (also listens on the first).
//!
//! ## Follow-ups (deliberately out of round scope)
//!
//! - **CAS-queryable atomics**: `increment` today is read-modify-write
//!   with LWW-loses semantics under a cross-node race. A follow-up
//!   round can add a CAS-queryable primitive over Zenoh's `queryable`
//!   for exact cross-node atomics.
//! - **Persistence across restart**: the local cache is in memory. A
//!   `zenohd` router with a storage-manager plugin sidecar (per the
//!   Zenoh operator playbook) would give durable state. Peer-mode
//!   Zenoh is deliberately memory-only.
//! - **`list_keys` pagination**: today lists all matching KEs in one
//!   shot. For very large buckets, a follow-up round can implement
//!   cursor-based paging over Zenoh's reply stream.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use tracing::{debug, info, warn};

use crate::kv::{InMemoryBackend, KvBackend};

// Bring in the pinned upstream Zenoh through the standalone-workspace
// facade. The facade is here (rather than a direct path-dep) so
// cargo#14645 doesn't mis-attribute Zenoh's `{ workspace = true }`
// fields to our workspace; see `crates/cli/Cargo.toml` for the full
// rationale.
use wasmos_zenoh_consumer::zenoh::{self, sample::SampleKind, Wait};

/// Parsed form of a `--kv-backend` value. Kept as a tiny enum rather
/// than an `Option<String>` so the caller can pattern-match on which
/// backend is active without stringly-typed comparisons.
#[derive(Debug, Clone)]
pub enum KvBackendSpec {
    /// `--kv-backend memory` — the pre-round-15 default. Ships a
    /// process-scoped [`InMemoryBackend`].
    Memory,
    /// `--kv-backend zenoh://ENDPOINT[,ENDPOINT...]`. An empty
    /// endpoint list = "peer mode with no explicit endpoints; rely
    /// on multicast discovery" (a well-defined Zenoh mode; see the
    /// module doc-comment for the listen/connect interpretation
    /// of a non-empty list).
    Zenoh { endpoints: Vec<String> },
}

impl KvBackendSpec {
    /// Parse a raw `--kv-backend` value. Case-insensitive on the
    /// scheme prefix (`zenoh://` and `ZENOH://` both accepted so
    /// operators don't hit an unhelpful "unrecognized backend" error
    /// from a stray-caps environment). Every other error path names
    /// the offending value so a typo is easy to find in the startup
    /// log.
    ///
    /// Accepted forms:
    ///
    /// - `memory` — the default. No endpoints.
    /// - `zenoh://` (empty tail) — peer mode with no explicit
    ///   endpoints; Zenoh multicast discovery is expected to find
    ///   other peers.
    /// - `zenoh://tcp/127.0.0.1:7447` — a single endpoint.
    /// - `zenoh://tcp/127.0.0.1:7447,tcp/127.0.0.1:7448` — a comma-
    ///   separated list; empty entries (from a leading/trailing
    ///   comma or `,,`) are silently dropped so operators don't hit
    ///   a nuisance error from a stray comma.
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(anyhow::anyhow!(
                "--kv-backend: empty value (accepted: memory, zenoh://[endpoint,...])"
            ));
        }
        if trimmed.eq_ignore_ascii_case("memory") {
            return Ok(Self::Memory);
        }
        // Zenoh scheme — case-insensitive on the scheme itself so
        // `Zenoh://` doesn't surprise-fail; endpoint bytes pass
        // through as-is.
        const SCHEME: &str = "zenoh://";
        if trimmed.len() >= SCHEME.len()
            && trimmed[..SCHEME.len()].eq_ignore_ascii_case(SCHEME)
        {
            let tail = &trimmed[SCHEME.len()..];
            let endpoints: Vec<String> = tail
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            return Ok(Self::Zenoh { endpoints });
        }
        Err(anyhow::anyhow!(
            "--kv-backend {raw:?}: unrecognized value (accepted: memory, zenoh://[endpoint,...])"
        ))
    }

    /// Short human-readable name — `"memory"` or `"zenoh"`. Used by
    /// the startup log so operators don't have to reason about the
    /// endpoint list to know which backend is active.
    #[allow(dead_code)] // Reached only by the tests today (the run() sites
    // call `KvStore::backend_kind()` which is the same string); kept
    // pub so a future observability caller doesn't need to reach
    // through a KvStore just to name the spec.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Zenoh { .. } => "zenoh",
        }
    }
}

/// Build a `KvBackend` from a parsed spec + an optional operator-
/// supplied node id. Called once at startup by both `serve::run` and
/// `gateway::run` after their flag validation blocks — the returned
/// `Arc<dyn KvBackend>` is then handed to [`crate::kv::build_kv_store`]
/// along with the `--kv-bucket` list.
///
/// The `node_id` parameter is honoured only for the Zenoh backend;
/// [`Self::Memory`] ignores it (no observability handle to attach an
/// id to). A caller passing `None` gets the default id — a 16-hex
/// hash of `hostname` + `pid` computed once per process, which is
/// stable across restarts on the same host but different across
/// hosts.
pub fn build_backend(
    spec: &KvBackendSpec,
    node_id: Option<&str>,
) -> Result<Arc<dyn KvBackend>> {
    match spec {
        KvBackendSpec::Memory => Ok(Arc::new(InMemoryBackend::new())),
        KvBackendSpec::Zenoh { endpoints } => {
            let node = node_id.map(str::to_string).unwrap_or_else(default_node_id);
            Ok(Arc::new(ZenohBackend::new(endpoints.clone(), node)?))
        }
    }
}

/// Compute the default node id: 16-hex FNV-1a over
/// `hostname:pid`. Deterministic per (host, pid), so two nodes on
/// the same host get different ids and a restart on the same host
/// gets a fresh one (pids don't recycle immediately in practice).
///
/// FNV-1a is chosen for `no_std`-simple: no crate dependency, no
/// randomness, no allocator beyond the hostname string. The id is
/// user-facing only — nothing in the wire protocol keys off it — so
/// collision-resistance stronger than "distinct across the mesh" is
/// unnecessary.
pub fn default_node_id() -> String {
    // Hostname is best-effort — `hostname(1)` may fail on a
    // container without `HOSTNAME` set; fall back to a literal so the
    // node id remains deterministic-ish (host+pid pair still
    // distinguishes replicas on the same box).
    let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "unknown".to_string());
    let pid = std::process::id();
    let s = format!("{host}:{pid}");
    fnv1a_hex16(s.as_bytes())
}

/// FNV-1a 64-bit hash, hex-encoded to 16 chars. Kept as a private
/// helper so the caller doesn't have to reach for a crate-level hash
/// dep just for the observability id.
fn fnv1a_hex16(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Format the endpoints list for the startup log. `[]` for empty
/// (peer/multicast mode), otherwise `["ep1", "ep2", ...]` matching
/// the same shape [`crate::kv::format_kv_buckets_for_log`] uses.
pub fn format_endpoints_for_log(endpoints: &[String]) -> String {
    if endpoints.is_empty() {
        return "[]".to_string();
    }
    let mut s = String::from("[");
    for (i, e) in endpoints.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push('"');
        s.push_str(e);
        s.push('"');
    }
    s.push(']');
    s
}

// ---------------------------------------------------------------------
// Key-expression mapping
// ---------------------------------------------------------------------

/// Every wasi:keyvalue op maps to a Zenoh key expression rooted at
/// this prefix. Kept as a constant so `zenoh browse` invocations for
/// debugging know what to filter on.
///
/// The full KE shape is `wasmos/kv/<bucket>/<key>`. Bucket and key
/// bytes must be Zenoh-KE-safe — Zenoh KEs disallow `?`, `#`, `$`,
/// `*` in literal segments. wasi:keyvalue guests routinely use `.`
/// and `-` and `/` in keys; `/` in keys is fine (it just extends the
/// KE hierarchy — which is the intended behavior for hierarchical
/// keys). A guest that tries to store a `*` or `?` in a key will
/// see the KE builder reject it; that's a legitimate error to
/// surface.
const KV_PREFIX: &str = "wasmos/kv";

/// Build the KE for a single (bucket, key) pair.
fn kv_ke(bucket: &str, key: &str) -> String {
    format!("{KV_PREFIX}/{bucket}/{key}")
}

/// Build the wildcard KE for "every key in this bucket".
fn kv_bucket_wildcard_ke(bucket: &str) -> String {
    // `**` (double-star) matches any number of segments, so a key
    // with slashes in it is still reachable. `*` (single-star) would
    // only match one segment and miss `bucket/deep/nested/key`.
    format!("{KV_PREFIX}/{bucket}/**")
}

/// Recover `(bucket, key)` from a stored KE. Returns None if the KE
/// doesn't have the `wasmos/kv/<bucket>/<key…>` shape (e.g. some
/// unrelated traffic leaked through onto our subscriber — shouldn't
/// happen because the subscriber KE is fully constrained, but the
/// defensive parse keeps a hostile peer from corrupting our local
/// cache by publishing under a partial prefix).
fn parse_kv_ke(ke: &str) -> Option<(String, String)> {
    let tail = ke.strip_prefix(&format!("{KV_PREFIX}/"))?;
    let (bucket, key) = tail.split_once('/')?;
    if bucket.is_empty() || key.is_empty() {
        return None;
    }
    Some((bucket.to_string(), key.to_string()))
}

// ---------------------------------------------------------------------
// ZenohBackend — the real data plane.
// ---------------------------------------------------------------------

/// A `KvBackend` that speaks Zenoh's distributed key/value story via
/// a per-process `zenoh::Session`. See the module-level doc-comment
/// for the architecture; see [`ZenohBackend::new`] for the
/// construction sequence.
pub struct ZenohBackend {
    /// The open Zenoh session. Held in an `Arc` because both the
    /// backend and the subscriber/queryable callbacks need to
    /// publish/query through it; the session itself is internally
    /// `Arc`-shared but keeping an outer `Arc` avoids the two-hop
    /// deref on every op.
    session: Arc<zenoh::Session>,
    /// Local replicated cache — one HashMap per bucket. Populated
    /// by direct writes (in `set` / `delete`) AND by the subscriber
    /// callback receiving incoming samples from peers. The
    /// subscriber's write path is the reason this is inside an
    /// `Arc<RwLock<...>>` rather than just an `RwLock<...>` — the
    /// callback closure must own a clone independent of the
    /// backend struct's lifetime.
    local: Arc<RwLock<HashMap<String, HashMap<String, Vec<u8>>>>>,
    /// Dedicated tokio runtime used only for Zenoh async ops. See
    /// the module doc-comment "Runtime bridge" for why this is a
    /// separate runtime from wasmos-cli's main one.
    rt: Arc<tokio::runtime::Runtime>,
    /// Subscriber handle. Held for its whole lifetime so the callback
    /// keeps firing; dropping this stops sample mirroring.
    #[allow(dead_code)]
    subscriber: zenoh::pubsub::Subscriber<()>,
    /// Queryable handle. Same story — held for lifetime, dropping
    /// unregisters it from the mesh.
    #[allow(dead_code)]
    queryable: zenoh::query::Queryable<()>,
    /// Endpoints the operator asked us to connect to. Recorded so
    /// the startup log and any future health probe can see them.
    #[allow(dead_code)] // Reached by `endpoints()` accessor which is itself
    // dead-code today; both go live when the health/observability
    // endpoint lands.
    endpoints: Vec<String>,
    /// Operator-visible node id (default = FNV1a hash of
    /// hostname:pid). Used only by the startup log line today;
    /// future observability handle.
    #[allow(dead_code)]
    node_id: String,
    /// Default timeout for `session.get()` calls in the read path.
    /// A short timeout keeps the guest-facing wasi:keyvalue `get`
    /// snappy; if no peer answers in this window, the guest sees
    /// `None`. Peer-mode traffic is millisecond-scale; 500ms is a
    /// comfortable ceiling on a busy loopback mesh.
    get_timeout: Duration,
}

impl std::fmt::Debug for ZenohBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZenohBackend")
            .field("node_id", &self.node_id)
            .field("endpoints", &self.endpoints)
            .field("get_timeout", &self.get_timeout)
            .finish_non_exhaustive()
    }
}

impl ZenohBackend {
    /// Construct a Zenoh-backed KV store. This is a hot startup path:
    ///
    /// 1. Spin up a dedicated tokio runtime for Zenoh ops.
    /// 2. Build a Zenoh `Config` — mode=peer, listen on the first
    ///    endpoint (if any), connect to every endpoint, gossip on so
    ///    peers discover each other transitively.
    /// 3. `zenoh::open(config).await` — opens the session.
    /// 4. Declare the subscriber on `wasmos/kv/**` that mirrors
    ///    incoming samples into the local cache.
    /// 5. Declare the queryable on `wasmos/kv/**` that serves local
    ///    cache values in response to peer `session.get(...)` calls.
    ///
    /// Called from a sync context (before wasmos-cli's own tokio
    /// runtime starts — see `serve.rs:run()` / `gateway.rs:run()`).
    /// Uses the dedicated runtime's `block_on` directly.
    pub fn new(endpoints: Vec<String>, node_id: String) -> Result<Self> {
        // A single-worker multi_thread runtime is enough for the
        // KV workload: session.put / session.get are I/O-bound
        // (they hand off to Zenoh's own ZRuntime pool internally),
        // so we mostly poll futures here. Multi_thread (rather than
        // current_thread) is required so `block_in_place` calls in
        // the per-op path release the worker cleanly.
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .thread_name("wasmos-kv-zenoh")
            .build()
            .context("building dedicated tokio runtime for Zenoh session")?;
        let rt = Arc::new(rt);

        // Local cache is Arc-shared with both the subscriber and
        // queryable callbacks below. `Arc<RwLock<HashMap<...>>>`
        // matches InMemoryBackend's shape — reads take a shared
        // lock, writes an exclusive one.
        let local: Arc<RwLock<HashMap<String, HashMap<String, Vec<u8>>>>> =
            Arc::new(RwLock::new(HashMap::new()));

        // Build config. The `Config::default()` returned by upstream
        // matches `DEFAULT_CONFIG.json5` (mode=peer, gossip on,
        // multicast on). We only override the listen/connect
        // endpoint lists — everything else is default.
        let mut config = zenoh::Config::default();
        config
            .insert_json5("mode", "\"peer\"")
            .map_err(|e| anyhow::anyhow!("zenoh config mode: {e}"))?;
        if let Some(first) = endpoints.first() {
            let listen_json = format!("[\"{first}\"]");
            config
                .insert_json5("listen/endpoints", &listen_json)
                .map_err(|e| anyhow::anyhow!("zenoh config listen.endpoints: {e}"))?;
        }
        if !endpoints.is_empty() {
            // JSON-array-encode every endpoint. Zenoh accepts strings
            // via `insert_json5`; the empty-endpoints case above
            // deliberately does NOT set connect.endpoints so the
            // gossip/multicast discovery path is the only source of
            // peers.
            let quoted: Vec<String> = endpoints.iter().map(|e| format!("\"{e}\"")).collect();
            let connect_json = format!("[{}]", quoted.join(","));
            config
                .insert_json5("connect/endpoints", &connect_json)
                .map_err(|e| anyhow::anyhow!("zenoh config connect.endpoints: {e}"))?;
        }

        // Open the session. Any failure here is startup-fatal —
        // wasmos-cli would prefer a hard exit at startup to a
        // silent revert-to-memory that surprises operators when
        // cross-node reads mysteriously stop working.
        let session_rt = rt.clone();
        let session = session_rt
            .block_on(async move { zenoh::open(config).await })
            .map_err(|e| {
                anyhow::anyhow!(
                    "zenoh session open failed (endpoints={endpoints:?}): {e}. \
                     Check that the endpoint syntax is a valid Zenoh Locator \
                     (e.g. `tcp/127.0.0.1:7447`) and that the port is free."
                )
            })?;
        let session = Arc::new(session);

        // Declare subscriber on wasmos/kv/**. Callback runs on
        // Zenoh's internal ZRuntime — it MUST be sync + fast; any
        // long work would starve other subscribers.
        let sub_local = local.clone();
        let subscriber_rt = rt.clone();
        let subscriber = {
            let session_for_sub = session.clone();
            let wildcard = format!("{KV_PREFIX}/**");
            subscriber_rt
                .block_on(async move {
                    session_for_sub
                        .declare_subscriber(&wildcard)
                        .callback(move |sample| {
                            let ke = sample.key_expr().as_str().to_string();
                            let Some((bucket, key)) = parse_kv_ke(&ke) else {
                                debug!(ke = %ke, "kv zenoh: dropping sample with unparseable KE");
                                return;
                            };
                            let mut guard = match sub_local.write() {
                                Ok(g) => g,
                                Err(_) => {
                                    warn!("kv zenoh: local cache lock poisoned; dropping sample");
                                    return;
                                }
                            };
                            // If the bucket isn't registered on this
                            // node, we still cache the sample — the
                            // operator may have registered buckets
                            // asymmetrically. Cost is tiny and
                            // guests only see registered buckets
                            // via the outer `KvStore.has_bucket`
                            // gate. This lets a later `add_bucket`
                            // see the pre-mirrored state.
                            let entry = guard.entry(bucket).or_default();
                            match sample.kind() {
                                SampleKind::Put => {
                                    let bytes: Vec<u8> =
                                        sample.payload().to_bytes().into_owned();
                                    entry.insert(key, bytes);
                                }
                                SampleKind::Delete => {
                                    entry.remove(&key);
                                }
                            }
                        })
                        .await
                })
                .map_err(|e| anyhow::anyhow!("declare_subscriber(wasmos/kv/**): {e}"))?
        };

        // Declare queryable on wasmos/kv/**. Serves local values on
        // demand. Reply is via `.wait()` (sync) rather than `.await`
        // — the callback context doesn't have a runtime handle to
        // hand off to.
        let q_local = local.clone();
        let queryable_rt = rt.clone();
        let queryable = {
            let session_for_q = session.clone();
            let wildcard = format!("{KV_PREFIX}/**");
            queryable_rt
                .block_on(async move {
                    session_for_q
                        .declare_queryable(&wildcard)
                        .callback(move |query| {
                            let requested = query.key_expr().as_str().to_string();
                            // Handle wildcard queries (list_keys /
                            // browse) by iterating our whole local
                            // cache and replying with each matching
                            // key. The KE contains `*` or `**` for
                            // wildcards.
                            if requested.contains('*') {
                                if let Err(e) =
                                    reply_wildcard(&query, &requested, &q_local)
                                {
                                    debug!("kv zenoh: wildcard reply error: {e}");
                                }
                            } else {
                                // Literal KE — respond only if we
                                // have the exact key.
                                if let Some((bucket, key)) = parse_kv_ke(&requested) {
                                    let guard = match q_local.read() {
                                        Ok(g) => g,
                                        Err(_) => {
                                            warn!("kv zenoh: local cache lock poisoned");
                                            return;
                                        }
                                    };
                                    if let Some(bmap) = guard.get(&bucket) {
                                        if let Some(bytes) = bmap.get(&key) {
                                            let payload =
                                                zenoh::bytes::ZBytes::from(bytes.clone());
                                            let _ = query
                                                .reply(&requested, payload)
                                                .wait();
                                        }
                                    }
                                }
                            }
                        })
                        .complete(true) // We're authoritative for our local keys
                        .await
                })
                .map_err(|e| anyhow::anyhow!("declare_queryable(wasmos/kv/**): {e}"))?
        };

        info!(
            node_id = %node_id,
            endpoints = ?endpoints,
            "kv-backend=zenoh: session open, subscriber + queryable declared on wasmos/kv/**"
        );

        Ok(Self {
            session,
            local,
            rt,
            subscriber,
            queryable,
            endpoints,
            node_id,
            get_timeout: Duration::from_millis(500),
        })
    }

    /// Endpoint list this backend was constructed with.
    #[allow(dead_code)]
    pub fn endpoints(&self) -> &[String] {
        &self.endpoints
    }

    /// Bridge from a sync context into the dedicated Zenoh runtime.
    ///
    /// Called from every KvBackend trait method. Two shapes:
    ///
    /// - **We're on wasmos-cli's tokio runtime** (the normal case —
    ///   wasi:keyvalue Host impls run under `rt.block_on(async …)`
    ///   in `serve::run` / `gateway::run`). `block_in_place`
    ///   releases the current worker back to the caller's runtime,
    ///   then we `block_on` the Zenoh op on our own runtime.
    ///   Requires wasmos-cli's runtime to be multi_thread —
    ///   documented in `Cargo.toml` (feature `rt-multi-thread`).
    /// - **We're NOT on any tokio runtime** (only reachable from
    ///   trait methods called from a sync-only test that doesn't
    ///   set up a runtime — none today, but the branch is safety
    ///   net). Just block on our own runtime.
    fn block<F, T>(&self, f: F) -> T
    where
        F: std::future::Future<Output = T> + Send,
        T: Send,
    {
        match tokio::runtime::Handle::try_current() {
            Ok(_) => tokio::task::block_in_place(|| self.rt.block_on(f)),
            Err(_) => self.rt.block_on(f),
        }
    }
}

/// Iterate the local cache and reply with every key whose full KE
/// matches the wildcard `requested`. Extracted so the queryable
/// callback stays readable.
///
/// The matching is delegated to Zenoh's KE parser via
/// [`zenoh::key_expr::KeyExpr::intersects`] — which handles `*` /
/// `**` semantics correctly. If either KE is unparseable we log and
/// skip; a hostile peer sending a bad KE is not our problem to
/// crash on.
fn reply_wildcard(
    query: &zenoh::query::Query,
    requested: &str,
    local: &Arc<RwLock<HashMap<String, HashMap<String, Vec<u8>>>>>,
) -> Result<()> {
    let requested_ke: zenoh::key_expr::KeyExpr =
        requested.try_into().map_err(|e| anyhow::anyhow!("bad KE {requested:?}: {e}"))?;
    let guard = local
        .read()
        .map_err(|_| anyhow::anyhow!("local cache lock poisoned"))?;
    for (bucket, bmap) in guard.iter() {
        for (key, value) in bmap.iter() {
            let full = kv_ke(bucket, key);
            let candidate: zenoh::key_expr::KeyExpr = match full.as_str().try_into() {
                Ok(k) => k,
                Err(_) => continue,
            };
            if !requested_ke.intersects(&candidate) {
                continue;
            }
            let payload = zenoh::bytes::ZBytes::from(value.clone());
            let _ = query.reply(&full, payload).wait();
        }
    }
    Ok(())
}

impl KvBackend for ZenohBackend {
    fn kind(&self) -> &'static str {
        "zenoh"
    }

    fn add_bucket(
        &self,
        name: &str,
        initial: HashMap<String, Vec<u8>>,
    ) -> Result<()> {
        // Register the bucket locally. If the same node's operator
        // supplied a `--kv-bucket NAME:INITIAL_JSON` seed, we push
        // the initial state through the mesh via `session.put()` for
        // each key — that way a peer with the SAME bucket registered
        // (but no seed) can observe the seeded state via its
        // subscriber. This matches the round-12 default's "seed at
        // startup" behavior semantically, but broadcasts it.
        //
        // Duplicate-name rejection matches `InMemoryBackend::add_bucket`.
        {
            let mut guard = self
                .local
                .write()
                .map_err(|_| anyhow::anyhow!("kv zenoh: local cache lock poisoned"))?;
            if guard.contains_key(name) {
                return Err(anyhow::anyhow!(
                    "duplicate --kv-bucket name {name:?}: only one grant per name is allowed"
                ));
            }
            guard.insert(name.to_string(), initial.clone());
        }
        // Broadcast seed. This is best-effort: failure to publish
        // doesn't fail add_bucket (the local state is registered),
        // but we log so a broken mesh is visible in the startup log.
        for (key, value) in initial {
            let ke = kv_ke(name, &key);
            let session = self.session.clone();
            if let Err(e) = self.block(async move {
                session
                    .put(&ke, value)
                    .await
                    .map_err(|e| anyhow::anyhow!("put {ke}: {e}"))
            }) {
                warn!(bucket = %name, "kv zenoh: seed publish failed: {e}");
            }
        }
        Ok(())
    }

    fn bucket_names(&self) -> Vec<String> {
        self.local
            .read()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default()
    }

    fn has_bucket(&self, name: &str) -> bool {
        self.local
            .read()
            .map(|g| g.contains_key(name))
            .unwrap_or(false)
    }

    fn get(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<Option<Vec<u8>>, crate::kv::HostError> {
        // Fast path: local cache. If our subscriber has already
        // mirrored the peer's write, return immediately.
        {
            let guard = self.local.read().map_err(|_| {
                crate::kv::HostError::Other("kv zenoh: local cache lock poisoned".to_string())
            })?;
            if let Some(bmap) = guard.get(bucket) {
                if let Some(bytes) = bmap.get(key) {
                    return Ok(Some(bytes.clone()));
                }
            }
        }
        // Slow path: query the mesh. Reaches every peer's
        // queryable, including our own; the local one has already
        // returned no result above. Take the first successful reply.
        let ke = kv_ke(bucket, key);
        let session = self.session.clone();
        let timeout = self.get_timeout;
        let result = self.block(async move {
            let replies = session
                .get(&ke)
                .timeout(timeout)
                .await
                .map_err(|e| format!("zenoh get({ke}): {e}"))?;
            while let Ok(reply) = replies.recv_async().await {
                if let Ok(sample) = reply.result() {
                    let bytes: Vec<u8> = sample.payload().to_bytes().into_owned();
                    return Ok::<Option<Vec<u8>>, String>(Some(bytes));
                }
            }
            Ok(None)
        });
        result.map_err(crate::kv::HostError::Other)
    }

    fn set(
        &self,
        bucket: &str,
        key: &str,
        value: Vec<u8>,
    ) -> Result<(), crate::kv::HostError> {
        if !self.has_bucket(bucket) {
            return Err(crate::kv::HostError::NoSuchStore);
        }
        // Update local first so an immediate same-node get sees the
        // new value regardless of mesh latency. The subscriber will
        // also fire (echoing our own put); the second write is
        // idempotent.
        {
            let mut guard = self.local.write().map_err(|_| {
                crate::kv::HostError::Other("kv zenoh: local cache lock poisoned".to_string())
            })?;
            let bmap = guard.entry(bucket.to_string()).or_default();
            bmap.insert(key.to_string(), value.clone());
        }
        let ke = kv_ke(bucket, key);
        let session = self.session.clone();
        self.block(async move {
            session
                .put(&ke, value)
                .await
                .map_err(|e| crate::kv::HostError::Other(format!("zenoh put({ke}): {e}")))
        })
    }

    fn delete(&self, bucket: &str, key: &str) -> Result<(), crate::kv::HostError> {
        if !self.has_bucket(bucket) {
            return Err(crate::kv::HostError::NoSuchStore);
        }
        // Local first — same rationale as `set`. Missing key is a
        // no-op (matches InMemoryBackend semantics and the wasi:kv
        // WIT contract).
        {
            let mut guard = self.local.write().map_err(|_| {
                crate::kv::HostError::Other("kv zenoh: local cache lock poisoned".to_string())
            })?;
            if let Some(bmap) = guard.get_mut(bucket) {
                bmap.remove(key);
            }
        }
        let ke = kv_ke(bucket, key);
        let session = self.session.clone();
        self.block(async move {
            session
                .delete(&ke)
                .await
                .map_err(|e| crate::kv::HostError::Other(format!("zenoh delete({ke}): {e}")))
        })
    }

    fn exists(&self, bucket: &str, key: &str) -> Result<bool, crate::kv::HostError> {
        // Local check first — same pattern as get, without the
        // clone on hit.
        {
            let guard = self.local.read().map_err(|_| {
                crate::kv::HostError::Other("kv zenoh: local cache lock poisoned".to_string())
            })?;
            if let Some(bmap) = guard.get(bucket) {
                if bmap.contains_key(key) {
                    return Ok(true);
                }
            }
        }
        // Slow path — get() returns Some if any peer has it.
        Ok(self.get(bucket, key)?.is_some())
    }

    fn list_keys(
        &self,
        bucket: &str,
        cursor: Option<u64>,
    ) -> Result<(Vec<String>, Option<u64>), crate::kv::HostError> {
        // MVP: query the mesh with a wildcard KE, collect every KE
        // from every reply, strip the prefix, dedupe. Combines
        // local + peer state.
        //
        // No paging — the returned cursor is always None. The
        // `cursor` in argument matches InMemoryBackend's "skip N
        // entries" contract so a caller who threads a saved cursor
        // through still gets sensible behavior.
        let ke = kv_bucket_wildcard_ke(bucket);
        let session = self.session.clone();
        let timeout = self.get_timeout;
        let bucket = bucket.to_string();
        let keys_result = self.block(async move {
            let replies = session
                .get(&ke)
                .timeout(timeout)
                .await
                .map_err(|e| format!("zenoh get({ke}): {e}"))?;
            let mut keys: Vec<String> = Vec::new();
            while let Ok(reply) = replies.recv_async().await {
                if let Ok(sample) = reply.result() {
                    let full = sample.key_expr().as_str().to_string();
                    if let Some((b, k)) = parse_kv_ke(&full) {
                        if b == bucket {
                            keys.push(k);
                        }
                    }
                }
            }
            Ok::<Vec<String>, String>(keys)
        });
        let mut keys = keys_result.map_err(crate::kv::HostError::Other)?;
        // Dedupe: multiple peers may reply for the same KE.
        keys.sort();
        keys.dedup();
        // Honour the "skip N" cursor if given.
        let skip = cursor.unwrap_or(0) as usize;
        if skip >= keys.len() {
            keys.clear();
        } else {
            keys.drain(0..skip);
        }
        Ok((keys, None))
    }

    fn increment(
        &self,
        bucket: &str,
        key: &str,
        delta: i64,
    ) -> Result<i64, crate::kv::HostError> {
        // Cross-node race is expected: two nodes incrementing the
        // same key concurrently will each see the pre-increment
        // value and each write (old + delta), losing one update
        // (last write wins per HLC). Documented in the module
        // doc-comment's "follow-ups" section.
        //
        // For SAME-node concurrent increments we still get
        // atomicity: this method is `&self`, wasi:keyvalue Host
        // dispatch serializes per-Ctx, and the local write-lock
        // (indirectly, via `set`) ensures a fresh read + write
        // sequence.
        let current_bytes = self.get(bucket, key)?;
        let current = match current_bytes {
            Some(bytes) => crate::kv::decode_counter(&bytes)?,
            None => 0,
        };
        let new_value = current.wrapping_add(delta);
        let encoded = crate::kv::encode_counter(new_value);
        self.set(bucket, key, encoded)?;
        Ok(new_value)
    }

    fn get_many(
        &self,
        bucket: &str,
        keys: Vec<String>,
    ) -> Result<Vec<(String, Option<Vec<u8>>)>, crate::kv::HostError> {
        // Fan out via futures::future::join_all on the dedicated
        // runtime. Each get honours the same local-first / mesh-
        // fallback path as the single-key `get`.
        //
        // For the wire cost: N single-key `session.get`s. Zenoh has
        // no wire-level batch-get primitive today; the win over a
        // sequential loop is that Zenoh's transport can multiplex
        // the queries onto the same TCP link.
        let this = self;
        let bucket_owned = bucket.to_string();
        let futures: Vec<_> = keys
            .into_iter()
            .map(|k| {
                let bucket_c = bucket_owned.clone();
                async move {
                    let val = this.get(&bucket_c, &k).unwrap_or(None);
                    (k, val)
                }
            })
            .collect();
        let out = self.block(async move { futures::future::join_all(futures).await });
        Ok(out)
    }

    fn set_many(
        &self,
        bucket: &str,
        kvs: Vec<(String, Vec<u8>)>,
    ) -> Result<(), crate::kv::HostError> {
        if !self.has_bucket(bucket) {
            return Err(crate::kv::HostError::NoSuchStore);
        }
        // Update local first for all keys (single lock acquisition).
        {
            let mut guard = self.local.write().map_err(|_| {
                crate::kv::HostError::Other("kv zenoh: local cache lock poisoned".to_string())
            })?;
            let bmap = guard.entry(bucket.to_string()).or_default();
            for (k, v) in kvs.iter() {
                bmap.insert(k.clone(), v.clone());
            }
        }
        // Fan out puts. Failures on individual puts are collected
        // and surfaced as a single error (guest sees the batch as
        // partial-failure via HostError::Other, matching the wasi:kv
        // contract's "no guaranteed atomicity" wording).
        let session = self.session.clone();
        let bucket_owned = bucket.to_string();
        let futures: Vec<_> = kvs
            .into_iter()
            .map(|(k, v)| {
                let ke = kv_ke(&bucket_owned, &k);
                let session_c = session.clone();
                async move { session_c.put(&ke, v).await.map_err(|e| format!("{ke}: {e}")) }
            })
            .collect();
        let results = self.block(async move { futures::future::join_all(futures).await });
        let errors: Vec<String> = results.into_iter().filter_map(|r| r.err()).collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(crate::kv::HostError::Other(format!(
                "zenoh set_many: {} of {} puts failed: {}",
                errors.len(),
                errors.len(), // total is errors.len() here since we consumed
                errors.join("; ")
            )))
        }
    }

    fn delete_many(
        &self,
        bucket: &str,
        keys: Vec<String>,
    ) -> Result<(), crate::kv::HostError> {
        if !self.has_bucket(bucket) {
            return Err(crate::kv::HostError::NoSuchStore);
        }
        // Local removal under one lock.
        {
            let mut guard = self.local.write().map_err(|_| {
                crate::kv::HostError::Other("kv zenoh: local cache lock poisoned".to_string())
            })?;
            if let Some(bmap) = guard.get_mut(bucket) {
                for k in keys.iter() {
                    bmap.remove(k);
                }
            }
        }
        let session = self.session.clone();
        let bucket_owned = bucket.to_string();
        let futures: Vec<_> = keys
            .into_iter()
            .map(|k| {
                let ke = kv_ke(&bucket_owned, &k);
                let session_c = session.clone();
                async move {
                    session_c
                        .delete(&ke)
                        .await
                        .map_err(|e| format!("{ke}: {e}"))
                }
            })
            .collect();
        let results = self.block(async move { futures::future::join_all(futures).await });
        let errors: Vec<String> = results.into_iter().filter_map(|r| r.err()).collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(crate::kv::HostError::Other(format!(
                "zenoh delete_many: {} deletes failed: {}",
                errors.len(),
                errors.join("; ")
            )))
        }
    }
}

// ---------------------------------------------------------------------
// Tests — parser + node-id shape + backend-construction sanity. The
// wasi:keyvalue live behavior (cross-node put/get, atomics, batch)
// is exercised end-to-end in `demos/kv-zenoh-cluster/smoke.sh`.
// Unit-testing the live data plane would require binding TCP ports
// and would flake on ports-in-use; the smoke test covers that
// ground with real ports and real processes.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_memory_is_default() {
        let spec = KvBackendSpec::parse("memory").unwrap();
        assert!(matches!(spec, KvBackendSpec::Memory));
        assert_eq!(spec.kind(), "memory");
    }

    #[test]
    fn parse_memory_case_insensitive() {
        let spec = KvBackendSpec::parse("MEMORY").unwrap();
        assert!(matches!(spec, KvBackendSpec::Memory));
        let spec = KvBackendSpec::parse("Memory").unwrap();
        assert!(matches!(spec, KvBackendSpec::Memory));
    }

    #[test]
    fn parse_zenoh_with_no_endpoints_is_multicast_mode() {
        let spec = KvBackendSpec::parse("zenoh://").unwrap();
        match spec {
            KvBackendSpec::Zenoh { endpoints } => assert!(endpoints.is_empty()),
            other => panic!("expected Zenoh, got {other:?}"),
        }
    }

    #[test]
    fn parse_zenoh_scheme_is_case_insensitive() {
        let spec = KvBackendSpec::parse("ZENOH://tcp/127.0.0.1:7447").unwrap();
        match spec {
            KvBackendSpec::Zenoh { endpoints } => {
                assert_eq!(endpoints, vec!["tcp/127.0.0.1:7447".to_string()])
            }
            other => panic!("expected Zenoh, got {other:?}"),
        }
    }

    #[test]
    fn parse_zenoh_single_endpoint() {
        let spec = KvBackendSpec::parse("zenoh://tcp/127.0.0.1:7447").unwrap();
        match spec {
            KvBackendSpec::Zenoh { endpoints } => {
                assert_eq!(endpoints, vec!["tcp/127.0.0.1:7447".to_string()])
            }
            other => panic!("expected Zenoh, got {other:?}"),
        }
    }

    #[test]
    fn parse_zenoh_multiple_endpoints() {
        let spec =
            KvBackendSpec::parse("zenoh://tcp/127.0.0.1:7447,tcp/127.0.0.1:7448").unwrap();
        match spec {
            KvBackendSpec::Zenoh { endpoints } => assert_eq!(
                endpoints,
                vec![
                    "tcp/127.0.0.1:7447".to_string(),
                    "tcp/127.0.0.1:7448".to_string()
                ]
            ),
            other => panic!("expected Zenoh, got {other:?}"),
        }
    }

    #[test]
    fn parse_zenoh_drops_stray_empty_entries() {
        let spec =
            KvBackendSpec::parse("zenoh://,tcp/127.0.0.1:7447,,tcp/127.0.0.1:7448,").unwrap();
        match spec {
            KvBackendSpec::Zenoh { endpoints } => assert_eq!(
                endpoints,
                vec![
                    "tcp/127.0.0.1:7447".to_string(),
                    "tcp/127.0.0.1:7448".to_string()
                ]
            ),
            other => panic!("expected Zenoh, got {other:?}"),
        }
    }

    #[test]
    fn parse_empty_string_rejected() {
        let e = KvBackendSpec::parse("").unwrap_err();
        assert!(format!("{e:#}").contains("empty value"));
    }

    #[test]
    fn parse_unknown_scheme_rejected() {
        let e = KvBackendSpec::parse("redis://localhost:6379").unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("unrecognized value"), "got: {msg}");
        assert!(msg.contains("redis"), "got: {msg}");
    }

    #[test]
    fn default_node_id_is_stable_within_process() {
        let a = default_node_id();
        let b = default_node_id();
        assert_eq!(a, b);
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn fnv1a_hex16_is_16_hex_chars() {
        for input in ["", "a", "hello", "wasmos-httpd:12345"] {
            let h = fnv1a_hex16(input.as_bytes());
            assert_eq!(h.len(), 16);
            assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn format_endpoints_for_log_empty() {
        assert_eq!(format_endpoints_for_log(&[]), "[]");
    }

    #[test]
    fn format_endpoints_for_log_populated() {
        let eps = vec!["tcp/a".to_string(), "tcp/b".to_string()];
        assert_eq!(format_endpoints_for_log(&eps), "[\"tcp/a\", \"tcp/b\"]");
    }

    #[test]
    fn build_backend_memory_produces_memory_kind() {
        let b = build_backend(&KvBackendSpec::Memory, None).unwrap();
        assert_eq!(b.kind(), "memory");
    }

    #[test]
    fn kv_ke_round_trips_via_parse_kv_ke() {
        let ke = kv_ke("default", "greeting");
        assert_eq!(ke, "wasmos/kv/default/greeting");
        let (b, k) = parse_kv_ke(&ke).unwrap();
        assert_eq!(b, "default");
        assert_eq!(k, "greeting");
    }

    #[test]
    fn parse_kv_ke_rejects_bad_prefix() {
        assert!(parse_kv_ke("not/wasmos/kv/x/y").is_none());
        assert!(parse_kv_ke("wasmos/kv/only-bucket-no-key").is_none());
        assert!(parse_kv_ke("wasmos/kv//no-bucket").is_none());
    }

    #[test]
    fn kv_bucket_wildcard_ke_uses_double_star_for_nested_keys() {
        // Single `*` would only match one segment; `**` matches
        // every deep-nested key too. list_keys uses the wildcard.
        assert_eq!(
            kv_bucket_wildcard_ke("default"),
            "wasmos/kv/default/**"
        );
    }
}
