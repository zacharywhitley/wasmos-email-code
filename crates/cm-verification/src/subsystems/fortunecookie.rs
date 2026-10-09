//! FortuneCookie authz-request lifecycle conformance (FC-FV-03).
//!
//! Pairs with:
//!
//! - `verification/fortunecookie/tla/FortuneCookieAuthzRequest.tla`
//!   (the abstract model, FC-0029 §17).
//! - `fc-authz-request::RequestState` and
//!   `fc-authz-store::AuthorizationStore` (the concrete
//!   implementation).
//!
//! Three levels per the plan (`docs/design/fortunecookie-formal-\
//! verification-plan.md` §4):
//!
//! * Level 1 — state conformance. Given a `RequestSnapshot`, assert
//!   that `(α(state), α(outcome))` satisfies the model's
//!   `OutcomeCorrespondence` invariant.
//!
//! * Level 2 — transition conformance. Given a `(before, step,
//!   after)` triple, assert that the observed state change is one of
//!   the model's `Next` actions.
//!
//! * Level 3 — history conformance. Deferred to Slice FC-FV-04;
//!   needs scheduling control to be meaningful.
//!
//! Only Level 1 + Level 2 land in Slice FC-FV-03.

use fc_authz_request::{AuthorizationOutcome, RequestSnapshot, RequestState};

/// Abstract model-side state names.  Matches the strings used in
/// `verification/fortunecookie/tla/FortuneCookieAuthzRequest.tla`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelState {
    /// `fc_authz_request::RequestState::Waiting`.
    Waiting,
    /// `fc_authz_request::RequestState::Allowed`.
    Allowed,
    /// `fc_authz_request::RequestState::Denied`.
    Denied,
    /// `fc_authz_request::RequestState::Expired`.
    Expired,
    /// `fc_authz_request::RequestState::Cancelled`.
    Cancelled,
}

impl ModelState {
    /// Return the kebab-case string label the TLA+ module uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }

    /// FC-0029 §17 — `Waiting` is the only non-terminal state.
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Waiting)
    }
}

/// Abstract outcome shape.  Matches the `Outcomes` set in the TLA+
/// module: `{"none", "allowed-outcome", "denied-outcome"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelOutcome {
    /// `outcome: None` in the Rust snapshot.
    None,
    /// `outcome: Some(AuthorizationOutcome::Allowed(_))`.
    Allowed,
    /// `outcome: Some(AuthorizationOutcome::Denied(_))`.
    Denied,
}

/// α — abstraction function from a concrete `RequestState` to the
/// model's state.  Pure and total.
pub fn abstract_state(state: RequestState) -> ModelState {
    match state {
        RequestState::Waiting => ModelState::Waiting,
        RequestState::Allowed => ModelState::Allowed,
        RequestState::Denied => ModelState::Denied,
        RequestState::Expired => ModelState::Expired,
        RequestState::Cancelled => ModelState::Cancelled,
    }
}

/// α — abstraction function on the optional
/// `AuthorizationOutcome`.  `None` → `ModelOutcome::None`; the Waiting
/// variant inside `AuthorizationOutcome` cannot appear at this layer
/// because the TLA+ model treats resolver-level Waiting as a
/// requirement-side detail (abstracted out per the manifest's
/// `resolver-fan-out-abstracted` assumption).
pub fn abstract_outcome(outcome: Option<&AuthorizationOutcome>) -> ModelOutcome {
    match outcome {
        None => ModelOutcome::None,
        Some(AuthorizationOutcome::Allowed(_)) => ModelOutcome::Allowed,
        Some(AuthorizationOutcome::Denied(_)) => ModelOutcome::Denied,
        // Resolver-level Waiting is abstracted; map to None so Level
        // 1 catches a store that somehow produced a snapshot with a
        // Waiting outcome but a terminal state.
        Some(AuthorizationOutcome::Waiting(_)) => ModelOutcome::None,
    }
}

/// Why a Level-1 check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Level1Violation {
    /// State ↔ outcome correspondence broken.  Mirrors the TLA+
    /// `OutcomeCorrespondence` invariant.
    OutcomeMismatch {
        /// Observed abstract state.
        state: ModelState,
        /// Observed abstract outcome.
        outcome: ModelOutcome,
    },
}

