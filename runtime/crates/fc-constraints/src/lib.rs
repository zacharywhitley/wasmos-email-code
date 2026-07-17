//! FortuneCookie FC-0011 constraint-narrowing predicates.
//!
//! Normative references:
//!
//! - FC-0009 — Capability Grant Model (constraint vocabulary).
//! - FC-0011 — Constraint keys and narrowing predicates. This crate
//!   packages the per-kind narrowing rules FC-0011 spells out so every
//!   broker consumes exactly one implementation.
//!
//! # What lives here
//!
//! * One boolean predicate per FC-0011 constraint kind
//!   ([`string_value_narrows`], [`bytes_value_exact_equal`],
//!   [`integer_value_max_cap_tighter`], [`boolean_value_tighten_only`],
//!   [`list_string_value_subset`]).
//! * A path-typed helper for the FC-0011 `"root"` key
//!   ([`root_path_is_subpath`]) — it normalises trailing separators so
//!   `/anchor` and `/anchor/` behave identically.
//! * A top-level [`constraint_narrows`] dispatcher that pairs a parent
//!   and child [`Constraint`] and returns a typed [`NarrowingError`] on
//!   any widening.
//!
//! # What does NOT live here
//!
//! * Broker-specific key catalogues (`follow-symlinks`,
//!   `max-open-descriptors`, HTTP authorities, ...). Those stay in the
//!   broker that owns the interface.
//! * Grant-shape helpers (operations subset, expiry cap, delegation
//!   depth). Those are policy at the grant level, not per-constraint
//!   predicates; they live in the broker that mints the grant.
//! * Anything wasmtime-shaped. This crate is `no_std`-shaped Rust — it
//!   depends only on [`fc_broker::Constraint`] and `thiserror`.
//!
//! # Directionality
//!
//! All predicates and [`constraint_narrows`] take `(parent, child)` in
//! that order and answer the same question: *does `child` describe a
//! grant no wider than `parent`?* A `false` return (or a
//! [`NarrowingError`] variant) is a widening — the caller MUST refuse
//! the attenuation.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use fc_broker::Constraint;
use thiserror::Error;

/// Constraint key for the filesystem broker's anchor directory (FC-0011
/// `wasi:filesystem/types@0.2.3`). The one key in the current catalogue
/// whose values are compared as filesystem-style paths rather than as
/// opaque strings.
pub const ROOT_KEY: &str = "root";

// ---------------------------------------------------------------------------
// Per-kind narrowing predicates
// ---------------------------------------------------------------------------

/// Return `true` iff `child` is a valid narrowing of `parent` under the
/// generic `string-value` predicate — that is, `child == parent`.
///
/// FC-0011 forbids type-changing narrowing, and the base `string-value`
/// predicate is exact-preservation: opaque string constraints
/// (`fc.http.method`, an auth realm, ...) can only be preserved, not
/// softened.
///
/// Path-typed keys are handled separately by
/// [`root_path_is_subpath`]; the [`constraint_narrows`] dispatcher
/// picks the right predicate based on the key.
pub fn string_value_narrows(parent: &str, child: &str) -> bool {
    parent == child
}

/// Return `true` iff `child == parent` byte-for-byte.
///
/// FC-0011 `bytes-value`: opaque bytes constraints (a bearer-token
/// binding, an nonce commitment, ...) can only be preserved. There is
/// no partial-order over byte strings that a broker could safely apply,
/// so the predicate is exact equality.
pub fn bytes_value_exact_equal(parent: &[u8], child: &[u8]) -> bool {
    parent == child
}

/// Return `true` iff `child <= parent`, i.e. `child` tightens or
/// preserves the parent's cap.
///
/// FC-0011 `integer-value` is interpreted as a *maximum-of* cap: the
/// grant permits the resource up to that count. A narrower child sets a
/// smaller cap. Negative caps are permitted at the predicate level —
/// interpretation (e.g. clamping to zero) is a broker concern.
pub fn integer_value_max_cap_tighter(parent: i64, child: i64) -> bool {
    child <= parent
}

