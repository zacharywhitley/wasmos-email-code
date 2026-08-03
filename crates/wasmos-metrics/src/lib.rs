//! Aggregate metrics surface for WasmOS — ADR-0016 companion.
//!
//! ADR-0016 (audit) pins per-event evidentiary records. This crate
//! pins the sibling ops surface: per-tenant/per-capability aggregate
//! counters that operators alert on without walking the audit chain.
//!
//! The two are complementary. A `wasmos.chronos.execution.blocked`
//! audit event tells an auditor exactly *what happened* and stays
//! sealed forever; the matching
//! `wasmos.system.metrics.denials(kind='wasmos.chronos.execution.blocked',
//! tenant='acme', capability='wasmos:chronos/dispatch@target=...',
//! subject_kind='service')` row tells an ops dashboard *how often*
//! and lives entirely in-memory (or however a future durable counter
//! chooses to persist itself).
//!
//! # What lives here
//!
//! - [`DenialCounter`] — the trait every denial site bumps against.
//!   `Arc<dyn DenialCounter>` shapes at the consumer boundary so
//!   subsystems (Chronos dispatcher, capability-authority, component-
//!   manager) stay dep-free of a concrete counter implementation.
//! - [`DenialKey`] — the record every bump keys on.
//!   `{ kind, tenant, capability, subject_kind }`. Field set is
//!   deliberately small; growing it costs a `HashMap` re-key across
//!   every keyed metric.
//! - [`InMemoryDenialCounter`] — the default `Arc<Mutex<HashMap<
//!   DenialKey, u64>>>` implementation. Also implements
//!   [`DenialSnapshotProvider`] so the ops-read side reaches the same
//!   handle.
//! - [`NullDenialCounter`] — no-op for tests and pre-provisioning
//!   boot. Mirrors [`wasmos-audit`'s `NullAuditSink`] shape one-to-one.
//! - [`DenialSnapshotProvider`] — the read-side trait; consumers pull
//!   sorted `Vec<(DenialKey, u64)>` snapshots via `snapshot()`.
//! - [`DenialsProjection`] — a [`ProjectionProvider`] adapter over any
//!   `DenialSnapshotProvider` so operators reach the counters through
//!   the same SQL pipeline the audit-chain and grant-catalog
//!   projections use. Schema `wasmos.system.metrics`, relation
//!   `denials`.
//!
//! # Substrate decision (see the branch commit rationale)
//!
//! Rejected alternatives:
//!
//! - **`metrics` facade crate + exporter.** Standard Rust
//!   ecosystem, easy Prometheus export later — but pulls a crate dep
//!   (and its transitive graph), and the counters we vend today are
//!   read back through the SqlService projection pipeline every other
//!   subsystem already speaks. The dep buys nothing until a
//!   Prometheus/OpenTelemetry exporter arrives, at which point a
//!   downstream crate can adapt over `DenialSnapshotProvider`
//!   without needing this crate to grow the dep.
//! - **`AtomicU64` per-denial-site counter.** No allocation, no lock;
//!   fine when every key set is known at compile time. Not our case:
//!   `{tenant, capability}` cardinality is a function of what
//!   deployments actually run and what caps providers ship, neither
//!   of which the runtime knows at build time.
//!
//! Chosen: `Arc<Mutex<HashMap<DenialKey, u64>>>` in this crate. Zero
//! external deps beyond serde/thiserror/log (both already in the
//! workspace via other paths), dynamic key set matches the
//! per-tenant fanout, and the pattern parallels every other
//! runtime-owned in-memory catalog (Chronos in-memory store,
//! capability-authority grant index).
//!
//! # Non-goals
//!
//! - **Durability.** A restart drops every counter. The audit chain
//!   is the durable record; metrics are the ops dashboard.
//! - **Async.** The trait signatures are sync. No `tokio` dep — an
//!   async pump lives with the runtime consumer, not here (matches
//!   the [`wasmos-time`] and [`wasmos-audit`] discipline).
//! - **Push export.** No Prometheus scrape endpoint, no OTLP
//!   exporter. The read surface is
//!   `SELECT * FROM "wasmos.system.metrics.denials"`. When a push
//!   exporter lands it consumes [`DenialSnapshotProvider`] the same
//!   way [`DenialsProjection`] does.
//!
//! # Fail-open vs fail-closed
//!
//! Unlike [`wasmos-audit`], metrics are **fail-open**: a dropped
//! bump is bad for ops observability but MUST NOT fail the calling
//! flow. [`DenialCounter::bump`] returns `()` for that reason — no
//! error to propagate, no panic on lock poisoning (a poisoned mutex
//! logs and drops the bump; the calling denial site continues to its
//! own bookkeeping). This is the opposite posture from [`wasmos-audit`'s
//! `AuditSink::record`], which panics on backend failure per ADR-0016
//! §Load-bearing invariants.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]