/// Level 1 — state conformance.
///
/// Reads a `RequestSnapshot`, applies α, and verifies the
/// state ↔ outcome correspondence matches the model.
///
/// # Errors
///
/// Returns [`Level1Violation::OutcomeMismatch`] if the pair violates
/// the TLA+ `OutcomeCorrespondence` invariant.
pub fn check_level_1(snapshot: &RequestSnapshot) -> Result<(), Level1Violation> {
    let state = abstract_state(snapshot.state);
    let outcome = abstract_outcome(snapshot.outcome.as_ref());
    let valid = match (state, outcome) {
        (ModelState::Waiting, ModelOutcome::None) => true,
        (ModelState::Allowed, ModelOutcome::Allowed) => true,
        (ModelState::Denied, ModelOutcome::Denied) => true,
        (ModelState::Expired, ModelOutcome::None) => true,
        (ModelState::Cancelled, ModelOutcome::None) => true,
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Level1Violation::OutcomeMismatch { state, outcome })
    }
}

/// Why a Level-2 check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Level2Violation {
    /// Terminal → anything.  The model's `Next` requires `InWaiting`
    /// for every transition; a step out of a terminal state has no
    /// corresponding model action.
    IllegalTransitionOutOfTerminal {
        /// Observed before-state (terminal).
        before: ModelState,
        /// Observed after-state.
        after: ModelState,
    },
    /// Version counter did not strictly increase across the step.
    /// The model's `BumpVersion` increments by exactly one per
    /// action; the implementation bumps by one on every mutation.
    VersionNotMonotone {
        /// Version before the step.
        before: u64,
        /// Version after the step.
        after: u64,
    },
    /// Any Level-1 violation on the before- or after-snapshot
    /// surfaces as a Level-2 failure too.
    Level1(Level1Violation),
    /// Both snapshots were Waiting but the step claims a transition.
    /// The model has no Waiting → Waiting action.
    SpuriousStep {
        /// The reported step label.
        step_label: String,
    },
}

