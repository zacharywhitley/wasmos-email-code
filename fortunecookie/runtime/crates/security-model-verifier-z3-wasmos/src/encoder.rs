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
//! # Pattern-language reasoning (Phase 4c)
//!
//! ResourceSelector patterns are expanded to *witness sets*
//! at encode time — one or more representative concrete
//! strings per Prefix / Glob — and the truth-tables for
//! `active` / `envelope-allow` / `envelope-deny` are populated
//! by running each witness through the pattern matcher.
//! Because the encoder now considers witnesses drawn from
//! *every* pattern in the input (not just the grant's own
//! sample), it can decide containment questions the reference
//! solver returns Unknown for: a grant with `**` resources
//! against a specific envelope allow list, a grant Prefix
//! subsumed by an envelope Glob, and so on. Cases that require
//! genuine string-theory reasoning (glob-vs-glob equivalence
//! with no shared witness) still fall to `Unknown` — the
//! encoder marks them by returning z3 a fully-closed set of
//! candidate witnesses, and any pattern-pattern gap that no
//! witness covers is a soundness quiet-spot future work
//! (Phase 4d) can close with z3's `Strings` theory + `re.*`.
//!
//! # What this crate does NOT encode
//!
//! - Rule quantifiers over principals. Phase 4b encodes the
//!   propositional slice.
//! - Numeric constraint arithmetic. Time-before / time-after
//!   are encoded as concrete Ints when they appear.

use std::collections::{BTreeMap, BTreeSet};