pub mod projection;

pub use projection::{
    denial_mode_for_kind, DenialsProjection, MODE_LIVE, MODE_SHADOW, RELATION_DENIALS,
    SCHEMA_METRICS,
};

/// Prefix stamped onto every `DenialKey::kind` produced by the
/// `enforce = false, shadow_enforce = true` shadow path (ADR-0011
/// §Rollout S7 migration runway).
///
/// Live denials use bare `wasmos.*.denied` kinds; shadow denials
/// use the same kinds with this prefix prepended so a single
/// [`InMemoryDenialCounter`] can hold both without a re-key, and the
/// [`DenialsProjection`] can vend a `mode` column derived from the
/// kind alone.
///
/// See `docs/design/enforce-migration.md` for the operator workflow.
pub const SHADOW_KIND_PREFIX: &str = "shadow.";

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// A single denial-site event, keyed by
/// `(kind, tenant, capability, subject_kind)`.
///
/// # Field conventions
///
/// - `kind` — dotted ADR-0016-shaped event name. Same string the
///   sibling `AuditEvent.kind` carries at the same denial site so
///   audit and metrics rows for one event join on `kind`. Examples:
///   `"wasmos.chronos.execution.blocked"`,
///   `"wasmos.capabilities.check.denied"`,
///   `"wasmos.components.load.denied"`.
/// - `tenant` — the runtime-owned tenant string. Chronos, cap-authority
///   and component-manager each learn their tenant at bootstrap time
///   (same value the audit stream-id derivation uses — see
///   `wasmos-runtime`'s `audit_boot::load_audit_tenant`). Single-
///   tenant deployments carry `"default"`.
/// - `capability` — the ADR-0012 grammar capability string the check
///   was over. `wasmos:chronos/dispatch@target=schema/procedure`,
///   `wasmos:component-manager/load`, etc. Denials that don't have a
///   meaningful capability (a shape-only invariant not covered here)
///   would pass the empty string, but the three sites this crate
///   wires today all carry a real capability.
/// - `subject_kind` — the principal-kind label
///   (`"boot"`/`"component"`/`"session"`/`"service"`/`"user"`) if the
///   caller had one; `None` when the site cannot cheaply derive it.
///   Deliberately not the full principal id: a metric row bucketed
///   by individual users is a cardinality-bomb waiting to happen;
///   the audit chain is where per-user attribution lives.
///
/// The field set is intentionally small — growing it re-keys every
/// stored counter on a rolling deployment, so the bar for adding a
/// field is "an ops query the projection surface cannot express
/// today without it". Callers that need extra dimensions filter the
/// audit chain, not this counter.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
pub struct DenialKey {
    /// Dotted event kind, matching the sibling [`wasmos-audit`]
    /// `AuditEvent.kind` at the same denial site.
    pub kind: String,
    /// Runtime-owned tenant string. Matches the value the audit
    /// stream-id derivation uses.
    pub tenant: String,
    /// ADR-0012 grammar capability the check was over. Empty string
    /// if the site truly has no capability semantics (none of the
    /// three wired sites today).
    pub capability: String,
    /// Principal-kind label of the denied subject when the site knows
    /// one; `None` otherwise. Deliberately not the full principal id
    /// — per-user attribution lives in the audit chain, not the
    /// counter.
    pub subject_kind: Option<String>,
}