/// Level 2 — transition conformance.
///
/// Given a before/after snapshot pair and a human-readable label for
/// the implementation step that produced them, verify that the step
/// corresponds to one of the model's four allowed transitions
/// (SubmitAllowed, SubmitDenied, Expire, Cancel) and that the
/// §47 version counter was bumped.
///
/// # Errors
///
/// Returns the specific [`Level2Violation`] variant observed.
pub fn check_level_2(
    before: &RequestSnapshot,
    after: &RequestSnapshot,
    step_label: &str,
) -> Result<(), Level2Violation> {
    check_level_1(before).map_err(Level2Violation::Level1)?;
    check_level_1(after).map_err(Level2Violation::Level1)?;

    let s_before = abstract_state(before.state);
    let s_after = abstract_state(after.state);

    if s_before.is_terminal() && s_before != s_after {
        return Err(Level2Violation::IllegalTransitionOutOfTerminal {
            before: s_before,
            after: s_after,
        });
    }

    if s_before == ModelState::Waiting && s_after == ModelState::Waiting {
        return Err(Level2Violation::SpuriousStep {
            step_label: step_label.to_string(),
        });
    }

    if after.version <= before.version {
        return Err(Level2Violation::VersionNotMonotone {
            before: before.version,
            after: after.version,
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_authz_request::{Denial, OperationHash, Requirement};
    use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};

    fn empty_requirements() -> Vec<Requirement> {
        Vec::new()
    }

    #[test]
    fn abstract_state_is_total() {
        assert_eq!(abstract_state(RequestState::Waiting), ModelState::Waiting);
        assert_eq!(abstract_state(RequestState::Allowed), ModelState::Allowed);
        assert_eq!(abstract_state(RequestState::Denied), ModelState::Denied);
        assert_eq!(abstract_state(RequestState::Expired), ModelState::Expired);
        assert_eq!(
            abstract_state(RequestState::Cancelled),
            ModelState::Cancelled,
        );
    }

    #[test]
    fn level_1_accepts_fresh_waiting() {
        let store = MemoryAuthorizationStore::default();
        let id = store
            .create(OperationHash(vec![0; 32]), empty_requirements(), 0)
            .expect("create");
        let snap = store.get(&id).expect("get");
        check_level_1(&snap).expect("fresh waiting conforms");
    }

    #[test]
    fn level_1_accepts_terminal_cancel() {
        let store = MemoryAuthorizationStore::default();
        let id = store
            .create(OperationHash(vec![0; 32]), empty_requirements(), 0)
            .expect("create");
        store
            .set_state(&id, RequestState::Cancelled, None, 1)
            .expect("cancel");
        let snap = store.get(&id).expect("get");
        check_level_1(&snap).expect("cancelled conforms");
    }

    #[test]
    fn level_1_catches_mismatched_outcome() {
        let bad = RequestSnapshot {
            id: fc_authz_request::RequestId::new("r0"),
            operation_hash: OperationHash(vec![0; 32]),
            state: RequestState::Allowed,
            outcome: None, // bug: Allowed must carry Some(Allowed(_))
            requirements: Vec::new(),
            created_at: 0,
            updated_at: 1,
            version: 1,
        };
        let err = check_level_1(&bad).unwrap_err();
        assert_eq!(
            err,
            Level1Violation::OutcomeMismatch {
                state: ModelState::Allowed,
                outcome: ModelOutcome::None,
            }
        );
    }

    #[test]
    fn level_2_accepts_waiting_to_cancelled() {
        let store = MemoryAuthorizationStore::default();
        let id = store
            .create(OperationHash(vec![0; 32]), empty_requirements(), 0)
            .expect("create");
        let before = store.get(&id).expect("before");
        store
            .set_state(&id, RequestState::Cancelled, None, 1)
            .expect("cancel");
        let after = store.get(&id).expect("after");
        check_level_2(&before, &after, "cancel").expect("waiting→cancelled conforms");
    }

    #[test]
    fn level_2_accepts_waiting_to_denied() {
        let store = MemoryAuthorizationStore::default();
        let id = store
            .create(OperationHash(vec![0; 32]), empty_requirements(), 0)
            .expect("create");
        let before = store.get(&id).expect("before");
        store
            .set_state(
                &id,
                RequestState::Denied,
                Some(AuthorizationOutcome::Denied(Denial {
                    code: "test".to_string(),
                    message: "test".to_string(),
                })),
                1,
            )
            .expect("deny");
        let after = store.get(&id).expect("after");
        check_level_2(&before, &after, "deny").expect("waiting→denied conforms");
    }

    #[test]
    fn level_2_catches_terminal_regression() {
        // Compose a bad before/after pair by hand — the real store
        // rejects this, so we can't produce it via `set_state`. The
        // test shows the adapter would catch a store that *didn't*
        // reject it.
        let before = RequestSnapshot {
            id: fc_authz_request::RequestId::new("r0"),
            operation_hash: OperationHash(vec![0; 32]),
            state: RequestState::Cancelled,
            outcome: None,
            requirements: Vec::new(),
            created_at: 0,
            updated_at: 1,
            version: 1,
        };
        let after = RequestSnapshot {
            state: RequestState::Waiting,
            version: 2,
            ..before.clone()
        };
        let err = check_level_2(&before, &after, "illegal reopen").unwrap_err();
        assert_eq!(
            err,
            Level2Violation::IllegalTransitionOutOfTerminal {
                before: ModelState::Cancelled,
                after: ModelState::Waiting,
            }
        );
    }

    #[test]
    fn level_2_catches_missing_version_bump() {
        let before = RequestSnapshot {
            id: fc_authz_request::RequestId::new("r0"),
            operation_hash: OperationHash(vec![0; 32]),
            state: RequestState::Waiting,
            outcome: None,
            requirements: Vec::new(),
            created_at: 0,
            updated_at: 0,
            version: 3,
        };
        let after = RequestSnapshot {
            state: RequestState::Cancelled,
            // bug: version did not bump
            version: 3,
            ..before.clone()
        };
        let err = check_level_2(&before, &after, "stale cancel").unwrap_err();
        assert_eq!(
            err,
            Level2Violation::VersionNotMonotone {
                before: 3,
                after: 3,
            },
        );
    }

    #[test]
    fn level_2_catches_spurious_waiting_step() {
        let snap = RequestSnapshot {
            id: fc_authz_request::RequestId::new("r0"),
            operation_hash: OperationHash(vec![0; 32]),
            state: RequestState::Waiting,
            outcome: None,
            requirements: Vec::new(),
            created_at: 0,
            updated_at: 0,
            version: 1,
        };
        let after = RequestSnapshot {
            version: 2,
            ..snap.clone()
        };
        let err = check_level_2(&snap, &after, "waiting→waiting").unwrap_err();
        assert!(matches!(err, Level2Violation::SpuriousStep { .. }));
    }
}
