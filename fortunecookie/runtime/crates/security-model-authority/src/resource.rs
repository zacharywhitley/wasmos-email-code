//! FC-0032 §3 `Resource` + `ResourceSelector` — the object an
//! action operates on, and the pattern language a Grant uses to
//! name a set of resources.
//!
//! FC-0032's resource examples (`github://Tegmentum/WasmOS`,
//! `fhir://hospital.example/Patient/*`, `fs:///workspace/**`)
//! sketch a URL-shaped identifier + glob-style pattern. This
//! module deliberately keeps the shape open — a `ResourcePattern`
//! carries an unstructured `String` that a matcher interprets per
//! the pattern kind. Grounding to a specific model's declared
//! resource categories is the compiler's job, not this crate's.

use serde::{Deserialize, Serialize};

/// One resource-matching pattern.
///
/// The kinds are narrow on purpose — FC-0032 §33 warns that every
/// new predicate widens the formal semantic surface. Callers that
/// need richer matching can express it through a policy-level
/// `Constraint` on the same Grant.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ResourcePattern {
    /// Exact-match against a single resource identifier string.
    Exact {
        /// The literal identifier.
        value: String,
    },
    /// String prefix match — matches any resource whose id starts
    /// with `prefix`.
    Prefix {
        /// The prefix.
        prefix: String,
    },
    /// Glob-style pattern with `*` and `**` wildcards. The exact
    /// semantics of `*` vs `**` are the matcher's job — a
    /// verifier constructs solver constraints from the pattern
    /// text.
    Glob {
        /// The glob pattern.
        pattern: String,
    },
    /// Universal wildcard — matches every resource. Distinguished
    /// from a glob of `**` so a caller can express "no narrowing
    /// declared" separately from "an explicit `**` pattern was
    /// authored" (audits distinguish the two).
    Any,
}

impl ResourcePattern {
    /// Convenience — the `Any` pattern.
    pub fn any() -> Self {
        Self::Any
    }

    /// Convenience — an exact-match pattern.
    pub fn exact(value: impl Into<String>) -> Self {
        Self::Exact {
            value: value.into(),
        }
    }

    /// Convenience — a prefix pattern.
    pub fn prefix(prefix: impl Into<String>) -> Self {
        Self::Prefix {
            prefix: prefix.into(),
        }
    }

    /// Convenience — a glob pattern.
    pub fn glob(pattern: impl Into<String>) -> Self {
        Self::Glob {
            pattern: pattern.into(),
        }
    }

    /// Naive matcher — evaluates the pattern against `candidate`.
    /// Handles Exact / Prefix / Any precisely; the Glob arm
    /// implements a small `*` (any-non-separator) + `**` (any)
    /// matcher good enough for tests and the sane subset of
    /// real-world globs. Production callers can override with a
    /// dedicated glob crate if they need corner-case parity.
    pub fn matches(&self, candidate: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Exact { value } => value == candidate,
            Self::Prefix { prefix } => candidate.starts_with(prefix),
            Self::Glob { pattern } => glob_match(pattern, candidate),
        }
    }
}

/// A selector composed of one or more patterns. A resource
/// matches the selector iff any pattern matches (union
/// semantics).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ResourceSelector {
    /// Ordered list of patterns — kept as a `Vec` (not a set) so
    /// authoring intent is preserved. Semantic equivalence over
    /// two ResourceSelectors is checked by comparing the sorted
    /// pattern lists (see `Grant`'s canonicalisation path).
    pub patterns: Vec<ResourcePattern>,
}

impl ResourceSelector {
    /// A selector matching exactly one pattern.
    pub fn single(pattern: ResourcePattern) -> Self {
        Self {
            patterns: vec![pattern],
        }
    }

    /// A selector matching any resource (universal).
    pub fn any() -> Self {
        Self::single(ResourcePattern::Any)
    }

    /// True iff `candidate` matches at least one pattern in this
    /// selector.
    pub fn matches(&self, candidate: &str) -> bool {
        self.patterns.iter().any(|p| p.matches(candidate))
    }

    /// True iff this selector is trivially universal (contains a
    /// `ResourcePattern::Any`).
    pub fn is_any(&self) -> bool {
        self.patterns.iter().any(|p| matches!(p, ResourcePattern::Any))
    }

    /// Canonical form — sorted, deduplicated patterns. Two
    /// authoring-time-equal selectors round-trip to byte-identical
    /// CBOR when both are canonicalised before encoding.
    pub fn canonicalize(&self) -> Self {
        let mut patterns = self.patterns.clone();
        patterns.sort();
        patterns.dedup();
        Self { patterns }
    }
}