impl DenialKey {
    /// Convenience constructor. Tests + non-fluent call sites use this
    /// to avoid a five-line struct literal per bump.
    #[must_use]
    pub fn new(
        kind: impl Into<String>,
        tenant: impl Into<String>,
        capability: impl Into<String>,
        subject_kind: Option<String>,
    ) -> Self {
        Self {
            kind: kind.into(),
            tenant: tenant.into(),
            capability: capability.into(),
            subject_kind,
        }
    }
}

/// Per-tenant per-capability denial-site counter — the write side.
///
/// # Fail-open contract
///
/// [`Self::bump`] returns `()`. Implementations MUST NOT panic on a
/// backend failure and MUST NOT bubble errors back up the call
/// stack. A dropped bump is bad for ops observability but the calling
/// denial site is already the load-bearing arm: bookkeeping (audit
/// emission, store terminal writes) continues regardless.
///
/// This is the opposite posture from [`wasmos-audit`'s `AuditSink::record`],
/// which panics on backend failure per ADR-0016 §Load-bearing
/// invariants. Metrics are dashboards; audit is evidence.
///
/// # Thread safety
///
/// `Send + Sync` so `Arc<dyn DenialCounter>` handles can be shared
/// across the async firing driver, planner, and dispatcher without
/// per-call synchronization. Implementations typically wrap an
/// interior `Mutex` around the counter map.
pub trait DenialCounter: Send + Sync + std::fmt::Debug {
    /// Increment the counter for `key` by one.
    ///
    /// # Fail-open
    ///
    /// Never panics on backend failure. See the trait-level doc for
    /// the rationale.
    fn bump(&self, key: DenialKey);
}

/// Read-side companion to [`DenialCounter`]. Ops surfaces (the SQL
/// projection, a future Prometheus exporter, a diagnostics CLI) pull
/// sorted snapshots via [`Self::snapshot`].
///
/// Kept as a separate trait so a counter implementation MAY be
/// write-only (a mock emitter forwarding to a downstream aggregator)
/// or read-only (a wrapper materializing counters from a separate
/// state store). The default in-process shape — [`InMemoryDenialCounter`] —
/// implements both.
pub trait DenialSnapshotProvider: Send + Sync + std::fmt::Debug {
    /// Return the current counter set as a `(key, count)` list sorted
    /// by [`DenialKey`]'s natural ordering (kind, tenant, capability,
    /// subject_kind). Sorted output means the projection scan order
    /// is deterministic across ticks — useful for tests and for
    /// operator-visible query stability.
    fn snapshot(&self) -> Vec<(DenialKey, u64)>;
}

/// Default in-process [`DenialCounter`] backed by
/// `Arc<Mutex<HashMap<DenialKey, u64>>>`.
///
/// Also implements [`DenialSnapshotProvider`] so the same handle
/// vends both the write and read sides — bootstrap wires one
/// `Arc<InMemoryDenialCounter>` and hands it to every denial site
/// (as `Arc<dyn DenialCounter>`) plus the projection provider (as
/// `Arc<dyn DenialSnapshotProvider>`).
///
/// # Poisoned mutex
///
/// If a prior `bump` panicked mid-mutation, the mutex is poisoned;
/// subsequent `bump` calls log a warning and drop the increment
/// (fail-open per the trait contract). `snapshot` similarly returns
/// an empty vec on poison — a projection scan sees no rows rather
/// than an error. Realistically the underlying `HashMap` operations
/// are infallible-in-practice, so this arm is defensive rather than
/// hot.
#[derive(Debug, Default, Clone)]
pub struct InMemoryDenialCounter {
    counts: Arc<Mutex<HashMap<DenialKey, u64>>>,
}

