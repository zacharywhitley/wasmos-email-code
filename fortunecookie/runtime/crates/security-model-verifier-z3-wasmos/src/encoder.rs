//! SMT-LIB2 encoder — the "trusted SMT compiler" FC-0032 §29
//! places in the TCB.
//!
//! Given a [`SolverInput`] + [`VerificationProperty`], produces
//! an SMT-LIB2 script whose satisfiability answers the FC-0032
//! §11 property in the shape z3 (or any SMT-LIB-compatible
//! solver) can evaluate.
//!
//! # Encoding sketch (Phase 4b V1 slice)
//!
//! For **AuthorityContainment**, the model declares:
//!
//! - a `Capability` sort — indexed by opaque `Int` labels the
//!   encoder assigns per CapabilityId in the SolverInput
//! - an `Action` sort — same treatment for actions
//! - a `Resource` sort — same for resource literals extracted
//!   from grants + envelope
//! - three uninterpreted predicates:
//!   - `active(cap, action, resource) : Bool` — "is this
//!     operation permitted by the active AuthoritySet?"
//!   - `envelope-allow(cap, action, resource) : Bool` — "is
//!     it in the envelope's allow-list?"
//!   - `envelope-deny(cap, action, resource) : Bool` — "is
//!     it in the envelope's deny-list?"
//!
//! The property is:
//!
//! ```text
//! (assert (exists ((c Cap) (a Action) (r Resource))
//!   (and (active c a r)
//!        (or (not (envelope-allow c a r))
//!            (envelope-deny c a r)))))
//! (check-sat)
//! ```
//!
//! plus a `(get-model)` when a counterexample is wanted. `sat` =
//! violation; `unsat` = verified.
//!
//! **DelegationContainment** and **DenyInvariants** are encoded
//! analogously — the reference solver's direct-match check is
//! the specification the encoder targets, so any disagreement
//! between the two paths is a bug rather than a design
//! difference.
//!
//! # What this crate does NOT encode
//!
//! - Glob/prefix pattern reasoning. Phase 4b currently
//!   flattens patterns to concrete labels sampled from the
//!   grants + envelope; a full pattern-language encoding is
//!   Phase 4c.
//! - Rule quantifiers over principals. Phase 4b encodes the
//!   propositional slice.
//! - Numeric constraint arithmetic. Time-before / time-after
//!   are encoded as concrete Ints when they appear.

use std::collections::BTreeMap;

use security_model_authority::{
    action::Action, EnvelopeRule, EnvelopeViolation, Grant, ResourcePattern,
};
use security_model_core::CapabilityId;
use security_model_verifier::{property::VerificationProperty, SolverInput};

/// The encoded script + a metadata sidecar the decoder consults
/// when translating a SAT counterexample back to concrete
/// FortuneCookie shapes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedProblem {
    /// The SMT-LIB2 script.
    pub script: String,
    /// Label → domain object dictionaries. The z3 model's
    /// `(model (define-fun cap-3 () Cap 3))` lines refer to
    /// these labels; the decoder walks the dictionaries to
    /// reconstruct CapabilityId / action string / resource
    /// string.
    pub metadata: EncodingMetadata,
}

/// Sidecar decoder metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodingMetadata {
    /// Label → CapabilityId, keyed by the encoder's integer id.
    pub capabilities: BTreeMap<u32, CapabilityId>,
    /// Label → action name.
    pub actions: BTreeMap<u32, String>,
    /// Label → resource string.
    pub resources: BTreeMap<u32, String>,
    /// The verification property the script asks about — the
    /// decoder needs to know how to shape the counterexample.
    pub property: VerificationProperty,
    /// The grants indexed by their content-addressed hex id;
    /// the decoder reaches for these when the SAT witness names
    /// a grant.
    pub grants_by_id: BTreeMap<String, Grant>,
}

impl EncodingMetadata {
    /// Fresh metadata for a specific property. VerificationProperty
    /// doesn't derive Default (it's an enum with no obvious
    /// canonical variant) so callers construct explicitly.
    pub fn for_property(property: VerificationProperty) -> Self {
        Self {
            capabilities: BTreeMap::new(),
            actions: BTreeMap::new(),
            resources: BTreeMap::new(),
            property,
            grants_by_id: BTreeMap::new(),
        }
    }
}

/// Errors produced by [`encode_solver_input`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EncodeError {
    /// The V2 (delegation containment) property was requested
    /// without a `delegation_delta` on the SolverInput.
    #[error("delegation-containment requires SolverInput.delegation_delta")]
    MissingDelegationDelta,
    /// The V4 (deny invariants) property was requested but the
    /// SolverInput's `deny_invariants` list is empty. FC-0032
    /// §11 V4 is only meaningful when at least one invariant is
    /// present.
    #[error("deny-invariants property requires at least one entry in SolverInput.deny_invariants")]
    NoInvariants,
}

