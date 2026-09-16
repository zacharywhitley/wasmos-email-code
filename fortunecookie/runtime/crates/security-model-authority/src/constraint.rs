//! FC-0032 §3 `Constraint` — a restriction applied to authority.
//!
//! Distinct in purpose from FC-0011's typed constraint vocabulary
//! (which lives in `fc-manifest::Constraint` for FortuneCookie
//! envelopes) and from FC-0031's `IssuanceRule::Attribute` (which
//! runs at issuance time). A `Constraint` here scopes a `Grant`'s
//! *usage* — the authority is granted only when the constraint
//! evaluates true against the invocation context.
//!
//! The vocabulary is narrow by design (FC-0032 §33: every new
//! predicate widens the formal semantic surface). Adding a
//! predicate requires:
//!
//! 1. A variant here.
//! 2. Its runtime evaluator (in a downstream crate).
//! 3. Its solver-IR lowering for Phase 4 verification.
//!
//! All three MUST stay in lock-step or the runtime and the
//! verifier can disagree — a security defect.

use serde::{Deserialize, Serialize};

/// The natural key of a constraint — used for uniqueness within a
/// Grant (a Grant MUST NOT carry two constraints with the same
/// key, per FC-0032 §11 the same way FC-0011 §Constraint
/// uniqueness works).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ConstraintKey(pub String);

impl ConstraintKey {
    /// Construct from anything convertible to `String`.
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    /// The raw key text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One usage-scoping constraint.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Constraint {
    /// `key == value` on a string-typed invocation parameter.
    StringEquals {
        /// The parameter name.
        key: String,
        /// The required value.
        value: String,
    },
    /// The value at `key` MUST match one of the entries in
    /// `values`. Deduplicated on construction to keep canonical
    /// encoding stable.
    StringIn {
        /// The parameter name.
        key: String,
        /// The permitted values.
        values: Vec<String>,
    },
    /// The value at `key` MUST start with `prefix`.
    StringPrefix {
        /// The parameter name.
        key: String,
        /// The required prefix.
        prefix: String,
    },
    /// The value at `key` MUST match `glob` per the same glob
    /// grammar `ResourcePattern::Glob` uses.
    StringGlob {
        /// The parameter name.
        key: String,
        /// The glob pattern.
        glob: String,
    },
    /// The invocation MUST occur STRICTLY BEFORE the given
    /// POSIX-seconds timestamp.
    TimeBefore {
        /// Wall-clock deadline (POSIX seconds).
        deadline: i64,
    },
    /// The invocation MUST occur STRICTLY AFTER the given
    /// POSIX-seconds timestamp.
    TimeAfter {
        /// Wall-clock lower bound (POSIX seconds).
        threshold: i64,
    },
    /// The value at `key` MUST be an unsigned integer bounded
    /// above by `max` (inclusive). Used e.g. for `max_bytes`.
    U64AtMost {
        /// The parameter name.
        key: String,
        /// Inclusive upper bound.
        max: u64,
    },
    /// The value at `key` MUST equal the given boolean.
    BoolEquals {
        /// The parameter name.
        key: String,
        /// The required boolean value.
        value: bool,
    },
}

impl Constraint {
    /// The natural key of the constraint — used for the
    /// uniqueness check inside a Grant. Timestamp constraints
    /// use their kind name; parameter-scoped constraints use
    /// `"<kind>:<key>"` so two different `key=`s can coexist.
    pub fn key(&self) -> ConstraintKey {
        let s = match self {
            Constraint::StringEquals { key, .. } => format!("string-equals:{key}"),
            Constraint::StringIn { key, .. } => format!("string-in:{key}"),
            Constraint::StringPrefix { key, .. } => format!("string-prefix:{key}"),
            Constraint::StringGlob { key, .. } => format!("string-glob:{key}"),
            Constraint::TimeBefore { .. } => "time-before".to_string(),
            Constraint::TimeAfter { .. } => "time-after".to_string(),
            Constraint::U64AtMost { key, .. } => format!("u64-at-most:{key}"),
            Constraint::BoolEquals { key, .. } => format!("bool-equals:{key}"),
        };
        ConstraintKey(s)
    }