impl InMemoryDenialCounter {
    /// Create a fresh, empty counter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Current counter set as a raw `HashMap`. Test-facing accessor
    /// — production consumers should read through
    /// [`DenialSnapshotProvider::snapshot`] so the ordering contract
    /// applies.
    #[must_use]
    pub fn as_map(&self) -> HashMap<DenialKey, u64> {
        match self.counts.lock() {
            Ok(g) => g.clone(),
            Err(_) => HashMap::new(),
        }
    }

    /// Reset every counter to zero. Test-facing.
    pub fn reset(&self) {
        if let Ok(mut g) = self.counts.lock() {
            g.clear();
        }
    }
}

impl DenialCounter for InMemoryDenialCounter {
    fn bump(&self, key: DenialKey) {
        // Fail-open: a poisoned mutex means a prior `bump` panicked,
        // which is unreachable-in-practice for HashMap operations.
        // Log and drop rather than propagate; the calling denial
        // site continues to its own bookkeeping.
        match self.counts.lock() {
            Ok(mut g) => {
                let entry = g.entry(key).or_insert(0);
                *entry = entry.saturating_add(1);
            }
            Err(_) => {
                log::warn!(
                    "wasmos-metrics: InMemoryDenialCounter mutex poisoned; \
                     bump dropped. Counters may under-report until the \
                     process restarts."
                );
            }
        }
    }
}

impl DenialSnapshotProvider for InMemoryDenialCounter {
    fn snapshot(&self) -> Vec<(DenialKey, u64)> {
        let Ok(g) = self.counts.lock() else {
            return Vec::new();
        };
        let mut out: Vec<(DenialKey, u64)> =
            g.iter().map(|(k, v)| (k.clone(), *v)).collect();
        // Deterministic scan order — kind, then tenant, then
        // capability, then subject_kind. Matches the natural
        // `PartialOrd`/`Ord` derive on `DenialKey`.
        out.sort();
        out
    }
}

/// No-op [`DenialCounter`] — discards every bump. Suitable for tests
/// and for pre-provisioning boot before the runtime installs a real
/// counter. Mirrors the [`wasmos-audit`] `NullAuditSink` shape.
///
/// Silent on purpose — the metrics surface is fail-open by design,
/// so an operator-visible warning here would be noise. Consumers that
/// want to know whether a real counter is wired should read the boot
/// event that names the counter source, not rely on a per-bump log.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullDenialCounter;

impl NullDenialCounter {
    /// Create a fresh no-op counter.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl DenialCounter for NullDenialCounter {
    fn bump(&self, _key: DenialKey) {
        // Deliberate no-op. See trait doc for the fail-open rationale
        // and the type doc for the "silent on purpose" note.
    }
}

impl DenialSnapshotProvider for NullDenialCounter {
    fn snapshot(&self) -> Vec<(DenialKey, u64)> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn key(kind: &str, tenant: &str, cap: &str, subj: Option<&str>) -> DenialKey {
        DenialKey::new(kind, tenant, cap, subj.map(str::to_owned))
    }

    #[test]
    fn null_counter_bump_is_noop_and_snapshot_is_empty() {
        let c = NullDenialCounter::new();
        c.bump(key("k", "t", "c", None));
        c.bump(key("k", "t", "c", None));
        assert!(c.snapshot().is_empty());
    }