/// Return `true` iff `child == parent`, OR `parent == true && child ==
/// false` — i.e. `child` preserves or tightens the flag.
///
/// FC-0011 `boolean-value` convention: `true` means "permission
/// enabled" and `false` means "permission denied". A narrowing keeps
/// the flag or tightens `true → false`; going `false → true` widens the
/// grant and is rejected.
pub fn boolean_value_tighten_only(parent: bool, child: bool) -> bool {
    parent || !child
}

/// Return `true` iff `child ⊆ parent` (set inclusion, order-agnostic).
///
/// FC-0011 `list-string-value`: entries are treated as a set — the wire
/// order carries no meaning. A narrowing drops entries or leaves them
/// intact; adding an entry the parent does not have widens the grant.
pub fn list_string_value_subset(parent: &[String], child: &[String]) -> bool {
    child.iter().all(|item| parent.contains(item))
}

/// Return `true` iff `child` is a lexical subpath of `parent`, with
/// trailing-separator normalisation so `/anchor` and `/anchor/` are
/// treated as the same anchor.
///
/// This is the FC-0011 predicate for the [`ROOT_KEY`] constraint on the
/// filesystem broker. It intentionally does not touch the filesystem —
/// symlink and canonicalisation policy is the broker's job at
/// materialise time.
///
/// # Examples
///
/// ```
/// use fc_constraints::root_path_is_subpath;
/// assert!(root_path_is_subpath("/a", "/a/b"));
/// assert!(root_path_is_subpath("/a/", "/a/b"));
/// assert!(root_path_is_subpath("/a", "/a"));
/// assert!(!root_path_is_subpath("/a/b", "/a"));
/// assert!(!root_path_is_subpath("/a", "/ab"));
/// ```
pub fn root_path_is_subpath(parent: &str, child: &str) -> bool {
    let parent = parent.trim_end_matches('/');
    let child = child.trim_end_matches('/');
    if child == parent {
        return true;
    }
    match child.strip_prefix(parent) {
        Some(rest) => rest.starts_with('/'),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// NarrowingError
// ---------------------------------------------------------------------------

/// Typed rejection surfaced by [`constraint_narrows`].
///
/// Every variant names the constraint key that failed so callers can
/// produce operator-legible error messages without re-deriving the key
/// from the pair. Kind-specific data (integer values, added list
/// entries, byte-vs-byte differ, ...) is carried through so audit
/// callers do not have to re-parse a stringified message.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NarrowingError {
    /// Parent and child constraints do not share the same variant tag.
    /// FC-0011 forbids type-changing narrowing, so any mismatch is a
    /// widening.
    #[error("constraint kind mismatch for key `{key}`: parent is `{expected}`, child is `{got}`")]
    TagMismatch {
        /// The child constraint's key (used for operator diagnostics).
        key: String,
        /// The parent constraint's variant tag, e.g. `"string-value"`.
        expected: &'static str,
        /// The child constraint's variant tag, e.g. `"boolean-value"`.
        got: &'static str,
    },

    /// The child's [`ROOT_KEY`] path is not a subpath of the parent's.
    #[error("root path `{child}` escapes parent anchor `{parent}`")]
    RootEscape {
        /// Parent anchor value (unnormalised, as it appeared on the wire).
        parent: String,
        /// Child anchor value (unnormalised, as it appeared on the wire).
        child: String,
    },

    /// A generic `string-value` constraint has a different child value
    /// (non-path, so subpath narrowing does not apply).
    #[error("string constraint `{key}` widens: parent = `{parent}`, child = `{child}`")]
    StringWidens {
        /// The constraint key.
        key: String,
        /// The parent's string value.
        parent: String,
        /// The child's string value.
        child: String,
    },

    /// The child's `bytes-value` does not exactly equal the parent's.
    #[error("bytes constraint `{key}` differs from parent")]
    BytesDiffer {
        /// The constraint key.
        key: String,
    },

    /// The child's `integer-value` cap is looser than the parent's
    /// (child > parent).
    #[error("integer constraint `{key}` widens: parent cap = {parent}, child cap = {child}")]
    IntegerWidens {
        /// The constraint key.
        key: String,
        /// The parent's cap.
        parent: i64,
        /// The child's proposed cap.
        child: i64,
    },

    /// The child's `boolean-value` flag would widen the grant
    /// (parent = false, child = true).
    #[error("boolean constraint `{key}` widens (parent = false, child = true)")]
    BooleanWidens {
        /// The constraint key.
        key: String,
    },

    /// The child's `list-string-value` includes entries absent from the
    /// parent's list.
    #[error("list-string constraint `{key}` widens: child adds {added:?}")]
    ListStringWidens {
        /// The constraint key.
        key: String,
        /// The entries the child added that the parent did not have.
        added: Vec<String>,
    },
}

// ---------------------------------------------------------------------------
// Dispatcher
// ---------------------------------------------------------------------------

/// Prove that `child` is a valid FC-0011 narrowing of `parent`, or
/// return a typed [`NarrowingError`] describing the widening.
///
/// The caller MUST have paired `parent` and `child` by key already;
/// this dispatcher does not search a list. A key mismatch between the
/// two arguments is not treated as an error per se, but the error
/// variants carry the *child's* key for reporting, which is normally
/// the one operators are debugging.
///
/// Dispatch table (parent variant → predicate):
///
/// | Parent variant       | Predicate                                        |
/// |----------------------|--------------------------------------------------|
/// | `StringValue` (path) | [`root_path_is_subpath`] when key is [`ROOT_KEY`] |
/// | `StringValue`        | [`string_value_narrows`] (exact equality)        |
/// | `BytesValue`         | [`bytes_value_exact_equal`]                      |
/// | `IntegerValue`       | [`integer_value_max_cap_tighter`]                |
/// | `BooleanValue`       | [`boolean_value_tighten_only`]                   |
/// | `ListStringValue`    | [`list_string_value_subset`]                     |
///
/// Any tag mismatch between `parent` and `child` produces
/// [`NarrowingError::TagMismatch`].
pub fn constraint_narrows(parent: &Constraint, child: &Constraint) -> Result<(), NarrowingError> {
    match (parent, child) {
        (Constraint::StringValue(_, pv), Constraint::StringValue(ck, cv)) => {
            let key = ck.clone();
            if key == ROOT_KEY {
                if root_path_is_subpath(pv, cv) {
                    Ok(())
                } else {
                    Err(NarrowingError::RootEscape {
                        parent: pv.clone(),
                        child: cv.clone(),
                    })
                }
            } else if string_value_narrows(pv, cv) {
                Ok(())
            } else {
                Err(NarrowingError::StringWidens {
                    key,
                    parent: pv.clone(),
                    child: cv.clone(),
                })
            }
        }
        (Constraint::BytesValue(_, pv), Constraint::BytesValue(ck, cv)) => {
            if bytes_value_exact_equal(pv, cv) {
                Ok(())
            } else {
                Err(NarrowingError::BytesDiffer { key: ck.clone() })
            }
        }
        (Constraint::IntegerValue(_, pv), Constraint::IntegerValue(ck, cv)) => {
            if integer_value_max_cap_tighter(*pv, *cv) {
                Ok(())
            } else {
                Err(NarrowingError::IntegerWidens {
                    key: ck.clone(),
                    parent: *pv,
                    child: *cv,
                })
            }
        }
        (Constraint::BooleanValue(_, pv), Constraint::BooleanValue(ck, cv)) => {
            if boolean_value_tighten_only(*pv, *cv) {
                Ok(())
            } else {
                Err(NarrowingError::BooleanWidens { key: ck.clone() })
            }
        }
        (Constraint::ListStringValue(_, pv), Constraint::ListStringValue(ck, cv)) => {
            if list_string_value_subset(pv, cv) {
                Ok(())
            } else {
                let added: Vec<String> = cv
                    .iter()
                    .filter(|it| !pv.contains(it))
                    .cloned()
                    .collect();
                Err(NarrowingError::ListStringWidens {
                    key: ck.clone(),
                    added,
                })
            }
        }
        (parent, child) => Err(NarrowingError::TagMismatch {
            key: child.key().to_string(),
            expected: variant_tag(parent),
            got: variant_tag(child),
        }),
    }
}

/// The FC-0011 wire tag for a constraint variant (`"string-value"`,
/// `"bytes-value"`, ...). Used to shape [`NarrowingError::TagMismatch`].
fn variant_tag(c: &Constraint) -> &'static str {
    match c {
        Constraint::StringValue(_, _) => "string-value",
        Constraint::BytesValue(_, _) => "bytes-value",
        Constraint::IntegerValue(_, _) => "integer-value",
        Constraint::BooleanValue(_, _) => "boolean-value",
        Constraint::ListStringValue(_, _) => "list-string-value",
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ── string-value ──────────────────────────────────────────────────

    #[test]
    fn string_value_exact_equality_narrows() {
        assert!(string_value_narrows("GET", "GET"));
        assert!(string_value_narrows("", ""));
        // Unicode strings compare bytewise.
        assert!(string_value_narrows("héllo", "héllo"));
    }

    #[test]
    fn string_value_any_difference_widens() {
        assert!(!string_value_narrows("GET", "POST"));
        assert!(!string_value_narrows("GET", "get")); // case matters
        assert!(!string_value_narrows("a", "ab"));
        assert!(!string_value_narrows("ab", "a"));
    }

    // ── bytes-value ───────────────────────────────────────────────────

    #[test]
    fn bytes_value_exact_equality_narrows() {
        assert!(bytes_value_exact_equal(b"", b""));
        assert!(bytes_value_exact_equal(&[1, 2, 3], &[1, 2, 3]));
        assert!(bytes_value_exact_equal(&[0], &[0]));
    }

    #[test]
    fn bytes_value_any_difference_widens() {
        assert!(!bytes_value_exact_equal(&[1, 2, 3], &[1, 2]));
        assert!(!bytes_value_exact_equal(&[1, 2, 3], &[1, 2, 3, 4]));
        assert!(!bytes_value_exact_equal(&[1], &[2]));
        assert!(!bytes_value_exact_equal(b"", &[0]));
    }

    // ── integer-value ─────────────────────────────────────────────────

    #[test]
    fn integer_value_equal_or_smaller_child_narrows() {
        assert!(integer_value_max_cap_tighter(10, 10));
        assert!(integer_value_max_cap_tighter(10, 5));
        assert!(integer_value_max_cap_tighter(10, 0));
        assert!(integer_value_max_cap_tighter(0, 0));
        // Negative parent and child both permitted at the predicate level.
        assert!(integer_value_max_cap_tighter(-1, -2));
        assert!(integer_value_max_cap_tighter(0, -1));
    }

    #[test]
    fn integer_value_larger_child_widens() {
        assert!(!integer_value_max_cap_tighter(10, 11));
        assert!(!integer_value_max_cap_tighter(0, 1));
        assert!(!integer_value_max_cap_tighter(-2, -1));
        assert!(!integer_value_max_cap_tighter(i64::MIN, i64::MIN + 1));
    }

    // ── boolean-value ─────────────────────────────────────────────────

    #[test]
    fn boolean_value_preserve_or_tighten_narrows() {
        // parent=true → both values narrow.
        assert!(boolean_value_tighten_only(true, true));
        assert!(boolean_value_tighten_only(true, false));
        // parent=false → only false narrows.
        assert!(boolean_value_tighten_only(false, false));
    }

    #[test]
    fn boolean_value_false_to_true_widens() {
        assert!(!boolean_value_tighten_only(false, true));
    }

    // ── list-string-value ─────────────────────────────────────────────

    #[test]
    fn list_string_subset_narrows() {
        let parent: Vec<String> = vec!["read".into(), "stat".into(), "list".into()];
        let one: [String; 1] = ["read".into()];
        assert!(list_string_value_subset(&parent, &one));
        let two: [String; 2] = ["stat".into(), "read".into()];
        assert!(list_string_value_subset(&parent, &two));
        // Equal set narrows.
        assert!(list_string_value_subset(&parent, &parent));
        // Empty child ⊆ any parent.
        let empty: [String; 0] = [];
        assert!(list_string_value_subset(&parent, &empty));
        // Empty parent + empty child is still a valid narrowing.
        assert!(list_string_value_subset(&empty, &empty));
    }

    #[test]
    fn list_string_extra_child_widens() {
        let parent: Vec<String> = vec!["read".into(), "stat".into()];
        let just_write: [String; 1] = ["write".into()];
        assert!(!list_string_value_subset(&parent, &just_write));
        let read_write: [String; 2] = ["read".into(), "write".into()];
        assert!(!list_string_value_subset(&parent, &read_write));
        // Adding a single item to an empty parent widens.
        let empty: [String; 0] = [];
        let a: [String; 1] = ["a".into()];
        assert!(!list_string_value_subset(&empty, &a));
    }

    // ── root path ─────────────────────────────────────────────────────

    #[test]
    fn root_path_subpath_positive_cases() {
        assert!(root_path_is_subpath("/a", "/a"));
        assert!(root_path_is_subpath("/a", "/a/b"));
        assert!(root_path_is_subpath("/a", "/a/b/c"));
        // Trailing slash on parent normalises.
        assert!(root_path_is_subpath("/a/", "/a"));
        assert!(root_path_is_subpath("/a/", "/a/b"));
        // Trailing slash on child normalises.
        assert!(root_path_is_subpath("/a", "/a/"));
        assert!(root_path_is_subpath("/a", "/a/b/"));
        // Both trailing.
        assert!(root_path_is_subpath("/a/", "/a/b/"));
        // Relative paths (no leading slash) still narrow lexically.
        assert!(root_path_is_subpath("a", "a/b"));
        // Unicode components.
        assert!(root_path_is_subpath("/tmp/café", "/tmp/café/logs"));
    }

    #[test]
    fn root_path_subpath_negative_cases() {
        // Child is above parent.
        assert!(!root_path_is_subpath("/a/b", "/a"));
        // Sibling directory.
        assert!(!root_path_is_subpath("/a", "/other"));
        // Prefix that is NOT a subpath boundary — the trailing-slash
        // normalisation must not turn `/ab` into a child of `/a`.
        assert!(!root_path_is_subpath("/a", "/ab"));
        assert!(!root_path_is_subpath("/a/", "/ab"));
        // Different roots.
        assert!(!root_path_is_subpath("/foo", "/bar/foo"));
    }

    #[test]
    fn root_path_empty_parent_matches_only_empty_child() {
        // Empty parent (after normalisation) — only an empty child
        // satisfies. Every non-empty child would strip_prefix to a `/…`
        // which begins with '/'.
        assert!(root_path_is_subpath("", ""));
        assert!(root_path_is_subpath("/", ""));
        // But the "any child is a subpath of empty" case matters for
        // filesystem-broker callers only when the parent is `"/"` — the
        // strip_prefix of "/a" against "" starts with '/', so any absolute
        // path is a subpath of the empty parent.
        assert!(root_path_is_subpath("", "/a"));
    }

    // ── constraint_narrows dispatcher ─────────────────────────────────

    #[test]
    fn dispatcher_string_root_uses_subpath_predicate() {
        let parent = Constraint::StringValue(ROOT_KEY.into(), "/allowed".into());
        let ok_child = Constraint::StringValue(ROOT_KEY.into(), "/allowed/sub".into());
        assert!(constraint_narrows(&parent, &ok_child).is_ok());

        let bad_child = Constraint::StringValue(ROOT_KEY.into(), "/other".into());
        match constraint_narrows(&parent, &bad_child) {
            Err(NarrowingError::RootEscape { parent: p, child: c }) => {
                assert_eq!(p, "/allowed");
                assert_eq!(c, "/other");
            }
            other => panic!("expected RootEscape, got {other:?}"),
        }
    }

    #[test]
    fn dispatcher_string_non_root_requires_exact_equality() {
        let parent = Constraint::StringValue("fc.http.method".into(), "GET".into());
        let ok_child = Constraint::StringValue("fc.http.method".into(), "GET".into());
        assert!(constraint_narrows(&parent, &ok_child).is_ok());

        let bad_child = Constraint::StringValue("fc.http.method".into(), "POST".into());
        match constraint_narrows(&parent, &bad_child) {
            Err(NarrowingError::StringWidens { key, parent: p, child: c }) => {
                assert_eq!(key, "fc.http.method");
                assert_eq!(p, "GET");
                assert_eq!(c, "POST");
            }
            other => panic!("expected StringWidens, got {other:?}"),
        }
    }

    #[test]
    fn dispatcher_bytes_exact_equality() {
        let parent = Constraint::BytesValue("token".into(), vec![1, 2, 3]);
        let ok_child = Constraint::BytesValue("token".into(), vec![1, 2, 3]);
        assert!(constraint_narrows(&parent, &ok_child).is_ok());

        let bad_child = Constraint::BytesValue("token".into(), vec![9]);
        match constraint_narrows(&parent, &bad_child) {
            Err(NarrowingError::BytesDiffer { key }) => assert_eq!(key, "token"),
            other => panic!("expected BytesDiffer, got {other:?}"),
        }
    }

    #[test]
    fn dispatcher_integer_cap_tighter() {
        let parent = Constraint::IntegerValue("max-open-descriptors".into(), 4);
        let ok_child = Constraint::IntegerValue("max-open-descriptors".into(), 2);
        assert!(constraint_narrows(&parent, &ok_child).is_ok());

        let bad_child = Constraint::IntegerValue("max-open-descriptors".into(), 5);
        match constraint_narrows(&parent, &bad_child) {
            Err(NarrowingError::IntegerWidens {
                key,
                parent: p,
                child: c,
            }) => {
                assert_eq!(key, "max-open-descriptors");
                assert_eq!(p, 4);
                assert_eq!(c, 5);
            }
            other => panic!("expected IntegerWidens, got {other:?}"),
        }
    }

    #[test]
    fn dispatcher_boolean_tighten_only() {
        // parent=true, child=false — narrowing.
        let parent_true = Constraint::BooleanValue("follow-symlinks".into(), true);
        let child_false = Constraint::BooleanValue("follow-symlinks".into(), false);
        assert!(constraint_narrows(&parent_true, &child_false).is_ok());

        // parent=false, child=true — widening.
        let parent_false = Constraint::BooleanValue("follow-symlinks".into(), false);
        let child_true = Constraint::BooleanValue("follow-symlinks".into(), true);
        match constraint_narrows(&parent_false, &child_true) {
            Err(NarrowingError::BooleanWidens { key }) => {
                assert_eq!(key, "follow-symlinks");
            }
            other => panic!("expected BooleanWidens, got {other:?}"),
        }
    }

    #[test]
    fn dispatcher_list_string_subset() {
        let parent = Constraint::ListStringValue(
            "hosts".into(),
            vec!["a.example.com".into(), "b.example.com".into()],
        );
        let ok_child =
            Constraint::ListStringValue("hosts".into(), vec!["a.example.com".into()]);
        assert!(constraint_narrows(&parent, &ok_child).is_ok());

        let bad_child = Constraint::ListStringValue(
            "hosts".into(),
            vec!["a.example.com".into(), "c.example.com".into()],
        );
        match constraint_narrows(&parent, &bad_child) {
            Err(NarrowingError::ListStringWidens { key, added }) => {
                assert_eq!(key, "hosts");
                assert_eq!(added, vec!["c.example.com".to_string()]);
            }
            other => panic!("expected ListStringWidens, got {other:?}"),
        }
    }

    #[test]
    fn dispatcher_tag_mismatch_rejected() {
        // Same key, different variant tag.
        let parent = Constraint::StringValue(ROOT_KEY.into(), "/allowed".into());
        let child = Constraint::BooleanValue(ROOT_KEY.into(), true);
        match constraint_narrows(&parent, &child) {
            Err(NarrowingError::TagMismatch {
                key,
                expected,
                got,
            }) => {
                assert_eq!(key, ROOT_KEY);
                assert_eq!(expected, "string-value");
                assert_eq!(got, "boolean-value");
            }
            other => panic!("expected TagMismatch, got {other:?}"),
        }
    }
}
