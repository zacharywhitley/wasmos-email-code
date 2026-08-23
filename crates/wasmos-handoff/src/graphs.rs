//! Phase-6 seam types: [`BootstrapGraphs`], the [`StubGraphs`] reference
//! implementation, and the Phase-6.9 [`PopulatableGraphs`] extension.

use alloc::vec::Vec;

use wasmos_capability::{CapabilityId, Provider};

// ---------------------------------------------------------------------
// BootstrapGraphs — the Phase 6 seam
// ---------------------------------------------------------------------

/// Minimal shape of the graph set produced by Phase 6.
///
/// Phase 6's `GraphSet` will implement this trait. Kept deliberately
/// narrow — Phase 9 needs to know which capabilities were resolved and
/// which provider ended up satisfying each, and nothing else. Everything
/// richer (explanations, provenance chains, per-graph views of
/// `DesiredGraph` / `MachineGraph` / `ResolvedGraph` / `RunningGraph`)
/// stays inside `wasmos-graph`; extending this trait to expose more
/// would leak Phase-6 vocabulary into Phase-9.
pub trait BootstrapGraphs {
    /// Every capability the resolver actually resolved to a provider.
    /// Insertion / iteration order is Phase 6's choice; Phase 9 does not
    /// depend on it.
    fn resolved_capabilities(&self) -> Vec<CapabilityId>;

    /// The provider selected for `cap`, or `None` if the resolver did
    /// not include it in the resolved set. Returned by value so impls
    /// whose graphs live behind a `RefCell` / `Rc<RefCell<_>>` guard
    /// (see `wasmos-control-plane-ref::GraphSetBridge`) can honor the
    /// call without a lending-iterator dance. `Provider` is small
    /// (a handful of `Vec` / `BTreeMap` fields), and `provider_for` is
    /// called at handoff time, not on a hot path — the clone is cheap.
    fn provider_for(&self, cap: &CapabilityId) -> Option<Provider>;
}

/// A trivial in-crate implementation of [`BootstrapGraphs`] used by
/// tests and as a placeholder before Phase 6 lands. Real callers pass a
/// `wasmos_graph::GraphSet` (or whatever Phase 6 names it).
///
/// The stored `Vec<(CapabilityId, Provider)>` is intentionally the
/// dumbest possible shape — no dedup, no ordering guarantees beyond
/// insertion. Phase 6 will do the real thing.
#[derive(Debug, Default, Clone)]
pub struct StubGraphs {
    /// Resolved `(capability, provider)` pairs, in insertion order.
    pub entries: Vec<(CapabilityId, Provider)>,
}

impl StubGraphs {
    /// Empty stub.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Push a resolved pair.
    pub fn push(&mut self, cap: CapabilityId, provider: Provider) {
        self.entries.push((cap, provider));
    }
}

impl BootstrapGraphs for StubGraphs {
    fn resolved_capabilities(&self) -> Vec<CapabilityId> {
        self.entries.iter().map(|(c, _)| c.clone()).collect()
    }

    fn provider_for(&self, cap: &CapabilityId) -> Option<Provider> {
        self.entries
            .iter()
            .find(|(c, _)| c == cap)
            .map(|(_, p)| p.clone())
    }
}

// ---------------------------------------------------------------------
// PopulatableGraphs — Phase-6.9 wire seam
// ---------------------------------------------------------------------

/// Optional extension of [`BootstrapGraphs`] the handoff driver calls
/// to stamp the running graph with the "handed a running system"
/// baseline just before delegating to
/// [`ControlPlaneOrchestrator::accept_handoff`].
///
/// ## Why a separate trait rather than extending `BootstrapGraphs`
///
/// [`BootstrapGraphs`] is a *read-only* seam by design — Phase 6
/// deliberately kept the seam narrow to avoid leaking graph vocabulary
/// into Phase 9. Adding a `&mut self` method to [`BootstrapGraphs`]
/// would either force every impl (including [`StubGraphs`]) to carry
/// mutable state it doesn't have, or force the trait to widen its
/// contract past the "read this at handoff" scope Phase 9 promised.
///
/// So the mutable path lives on `PopulatableGraphs` and the driver
/// exposes a matching [`perform_handoff_populating`] entry point that
/// bounds `G: PopulatableGraphs`. [`perform_handoff`] stays untouched
/// for callers whose graphs are read-only.
///
/// `wasmos_graph::GraphSet` will impl this trait in the crate that
/// wires the two (typically `wasmos-init`, which already depends on
/// both). [`StubGraphs`] impls it as a no-op — the stub carries no
/// running graph so there is nothing to stamp.
///
/// [`ControlPlaneOrchestrator::accept_handoff`]: crate::ControlPlaneOrchestrator::accept_handoff
/// [`perform_handoff`]: crate::perform_handoff
/// [`perform_handoff_populating`]: crate::perform_handoff_populating
pub trait PopulatableGraphs: BootstrapGraphs {
    /// Stamp every resolved capability's running-graph node as
    /// "handed a running system" (Phase-6.9 semantics — Healthy at t0)
    /// and record `started_at_seq` as the bootstrap-log sequence at
    /// which the handoff transitioned. The exact state used and the
    /// meaning of the sequence are the impl's contract; the driver
    /// treats this as an opaque "you're being handed off now" call.
    fn populate_running_at_handoff(&mut self, started_at_seq: u64);
}

impl PopulatableGraphs for StubGraphs {
    fn populate_running_at_handoff(&mut self, _started_at_seq: u64) {
        // StubGraphs has no running graph — nothing to stamp. Present
        // so [`StubGraphs`] can be handed to `perform_handoff_populating`
        // from tests without a shim.
    }
}