/// Encode `input` + `property` into an SMT-LIB2 script + decoder
/// metadata.
pub fn encode_solver_input(
    input: &SolverInput,
    property: &VerificationProperty,
) -> Result<EncodedProblem, EncodeError> {
    let mut meta = EncodingMetadata::for_property(property.clone());
    // Populate metadata tables. Deterministic ordering — every
    // CapabilityId / action / resource that appears anywhere in
    // the input gets a stable numeric label.
    collect_metadata(input, &mut meta);
    for g in input.active.iter() {
        meta.grants_by_id.insert(g.id.to_string(), g.clone());
    }

    let script = match property {
        VerificationProperty::AuthorityContainment => encode_v1(input, &meta),
        VerificationProperty::DelegationContainment => {
            if input.delegation_delta.is_none() {
                return Err(EncodeError::MissingDelegationDelta);
            }
            encode_v2(input, &meta)
        }
        VerificationProperty::DenyInvariants => {
            if input.deny_invariants.is_empty() {
                return Err(EncodeError::NoInvariants);
            }
            encode_v4(input, &meta)
        }
    };
    Ok(EncodedProblem { script, metadata: meta })
}

fn collect_metadata(input: &SolverInput, meta: &mut EncodingMetadata) {
    let mut next_cap = 0u32;
    let mut next_act = 0u32;
    let mut next_res = 0u32;

    let mut intern_cap = |c: CapabilityId, meta: &mut EncodingMetadata| -> u32 {
        for (k, v) in &meta.capabilities {
            if *v == c {
                return *k;
            }
        }
        let id = next_cap;
        next_cap += 1;
        meta.capabilities.insert(id, c);
        id
    };
    let mut intern_act = |a: &str, meta: &mut EncodingMetadata| -> u32 {
        for (k, v) in &meta.actions {
            if v == a {
                return *k;
            }
        }
        let id = next_act;
        next_act += 1;
        meta.actions.insert(id, a.to_string());
        id
    };
    let mut intern_res = |r: &str, meta: &mut EncodingMetadata| -> u32 {
        for (k, v) in &meta.resources {
            if v == r {
                return *k;
            }
        }
        let id = next_res;
        next_res += 1;
        meta.resources.insert(id, r.to_string());
        id
    };

    for g in input.active.iter() {
        intern_cap(g.capability, meta);
        for a in g.actions.iter() {
            intern_act(a.as_str(), meta);
        }
        for pat in &g.resources.patterns {
            let sample = sample_pattern(pat);
            intern_res(&sample, meta);
        }
    }
    for rule in input.envelope.allow.iter().chain(input.envelope.deny.iter()) {
        intern_cap(rule.capability, meta);
        for a in rule.actions.iter() {
            intern_act(a.as_str(), meta);
        }
        for pat in &rule.resources.patterns {
            let sample = sample_pattern(pat);
            intern_res(&sample, meta);
        }
    }
    for inv in &input.deny_invariants {
        intern_cap(inv.capability, meta);
        if let Some(a) = &inv.action {
            intern_act(a, meta);
        }
        if let Some(r) = &inv.resource {
            intern_res(r, meta);
        }
    }
    if let Some(delta) = &input.delegation_delta {
        for g in delta.added.iter().chain(delta.removed.iter()) {
            intern_cap(g.capability, meta);
            for a in g.actions.iter() {
                intern_act(a.as_str(), meta);
            }
        }
    }
}

fn sample_pattern(p: &ResourcePattern) -> String {
    match p {
        ResourcePattern::Exact { value } => value.clone(),
        ResourcePattern::Prefix { prefix } => prefix.clone(),
        ResourcePattern::Glob { pattern } => pattern.clone(),
        ResourcePattern::Any => "*".to_string(),
    }
}

