//! ADR-0012 §Version-suffix normalization — first-boot pin audit (L-1).
//!
//! Extracted from the pre-split `bootstrap.rs`; both items retain their
//! previous `pub` visibility (re-exported through `bootstrap/mod.rs`)
//! so the audit-oriented integration tests in
//! `tests/bootstrap_l1_default_version_pinning.rs` keep resolving to
//! `wasmos_runtime::bootstrap::{DEFAULT_CAPABILITY_VERSION,
//! default_version_pinned_caps}` without a use-site edit.

use wasmos_capability_authority::CapabilityId;
use wasmos_sql_types::procedures::ProcedureDefinition;

/// Default `@<version>` the authority pins unversioned wasmos-namespaced
/// caps to at first-boot.
///
/// ADR-0012 §Version-suffix normalization is the source of truth: "First
/// default for every wasmos-owned procedure-guarding cap is `@1.0.0`;
/// subsystem ADRs bump this when their argument shape changes." No
/// runtime crate exposes this as a shared const yet — grants stored in
/// `SqliteGrantStore` carry the resolved form as an inline string, and
/// the authority's `check(...)` path treats both forms as equivalent
/// pre-S8 — so this constant is copy-pasted here with the ADR as the
/// referent. Bump both together when the workspace default shifts.
pub const DEFAULT_CAPABILITY_VERSION: &str = "@1.0.0";

/// Return the sorted, deduplicated list of `required_capability`
/// strings across `procs` that are ADR-0012 grammar-conformant, sit in
/// the `wasmos:` namespace, and omit `@<version>` — i.e. the caps the
/// authority will silently pin to [`DEFAULT_CAPABILITY_VERSION`] at
/// registration time (audit doc L-1).
///
/// Filter rationale:
/// - Grammar filter (`:` + `/`): non-conformant strings (e.g. the
///   intrinsic `wasmos.system.admin` — H-1) are audit-doc concerns
///   handled by Recommendation 3's grammar-parse test. This helper
///   deliberately does not double-report them.
/// - Namespace filter (`wasmos:` prefix): ADR-0012 rule 3 says
///   foreign-namespace caps (`wasmcm:*`, `wasip2:*`, `host:wasmtime@*`)
///   MUST carry the version the foreign WIT declares — no implicit
///   `@1.0.0` fallback. Only wasmos-owned caps are subject to the
///   default-version pinning this audit records.
/// - Alphabetical sort + dedup: the log line is deterministic across
///   runs and unaffected by provider-registration order. Two providers
///   claiming the same fully-qualified cap (e.g. `wasmos-scheduler` and
///   `wasmos-scheduler-compat` shadowing per M-1) collapse into one
///   pinning entry rather than two.
///
/// Exposed for the L-1 integration tests in
/// `tests/bootstrap_l1_default_version_pinning.rs`. Reused by the
/// bootstrap boot-log emitter above; a stable input/output contract
/// (`&[ProcedureDefinition] -> Vec<String>`) makes the pin audit
/// testable without spinning up a full boot.
#[must_use]
pub fn default_version_pinned_caps(procs: &[ProcedureDefinition]) -> Vec<String> {
    let mut caps: Vec<String> = procs
        .iter()
        .filter_map(|def| {
            // Cheap grammar prefilter — the ADR-0012 shape is
            // `<ns>:<subsystem>/<action>[@<ver>]`. Reject strings
            // missing either separator; those are H-1-shaped
            // (audit doc Recommendation 3 covers the grammar test).
            let raw = def.required_capability.as_str();
            if !raw.contains(':') || !raw.contains('/') {
                return None;
            }
            let cid = CapabilityId::new(raw).ok()?;
            if !cid.as_str().starts_with("wasmos:") {
                return None;
            }
            if cid.as_str().contains('@') {
                return None;
            }
            Some(cid.into_string())
        })
        .collect();
    caps.sort();
    caps.dedup();
    caps
}