    #[test]
    fn in_memory_bump_increments_single_key() {
        let c = InMemoryDenialCounter::new();
        let k = key("wasmos.chronos.execution.blocked", "default", "wasmos:chronos/dispatch@target=x/y", Some("service"));
        c.bump(k.clone());
        c.bump(k.clone());
        c.bump(k.clone());
        let snap = c.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].0, k);
        assert_eq!(snap[0].1, 3);
    }

    #[test]
    fn in_memory_distinct_keys_accumulate_independently() {
        let c = InMemoryDenialCounter::new();
        let k1 = key("wasmos.chronos.execution.blocked", "acme", "wasmos:chronos/dispatch@target=x/y", Some("service"));
        let k2 = key("wasmos.capabilities.check.denied", "acme", "wasmos:component-manager/load", Some("user"));
        let k3 = key("wasmos.chronos.execution.blocked", "beta", "wasmos:chronos/dispatch@target=x/y", Some("service"));
        c.bump(k1.clone());
        c.bump(k2.clone());
        c.bump(k1.clone());
        c.bump(k3.clone());
        c.bump(k1.clone());
        let snap = c.snapshot();
        assert_eq!(snap.len(), 3);
        // Verify tallies by looking each key up.
        let by_key: HashMap<DenialKey, u64> = snap.iter().cloned().collect();
        assert_eq!(by_key.get(&k1).copied(), Some(3));
        assert_eq!(by_key.get(&k2).copied(), Some(1));
        assert_eq!(by_key.get(&k3).copied(), Some(1));
    }

    #[test]
    fn snapshot_returns_sorted_output() {
        let c = InMemoryDenialCounter::new();
        // Insert in reverse-sort order so any accidental
        // preservation of insertion order shows up.
        let ka = key("aa", "tenant", "cap", None);
        let kb = key("bb", "tenant", "cap", None);
        let kc = key("cc", "tenant", "cap", None);
        c.bump(kc.clone());
        c.bump(kb.clone());
        c.bump(ka.clone());
        let snap = c.snapshot();
        assert_eq!(snap.len(), 3);
        assert_eq!(snap[0].0.kind, "aa");
        assert_eq!(snap[1].0.kind, "bb");
        assert_eq!(snap[2].0.kind, "cc");
    }

    #[test]
    fn snapshot_secondary_sort_by_tenant_then_capability() {
        let c = InMemoryDenialCounter::new();
        // All same kind — sort must fall through to tenant, then
        // capability, then subject_kind.
        c.bump(key("k", "z", "cap-b", Some("service")));
        c.bump(key("k", "a", "cap-b", Some("service")));
        c.bump(key("k", "a", "cap-a", Some("service")));
        c.bump(key("k", "a", "cap-a", None));
        let snap = c.snapshot();
        assert_eq!(snap.len(), 4);
        // Ord on Option<T> puts None BEFORE Some(_).
        assert_eq!(snap[0].0.tenant, "a");
        assert_eq!(snap[0].0.capability, "cap-a");
        assert_eq!(snap[0].0.subject_kind, None);
        assert_eq!(snap[1].0.tenant, "a");
        assert_eq!(snap[1].0.capability, "cap-a");
        assert_eq!(snap[1].0.subject_kind.as_deref(), Some("service"));
        assert_eq!(snap[2].0.tenant, "a");
        assert_eq!(snap[2].0.capability, "cap-b");
        assert_eq!(snap[3].0.tenant, "z");
    }

    #[test]
    fn in_memory_counter_is_send_sync_and_shareable() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<InMemoryDenialCounter>();
        assert_send_sync::<NullDenialCounter>();
        assert_send_sync::<Arc<dyn DenialCounter>>();
        assert_send_sync::<Arc<dyn DenialSnapshotProvider>>();
    }

    #[test]
    fn in_memory_upcasts_to_both_trait_objects() {
        // Bootstrap wires one Arc<InMemoryDenialCounter> and hands it
        // to consumers as Arc<dyn DenialCounter> and to the projection
        // as Arc<dyn DenialSnapshotProvider>. Verify both upcasts work
        // from the same underlying Arc.
        let base = Arc::new(InMemoryDenialCounter::new());
        let writer: Arc<dyn DenialCounter> = Arc::clone(&base) as _;
        let reader: Arc<dyn DenialSnapshotProvider> = Arc::clone(&base) as _;
        writer.bump(key("k", "t", "c", None));
        let snap = reader.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].1, 1);
    }

    #[test]
    fn reset_clears_counters() {
        let c = InMemoryDenialCounter::new();
        c.bump(key("k", "t", "c", None));
        assert_eq!(c.snapshot().len(), 1);
        c.reset();
        assert!(c.snapshot().is_empty());
    }
}