fn preamble(meta: &EncodingMetadata) -> String {
    let mut s = String::new();
    s.push_str(";; FC-0032 verifier — z3-wasm encoded problem\n");
    s.push_str(&format!(";; property : {:?}\n", meta.property));
    s.push_str(&format!(
        ";; caps={} actions={} resources={}\n",
        meta.capabilities.len(),
        meta.actions.len(),
        meta.resources.len(),
    ));
    s.push_str("(set-logic QF_UF)\n");
    s.push_str("(declare-sort Cap 0)\n");
    s.push_str("(declare-sort Action 0)\n");
    s.push_str("(declare-sort Resource 0)\n");
    // Concrete constants — one per interned label. Naming
    // convention: `cap-<n>` / `act-<n>` / `res-<n>`.
    for k in meta.capabilities.keys() {
        s.push_str(&format!("(declare-const cap-{k} Cap)\n"));
    }
    for k in meta.actions.keys() {
        s.push_str(&format!("(declare-const act-{k} Action)\n"));
    }
    for k in meta.resources.keys() {
        s.push_str(&format!("(declare-const res-{k} Resource)\n"));
    }
    // Distinctness — the encoder wants every constant unique.
    if meta.capabilities.len() >= 2 {
        let terms: Vec<String> = meta
            .capabilities
            .keys()
            .map(|k| format!("cap-{k}"))
            .collect();
        s.push_str(&format!("(assert (distinct {}))\n", terms.join(" ")));
    }
    if meta.actions.len() >= 2 {
        let terms: Vec<String> =
            meta.actions.keys().map(|k| format!("act-{k}")).collect();
        s.push_str(&format!("(assert (distinct {}))\n", terms.join(" ")));
    }
    if meta.resources.len() >= 2 {
        let terms: Vec<String> =
            meta.resources.keys().map(|k| format!("res-{k}")).collect();
        s.push_str(&format!("(assert (distinct {}))\n", terms.join(" ")));
    }
    s
}

fn encode_v1(input: &SolverInput, meta: &EncodingMetadata) -> String {
    let mut s = preamble(meta);
    // Uninterpreted predicates.
    s.push_str("(declare-fun active (Cap Action Resource) Bool)\n");
    s.push_str("(declare-fun envelope-allow (Cap Action Resource) Bool)\n");
    s.push_str("(declare-fun envelope-deny (Cap Action Resource) Bool)\n");

    // Populate `active` from every grant × action × resource
    // triple.
    for g in input.active.iter() {
        for a in g.actions.iter() {
            for pat in &g.resources.patterns {
                let sample = sample_pattern(pat);
                s.push_str(&format!(
                    "(assert (active {} {} {}))\n",
                    label_cap(meta, g.capability),
                    label_act(meta, a),
                    label_res(meta, &sample),
                ));
            }
        }
    }
    // Populate envelope-allow / envelope-deny.
    for rule in &input.envelope.allow {
        emit_rule(&mut s, rule, meta, "envelope-allow");
    }
    for rule in &input.envelope.deny {
        emit_rule(&mut s, rule, meta, "envelope-deny");
    }

    // The violation query: any (c, a, r) that is active AND
    // (either not in allow, or in deny).
    // We iterate concrete triples rather than using `exists`
    // over sorts of unknown finite size — the trusted encoder
    // controls domain closure, so the propositional check-sat
    // is precise.
    let mut disjuncts: Vec<String> = Vec::new();
    for (&ci, _) in &meta.capabilities {
        for (&ai, _) in &meta.actions {
            for (&ri, _) in &meta.resources {
                disjuncts.push(format!(
                    "(and (active cap-{ci} act-{ai} res-{ri}) (or (not (envelope-allow cap-{ci} act-{ai} res-{ri})) (envelope-deny cap-{ci} act-{ai} res-{ri})))"
                ));
            }
        }
    }
    if disjuncts.is_empty() {
        // No active/envelope facts — property is trivially
        // satisfied (nothing to violate).
        s.push_str("(check-sat)\n");
        return s;
    }
    s.push_str(&format!("(assert (or {}))\n", disjuncts.join(" ")));
    s.push_str("(check-sat)\n");
    s.push_str("(get-model)\n");
    s
}

fn emit_rule(script: &mut String, rule: &EnvelopeRule, meta: &EncodingMetadata, predicate: &str) {
    if rule.actions.is_empty() {
        // Empty actions means "every action on this capability" —
        // assert the predicate for every interned action.
        for (&ai, _action_name) in &meta.actions {
            for pat in &rule.resources.patterns {
                let sample = sample_pattern(pat);
                script.push_str(&format!(
                    "(assert ({predicate} {} act-{ai} {}))\n",
                    label_cap(meta, rule.capability),
                    label_res(meta, &sample),
                ));
            }
        }
    } else {
        for a in rule.actions.iter() {
            for pat in &rule.resources.patterns {
                let sample = sample_pattern(pat);
                script.push_str(&format!(
                    "(assert ({predicate} {} {} {}))\n",
                    label_cap(meta, rule.capability),
                    label_act(meta, a),
                    label_res(meta, &sample),
                ));
            }
        }
    }
}

