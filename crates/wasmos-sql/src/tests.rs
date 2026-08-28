//! ADR-0012 grammar guardrail — S7 audit Recommendation 3.
//!
//! Walks the intrinsic procedure list this crate ships and
//! asserts every `required_capability` is (a) accepted by
//! `wasmos_capability::CapabilityId::new` and (b) matches the
//! ADR-0012 grammar regex
//! `^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$`.
//!
//! Scope note: this test intentionally audits ONLY the intrinsic
//! procedures owned by `wasmos-runtime` (the source of audit
//! finding H-1). Provider-owned `required_capability` strings
//! (component-manager, scheduler, capability-authority, etc.)
//! are audited by each provider's own tests — constructing the
//! full boot provider set here would drag in state (SQLite
//! files, authority configuration) unrelated to the grammar
//! invariant. The `CapabilityId::new` sink in
//! `SqlService::dispatch_procedure` is the last-mile defense
//! for anything that slips a provider's local test.

use super::helpers::intrinsic_procedures;
use regex::Regex;
use wasmos_capability_authority::CapabilityId;

#[test]
fn every_required_capability_matches_adr_0012_grammar() {
    let re = Regex::new(
        r"^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$",
    )
    .expect("grammar regex compiles");

    let mut violations: Vec<String> = Vec::new();
    for def in intrinsic_procedures() {
        let fqn = format!("{}.{}", def.schema_name, def.procedure_name);
        let cap = &def.required_capability;

        if let Err(e) = CapabilityId::new(cap.as_str()) {
            violations.push(format!(
                "{fqn}: required_capability {cap:?} rejected by \
                 CapabilityId::new ({e})"
            ));
            continue;
        }
        if !re.is_match(cap) {
            violations.push(format!(
                "{fqn}: required_capability {cap:?} does not match \
                 ADR-0012 grammar \
                 `<namespace>:<subsystem>/<action>[@<version>]`"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "ADR-0012 grammar violations in intrinsic procedures:\n  {}",
        violations.join("\n  "),
    );
}
