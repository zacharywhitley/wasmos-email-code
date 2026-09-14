//! Path parsing + whiteout-name helpers.
//!
//! The overlay works in a `/`-separated, no-leading-slash namespace
//! matching the backing interface. Guests hand us WASI-style paths
//! that may include `.`, `..`, and (per WASI's rules) never a leading
//! `/` when resolved against a directory descriptor. We normalize
//! defensively — bad paths are guest bugs and get rejected.

use crate::bindings::exports::wasi::filesystem::types as wt;

/// Prefix that marks a whiteout file (a marker in the overlay that
/// hides an entry of the same base name in the base).
pub const WHITEOUT_PREFIX: &str = ".wh.";

/// A marker file that, if present in a directory in the overlay,
/// makes that directory *opaque*: no base entries leak through, even
/// if the base has entries the overlay doesn't. Written when we
/// delete a directory that also existed in the base.
pub const OPAQUE_MARKER: &str = ".wh..wh.opq";

/// Normalize a `path-flags`-free path into the backing-facing shape.
///
/// - Empty string maps to the current directory (empty string).
/// - Leading `/` is treated as a request for a path outside the
///   descriptor's root, which we reject.
/// - `.` components are dropped.
/// - `..` components pop the previous component; underflow is
///   rejected (guest tried to escape the root).
/// - Trailing `/` is dropped.
/// - Empty final result is legal (means "the descriptor itself").
pub fn normalize(input: &str) -> Result<String, wt::ErrorCode> {
    if input.starts_with('/') {
        // WASI-style paths resolved against a descriptor must be
        // relative — leading `/` is a caller bug.
        return Err(wt::ErrorCode::Invalid);
    }
    let mut out: Vec<&str> = Vec::new();
    for comp in input.split('/') {
        match comp {
            "" | "." => {
                // Skip empty components (double slashes, trailing
                // slash) and `.`.
            }
            ".." => {
                if out.pop().is_none() {
                    return Err(wt::ErrorCode::NotPermitted);
                }
            }
            other => {
                // A raw whiteout-prefixed name from the guest is
                // suspicious but not illegal — we accept it and the
                // consequences fall on them. Documented in README.
                out.push(other);
            }
        }
    }
    Ok(out.join("/"))
}

/// Join a normalized parent path with one leaf name. The leaf must
/// not contain a `/`; it comes from `split_leaf` above or from an
/// overlay operation.
pub fn join(parent: &str, leaf: &str) -> String {
    if parent.is_empty() {
        leaf.to_string()
    } else {
        let mut out = String::with_capacity(parent.len() + 1 + leaf.len());
        out.push_str(parent);
        out.push('/');
        out.push_str(leaf);
        out
    }
}

/// Split a normalized path into (parent, leaf). Returns `None` for
/// the root (empty path) — the root has no parent.
pub fn split_leaf(path: &str) -> Option<(&str, &str)> {
    if path.is_empty() {
        return None;
    }
    match path.rsplit_once('/') {
        Some((parent, leaf)) => Some((parent, leaf)),
        None => Some(("", path)),
    }
}

/// The whiteout marker file name for a base entry named `leaf`.
/// E.g. `whiteout_for("foo") = ".wh.foo"`.
pub fn whiteout_for(leaf: &str) -> String {
    let mut out = String::with_capacity(WHITEOUT_PREFIX.len() + leaf.len());
    out.push_str(WHITEOUT_PREFIX);
    out.push_str(leaf);
    out
}

/// `Some(name)` if `n` is a whiteout marker (`.wh.<name>` where
/// `<name>` is nonempty and the marker isn't the opaque marker).
/// Otherwise `None`.
pub fn whited_out_by(marker: &str) -> Option<&str> {
    if marker == OPAQUE_MARKER {
        return None;
    }
    marker.strip_prefix(WHITEOUT_PREFIX).filter(|s| !s.is_empty())
}

/// True iff the name is any whiteout marker (regular or opaque). We
/// filter these out of the merged view so guests don't see them.
pub fn is_whiteout_marker(name: &str) -> bool {
    name == OPAQUE_MARKER || whited_out_by(name).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_dots() {
        assert_eq!(normalize("").unwrap(), "");
        assert_eq!(normalize("a").unwrap(), "a");
        assert_eq!(normalize("a/b").unwrap(), "a/b");
        assert_eq!(normalize("a/./b").unwrap(), "a/b");
        assert_eq!(normalize("a//b").unwrap(), "a/b");
        assert_eq!(normalize("a/b/").unwrap(), "a/b");
        assert_eq!(normalize("./a").unwrap(), "a");
    }

    #[test]
    fn normalize_pops_dotdot() {
        assert_eq!(normalize("a/../b").unwrap(), "b");
        assert_eq!(normalize("a/b/../c").unwrap(), "a/c");
    }

    #[test]
    fn normalize_rejects_escape() {
        assert!(matches!(normalize(".."), Err(wt::ErrorCode::NotPermitted)));
        assert!(matches!(normalize("a/../.."), Err(wt::ErrorCode::NotPermitted)));
    }

    #[test]
    fn normalize_rejects_absolute() {
        assert!(matches!(normalize("/a"), Err(wt::ErrorCode::Invalid)));
    }

    #[test]
    fn split_root_is_none() {
        assert!(split_leaf("").is_none());
    }

    #[test]
    fn split_leaf_shapes() {
        assert_eq!(split_leaf("foo"), Some(("", "foo")));
        assert_eq!(split_leaf("a/b"), Some(("a", "b")));
        assert_eq!(split_leaf("a/b/c"), Some(("a/b", "c")));
    }

    #[test]
    fn whiteout_helpers() {
        assert_eq!(whiteout_for("foo"), ".wh.foo");
        assert_eq!(whited_out_by(".wh.foo"), Some("foo"));
        assert_eq!(whited_out_by(".wh."), None); // empty <name>
        assert_eq!(whited_out_by(".wh..wh.opq"), None); // opaque marker
        assert_eq!(whited_out_by("regular"), None);
        assert!(is_whiteout_marker(".wh.foo"));
        assert!(is_whiteout_marker(".wh..wh.opq"));
        assert!(!is_whiteout_marker("foo"));
    }
}