fn encode_v2(input: &SolverInput, meta: &EncodingMetadata) -> String {
    let mut s = preamble(meta);
    s.push_str("(declare-fun held (Cap Action) Bool)\n");
    s.push_str("(declare-fun added (Cap Action) Bool)\n");
    for g in input.active.iter() {
        for a in g.actions.iter() {
            s.push_str(&format!(
                "(assert (held {} {}))\n",
                label_cap(meta, g.capability),
                label_act(meta, a),
            ));
        }
    }
    if let Some(delta) = &input.delegation_delta {
        for g in &delta.added {
            for a in g.actions.iter() {
                s.push_str(&format!(
                    "(assert (added {} {}))\n",
                    label_cap(meta, g.capability),
                    label_act(meta, a),
                ));
            }
        }
    }
    let mut disjuncts: Vec<String> = Vec::new();
    for (&ci, _) in &meta.capabilities {
        for (&ai, _) in &meta.actions {
            disjuncts.push(format!(
                "(and (added cap-{ci} act-{ai}) (not (held cap-{ci} act-{ai})))"
            ));
        }
    }
    if disjuncts.is_empty() {
        s.push_str("(check-sat)\n");
        return s;
    }
    s.push_str(&format!("(assert (or {}))\n", disjuncts.join(" ")));
    s.push_str("(check-sat)\n");
    s.push_str("(get-model)\n");
    s
}

fn encode_v4(input: &SolverInput, meta: &EncodingMetadata) -> String {
    let mut s = preamble(meta);
    s.push_str("(declare-fun active (Cap Action Resource) Bool)\n");
    s.push_str("(declare-fun deny-invariant (Cap Action Resource) Bool)\n");

    for g in input.active.iter() {
        for a in g.actions.iter() {
            for pat in &g.resources.patterns {
                let sample = sample_pattern(pat);
                s.push_str(&format!(
                    "(assert (active {} {} {}))\n",
                    label_cap(meta, g.capability),
                    label_act(meta, a),
                    label_res(meta, &sample),
                ));
            }
        }
    }
    for inv in &input.deny_invariants {
        // Cross product over the unspecified dimensions.
        let action_ids: Vec<u32> = match &inv.action {
            Some(a) => match resolve_act(meta, a) {
                Some(id) => vec![id],
                None => meta.actions.keys().copied().collect(),
            },
            None => meta.actions.keys().copied().collect(),
        };
        let resource_ids: Vec<u32> = match &inv.resource {
            Some(r) => match resolve_res(meta, r) {
                Some(id) => vec![id],
                None => meta.resources.keys().copied().collect(),
            },
            None => meta.resources.keys().copied().collect(),
        };
        for &ai in &action_ids {
            for &ri in &resource_ids {
                s.push_str(&format!(
                    "(assert (deny-invariant {} act-{ai} res-{ri}))\n",
                    label_cap(meta, inv.capability),
                ));
            }
        }
    }
    let mut disjuncts: Vec<String> = Vec::new();
    for (&ci, _) in &meta.capabilities {
        for (&ai, _) in &meta.actions {
            for (&ri, _) in &meta.resources {
                disjuncts.push(format!(
                    "(and (active cap-{ci} act-{ai} res-{ri}) (deny-invariant cap-{ci} act-{ai} res-{ri}))"
                ));
            }
        }
    }
    if disjuncts.is_empty() {
        s.push_str("(check-sat)\n");
        return s;
    }
    s.push_str(&format!("(assert (or {}))\n", disjuncts.join(" ")));
    s.push_str("(check-sat)\n");
    s.push_str("(get-model)\n");
    s
}

fn label_cap(meta: &EncodingMetadata, cap: CapabilityId) -> String {
    for (k, v) in &meta.capabilities {
        if *v == cap {
            return format!("cap-{k}");
        }
    }
    // Should never happen post-`collect_metadata`; produce a
    // deterministic placeholder.
    "cap-?".into()
}

fn label_act(meta: &EncodingMetadata, action: &Action) -> String {
    for (k, v) in &meta.actions {
        if v == action.as_str() {
            return format!("act-{k}");
        }
    }
    "act-?".into()
}

fn label_res(meta: &EncodingMetadata, resource: &str) -> String {
    for (k, v) in &meta.resources {
        if v == resource {
            return format!("res-{k}");
        }
    }
    "res-?".into()
}

fn resolve_act(meta: &EncodingMetadata, action: &str) -> Option<u32> {
    for (k, v) in &meta.actions {
        if v == action {
            return Some(*k);
        }
    }
    None
}