/// Small glob matcher — supports `**` (any span, incl. `/`) and
/// `*` (any non-`/` span). Characters other than `*` are matched
/// literally. Not a full POSIX glob (no character classes, no
/// escaping); a caller who needs those falls through to a
/// dedicated glob crate at policy-compile time and produces the
/// solver constraint directly.
fn glob_match(pattern: &str, text: &str) -> bool {
    glob_match_recursive(pattern.as_bytes(), text.as_bytes())
}

fn glob_match_recursive(pattern: &[u8], text: &[u8]) -> bool {
    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star: Option<(usize, usize, bool)> = None; // (pi_after_star, ti_at_star, is_double_star)
    while ti < text.len() {
        if pi < pattern.len() {
            let is_double = pi + 1 < pattern.len()
                && pattern[pi] == b'*'
                && pattern[pi + 1] == b'*';
            if is_double {
                star = Some((pi + 2, ti, true));
                pi += 2;
                continue;
            }
            if pattern[pi] == b'*' {
                star = Some((pi + 1, ti, false));
                pi += 1;
                continue;
            }
            if pattern[pi] == text[ti] {
                pi += 1;
                ti += 1;
                continue;
            }
        }
        if let Some((sp, st, double)) = star {
            // Backtrack: try consuming one more character of text
            // and rewind the pattern to just after the star.
            let ti_new = st + 1;
            if !double && ti_new <= text.len() && ti_new > st && text[ti_new - 1] == b'/' {
                // Single `*` MUST NOT cross `/`.
                return false;
            }
            pi = sp;
            star = Some((sp, ti_new, double));
            ti = ti_new;
        } else {
            return false;
        }
    }
    // Text exhausted — pattern may still have trailing `*` / `**`
    // to absorb.
    while pi < pattern.len() {
        if pattern[pi] == b'*' {
            pi += 1;
            if pi < pattern.len() && pattern[pi] == b'*' {
                pi += 1;
            }
        } else {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_matches_only_that_value() {
        let p = ResourcePattern::exact("github://Tegmentum/WasmOS");
        assert!(p.matches("github://Tegmentum/WasmOS"));
        assert!(!p.matches("github://Tegmentum/Other"));
    }

    #[test]
    fn prefix_matches_when_prefix_matches() {
        let p = ResourcePattern::prefix("fs:///workspace/");
        assert!(p.matches("fs:///workspace/foo"));
        assert!(p.matches("fs:///workspace/"));
        assert!(!p.matches("fs:///elsewhere"));
    }

    #[test]
    fn any_matches_everything() {
        assert!(ResourcePattern::any().matches("anything at all"));
        assert!(ResourcePattern::any().matches(""));
    }

    #[test]
    fn glob_single_star_does_not_cross_slash() {
        let p = ResourcePattern::glob("agent/*");
        assert!(p.matches("agent/fix-123"));
        assert!(!p.matches("agent/fix/deep")); // `*` stops at `/`
    }

    #[test]
    fn glob_double_star_crosses_slashes() {
        let p = ResourcePattern::glob("agent/**");
        assert!(p.matches("agent/fix-123"));
        assert!(p.matches("agent/fix/deep"));
    }

    #[test]
    fn glob_trailing_double_star_matches_dir_and_children() {
        let p = ResourcePattern::glob("/workspace/**");
        assert!(p.matches("/workspace/src/main.rs"));
        assert!(p.matches("/workspace/"));
    }

    #[test]
    fn glob_no_wildcard_is_literal() {
        let p = ResourcePattern::glob("exact/path");
        assert!(p.matches("exact/path"));
        assert!(!p.matches("exact/path/deeper"));
    }

    #[test]
    fn selector_union_semantics() {
        let s = ResourceSelector {
            patterns: vec![
                ResourcePattern::exact("a"),
                ResourcePattern::prefix("b/"),
            ],
        };
        assert!(s.matches("a"));
        assert!(s.matches("b/x"));
        assert!(!s.matches("c"));
    }

    #[test]
    fn selector_any_flag() {
        assert!(ResourceSelector::any().is_any());
        assert!(!ResourceSelector::single(ResourcePattern::exact("x")).is_any());
    }

    #[test]
    fn selector_canonicalize_sorts_and_dedups() {
        let a = ResourceSelector {
            patterns: vec![
                ResourcePattern::exact("z"),
                ResourcePattern::exact("a"),
                ResourcePattern::exact("z"),
            ],
        };
        let c = a.canonicalize();
        assert_eq!(c.patterns.len(), 2);
        // exact("a") < exact("z") because the CBOR-canonical
        // ordering falls out of derived Ord on the variant tuple.
        assert_eq!(c.patterns[0], ResourcePattern::exact("a"));
        assert_eq!(c.patterns[1], ResourcePattern::exact("z"));
    }
}
