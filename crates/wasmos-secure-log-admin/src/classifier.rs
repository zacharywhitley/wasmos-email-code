//! Best-effort classifier over `secure-log:log@0.1.0`'s bare-string
//! error diagnostics. Buckets a diagnostic into one of the five
//! `wasmos:secure-log/control.control-error` variants (ADR-0020
//! §Load-bearing invariants #3) so operator tooling can branch on
//! error kind without string-matching per site.
//!
//! ## Why this is here and not upstream
//!
//! `secure-log:log@0.1.0` returns `Result<T, string>` everywhere
//! that can fail. The wasmos control surface upgrades those bare
//! strings into a structured variant so the CLI's exit-code-3 arm
//! for `integrity-violation` is honest (bit-rot / tamper evidence
//! MUST NOT be swallowed as a generic backend error). Substring
//! matching is brittle by construction — a substrate diagnostic
//! whose author did not know about our vocabulary can miss a
//! bucket and fall through to `backend`. That is the acceptable
//! failure mode for the shim: over-conservative classification
//! surfaces as an operator-visible `backend(msg)` that still
//! preserves the original message, never a false
//! `integrity-violation` on an innocent error.
//!
//! TODO(structured-secure-log-errors): when a future
//! `secure-log:log` ships proper error kinds (a variant instead of
//! `string`), replace this classifier with a total match on the
//! substrate's variant and delete the substring buckets. The WIT
//! surface `control-error` stays unchanged; only the mapping
//! function inside the wasm impl swaps.
//!
//! ## Bucket order — first match wins
//!
//! Order matters because some strings hit multiple buckets. Rules,
//! evaluated top to bottom:
//!
//! 1. `integrity-violation` — checked first. `verify`, `chain
//!    broken`, `tamper`, `integrity`, `inclusion`. Chosen first
//!    because a false-negative on integrity (mis-routing tamper
//!    evidence into `backend`) is the worst failure mode; better
//!    to catch a spurious "verify" than to miss a real one.
//! 2. `not-authorized` — `not authorized`, `not permitted`,
//!    `unauthorized`. The classifier's second priority — an
//!    authorization miss is directly actionable ("your grant does
//!    not cover this").
//! 3. `not-found` — `not found`, `no such`. Third — routine and
//!    unambiguous.
//! 4. `invalid` — `invalid`, `malformed`, `bad`, `out of range`.
//!    Fourth — shape/format errors. `bad` is the loosest match;
//!    it's here rather than earlier because "bad chain" would
//!    otherwise mask a real integrity violation.
//! 5. `backend` — everything else. Catch-all; the diagnostic still
//!    reaches the caller intact.

/// Classifier verdicts, mirroring the shape of
/// `wasmos:secure-log/control.control-error` one-to-one. Kept as a
/// stand-alone native enum (rather than the wit-bindgen-generated
/// `ControlError` type) so `cargo test --manifest-path
/// crates/wasmos-secure-log-admin/Cargo.toml` on native can
/// exercise the classifier without pulling in wasm-only generated
/// bindings. The wasm-side `lift_error` (in `lib.rs`'s `component`
/// module) bridges this enum → the WIT variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The capability grant does not permit the requested op.
    NotAuthorized,
    /// The named stream / segment / seqno does not exist.
    NotFound,
    /// Hash chain / inclusion proof / checkpoint signature did not
    /// verify. Load-bearing distinct from `Backend`; the CLI
    /// surfaces this via exit code 3.
    IntegrityViolation,
    /// The request itself was malformed.
    Invalid,
    /// Anything else the substrate said — preserved verbatim by
    /// the caller of `classify` in the message field.
    Backend,
}

/// Bucket a bare-string diagnostic from `secure-log:log`.
///
/// See the module docstring for bucket ordering rationale. The
/// match is case-insensitive; the caller retains the original
/// message and lifts it into the WIT variant's `String` payload.
#[must_use]
pub fn classify(msg: &str) -> ErrorKind {
    let l = msg.to_ascii_lowercase();
    // 1. Integrity — checked first; missing this bucket is the
    //    worst-case classifier failure.
    if l.contains("chain broken")
        || l.contains("verify")
        || l.contains("tamper")
        || l.contains("integrity")
        || l.contains("inclusion")
    {
        return ErrorKind::IntegrityViolation;
    }
    // 2. Authorization.
    if l.contains("not authorized")
        || l.contains("not permitted")
        || l.contains("unauthorized")
    {
        return ErrorKind::NotAuthorized;
    }
    // 3. Not found.
    if l.contains("not found") || l.contains("no such") {
        return ErrorKind::NotFound;
    }
    // 4. Malformed / invalid input.
    if l.contains("invalid")
        || l.contains("malformed")
        || l.contains("bad")
        || l.contains("out of range")
    {
        return ErrorKind::Invalid;
    }
    // 5. Everything else — the substrate's diagnostic is
    //    preserved unchanged in the caller's message field.
    ErrorKind::Backend
}

