//! Decision, clock, and genesis-policy types consumed by
//! [`crate::authority::CapabilityAuthority`].
//!
//! Extracted from `authority.rs`'s "Decision + GenesisPolicy" section
//! — see the parent module doc for the S3 `check(...)` semantics
//! these types shape.

use std::time::{SystemTime, UNIX_EPOCH};

use uuid::Uuid;

use crate::grant::Grant;

/// Answer returned by [`crate::authority::CapabilityAuthority::check`].
///
/// Slice S3 grew this from the S1 always-`Permit` stub into real
/// grant matching (see the module doc). The variants are the shape
/// S7's central check will pattern-match against.
///
/// # `Permit.grant_id`
///
/// The permit arm carries `grant_id: Option<Uuid>` — `Some(id)` when
/// the decision came from a real matched grant, `None` when the
/// bootstrap-paradox seed short-circuited (see
/// [`crate::authority::CapabilityAuthority::is_bootstrap_paradox`]). ADR-0018's
/// `capability-id` surface expects a stable identifier for the grant
/// that authorised the invocation; consumers thread this to
/// [`crate::host_invocation::mint_invocation_scope`] via
/// `decision.grant_id().map(|u| u.to_string())` so a scoped grant
/// stamps its own id on every downstream audit record. `None` on the
/// bootstrap path is honest: the runtime authority itself was not
/// authorized by a grant; fabricating one would break the "grant
/// id names a store row" invariant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// The principal is permitted to invoke a procedure that
    /// requires the requested capability under the given
    /// constraints.
    ///
    /// `grant_id` carries the [`crate::grant::Grant::grant_id`] that
    /// satisfied the request when the permit came from a matched
    /// grant; `None` when the bootstrap-paradox seed short-circuited
    /// (see [`crate::authority::CapabilityAuthority::is_bootstrap_paradox`]). See the
    /// enum-level doc for the ADR-0018 threading contract.
    Permit {
        /// Grant that satisfied the check, or `None` for the
        /// bootstrap-paradox seed short-circuit. Consumers thread
        /// this to ADR-0018's `capability-id` surface via
        /// [`Decision::grant_id`].
        grant_id: Option<Uuid>,
    },
    /// The principal is not permitted. The reason string is for
    /// operator debugging (INFO-logged at the CALL surface); it is
    /// deliberately not a machine-parseable enum because the S7
    /// central check contract stays bool-only.
    Deny(String),
}

impl Decision {
    /// Extract the grant id that satisfied a [`Decision::Permit`],
    /// if any. Returns `None` on [`Decision::Deny`] and on the
    /// bootstrap-paradox permit (the runtime authority was not
    /// itself authorised by a grant).
    ///
    /// ADR-0018 consumers pass the returned id through as
    /// `capability_id` when minting an
    /// [`crate::host_invocation::InvocationScope`]:
    ///
    /// ```ignore
    /// let decision = authority.check(&principal, &capability, &[]);
    /// let scope = mint_invocation_scope(
    ///     component_id,
    ///     &tenant,
    ///     decision.grant_id().map(|u| u.to_string()),
    /// );
    /// ```
    #[must_use]
    pub fn grant_id(&self) -> Option<Uuid> {
        match self {
            Decision::Permit { grant_id } => *grant_id,
            Decision::Deny(_) => None,
        }
    }
}

/// Reference clock the authority uses for expiry filtering.
///
/// The whole reason S3 introduces a `Clock` trait is so tests can
/// inject a controllable time source when exercising expiry — see
/// [`crate::authority::CapabilityAuthority::open_with_clock`]. `now_unix` returns
/// wall-clock time in the same unit [`Grant::expires_at`] carries:
/// nanoseconds since the Unix epoch. Production callers use the
/// default [`SystemClock`] via [`crate::authority::CapabilityAuthority::open`].
pub trait Clock: Send + Sync {
    /// Current wall-clock time as nanoseconds since the Unix epoch.
    /// Same unit [`Grant::expires_at`] is stored in, so the check
    /// path can compare directly.
    fn now_unix(&self) -> u64;
}

/// Production [`Clock`] — reads `SystemTime::now()`.
///
/// Nanoseconds since the Unix epoch fit in a `u64` until ~year 2554;
/// the pathological arms (clock before epoch, overflow past 2554)
/// saturate at `0` and `u64::MAX` respectively so `check(...)` never
/// panics on a broken clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

/// How the authority acquires its very first grants.
///
/// ADR-0011 §Resolution names three variants; S1 ships the two that
/// require no external plumbing:
///
/// - [`GenesisPolicy::None`] — empty seed. Store starts blank; used
///   by tests that populate grants explicitly.
/// - [`GenesisPolicy::Config`] — hand-supplied grant vector. The
///   configuration-provider wiring (S5) supplies the vector at boot;
///   S1 exposes the variant so tests can exercise the replay path
///   without needing the config-provider infra.
///
/// The `Recovery` variant sketched by ADR-0011 is deferred to S5.
#[derive(Debug, Clone, Default)]
pub enum GenesisPolicy {
    /// No seed grants.
    #[default]
    None,
    /// Replay these grants at `open()` time.
    Config(Vec<Grant>),
}
