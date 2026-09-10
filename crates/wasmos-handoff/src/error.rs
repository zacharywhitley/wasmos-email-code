//! [`HandoffError`] — categorical handoff failure surface. Variants
//! mirror the `phase = Handoff` slice of `wasmos_init::InitError`'s
//! cause enumeration so upstream can fold this into an `InitError` with
//! one match arm per variant without loss.

use alloc::format;
use alloc::string::String;
use core::fmt;

use wasmos_capability::CapabilityId;

/// Categorical handoff failures. The variants mirror the `phase =
/// Handoff` slice of `wasmos_init::InitError`'s cause enumeration so
/// upstream can fold this into an `InitError` with one match arm per
/// variant without loss.
///
/// Kept as a rich enum with per-variant payloads rather than a struct
/// with fields — the parent `InitError` has a struct shape, and the
/// mapping from this enum into that struct is intentionally *the*
/// integration seam (see [`HandoffError::explanation`] +
/// [`HandoffError::subsystem_hint`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffError {
    /// The orchestrator required a capability the boot registry does
    /// not carry a provider for. `capability` is the missing id.
    MissingCapability {
        /// The unmet capability.
        capability: CapabilityId,
    },
    /// The orchestrator's `accept_handoff` returned an in-band refusal.
    /// `reason` is the orchestrator's own explanation and should be
    /// forwarded verbatim to operator UX.
    OrchestratorDeclined {
        /// Orchestrator-supplied refusal message.
        reason: String,
    },
    /// The context was missing a field the driver considers mandatory
    /// (per `HandoffContext::missing_required_field`).
    ContextIncomplete {
        /// Name of the missing field.
        field: String,
    },
    /// The Component-Model WIT binding under a real orchestrator failed
    /// to construct. Reserved for the concrete orchestrator that will
    /// land alongside Phase 10's introspection surface; the stub
    /// orchestrator never emits it.
    WitBindingFailure {
        /// Backend-supplied detail.
        detail: String,
    },
}

impl HandoffError {
    /// Human-readable explanation suitable for the parent `InitError`'s
    /// `explanation` field.
    #[must_use]
    pub fn explanation(&self) -> String {
        match self {
            Self::MissingCapability { capability } => {
                format!(
                    "orchestrator requires capability '{capability}' but no provider is registered"
                )
            }
            Self::OrchestratorDeclined { reason } => {
                format!("orchestrator declined the handoff: {reason}")
            }
            Self::ContextIncomplete { field } => {
                format!("handoff context is missing required field: {field}")
            }
            Self::WitBindingFailure { detail } => {
                format!("control-plane WIT binding failed: {detail}")
            }
        }
    }

    /// Suggested subsystem label for the parent `InitError`'s
    /// `subsystem` field. Distinct per variant so operator dashboards
    /// don't collapse different failures under one bucket.
    #[must_use]
    pub const fn subsystem_hint(&self) -> &'static str {
        match self {
            Self::MissingCapability { .. } => "control-plane.requirements",
            Self::OrchestratorDeclined { .. } => "control-plane.orchestrator",
            Self::ContextIncomplete { .. } => "control-plane.context",
            Self::WitBindingFailure { .. } => "control-plane.wit-binding",
        }
    }
}

impl fmt::Display for HandoffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.explanation())
    }
}
