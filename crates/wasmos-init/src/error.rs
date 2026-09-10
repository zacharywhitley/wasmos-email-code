// ---------------------------------------------------------------------
// InitError — structured init diagnostics (design §26)
// ---------------------------------------------------------------------

use alloc::string::String;
use core::fmt;

use crate::InitState;

/// The design §26 shape: `phase`, `subsystem`, `requirement`,
/// `provider`, `cause`, `explanation`.
///
/// The status code returned by the exported `init` entry maps into
/// [`InitError::status_code`] one-to-one; the full structured record
/// stays in the bootstrap log and is retrievable by host tooling via
/// the Phase-10 introspection API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitError {
    /// Which bootstrap phase failed.
    pub phase: InitState,
    /// Optional narrower subsystem (`component-model`, `TPM`, …).
    pub subsystem: Option<String>,
    /// Optional requirement that could not be satisfied.
    pub requirement: Option<String>,
    /// Optional provider identifier the failure attaches to.
    pub provider: Option<String>,
    /// Categorical cause. See [`InitErrorCause`].
    pub cause: InitErrorCause,
    /// Human-readable explanation. Never omitted.
    pub explanation: String,
}

/// Categorical cause of init failure. The status code returned to the
/// host is derived from this. Kept intentionally small — every real
/// failure should map to one of these plus a specific `explanation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitErrorCause {
    /// Config bytes could not be decoded.
    ConfigDecode,
    /// `FeatureCreature` probing failed.
    ProbeFailure,
    /// Resolver could not satisfy a required capability.
    UnsatisfiedRequirement,
    /// Provider selection was blocked by policy.
    PolicyForbidden,
    /// A provider selected by the resolver failed to instantiate.
    ProviderInstantiationFailure,
    /// Control-plane handoff failed.
    HandoffFailure,
    /// Anything else. Prefer a specific variant when possible.
    Other,
}

impl InitErrorCause {
    /// Non-zero status code returned by the `init` entry. `0` is
    /// reserved for success.
    #[must_use]
    pub const fn status_code(self) -> u32 {
        match self {
            Self::ConfigDecode => 1,
            Self::ProbeFailure => 2,
            Self::UnsatisfiedRequirement => 3,
            Self::PolicyForbidden => 4,
            Self::ProviderInstantiationFailure => 5,
            Self::HandoffFailure => 6,
            Self::Other => 255,
        }
    }
}

impl InitError {
    /// Convenience constructor when only phase + cause + explanation
    /// are meaningful.
    #[must_use]
    pub fn new(phase: InitState, cause: InitErrorCause, explanation: impl Into<String>) -> Self {
        Self {
            phase,
            subsystem: None,
            requirement: None,
            provider: None,
            cause,
            explanation: explanation.into(),
        }
    }

    /// Chainable subsystem setter.
    #[must_use]
    pub fn with_subsystem(mut self, subsystem: impl Into<String>) -> Self {
        self.subsystem = Some(subsystem.into());
        self
    }

    /// Chainable requirement setter.
    #[must_use]
    pub fn with_requirement(mut self, requirement: impl Into<String>) -> Self {
        self.requirement = Some(requirement.into());
        self
    }

    /// Chainable provider setter.
    #[must_use]
    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        self.provider = Some(provider.into());
        self
    }

    /// Non-zero status code returned by the `init` entry.
    #[must_use]
    pub fn status_code(&self) -> u32 {
        self.cause.status_code()
    }
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "init failed at {} ({:?}): {}",
            self.phase, self.cause, self.explanation
        )?;
        if let Some(sub) = &self.subsystem {
            write!(f, " [subsystem={sub}]")?;
        }
        if let Some(req) = &self.requirement {
            write!(f, " [requirement={req}]")?;
        }
        if let Some(prov) = &self.provider {
            write!(f, " [provider={prov}]")?;
        }
        Ok(())
    }
}