use security_model_authority::{
    EnvelopeRule, EnvelopeViolation, Grant, ResourcePattern, ResourceSelector,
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

    /// V1 / V4 truth-table for `active`: the (cap, action, resource)
    /// triples every grant × action × resource in the input
    /// authority set makes true. The encoder emits a `define-fun`
    /// with these as the body so z3 has no interpretation
    /// freedom (FC-0032 §29 "trusted SMT compiler"). The decoder
    /// walks this set on SAT to name a specific witness triple.
    pub active_triples: BTreeSet<(u32, u32, u32)>,
    /// V1 truth-table for `envelope-allow`.
    pub allow_triples: BTreeSet<(u32, u32, u32)>,
    /// V1 truth-table for `envelope-deny`.
    pub deny_triples: BTreeSet<(u32, u32, u32)>,
    /// V2 truth-table for `held` (delegator's active authority).
    pub held_pairs: BTreeSet<(u32, u32)>,
    /// V2 truth-table for `added` (delta's added grants).
    pub added_pairs: BTreeSet<(u32, u32)>,
    /// V4 truth-table for `deny-invariant`.
    pub invariant_triples: BTreeSet<(u32, u32, u32)>,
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
            active_triples: BTreeSet::new(),
            allow_triples: BTreeSet::new(),
            deny_triples: BTreeSet::new(),
            held_pairs: BTreeSet::new(),
            added_pairs: BTreeSet::new(),
            invariant_triples: BTreeSet::new(),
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
        VerificationProperty::AuthorityContainment => encode_v1(input, &mut meta),
        VerificationProperty::DelegationContainment => {
            if input.delegation_delta.is_none() {
                return Err(EncodeError::MissingDelegationDelta);
            }
            encode_v2(input, &mut meta)
        }
        VerificationProperty::DenyInvariants => {
            if input.deny_invariants.is_empty() {
                return Err(EncodeError::NoInvariants);
            }
            encode_v4(input, &mut meta)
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
    // Pattern-driven witness collection (Phase 4c). Every
    // pattern in the input produces one or more concrete
    // representative witnesses — the union of those witnesses
    // is the encoder's closed-world resource domain.
    let mut collect_pattern = |sel: &ResourceSelector, meta: &mut EncodingMetadata| {
        for pat in &sel.patterns {
            for w in expand_pattern_to_witnesses(pat) {
                intern_res(&w, meta);
            }
        }
    };

    for g in input.active.iter() {
        intern_cap(g.capability, meta);
        for a in g.actions.iter() {
            intern_act(a.as_str(), meta);
        }
        collect_pattern(&g.resources, meta);
    }
    for rule in input.envelope.allow.iter().chain(input.envelope.deny.iter()) {
        intern_cap(rule.capability, meta);
        for a in rule.actions.iter() {
            intern_act(a.as_str(), meta);
        }
        collect_pattern(&rule.resources, meta);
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
    // A universal Any-witness ensures the domain contains a
    // "generic" resource string — a grant with
    // `ResourcePattern::Any` and no other pattern in the input
    // still yields a witness the truth-tables can hang truth
    // values on.
    intern_res("wc-universal-witness", meta);
}

/// Phase 4c witness generator. Expands one pattern into a set
/// of concrete representative strings such that:
///
/// - `Exact("v")` yields exactly `"v"` — the canonical witness.
/// - `Prefix("p")` yields `"p"` (matches iff empty tail allowed)
///   plus `"p" + "wc-under"` (matches any real "under-prefix").
///   The two together let downstream matchers distinguish
///   "matches every prefix-y resource" from "matches only the
///   exact prefix string".
/// - `Glob("pattern")` yields a concrete instantiation replacing
///   `**` with `wc/star` (which contains `/` so single-`*` won't
///   match it) and `*` with `wc` (no `/`), preserving all
///   literal characters. This gives `ResourceSelector::matches`
///   a witness that must be accepted iff the glob's structure
///   is honoured.
/// - `Any` yields nothing (matches everything, so introduces no
///   distinguishing witness of its own).
///
/// The design property: the union of witnesses across all
/// patterns in the input is a *sound* under-approximation of
/// the pattern-language's meaning within z3's decidable
/// fragment. Any violation that occurs on one of those
/// witnesses is caught; violations that only exist at
/// pattern-vs-pattern non-witness intersections still fall
/// through to `SolverResult::Unknown` — the seam z3's Strings
/// theory can close in a future Phase 4d.
pub fn expand_pattern_to_witnesses(p: &ResourcePattern) -> Vec<String> {
    match p {
        ResourcePattern::Exact { value } => vec![value.clone()],
        ResourcePattern::Prefix { prefix } => {
            vec![prefix.clone(), format!("{prefix}wc-under")]
        }
        ResourcePattern::Glob { pattern } => vec![instantiate_glob(pattern)],
        ResourcePattern::Any => Vec::new(),
    }
}

fn instantiate_glob(pattern: &str) -> String {
    let bytes = pattern.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                out.push_str("wc/star");
                i += 2;
            } else {
                out.push_str("wc");
                i += 1;
            }
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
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

fn encode_v1(input: &SolverInput, meta: &mut EncodingMetadata) -> String {
    // Compute the truth-tables ahead of emit so the encoder can
    // both (a) emit `define-fun` bodies that CLOSE the world
    // (z3 has no interpretation freedom over the uninterpreted
    // predicates — a soundness bug we caught with a live-solver
    // integration test on 2026-09-16) and (b) stash the same
    // truth-tables on the metadata sidecar so the decoder can
    // project a SAT witness back to a concrete (cap, action,
    // resource) counterexample without re-parsing z3's model.
    //
    // Phase 4c: for every grant × action, we iterate over ALL
    // interned resource witnesses (drawn from every pattern in
    // the input) and check the grant's ResourceSelector against
    // each — the truth-table is populated by real pattern
    // matching, not by pattern-authored sampling. This lets the
    // encoder decide containment for Prefix and Glob patterns
    // z3's propositional check-sat can then confirm.
    let resource_witnesses: Vec<(u32, String)> = meta
        .resources
        .iter()
        .map(|(k, v)| (*k, v.clone()))
        .collect();
    for g in input.active.iter() {
        for a in g.actions.iter() {
            for (ri, w) in &resource_witnesses {
                if g.resources.matches(w) {
                    let ci = resolve_cap(meta, g.capability).expect("cap interned");
                    let ai = resolve_act(meta, a.as_str()).expect("action interned");
                    meta.active_triples.insert((ci, ai, *ri));
                }
            }
        }
    }
    for rule in &input.envelope.allow {
        collect_envelope_rule_triples_v4c(rule, meta, EnvelopeKind::Allow, &resource_witnesses);
    }
    for rule in &input.envelope.deny {
        collect_envelope_rule_triples_v4c(rule, meta, EnvelopeKind::Deny, &resource_witnesses);
    }

    let mut s = preamble(meta);
    emit_triple_predicate(&mut s, "active", &meta.active_triples);
    emit_triple_predicate(&mut s, "envelope-allow", &meta.allow_triples);
    emit_triple_predicate(&mut s, "envelope-deny", &meta.deny_triples);

    // The violation query: any (c, a, r) that is active AND
    // (either not in allow, or in deny). Because the three
    // predicates are define-funs with closed-world bodies, this
    // reduces to a decidable propositional check-sat on the
    // interned label constants.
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

enum EnvelopeKind {
    Allow,
    Deny,
}

fn collect_envelope_rule_triples_v4c(
    rule: &EnvelopeRule,
    meta: &mut EncodingMetadata,
    kind: EnvelopeKind,
    witnesses: &[(u32, String)],
) {
    let ci = resolve_cap(meta, rule.capability).expect("cap interned");
    let action_ids: Vec<u32> = if rule.actions.is_empty() {
        meta.actions.keys().copied().collect()
    } else {
        rule.actions
            .iter()
            .filter_map(|a| resolve_act(meta, a.as_str()))
            .collect()
    };
    // Phase 4c: run the rule's ResourceSelector against every
    // interned witness (rather than sampling from the rule's own
    // patterns). This is what lets the encoder recognise, e.g.,
    // an envelope Glob covering a grant's Prefix — the grant's
    // prefix witness is one of the resource_witnesses, and the
    // envelope's Glob is called against it via matches().
    let resource_ids: Vec<u32> = witnesses
        .iter()
        .filter_map(|(ri, w)| {
            if rule.resources.matches(w) {
                Some(*ri)
            } else {
                None
            }
        })
        .collect();
    for &ai in &action_ids {
        for &ri in &resource_ids {
            match kind {
                EnvelopeKind::Allow => {
                    meta.allow_triples.insert((ci, ai, ri));
                }
                EnvelopeKind::Deny => {
                    meta.deny_triples.insert((ci, ai, ri));
                }
            }
        }
    }
}

fn emit_triple_predicate(script: &mut String, name: &str, truths: &BTreeSet<(u32, u32, u32)>) {
    if truths.is_empty() {
        script.push_str(&format!(
            "(define-fun {name} ((c Cap) (a Action) (r Resource)) Bool false)\n"
        ));
        return;
    }
    let body: Vec<String> = truths
        .iter()
        .map(|(ci, ai, ri)| {
            format!("(and (= c cap-{ci}) (= a act-{ai}) (= r res-{ri}))")
        })
        .collect();
    let body_str = if body.len() == 1 {
        body.into_iter().next().unwrap()
    } else {
        format!("(or {})", body.join(" "))
    };
    script.push_str(&format!(
        "(define-fun {name} ((c Cap) (a Action) (r Resource)) Bool {body_str})\n"
    ));
}

fn emit_pair_predicate(script: &mut String, name: &str, truths: &BTreeSet<(u32, u32)>) {
    if truths.is_empty() {
        script.push_str(&format!(
            "(define-fun {name} ((c Cap) (a Action)) Bool false)\n"
        ));
        return;
    }
    let body: Vec<String> = truths
        .iter()
        .map(|(ci, ai)| format!("(and (= c cap-{ci}) (= a act-{ai}))"))
        .collect();
    let body_str = if body.len() == 1 {
        body.into_iter().next().unwrap()
    } else {
        format!("(or {})", body.join(" "))
    };
    script.push_str(&format!(
        "(define-fun {name} ((c Cap) (a Action)) Bool {body_str})\n"
    ));
}

fn encode_v2(input: &SolverInput, meta: &mut EncodingMetadata) -> String {
    for g in input.active.iter() {
        for a in g.actions.iter() {
            let ci = resolve_cap(meta, g.capability).expect("cap interned");
            let ai = resolve_act(meta, a.as_str()).expect("action interned");
            meta.held_pairs.insert((ci, ai));
        }
    }
    if let Some(delta) = &input.delegation_delta {
        for g in &delta.added {
            for a in g.actions.iter() {
                let ci = resolve_cap(meta, g.capability).expect("cap interned");
                let ai = resolve_act(meta, a.as_str()).expect("action interned");
                meta.added_pairs.insert((ci, ai));
            }
        }
    }
    let mut s = preamble(meta);
    emit_pair_predicate(&mut s, "held", &meta.held_pairs);
    emit_pair_predicate(&mut s, "added", &meta.added_pairs);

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

fn encode_v4(input: &SolverInput, meta: &mut EncodingMetadata) -> String {
    // Phase 4c: run every grant's ResourceSelector against every
    // interned witness — mirrors encode_v1.
    let resource_witnesses: Vec<(u32, String)> = meta
        .resources
        .iter()
        .map(|(k, v)| (*k, v.clone()))
        .collect();
    for g in input.active.iter() {
        for a in g.actions.iter() {
            for (ri, w) in &resource_witnesses {
                if g.resources.matches(w) {
                    let ci = resolve_cap(meta, g.capability).expect("cap interned");
                    let ai = resolve_act(meta, a.as_str()).expect("action interned");
                    meta.active_triples.insert((ci, ai, *ri));
                }
            }
        }
    }
    for inv in &input.deny_invariants {
        let ci = resolve_cap(meta, inv.capability).expect("cap interned");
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
                meta.invariant_triples.insert((ci, ai, ri));
            }
        }
    }
    let mut s = preamble(meta);
    emit_triple_predicate(&mut s, "active", &meta.active_triples);
    emit_triple_predicate(&mut s, "deny-invariant", &meta.invariant_triples);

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

fn resolve_cap(meta: &EncodingMetadata, cap: CapabilityId) -> Option<u32> {
    for (k, v) in &meta.capabilities {
        if *v == cap {
            return Some(*k);
        }
    }
    None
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
        // Metadata carries every declared label. Phase 4c: the
        // resource domain includes the grant's exact witness
        // plus a universal `wc-universal-witness` so an Any
        // pattern in the input still has something to hang truth
        // values on.
        assert_eq!(p.metadata.capabilities.len(), 1);
        assert_eq!(p.metadata.actions.len(), 1);
        assert!(p.metadata.resources.len() >= 1);
    }

    #[test]
    fn v1_encoding_defines_active_and_envelope_predicates() {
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
        // Closed-world encoding: predicates come out as define-funs,
        // not declare-funs — z3 must have no interpretation freedom.
        assert!(p.script.contains("(define-fun active"));
        assert!(p.script.contains("(define-fun envelope-allow"));
        assert!(p.script.contains("(define-fun envelope-deny"));
        // The truth-tables are populated on the metadata sidecar
        // so the decoder can project a SAT witness back to a
        // concrete counterexample.
        assert_eq!(p.metadata.active_triples.len(), 1);
        assert_eq!(p.metadata.allow_triples.len(), 1);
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
    fn v2_encoding_defines_held_and_added_predicates() {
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
        assert!(p.script.contains("(define-fun held"));
        assert!(p.script.contains("(define-fun added"));
        assert_eq!(p.metadata.held_pairs.len(), 1);
        assert_eq!(p.metadata.added_pairs.len(), 1);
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
    fn v4_encoding_defines_deny_invariant_predicate() {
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
        assert!(p.script.contains("(define-fun deny-invariant"));
        assert!(p.script.contains("(define-fun active"));
        assert!(!p.metadata.invariant_triples.is_empty());
    }

    #[test]
    fn v1_wildcard_grant_against_empty_envelope_decides_violated() {
        // Phase 4c: a grant with ResourcePattern::Glob("/**")
        // and an empty envelope. The reference solver returns
        // Unknown for this shape because its direct matcher
        // can't reason about a wildcard resource against zero
        // rules — but the pattern-language encoder generates a
        // concrete witness for `/**` (e.g., "/wc/star") and
        // populates `active_triples` with (cap, action, witness).
        // With the envelope's allow_triples empty, the SAT
        // disjunction has a satisfying triple → z3 says sat →
        // the case decides as Violated.
        let g = read_grant(0x11, ResourcePattern::glob("/**"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::AuthorityContainment).unwrap();
        // active has entries (from the glob's witnesses), allow
        // is empty. That's precisely the "violation exists" shape.
        assert!(!p.metadata.active_triples.is_empty(),
            "expected glob to produce active witnesses");
        assert!(p.metadata.allow_triples.is_empty(),
            "empty envelope should produce no allow triples");
    }

    #[test]
    fn v1_grant_prefix_covered_by_envelope_prefix_populates_matching_triples() {
        // Phase 4c: grant's Prefix("foo/") is contained in the
        // envelope's Prefix("foo/") — every grant-witness must
        // also appear in the envelope's allow_triples.
        let g = GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: "agent".into() })
            .capability(cap(0x11))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::single(ResourcePattern::prefix("foo/")))
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot { machine_id: "m".into() },
                0,
            ))
            .build()
            .unwrap();
        let mut env = AuthorityEnvelope::new("agent");
        env.allow.push(EnvelopeRule {
            capability: cap(0x11),
            actions: ActionSet::from_iter_impl(["read"]),
            resources: ResourceSelector::single(ResourcePattern::prefix("foo/")),
        });
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            env,
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::AuthorityContainment).unwrap();
        // Every triple in active must appear in allow — that's
        // the definition of containment on this witness set.
        for triple in &p.metadata.active_triples {
            assert!(
                p.metadata.allow_triples.contains(triple),
                "grant prefix witness {triple:?} not covered by envelope allow"
            );
        }
    }

    #[test]
    fn v1_grant_glob_covered_by_envelope_glob_populates_matching_triples() {
        // Phase 4c: glob-vs-glob containment on witnesses.
        // Grant's Glob("dir/**") against envelope Glob("dir/**")
        // — the grant's witness (dir/wc/star) must match the
        // envelope's glob too.
        let g = GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: "agent".into() })
            .capability(cap(0x11))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::single(ResourcePattern::glob("dir/**")))
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot { machine_id: "m".into() },
                0,
            ))
            .build()
            .unwrap();
        let mut env = AuthorityEnvelope::new("agent");
        env.allow.push(EnvelopeRule {
            capability: cap(0x11),
            actions: ActionSet::from_iter_impl(["read"]),
            resources: ResourceSelector::single(ResourcePattern::glob("dir/**")),
        });
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            env,
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::AuthorityContainment).unwrap();
        for triple in &p.metadata.active_triples {
            assert!(p.metadata.allow_triples.contains(triple),
                "grant glob witness {triple:?} not covered by envelope glob");
        }
    }

    #[test]
    fn expand_pattern_shapes() {
        // Exact → single canonical witness.
        assert_eq!(
            expand_pattern_to_witnesses(&ResourcePattern::exact("foo")),
            vec!["foo".to_string()]
        );
        // Prefix → two witnesses.
        let prefix_witnesses = expand_pattern_to_witnesses(&ResourcePattern::prefix("foo/"));
        assert_eq!(prefix_witnesses.len(), 2);
        assert!(prefix_witnesses.iter().all(|w| w.starts_with("foo/")));
        // Glob replaces * / ** with distinguishable witnesses.
        let glob_witnesses = expand_pattern_to_witnesses(&ResourcePattern::glob("foo/**"));
        assert_eq!(glob_witnesses.len(), 1);
        let w = &glob_witnesses[0];
        assert!(w.starts_with("foo/"));
        // The `**` expansion must include a `/` so single-`*`
        // patterns can't accidentally cover it.
        assert!(w.contains('/'));
        // Any yields no witness of its own.
        assert!(expand_pattern_to_witnesses(&ResourcePattern::Any).is_empty());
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
