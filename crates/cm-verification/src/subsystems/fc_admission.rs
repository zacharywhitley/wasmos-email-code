//! FortuneCookie admission subsystem adapter (plan §4 original exit
//! gate restated post-pivot).
//!
//! Admission is a pure decision function per
//! `wasmos:admission/control.wit` — "Pure", "Idempotent", "no side
//! effects". The lifecycle degenerates to a single transition:
//!
//!   Pending → ( Allowed(caps) | Denied(reason) )
//!
//! Level-1 (state) and Level-2 (transition) still have meaningful
//! degenerate forms on this surface:
//!
//! - **Level 1** — the decision's shape is well-formed:
//!   `Allow(caps)` implies caps non-empty is not required but caps
//!   must satisfy cap-subset; `Deny(reason)` implies reason
//!   non-empty.
//!
//! - **Level 2** — the pre→post transition is one of two
//!   legal shapes (`Pending → Allowed` or `Pending → Denied`), and
//!   when the input is identical, the transition is deterministic
//!   (idempotence).
//!
//! The abstraction function α maps an admission `Decision` to a
//! model-side variant tag. A separate `check_pair` observes a
//! before/after pair across TWO admit() calls with identical input
//! and verifies determinism.

/// Abstract decision shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionDecisionShape {
    /// `Decision::Allow(caps)`.
    Allowed {
        /// Count of returned caps.
        cap_count: usize,
    },
    /// `Decision::Deny(reason)`.
    Denied,
}

/// Level-1 violation on a single admission decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionLevel1Violation {
    /// Allow returned a cap that was not in the requested set
    /// (cap-widening — AUTH-002 analog at the admission layer).
    CapWidening {
        /// The widened cap name.
        cap: String,
        /// The requested cap set.
        requested: Vec<String>,
    },
    /// Deny carried an empty reason string.
    EmptyDenyReason,
}

/// Level-2 violation on an admit() pair (before/after calls with
/// identical input).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionLevel2Violation {
    /// Two calls with identical input produced different decisions.
    NonDeterministic {
        /// Shape of the first call's decision.
        first: AdmissionDecisionShape,
        /// Shape of the second call's decision.
        second: AdmissionDecisionShape,
    },
}

/// A trimmed `Capability` shape — just the name — so this crate
/// doesn't take a direct dep on the wasmos:admission bindings.
/// Callers extract the name from their bindings' Capability type
/// and build the Vec<String> here.
pub type CapNames = Vec<String>;

/// Level-1 check: given a Decision (converted to a shape), the
/// requested cap set, and (for Allow) the actual returned cap name
/// list, verify the Level-1 invariants.
pub fn check_admission_level_1(
    decision: &AdmissionDecisionShape,
    returned_caps: &CapNames,
    requested_caps: &CapNames,
    deny_reason: Option<&str>,
) -> Result<(), AdmissionLevel1Violation> {
    match decision {
        AdmissionDecisionShape::Allowed { .. } => {
            for cap in returned_caps {
                if !requested_caps.contains(cap) {
                    return Err(AdmissionLevel1Violation::CapWidening {
                        cap: cap.clone(),
                        requested: requested_caps.clone(),
                    });
                }
            }
            Ok(())
        }
        AdmissionDecisionShape::Denied => {
            if deny_reason.map(|s| s.is_empty()).unwrap_or(true) {
                return Err(AdmissionLevel1Violation::EmptyDenyReason);
            }
            Ok(())
        }
    }
}

/// Level-2 check: two Decisions produced from identical inputs
/// must be identical in shape.
pub fn check_admission_level_2(
    first: &AdmissionDecisionShape,
    second: &AdmissionDecisionShape,
) -> Result<(), AdmissionLevel2Violation> {
    if first == second {
        Ok(())
    } else {
        Err(AdmissionLevel2Violation::NonDeterministic {
            first: first.clone(),
            second: second.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_1_accepts_valid_allow() {
        let decision = AdmissionDecisionShape::Allowed { cap_count: 1 };
        let returned = vec!["wasmos:storage/types@0.1.0".to_string()];
        let requested = vec!["wasmos:storage/types@0.1.0".to_string()];
        check_admission_level_1(&decision, &returned, &requested, None).expect("valid allow");
    }

    #[test]
    fn level_1_catches_cap_widening() {
        let decision = AdmissionDecisionShape::Allowed { cap_count: 1 };
        let returned = vec!["wasmos:admin/root@0.1.0".to_string()];
        let requested = vec!["wasmos:storage/types@0.1.0".to_string()];
        let err = check_admission_level_1(&decision, &returned, &requested, None).unwrap_err();
        assert!(matches!(err, AdmissionLevel1Violation::CapWidening { .. }));
    }

    #[test]
    fn level_1_accepts_deny_with_reason() {
        let decision = AdmissionDecisionShape::Denied;
        check_admission_level_1(&decision, &vec![], &vec![], Some("nope")).expect("valid deny");
    }

    #[test]
    fn level_1_catches_empty_deny_reason() {
        let decision = AdmissionDecisionShape::Denied;
        let err = check_admission_level_1(&decision, &vec![], &vec![], Some("")).unwrap_err();
        assert_eq!(err, AdmissionLevel1Violation::EmptyDenyReason);
    }

    #[test]
    fn level_2_accepts_deterministic_pair() {
        let d = AdmissionDecisionShape::Allowed { cap_count: 1 };
        check_admission_level_2(&d, &d).expect("determinism");
    }

    #[test]
    fn level_2_catches_nondeterministic_pair() {
        let a = AdmissionDecisionShape::Allowed { cap_count: 1 };
        let b = AdmissionDecisionShape::Denied;
        let err = check_admission_level_2(&a, &b).unwrap_err();
        assert!(matches!(err, AdmissionLevel2Violation::NonDeterministic { .. }));
    }
}
