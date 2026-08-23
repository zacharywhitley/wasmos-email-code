//! [`HandoffContext`] — everything `wasmos-init` transfers to the
//! control-plane orchestrator at handoff.

use alloc::boxed::Box;
use core::fmt;

use wasmos_bootstrap_log::BootstrapLog;
use wasmos_capability::ProviderRegistry;
use wasmos_machine::BootstrapCapabilities;

use crate::cm_provider::CmProviderSummary;
use crate::foundational::{AuditLog, SecureLogger};
use crate::graphs::BootstrapGraphs;

/// Everything `wasmos-init` transfers to the control-plane orchestrator
/// at handoff.
///
/// Ownership rules:
///
/// * The [`BootstrapLog`] moves — the orchestrator inherits it and is
///   expected to call [`BootstrapLog::drain`] to promote the buffered
///   events into the normal logger.
/// * The [`ProviderRegistry`] moves — the orchestrator uses it as the
///   authoritative source of truth for what providers were available at
///   boot.
/// * The [`BootstrapCapabilities`] snapshot moves — the orchestrator
///   keeps it alongside its resolved graph so operator UX can compare
///   "what the machine could do" against "what we ended up doing."
/// * `graphs` moves; its shape is opaque to Phase 9.
/// * `audit_log` / `secure_logger` are `Option<Box<dyn …>>` because
///   Phase 7 has stubs only — a bootstrap that hasn't wired the real
///   signers passes `None`, and the orchestrator handles that gracefully.
/// * `cm_provider` is the Phase-8 selection projected into the
///   Phase-9-independent [`CmProviderSummary`] shape. `None` when the
///   boot floor did not select a Component Model provider (no CM in the
///   desired system, or the caller did not wire the selector).
pub struct HandoffContext<G: BootstrapGraphs> {
    /// Machine snapshot from Phase 2 (`FeatureCreature`).
    pub machine: BootstrapCapabilities,
    /// Provider registry as of the end of Phase 8.
    pub providers: ProviderRegistry,
    /// Opaque graph handle — Phase 6 owns its shape.
    pub graphs: G,
    /// Bootstrap log, live at entry. `perform_handoff` emits the
    /// transition events into it before moving it into the orchestrator.
    /// The orchestrator drains it post-handoff.
    pub log: BootstrapLog,
    /// Optional audit-log handle. `None` until Phase 7's signer plumbing
    /// materialises.
    pub audit_log: Option<Box<dyn AuditLog>>,
    /// Optional secure-logger handle. Same story as `audit_log`.
    pub secure_logger: Option<Box<dyn SecureLogger>>,
    /// Optional summary of the Phase-8 Component Model selection. See
    /// [`CmProviderSummary`] and [`Self::with_cm_provider`]. Populated
    /// by `wasmos-init` when both the `cm-selector` and `handoff`
    /// features are on and the resolver bound a `component-model`
    /// capability; `None` otherwise.
    pub cm_provider: Option<CmProviderSummary>,
}

impl<G: BootstrapGraphs> HandoffContext<G> {
    /// Construct a context with the foundational fields; foundational-
    /// service handles are attached chainably via [`Self::with_audit_log`]
    /// / [`Self::with_secure_logger`] / [`Self::with_cm_provider`].
    #[must_use]
    pub fn new(
        machine: BootstrapCapabilities,
        providers: ProviderRegistry,
        graphs: G,
        log: BootstrapLog,
    ) -> Self {
        Self {
            machine,
            providers,
            graphs,
            log,
            audit_log: None,
            secure_logger: None,
            cm_provider: None,
        }
    }

    /// Attach an audit-log handle (chainable).
    #[must_use]
    pub fn with_audit_log(mut self, audit: Box<dyn AuditLog>) -> Self {
        self.audit_log = Some(audit);
        self
    }

    /// Attach a secure-logger handle (chainable).
    #[must_use]
    pub fn with_secure_logger(mut self, logger: Box<dyn SecureLogger>) -> Self {
        self.secure_logger = Some(logger);
        self
    }

    /// Attach the Phase-8 Component Model selection summary (chainable).
    /// See [`CmProviderSummary`] for the field-level contract.
    #[must_use]
    pub fn with_cm_provider(mut self, summary: CmProviderSummary) -> Self {
        self.cm_provider = Some(summary);
        self
    }

    /// True iff every field the context guarantees is populated. Used
    /// by [`perform_handoff`] to bail with [`HandoffError::ContextIncomplete`]
    /// before delegating. The optional service handles are *not*
    /// checked here — a bootstrap without an audit log is a valid
    /// bootstrap for Phase 9, per the Phase-7-has-stubs concession.
    ///
    /// [`perform_handoff`]: crate::perform_handoff
    /// [`HandoffError::ContextIncomplete`]: crate::HandoffError::ContextIncomplete
    #[must_use]
    pub fn missing_required_field(&self) -> Option<&'static str> {
        // BootstrapCapabilities is `pub struct` and always constructable,
        // so we treat "empty snapshot" as legitimate — a browser embedder
        // legitimately reports zero runtime features. What we do reject
        // is a registry with zero rows AND zero resolved capabilities,
        // which means Phase 5 never ran or nothing was ever registered;
        // the orchestrator has nothing to work with.
        if self.providers.is_empty() && self.graphs.resolved_capabilities().is_empty() {
            return Some("provider registry + resolved graphs are both empty");
        }
        None
    }
}

// Manual Debug — Box<dyn AuditLog> / Box<dyn SecureLogger> aren't Debug,
// so we can't derive. The rendered form names presence, not internals.
impl<G: BootstrapGraphs + fmt::Debug> fmt::Debug for HandoffContext<G> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandoffContext")
            .field("machine", &self.machine)
            .field("providers.len", &self.providers.len())
            .field("graphs", &self.graphs)
            .field("log.len", &self.log.len())
            .field("audit_log", &self.audit_log.as_ref().map(|_| "present"))
            .field(
                "secure_logger",
                &self.secure_logger.as_ref().map(|_| "present"),
            )
            .field(
                "cm_provider",
                &self.cm_provider.as_ref().map(|s| s.name.as_str()),
            )
            .finish()
    }
}