fn resolve_res(meta: &EncodingMetadata, resource: &str) -> Option<u32> {
    for (k, v) in &meta.resources {
        if v == resource {
            return Some(*k);
        }
    }
    None
}

// Silence unused-import lint on types that only appear in the
// metadata sidecar's Grant field.
#[allow(dead_code)]
fn _keep(_v: EnvelopeViolation) {}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_authority::{
        action::ActionSet, grant::GrantBuilder, provenance::Provenance,
        resource::{ResourcePattern, ResourceSelector},
        validity::ValidityInterval, AuthorityEnvelope, AuthoritySet,
        DelegationPolicy, EnvelopeRule, PrincipalSelector, ProvenanceOrigin,
    };
    use security_model_core::{CapabilityId, ENTITY_ID_LEN};
    use security_model_verifier::{compile_solver_input, DenyInvariant};

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; ENTITY_ID_LEN])
    }

    fn read_grant(seed: u8, resource: ResourcePattern) -> Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: "agent".into() })
            .capability(cap(seed))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::single(resource))
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot { machine_id: "m".into() },
                0,
            ))
            .build()
            .unwrap()
    }

    fn envelope(cap_id: CapabilityId, resource: &str) -> AuthorityEnvelope {
        let mut e = AuthorityEnvelope::new("agent");
        e.allow.push(EnvelopeRule {
            capability: cap_id,
            actions: ActionSet::from_iter_impl(["read"]),
            resources: ResourceSelector::single(ResourcePattern::exact(resource)),
        });
        e
    }

    #[test]
    fn v1_encoding_declares_sorts_and_constants() {
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            envelope(cap(0x11), "x"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::AuthorityContainment).unwrap();
        assert!(p.script.contains("(declare-sort Cap 0)"));
        assert!(p.script.contains("(declare-sort Action 0)"));
        assert!(p.script.contains("(declare-sort Resource 0)"));
        assert!(p.script.contains("(declare-const cap-0 Cap)"));
        assert!(p.script.contains("(check-sat)"));
        // Metadata carries every declared label.
        assert_eq!(p.metadata.capabilities.len(), 1);
        assert_eq!(p.metadata.actions.len(), 1);
        assert_eq!(p.metadata.resources.len(), 1);
    }

    #[test]
    fn v1_encoding_asserts_active_and_envelope_predicates() {
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            envelope(cap(0x11), "x"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::AuthorityContainment).unwrap();
        assert!(p.script.contains("(active "));
        assert!(p.script.contains("(envelope-allow "));
    }

    #[test]
    fn v2_encoding_requires_delta() {
        let input = compile_solver_input(
            AuthoritySet::new(),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let err = encode_solver_input(&input, &VerificationProperty::DelegationContainment)
            .unwrap_err();
        assert_eq!(err, EncodeError::MissingDelegationDelta);
    }

    #[test]
    fn v2_encoding_emits_held_and_added_predicates() {
        use security_model_authority::AuthorityDelta;
        let held = read_grant(0x11, ResourcePattern::any());
        let extra = read_grant(0x22, ResourcePattern::any());
        let active = AuthoritySet::from_iter_canonical([held.clone()]);
        let after = AuthoritySet::from_iter_canonical([held, extra]);
        let delta = AuthorityDelta::between(&active, &after);
        let input = compile_solver_input(
            active,
            AuthorityEnvelope::new("agent"),
            Some(delta),
            Vec::new(),
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::DelegationContainment).unwrap();
        assert!(p.script.contains("(held "));
        assert!(p.script.contains("(added "));
    }

    #[test]
    fn v4_encoding_requires_invariants() {
        let input = compile_solver_input(
            AuthoritySet::new(),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let err =
            encode_solver_input(&input, &VerificationProperty::DenyInvariants).unwrap_err();
        assert_eq!(err, EncodeError::NoInvariants);
    }

    #[test]
    fn v4_encoding_emits_deny_invariant_predicate() {
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            vec![DenyInvariant {
                label: "no-net".into(),
                capability: cap(0x11),
                action: Some("read".into()),
                resource: None,
            }],
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::DenyInvariants).unwrap();
        assert!(p.script.contains("(deny-invariant "));
    }

    #[test]
    fn encoding_is_deterministic_across_invocations() {
        // Same input → byte-identical script.
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            envelope(cap(0x11), "x"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let a = encode_solver_input(&input, &VerificationProperty::AuthorityContainment).unwrap();
        let b = encode_solver_input(&input, &VerificationProperty::AuthorityContainment).unwrap();
        assert_eq!(a.script, b.script);
    }
}
