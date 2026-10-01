//! WasmOS Execution Model — [`AuthorityGraph`].
//!
//! Slice 1b (2026-09-27) of the execution-model arc. See
//! `docs/design/runtime-abstraction/wasmos-execution-model.md`
//! for the shape.
//!
//! An [`AuthorityGraph`] records every capability granted to an
//! [`ExecutionSpec`] and how it was granted:
//!
//! * **Declared** — a grant applied directly on the spec by the
//!   consumer (`spec.grant(storage_for("patients"))`).
//! * **Delegated** — a sub-capability that a bound service
//!   required to satisfy an outer declared grant (SQLite service
//!   needs `storage:blob:patients` because the consumer granted
//!   it `database:patients`).
//!
//! Slice 1b lands the type + declared-side recording. Slice 1c
//! wires the delegated side through the
//! [`crate::context::InstanceGrant`] path so consumers see the
//! full authority chain by the end of Slice 1.
//!
//! ## Invariant I13
//!
//! > A component's authority is derivable entirely from its
//! > `ExecutionSpec` and the transitive authority explicitly
//! > delegated by its bound services.
//!
//! The graph is the mechanism this invariant is checked against.
//! Slice 1d's `wasmos-execution-model-invariants` test crate
//! walks the graph on a live instance and rejects any held
//! capability that appears on neither the declared nor the
//! delegated side.

use alloc::string::String;
use alloc::vec::Vec;

extern crate alloc;

/// A record of a single capability grant applied to a spec.
///
/// The `source` field distinguishes consumer-declared grants
/// (the top of the chain) from service-delegated grants
/// (transitively derived by a bound service to satisfy an
/// outer capability). See [`GrantSource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRecord {
    /// Stable identifier for the granted capability. In Slice
    /// 1b this is [`core::any::type_name`] of the
    /// [`crate::context::InstanceGrant`] implementor; Slice 5's
    /// [`ServiceDescriptor`]-driven resolution will replace it
    /// with the service's declared identity.
    ///
    /// [`ServiceDescriptor`]: crate::services::ServiceDescriptor
    pub identity: String,

    /// Provenance of this grant — who applied it, and (for
    /// delegated grants) which outer grant it was in service
    /// of.
    pub source: GrantSource,
}

/// Where a [`GrantRecord`] came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantSource {
    /// The consumer applied this grant directly on the spec
    /// via `spec.grant(cap)`.
    Declared,

    /// A bound service required this sub-capability to satisfy
    /// an outer declared grant. The `parent` field carries the
    /// identity of the outer grant so the chain is auditable.
    ///
    /// Populated in Slice 1c.
    Delegated {
        /// Identity of the outer grant that motivated this
        /// delegation. Matches the `identity` field on the
        /// parent [`GrantRecord`].
        parent: String,
    },
}

/// An inspectable graph of capability grants applied to an
/// [`ExecutionSpec`] (Slice 1a). Attached to the spec + carried
/// into the running instance in Slice 1c.
///
/// The current shape (Slice 1b) is a flat list of records —
/// enough to distinguish declared from delegated and reconstruct
/// the delegation chain from the `parent` fields. If the
/// invariant-check work in Slice 1d shows the flat form is
/// insufficient (e.g., cycle detection wants an adjacency map),
/// this type grows a proper graph representation. Kept flat for
/// now because the flat form matches how consumers naturally
/// construct grants (call `.grant()` in a loop) and the
/// invariant test only needs "was this identity declared or
/// delegated, and from whom".
///
/// [`ExecutionSpec`]: crate::spec::ExecutionSpec
#[derive(Debug, Clone, Default)]
pub struct AuthorityGraph {
    records: Vec<GrantRecord>,
}

impl AuthorityGraph {
    /// A graph with zero grants. This is what
    /// [`ExecutionSpec::new`] starts with.
    ///
    /// [`ExecutionSpec::new`]: crate::spec::ExecutionSpec::new
    pub fn new() -> Self {
        Self {
            records: Vec::new(),
        }
    }

    /// Record that the consumer applied a grant of type
    /// `identity` directly on the spec. Called from
    /// [`ExecutionSpec::grant`].
    ///
    /// [`ExecutionSpec::grant`]: crate::spec::ExecutionSpec::grant
    pub fn record_declared(&mut self, identity: impl Into<String>) {
        self.records.push(GrantRecord {
            identity: identity.into(),
            source: GrantSource::Declared,
        });
    }

    /// Record that a bound service delegated a sub-capability
    /// `identity` in service of the outer grant `parent`.
    /// Wired in Slice 1c through [`InstanceGrant`]'s extended
    /// signature.
    ///
    /// [`InstanceGrant`]: crate::context::InstanceGrant
    pub fn record_delegated(&mut self, identity: impl Into<String>, parent: impl Into<String>) {
        self.records.push(GrantRecord {
            identity: identity.into(),
            source: GrantSource::Delegated {
                parent: parent.into(),
            },
        });
    }

    /// Every grant recorded so far, declared and delegated,
    /// in insertion order.
    pub fn records(&self) -> &[GrantRecord] {
        &self.records
    }

