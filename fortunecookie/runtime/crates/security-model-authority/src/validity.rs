//! FC-0032 §7 `ValidityInterval` — the wall-clock window a Grant
//! is in force.
//!
//! Purely time bounds. Runtime enforcement asks the validity
//! interval whether `now` falls within it; the verifier reasons
//! about `time-before(expires)` / `time-after(not_before)` at
//! solver time. Both use POSIX seconds so the two agree without
//! calendar-arithmetic subtleties.

use serde::{Deserialize, Serialize};

/// A wall-clock validity window. `not_before` and `expires` are
/// both optional — omitting one leaves that side open. When both
/// are set, `expires` MUST be >= `not_before` (checked at
/// [`ValidityInterval::validate`] time).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct ValidityInterval {
    /// Optional lower bound (POSIX seconds). `None` = "no lower
    /// bound"; the grant is valid from the beginning of time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_before: Option<i64>,
    /// Optional upper bound (POSIX seconds). `None` = "no upper
    /// bound"; the grant never expires on its own (it may still
    /// be revoked).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
}

impl ValidityInterval {
    /// An always-valid interval — both bounds `None`.
    pub fn open() -> Self {
        Self::default()
    }

    /// A grant that expires at `deadline` with no lower bound.
    pub fn expires_at(deadline: i64) -> Self {
        Self {
            not_before: None,
            expires: Some(deadline),
        }
    }

    /// True iff `now` falls within the (possibly-open) window.
    pub fn contains(&self, now: i64) -> bool {
        if let Some(nb) = self.not_before {
            if now < nb {
                return false;
            }
        }
        if let Some(exp) = self.expires {
            if now >= exp {
                return false;
            }
        }
        true
    }

    /// True iff the grant has expired at `now`.
    pub fn is_expired(&self, now: i64) -> bool {
        matches!(self.expires, Some(exp) if now >= exp)
    }

    /// True iff the grant is not yet active at `now`.
    pub fn is_pending(&self, now: i64) -> bool {
        matches!(self.not_before, Some(nb) if now < nb)
    }

    /// Structural validity — `expires >= not_before` when both
    /// are set. Empty windows (`expires < not_before`) are
    /// rejected because they can never satisfy `contains`.
    pub fn validate(&self) -> Result<(), ValidityError> {
        if let (Some(nb), Some(exp)) = (self.not_before, self.expires) {
            if exp < nb {
                return Err(ValidityError::EndsBeforeItStarts {
                    not_before: nb,
                    expires: exp,
                });
            }
        }
        Ok(())
    }
}

/// Errors produced by [`ValidityInterval::validate`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ValidityError {
    /// `expires < not_before`. The interval would never be
    /// satisfied, so the grant would always be denied — almost
    /// certainly an authoring bug.
    #[error(
        "validity interval expires ({expires}) before not-before ({not_before})"
    )]
    EndsBeforeItStarts {
        /// The `not_before` bound.
        not_before: i64,
        /// The `expires` bound.
        expires: i64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_interval_always_contains() {
        assert!(ValidityInterval::open().contains(0));
        assert!(ValidityInterval::open().contains(i64::MAX));
    }

    #[test]
    fn expires_at_bounds_the_upper_side_only() {
        let v = ValidityInterval::expires_at(100);
        assert!(v.contains(50));
        assert!(!v.contains(100)); // `>=` deadline denies
        assert!(v.is_expired(100));
        assert!(!v.is_pending(50));
    }

    #[test]
    fn not_before_bounds_the_lower_side() {
        let v = ValidityInterval {
            not_before: Some(1000),
            expires: None,
        };
        assert!(!v.contains(999));
        assert!(v.is_pending(500));
        assert!(v.contains(1000));
        assert!(!v.is_expired(999_999_999));
    }

    #[test]
    fn validate_rejects_reversed_interval() {
        let v = ValidityInterval {
            not_before: Some(2000),
            expires: Some(1000),
        };
        assert!(matches!(
            v.validate(),
            Err(ValidityError::EndsBeforeItStarts { .. })
        ));
    }

    #[test]
    fn validate_accepts_equal_bounds_as_valid_but_empty_window() {
        // expires == not_before is legal at the schema level — the
        // window is empty (nothing satisfies `now >= nb AND
        // now < exp` when they're equal) but that's a runtime
        // outcome, not a schema violation. The verifier can flag
        // it as a warning if desired.
        let v = ValidityInterval {
            not_before: Some(100),
            expires: Some(100),
        };
        v.validate().expect("schema-valid");
        assert!(!v.contains(100));
    }
}
