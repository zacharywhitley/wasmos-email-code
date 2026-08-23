// ---------------------------------------------------------------------
// InitState — bootstrap state machine (design §25)
// ---------------------------------------------------------------------

use core::fmt;

/// The bootstrap state machine per design §25. Every substantive step
/// transitions through here so failure can be reported with a specific
/// phase (design §26).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitState {
    /// Before `init` is called.
    Uninitialized,
    /// `FeatureCreature` probing the machine.
    Probing,
    /// Resolver planning the resolved graph.
    Planning,
    /// Resolver validating the plan against policy.
    Validating,
    /// Foundational services (log, audit, trust) coming up.
    Foundation,
    /// Selected providers instantiating.
    Instantiating,
    /// Control-plane handoff in progress.
    Handoff,
    /// Bootstrap complete; system is live.
    Running,
    /// Terminal failure.
    Failed,
}

impl fmt::Display for InitState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Uninitialized => "UNINITIALIZED",
            Self::Probing => "PROBING",
            Self::Planning => "PLANNING",
            Self::Validating => "VALIDATING",
            Self::Foundation => "FOUNDATION",
            Self::Instantiating => "INSTANTIATING",
            Self::Handoff => "HANDOFF",
            Self::Running => "RUNNING",
            Self::Failed => "FAILED",
        })
    }
}