    /// Kind name, used for grouping / audit / operator surfaces.
    pub fn kind_str(&self) -> &'static str {
        match self {
            Constraint::StringEquals { .. } => "string-equals",
            Constraint::StringIn { .. } => "string-in",
            Constraint::StringPrefix { .. } => "string-prefix",
            Constraint::StringGlob { .. } => "string-glob",
            Constraint::TimeBefore { .. } => "time-before",
            Constraint::TimeAfter { .. } => "time-after",
            Constraint::U64AtMost { .. } => "u64-at-most",
            Constraint::BoolEquals { .. } => "bool-equals",
        }
    }

    /// Structural validation. Runs on every `Grant::build` and
    /// serialisation round-trip so a malformed constraint cannot
    /// silently ship.
    pub fn validate(&self) -> Result<(), ConstraintValidationError> {
        match self {
            Constraint::StringIn { values, .. } if values.is_empty() => Err(
                ConstraintValidationError::EmptyStringInSet(self.key().0),
            ),
            _ => Ok(()),
        }
    }

    /// Return a normalized clone. Currently only `StringIn`
    /// benefits — its `values` are sorted + deduplicated so two
    /// grants with the same-set-of-values-in-different-order
    /// produce byte-identical canonical CBOR.
    pub fn normalize(&self) -> Self {
        match self {
            Constraint::StringIn { key, values } => {
                let mut vs = values.clone();
                vs.sort();
                vs.dedup();
                Constraint::StringIn {
                    key: key.clone(),
                    values: vs,
                }
            }
            other => other.clone(),
        }
    }
}

/// Errors produced by [`Constraint::validate`] and by Grant-level
/// validators that consult it.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConstraintValidationError {
    /// A `StringIn` constraint carried an empty `values` list.
    /// An empty match set is always false — the constraint would
    /// deny every invocation, so it's almost certainly an
    /// authoring bug.
    #[error("constraint {0}: `values` list is empty; use a `deny` rule instead")]
    EmptyStringInSet(String),
    /// A Grant carried two constraints with the same natural key.
    /// FC-0032 §11 (via FC-0011 §Constraint uniqueness) treats a
    /// key collision as a schema violation — the semantic intent
    /// of `key = A AND key = B` is unresolvable.
    #[error("duplicate constraint key `{0}` on this grant")]
    DuplicateKey(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constraint_keys_include_parameter_name() {
        let c = Constraint::StringEquals {
            key: "branch".into(),
            value: "main".into(),
        };
        assert_eq!(c.key(), ConstraintKey::new("string-equals:branch"));
    }

    #[test]
    fn time_constraints_share_kind_key() {
        let c = Constraint::TimeBefore { deadline: 1000 };
        assert_eq!(c.key(), ConstraintKey::new("time-before"));
    }

    #[test]
    fn kind_str_matches_wire_tag() {
        assert_eq!(
            Constraint::StringPrefix {
                key: "p".into(),
                prefix: "x".into(),
            }
            .kind_str(),
            "string-prefix"
        );
    }

    #[test]
    fn empty_string_in_is_rejected_by_validate() {
        let c = Constraint::StringIn {
            key: "x".into(),
            values: vec![],
        };
        assert!(matches!(
            c.validate(),
            Err(ConstraintValidationError::EmptyStringInSet(_))
        ));
    }

    #[test]
    fn string_in_normalize_sorts_and_dedups() {
        let c = Constraint::StringIn {
            key: "x".into(),
            values: vec!["b".into(), "a".into(), "b".into()],
        };
        let n = c.normalize();
        if let Constraint::StringIn { values, .. } = n {
            assert_eq!(values, vec!["a".to_string(), "b".to_string()]);
        } else {
            panic!("normalize changed the variant");
        }
    }
}
