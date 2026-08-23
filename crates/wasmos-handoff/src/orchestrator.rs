//! Control-plane orchestrator surface: the [`ControlPlaneOrchestrator`]
//! trait, the [`required_capabilities_export`] WIT projection helper,
//! and the [`StubOrchestrator`] reference impl.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use wasmos_capability::CapabilityId;

use crate::context::HandoffContext;
use crate::error::HandoffError;
use crate::graphs::BootstrapGraphs;

/// The host-side shape any control-plane orchestrator implements.
///
/// The trait is NOT object-safe (because [`Self::accept_handoff`] is
/// generic over `G`), which is deliberate — the orchestrator is
/// instantiated once per boot and known concretely at that call site.
/// Erasure through `Box<dyn ControlPlaneOrchestrator>` is not a shape
/// we want to encourage: swapping orchestrators at runtime is a Phase-9
/// non-goal (design §33 line "hot replacement of foundational providers"
/// is deferred; the orchestrator falls under the same rule).
pub trait ControlPlaneOrchestrator {
    /// Stable human-readable name — surfaced in the bootstrap log and
    /// (once Phase 10 lands) in the WIT introspection API. Convention:
    /// the orchestrator's declared name from its policy config, matching
    /// `wit/deps/control-plane/inspect.wit`'s `name` export.
    fn name(&self) -> &str;

    /// Capabilities the orchestrator needs the boot floor to have
    /// resolved before it will accept the handoff. [`perform_handoff`]
    /// checks every id here against the [`HandoffContext::providers`]
    /// registry and returns [`HandoffError::MissingCapability`] on the
    /// first miss. The check is deliberately at the registry level
    /// rather than at the resolved-graph level: the orchestrator's
    /// declared requirements may extend past what boot happened to
    /// resolve, and the registry is the authoritative catalogue of
    /// "what a provider was registered for."
    ///
    /// [`perform_handoff`]: crate::perform_handoff
    fn required_capabilities(&self) -> &[CapabilityId];

    /// Consume the context and take over. The orchestrator is now the
    /// system's owner. Returning `Err` is a hard stop — `wasmos-init`
    /// transitions to `Failed` and does not attempt a second handoff.
    ///
    /// # Errors
    ///
    /// The orchestrator returns [`HandoffError::OrchestratorDeclined`]
    /// when its own preconditions fail past what
    /// [`Self::required_capabilities`] can express (e.g. a shape check
    /// against a provider's `configuration` bag). It returns
    /// [`HandoffError::WitBindingFailure`] when the WIT binding shim
    /// itself failed to construct — an implementation detail that only
    /// a real Component-Model-backed orchestrator has to worry about.
    fn accept_handoff<G: BootstrapGraphs>(
        &mut self,
        context: HandoffContext<G>,
    ) -> Result<(), HandoffError>;
}

/// Project the orchestrator's [`ControlPlaneOrchestrator::required_capabilities`]
/// into the exact shape the `inspect.required-capabilities` WIT export
/// returns — a `list<string>` of capability-id strings.
///
/// The WIT surface lives at
/// `wit/deps/control-plane/inspect.wit` per the Phase-9 optional
/// extension. Real host-side control planes that implement
/// [`ControlPlaneOrchestrator`] AND surface an `inspect` interface
/// forward their WIT export through this helper so the two views stay
/// in lockstep — operator tooling that queries the WIT surface reads
/// the same list the handoff driver checked against the registry.
///
/// The list is not deduplicated or sorted — same "growth is fine,
/// order is not stable" contract the WIT interface documents.
#[must_use]
pub fn required_capabilities_export<O: ControlPlaneOrchestrator + ?Sized>(
    orchestrator: &O,
) -> Vec<String> {
    orchestrator
        .required_capabilities()
        .iter()
        .map(|c| c.as_str().to_string())
        .collect()
}

// ---------------------------------------------------------------------
// StubOrchestrator
// ---------------------------------------------------------------------

/// Reference orchestrator that accepts every handoff.
///
/// Two uses:
///
///   1. Tests — the `wasmos-init` integration test in Phase 1 already
///      walked the state machine to `HANDOFF`; wiring `StubOrchestrator`
///      into that path proves the state machine reaches `RUNNING`.
///   2. Bring-up — before the real Component-Model-backed orchestrator
///      lands (post-Phase-10), embedders use `StubOrchestrator` as the
///      placeholder default so the driver has *something* concrete to
///      call.
///
/// The stub's `required_capabilities` defaults to empty; callers can
/// declare requirements chainably via [`Self::with_required`] to
/// exercise the failure paths in tests.
#[derive(Debug, Default, Clone)]
pub struct StubOrchestrator {
    name: String,
    required: Vec<CapabilityId>,
    accepted: bool,
}

impl StubOrchestrator {
    /// Construct a stub with the given name.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            required: Vec::new(),
            accepted: false,
        }
    }

    /// Append a required capability (chainable).
    #[must_use]
    pub fn with_required(mut self, cap: CapabilityId) -> Self {
        self.required.push(cap);
        self
    }

    /// True iff `accept_handoff` has been called successfully at least
    /// once. Set by the trait impl below.
    #[must_use]
    pub const fn accepted(&self) -> bool {
        self.accepted
    }
}

impl ControlPlaneOrchestrator for StubOrchestrator {
    fn name(&self) -> &str {
        &self.name
    }

    fn required_capabilities(&self) -> &[CapabilityId] {
        &self.required
    }

    fn accept_handoff<G: BootstrapGraphs>(
        &mut self,
        _context: HandoffContext<G>,
    ) -> Result<(), HandoffError> {
        // Deliberately drops the context. A real orchestrator drains
        // the log, promotes the audit-log handle, and starts driving
        // its graphs; the stub records "yes we got it" and lets Rust's
        // Drop clean up the transferred resources.
        self.accepted = true;
        Ok(())
    }
}