    /// Count of consumer-declared grants — the top of the
    /// chain.
    pub fn declared_count(&self) -> usize {
        self.records
            .iter()
            .filter(|r| matches!(r.source, GrantSource::Declared))
            .count()
    }

    /// Count of service-delegated grants — everything below
    /// the top of the chain.
    pub fn delegated_count(&self) -> usize {
        self.records
            .iter()
            .filter(|r| matches!(r.source, GrantSource::Delegated { .. }))
            .count()
    }

    /// Identities of every consumer-declared grant, in the
    /// order they were applied.
    pub fn declared_names(&self) -> Vec<&str> {
        self.records
            .iter()
            .filter(|r| matches!(r.source, GrantSource::Declared))
            .map(|r| r.identity.as_str())
            .collect()
    }

    /// True if some grant recorded under `identity` — either
    /// declared or delegated. Used by the invariant test in
    /// Slice 1d.
    pub fn contains(&self, identity: &str) -> bool {
        self.records.iter().any(|r| r.identity == identity)
    }

    /// Walk the delegation chain rooted at `identity`. Returns
    /// the identities of every delegated grant transitively
    /// under `identity` — a service that granted several
    /// sub-capabilities returns them all here.
    ///
    /// Not recursive: Slice 1b keeps the flat form (see the
    /// [`AuthorityGraph`] doc). Slice 1c revisits if the
    /// delegation depth exceeds 1 in practice (it usually
    /// won't — services delegate leaf-capabilities to their
    /// storage backend, not a chain).
    pub fn delegations_under(&self, identity: &str) -> Vec<&GrantRecord> {
        self.records
            .iter()
            .filter(
                |r| matches!(&r.source, GrantSource::Delegated { parent } if parent == identity),
            )
            .collect()
    }

    /// Slice 1c (2026-09-27) — build a [`Delegator`] scoped to
    /// this graph and a specific parent identity. The service
    /// implementing [`crate::context::ServiceGrant`] holds the
    /// delegator during its bind pass and calls
    /// [`Delegator::delegate`] to record each sub-capability
    /// it took under the parent.
    ///
    /// Not part of the public consumer surface: consumers get
    /// a `Delegator` via [`crate::spec::ExecutionSpec::bind`],
    /// they don't construct one directly.
    pub fn delegator_for<'a>(&'a mut self, parent: impl Into<String>) -> Delegator<'a> {
        Delegator {
            graph: self,
            parent: parent.into(),
        }
    }
}

/// A scoped handle a bound service uses to record sub-capability
/// delegations against a specific parent grant. Constructed via
/// [`AuthorityGraph::delegator_for`] inside
/// [`crate::spec::ExecutionSpec::bind`]; the service itself
/// never needs to know the parent identity string.
///
/// Only carries the parent identity + a mutable borrow of the
/// graph; drops when the bind pass returns.
pub struct Delegator<'a> {
    graph: &'a mut AuthorityGraph,
    parent: String,
}

impl Delegator<'_> {
    /// Record a delegated sub-capability. The parent identity
    /// is the service identity captured when the delegator was
    /// constructed — the service does not name it directly.
    pub fn delegate(&mut self, identity: impl Into<String>) {
        self.graph.record_delegated(identity, self.parent.clone());
    }

    /// The parent identity this delegator is scoped to.
    /// Diagnostics only — services normally don't need it.
    pub fn parent(&self) -> &str {
        &self.parent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_graph_has_zero_counts() {
        let g = AuthorityGraph::new();
        assert_eq!(g.declared_count(), 0);
        assert_eq!(g.delegated_count(), 0);
        assert!(g.records().is_empty());
        assert!(!g.contains("anything"));
    }

    #[test]
    fn declared_grants_appear_in_declared_names() {
        let mut g = AuthorityGraph::new();
        g.record_declared("storage:patients");
        g.record_declared("network:api.example.com:443");
        assert_eq!(g.declared_count(), 2);
        assert_eq!(g.delegated_count(), 0);
        let names = g.declared_names();
        assert!(names.contains(&"storage:patients"));
        assert!(names.contains(&"network:api.example.com:443"));
    }

    #[test]
    fn delegated_grants_have_parent_pointer() {
        let mut g = AuthorityGraph::new();
        g.record_declared("database:patients");
        g.record_delegated("storage:blob:patients", "database:patients");
        assert_eq!(g.declared_count(), 1);
        assert_eq!(g.delegated_count(), 1);
        let under = g.delegations_under("database:patients");
        assert_eq!(under.len(), 1);
        assert_eq!(under[0].identity, "storage:blob:patients");
    }

    #[test]
    fn contains_matches_declared_and_delegated() {
        let mut g = AuthorityGraph::new();
        g.record_declared("database:patients");
        g.record_delegated("storage:blob:patients", "database:patients");
        assert!(g.contains("database:patients"));
        assert!(g.contains("storage:blob:patients"));
        assert!(!g.contains("network:foo"));
    }

    #[test]
    fn delegations_under_unknown_parent_is_empty() {
        let mut g = AuthorityGraph::new();
        g.record_declared("network:foo");
        assert!(g.delegations_under("nonexistent").is_empty());
    }
}