#[cfg(test)]
mod tests {
    use super::{classify, ErrorKind};

    #[test]
    fn integrity_bucket_catches_verify_family() {
        // Every substrate vocabulary word associated with tamper /
        // bit-rot / broken chain lands in IntegrityViolation.
        assert_eq!(classify("chain broken at seqno 42"), ErrorKind::IntegrityViolation);
        assert_eq!(classify("verify failed"), ErrorKind::IntegrityViolation);
        assert_eq!(classify("tamper evidence: prev-entry-hash mismatch"), ErrorKind::IntegrityViolation);
        assert_eq!(classify("integrity check failed"), ErrorKind::IntegrityViolation);
        assert_eq!(classify("inclusion proof rejected"), ErrorKind::IntegrityViolation);
    }

    #[test]
    fn integrity_bucket_beats_backend_when_both_match() {
        // If a substrate diagnostic mentions both "verify" and
        // some vague word that would otherwise fall through, the
        // integrity bucket wins — that is the load-bearing
        // priority per the module docstring.
        assert_eq!(
            classify("SQLITE_ERROR: verify() returned false"),
            ErrorKind::IntegrityViolation
        );
    }

    #[test]
    fn integrity_bucket_beats_invalid_on_bad_chain() {
        // "bad" alone would land in Invalid; combined with "chain
        // broken" the integrity bucket dominates by evaluation
        // order.
        assert_eq!(classify("bad chain: chain broken at 12"), ErrorKind::IntegrityViolation);
    }

    #[test]
    fn authorization_bucket() {
        assert_eq!(classify("grant not authorized for tenant acme"), ErrorKind::NotAuthorized);
        assert_eq!(classify("operation not permitted"), ErrorKind::NotAuthorized);
        assert_eq!(classify("unauthorized: missing grant"), ErrorKind::NotAuthorized);
    }

    #[test]
    fn not_found_bucket() {
        assert_eq!(classify("stream not found: acme:audit:missing"), ErrorKind::NotFound);
        assert_eq!(classify("no such segment 99"), ErrorKind::NotFound);
    }

    #[test]
    fn invalid_bucket() {
        // Note: "inclusion", "verify", "tamper", "integrity", and
        // "chain broken" belong to the higher-priority integrity
        // bucket, so an "invalid" case must not overlap them.
        // "malformed inclusion proof" for example lands in
        // IntegrityViolation, which is deliberate — a malformed
        // proof IS suspicious.
        assert_eq!(classify("invalid seqno 0"), ErrorKind::Invalid);
        assert_eq!(classify("malformed policy hash"), ErrorKind::Invalid);
        assert_eq!(classify("bad config string"), ErrorKind::Invalid);
        assert_eq!(classify("range out of range"), ErrorKind::Invalid);
    }

    #[test]
    fn malformed_inclusion_defaults_to_integrity() {
        // Documenting the intentional shadow: any substrate
        // diagnostic mentioning "inclusion" is bucketed as
        // integrity-violation, even when the substrate merely
        // means "the caller handed me garbage bytes". Erring
        // toward surfacing tamper-evidence is the ADR-0020
        // §Load-bearing invariants #3 posture.
        assert_eq!(
            classify("malformed inclusion proof"),
            ErrorKind::IntegrityViolation
        );
    }

    #[test]
    fn backend_is_the_catch_all() {
        // Diagnostics that mention none of the bucket keywords fall
        // through to Backend — the original message is preserved
        // verbatim in the WIT variant's String payload by the
        // caller (see `lib.rs`'s `lift_error`).
        assert_eq!(classify("SQLITE_FULL: database or disk is full"), ErrorKind::Backend);
        assert_eq!(classify("I/O timeout"), ErrorKind::Backend);
        assert_eq!(classify(""), ErrorKind::Backend);
    }

    #[test]
    fn classifier_is_case_insensitive() {
        // Substrate diagnostics come in various casings; the
        // classifier normalises to lowercase before matching so
        // "Not Found" / "NOT FOUND" / "not found" all bucket the
        // same. Load-bearing for classifier stability across
        // substrate versions.
        assert_eq!(classify("NOT FOUND: segment 7"), ErrorKind::NotFound);
        assert_eq!(classify("Chain Broken"), ErrorKind::IntegrityViolation);
        assert_eq!(classify("UNAUTHORIZED"), ErrorKind::NotAuthorized);
    }
}
