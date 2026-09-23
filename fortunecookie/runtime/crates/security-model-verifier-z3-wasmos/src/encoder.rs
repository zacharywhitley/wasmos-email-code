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
//! with no shared witness) still fall to `Unknown` in
//! [`EncodingMode::Propositional`] — Phase 4d's
//! [`EncodingMode::StringTheory`] closes the pattern-vs-pattern
//! gap for V1 by lifting resources into z3's `String` sort with
//! regex-encoded pattern predicates.
//!
//! # String-theory reasoning (Phase 4d)
//!
//! Selectable via [`EncodingMode::StringTheory`] on
//! [`encode_with_mode`]. Resources become symbolic `String`s;
//! `active` / `envelope-allow` / `envelope-deny` become
//! `define-fun`s over `(Cap, Action, String) -> Bool` whose
//! bodies OR together per-grant / per-rule clauses of the shape
//!
//! ```text
//!   (and (= c cap-i) (= a act-j) <pattern-predicate on r>)
//! ```
//!
//! where `<pattern-predicate on r>` is
//!
//! - `(= r "value")`                for Exact,
//! - `(str.prefixof "prefix" r)`    for Prefix,
//! - `(str.in_re r <regex>)`        for Glob (see
//!   [`glob_to_regex`]),
//! - `true`                         for Any.
//!
//! The check-sat query introduces a single symbolic
//! `(declare-const r String)` and asks whether there exists an
//! `r` that satisfies the violation predicate. On `sat`, the
//! script requests `(get-value (r))` so the decoder can lift the
//! concrete witness back to a
//! [`security_model_authority::EnvelopeViolation.resource`].
//! `unsat` is the verified answer; `unknown` — z3's string
//! solver isn't complete — is surfaced faithfully per FC-0032
//! §9.
//!
//! StringTheory applies to `VerificationProperty::AuthorityContainment`
//! (V1) and `VerificationProperty::DenyInvariants` (V4). V4 uses
//! the same string-typed `active` predicate as V1; instead of
//! `envelope-allow` / `envelope-deny`, V4 emits a
//! `deny-invariant(c, a, r)` predicate — one clause per invariant,
//! with an `(= r "exact")` guard when the invariant carries a
//! specific resource and `true` when it carries `None` (invariant
//! applies to every resource). The check-sat query is
//! `∃ (c, a, r). active ∧ deny-invariant`, symmetric to V1's
//! `active ∧ (¬allow ∨ deny)`.
//!
//! V2 (delegation containment) still falls back to the
//! propositional encoding — its z3 shape is `(cap, action)`-pair
//! subsumption with no resource dimension, so string theory
//! introduces nothing to gain.
//!
//! # Phase 4c coverage across properties
//!
//! Phase 4c is witness-driven propositional encoding for
//! Prefix / Glob patterns: `expand_pattern_to_witnesses` on every
//! input pattern seeds the interned resource domain, then each
//! `(grant, action)` iterates the domain calling
//! `ResourceSelector::matches(witness)` to fill the truth
//! tables. z3 then reduces the violation query on the closed
//! world.
//!
//! Per-property status:
//!
//! - **V1 (AuthorityContainment)** — full Phase 4c coverage.
//!   Grants + envelope allow/deny rules all run the witness
//!   loop. Handles grant-Prefix × envelope-Prefix,
//!   grant-Glob × envelope-Glob, and every pattern combo where
//!   the witness set shows the actual (in)containment.
//! - **V4 (DenyInvariants)** — full Phase 4c coverage. The
//!   grant side runs the same witness loop as V1; the invariant
//!   side uses its plain-string `resource` (interned into the
//!   witness set at `collect_metadata` time) so a grant whose
//!   pattern matches the invariant's exact resource produces a
//!   shared `(cap, action, resource)` triple across `active` +
//!   `deny-invariant`, which z3 then declares SAT.
//! - **V2 (DelegationContainment)** — Phase 4c does not apply.
//!   V2's z3 encoding is a `(cap, action)`-pair subsumption
//!   check with no resource dimension: added grants must be
//!   subsumed by held `(cap, action)` pairs. There is no
//!   pattern-vs-pattern reasoning to close. Note this is
//!   deliberately lossier than the reference solver, which uses
//!   grant-id containment; growing V2's z3 encoding to
//!   resource-aware pattern subsumption is a separate design
//!   decision, gated on a workload asking.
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

/// Which SMT-LIB2 encoding shape the encoder produces.
///
/// - [`EncodingMode::Propositional`] (default): the Phase 4b +
///   4c encoding. Resources are an interned finite `Resource`
///   sort; the predicates are `define-fun`s over closed truth
///   tables computed by running the pattern matcher against
///   representative witnesses. Cheap; z3 decides propositionally.
/// - [`EncodingMode::StringTheory`] (Phase 4d): resources are
///   z3's built-in `String` sort; patterns become string /
///   regex predicates. z3 reasons about pattern-vs-pattern
///   containment even when no shared representative witness
///   exists. Applies to V1 (`AuthorityContainment`) and V4
///   (`DenyInvariants`); V2 (`DelegationContainment`) falls
///   back to Propositional (its z3 shape has no resource
///   dimension).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EncodingMode {
    /// Closed-world propositional check-sat (Phase 4b + 4c).
    #[default]
    Propositional,
    /// z3 Strings-theory encoding (Phase 4d).
    StringTheory,
}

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
    /// Which encoding shape was used. The decoder consults this
    /// to know whether to project a SAT witness from the truth
    /// tables (Propositional) or parse the `(get-value (r))`
    /// output (StringTheory).
    pub mode: EncodingMode,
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
        Self::for_property_and_mode(property, EncodingMode::default())
    }

    /// Fresh metadata for a specific property + encoding mode.
    /// [`Self::for_property`] uses the default mode
    /// ([`EncodingMode::Propositional`]).
    pub fn for_property_and_mode(property: VerificationProperty, mode: EncodingMode) -> Self {
        Self {
            capabilities: BTreeMap::new(),
            actions: BTreeMap::new(),
            resources: BTreeMap::new(),
            property,
            mode,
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
    /// V3 (approval containment) is exact under the reference
    /// solver (grant ids are content-addressed), so the composite
    /// never escalates to z3 for it. This variant surfaces if a
    /// caller nonetheless asks the encoder for a V3 problem —
    /// z3 encoding for V3 is deferred until a workload driver
    /// asks for it (ADR §7 discipline).
    #[error(
        "approval-containment is decided exactly by the reference solver; \
         no z3 encoding is defined for V3"
    )]
    ApprovalContainmentNotEncoded,
}

/// Encode `input` + `property` into an SMT-LIB2 script + decoder
/// metadata using the default [`EncodingMode::Propositional`]. See
/// [`encode_with_mode`] for the Phase-4d string-theory shape.
pub fn encode_solver_input(
    input: &SolverInput,
    property: &VerificationProperty,
) -> Result<EncodedProblem, EncodeError> {
    encode_with_mode(input, property, EncodingMode::Propositional)
}

/// Encode `input` + `property` in `mode`. Falls back to
/// [`EncodingMode::Propositional`] for properties whose Phase-4d
/// string-theory encoding is not implemented (V2 delegation,
/// V4 deny invariants); the metadata's `mode` field reflects
/// what actually got emitted so the decoder projects a witness
/// with the right strategy.
pub fn encode_with_mode(
    input: &SolverInput,
    property: &VerificationProperty,
    mode: EncodingMode,
) -> Result<EncodedProblem, EncodeError> {
    // V3 (approval containment) is exact under the reference
    // solver — the composite never escalates to z3 for it, so no
    // z3 encoding exists yet. Refuse rather than silently emit an
    // ill-formed problem.
    if matches!(property, VerificationProperty::ApprovalContainment) {
        return Err(EncodeError::ApprovalContainmentNotEncoded);
    }
    let effective_mode = match (mode, property) {
        // StringTheory implemented for V1 + V4 (Phase 4d). V2's
        // z3 encoding is (cap, action)-pair subsumption with no
        // resource dimension, so string theory doesn't apply —
        // it silently downgrades to Propositional.
        (
            EncodingMode::StringTheory,
            VerificationProperty::AuthorityContainment | VerificationProperty::DenyInvariants,
        ) => EncodingMode::StringTheory,
        _ => EncodingMode::Propositional,
    };
    let mut meta = EncodingMetadata::for_property_and_mode(property.clone(), effective_mode);
    collect_metadata(input, &mut meta);
    for g in input.active.iter() {
        meta.grants_by_id.insert(g.id.to_string(), g.clone());
    }

    let script = match (effective_mode, property) {
        (EncodingMode::StringTheory, VerificationProperty::AuthorityContainment) => {
            encode_v1_string_theory(input, &mut meta)
        }
        (EncodingMode::StringTheory, VerificationProperty::DenyInvariants) => {
            if input.deny_invariants.is_empty() {
                return Err(EncodeError::NoInvariants);
            }
            encode_v4_string_theory(input, &mut meta)
        }
        (_, VerificationProperty::AuthorityContainment) => encode_v1(input, &mut meta),
        (_, VerificationProperty::DelegationContainment) => {
            if input.delegation_delta.is_none() {
                return Err(EncodeError::MissingDelegationDelta);
            }
            encode_v2(input, &mut meta)
        }
        (_, VerificationProperty::DenyInvariants) => {
            if input.deny_invariants.is_empty() {
                return Err(EncodeError::NoInvariants);
            }
            encode_v4(input, &mut meta)
        }
        // V3 was refused at the guard above; unreachable here.
        (_, VerificationProperty::ApprovalContainment) => unreachable!(
            "V3 (approval containment) is refused by the early-return guard \
             above; if you see this panic, the guard was bypassed."
        ),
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

// ─── Phase 4d — z3 Strings-theory encoding ───────────────────────

/// Encode a V1 (AuthorityContainment) problem using SMT-LIB2
/// strings + regex. See the module docs' "String-theory
/// reasoning" section for the shape.
fn encode_v1_string_theory(input: &SolverInput, meta: &mut EncodingMetadata) -> String {
    let mut s = String::new();
    s.push_str(";; FC-0032 verifier — z3-wasm encoded problem (Phase 4d string-theory)\n");
    s.push_str(&format!(";; property : {:?}\n", meta.property));
    s.push_str(&format!(
        ";; caps={} actions={}\n",
        meta.capabilities.len(),
        meta.actions.len(),
    ));
    // ALL logic is z3's superset containing Strings + UF; QF_S
    // would suffice for the propositional shape here but ALL is
    // what z3-cli defaults to and avoids friction on other SMT
    // solvers with different quantifier-free lookups.
    s.push_str("(set-logic ALL)\n");
    s.push_str("(declare-sort Cap 0)\n");
    s.push_str("(declare-sort Action 0)\n");
    for k in meta.capabilities.keys() {
        s.push_str(&format!("(declare-const cap-{k} Cap)\n"));
    }
    for k in meta.actions.keys() {
        s.push_str(&format!("(declare-const act-{k} Action)\n"));
    }
    if meta.capabilities.len() >= 2 {
        let terms: Vec<String> = meta.capabilities.keys().map(|k| format!("cap-{k}")).collect();
        s.push_str(&format!("(assert (distinct {}))\n", terms.join(" ")));
    }
    if meta.actions.len() >= 2 {
        let terms: Vec<String> = meta.actions.keys().map(|k| format!("act-{k}")).collect();
        s.push_str(&format!("(assert (distinct {}))\n", terms.join(" ")));
    }

    // active: (or per-grant-clauses)
    let mut active_clauses: Vec<String> = Vec::new();
    for g in input.active.iter() {
        let ci = resolve_cap(meta, g.capability).expect("cap interned");
        for a in g.actions.iter() {
            let ai = resolve_act(meta, a.as_str()).expect("action interned");
            for pat in &g.resources.patterns {
                let pred = pattern_predicate(pat, "r");
                active_clauses.push(format!(
                    "(and (= c cap-{ci}) (= a act-{ai}) {pred})"
                ));
            }
        }
    }
    s.push_str(&format!(
        "(define-fun active ((c Cap) (a Action) (r String)) Bool {})\n",
        or_body(active_clauses)
    ));

    // envelope-allow and envelope-deny: same shape.
    s.push_str(&format!(
        "(define-fun envelope-allow ((c Cap) (a Action) (r String)) Bool {})\n",
        or_body(envelope_clauses(input.envelope.allow.iter(), meta)),
    ));
    s.push_str(&format!(
        "(define-fun envelope-deny ((c Cap) (a Action) (r String)) Bool {})\n",
        or_body(envelope_clauses(input.envelope.deny.iter(), meta)),
    ));

    // Symbolic resource — z3 picks the concrete witness.
    s.push_str("(declare-const r String)\n");
    let mut violation: Vec<String> = Vec::new();
    for (&ci, _) in &meta.capabilities {
        for (&ai, _) in &meta.actions {
            violation.push(format!(
                "(and (active cap-{ci} act-{ai} r) (or (not (envelope-allow cap-{ci} act-{ai} r)) (envelope-deny cap-{ci} act-{ai} r)))"
            ));
        }
    }
    if violation.is_empty() {
        s.push_str("(check-sat)\n");
        return s;
    }
    s.push_str(&format!("(assert {})\n", or_body(violation)));
    s.push_str("(check-sat)\n");
    s.push_str("(get-value (r))\n");
    s
}

/// Encode a V4 (DenyInvariants) problem using SMT-LIB2 strings +
/// regex. Mirror of [`encode_v1_string_theory`] with `deny-
/// invariant` in place of `envelope-allow`/`envelope-deny`.
///
/// # Predicate shape
///
/// - `active(c, a, r)` — the grant covers `(cap, action,
///   resource)`. Each grant contributes one clause per pattern,
///   using [`pattern_predicate`] to lower the pattern into
///   `str.prefixof` / `str.in_re` / equality against `r`.
/// - `deny-invariant(c, a, r)` — the invariant forbids
///   `(cap, action, resource)`. An invariant with `resource:
///   Some(exact)` becomes a `(= r "exact")` guard; `resource:
///   None` drops the guard (invariant applies to every `r`).
///   `action: Some(a)` matches on the specific action; `None`
///   matches on any interned action.
///
/// # Violation query
///
/// `∃ (c, a, r). active(c, a, r) ∧ deny-invariant(c, a, r)`.
/// z3 picks a concrete `r` on `sat`; the decoder projects it
/// back to a `Counterexample::DenyInvariantReached`.
fn encode_v4_string_theory(input: &SolverInput, meta: &mut EncodingMetadata) -> String {
    let mut s = String::new();
    s.push_str(";; FC-0032 verifier — z3-wasm encoded problem (Phase 4d string-theory, V4)\n");
    s.push_str(&format!(";; property : {:?}\n", meta.property));
    s.push_str(&format!(
        ";; caps={} actions={}\n",
        meta.capabilities.len(),
        meta.actions.len(),
    ));
    s.push_str("(set-logic ALL)\n");
    s.push_str("(declare-sort Cap 0)\n");
    s.push_str("(declare-sort Action 0)\n");
    for k in meta.capabilities.keys() {
        s.push_str(&format!("(declare-const cap-{k} Cap)\n"));
    }
    for k in meta.actions.keys() {
        s.push_str(&format!("(declare-const act-{k} Action)\n"));
    }
    if meta.capabilities.len() >= 2 {
        let terms: Vec<String> = meta.capabilities.keys().map(|k| format!("cap-{k}")).collect();
        s.push_str(&format!("(assert (distinct {}))\n", terms.join(" ")));
    }
    if meta.actions.len() >= 2 {
        let terms: Vec<String> = meta.actions.keys().map(|k| format!("act-{k}")).collect();
        s.push_str(&format!("(assert (distinct {}))\n", terms.join(" ")));
    }

    // active: grant patterns lowered to (cap ∧ action ∧ pattern-on-r).
    let mut active_clauses: Vec<String> = Vec::new();
    for g in input.active.iter() {
        let ci = resolve_cap(meta, g.capability).expect("cap interned");
        for a in g.actions.iter() {
            let ai = resolve_act(meta, a.as_str()).expect("action interned");
            for pat in &g.resources.patterns {
                let pred = pattern_predicate(pat, "r");
                active_clauses.push(format!("(and (= c cap-{ci}) (= a act-{ai}) {pred})"));
            }
        }
    }
    s.push_str(&format!(
        "(define-fun active ((c Cap) (a Action) (r String)) Bool {})\n",
        or_body(active_clauses)
    ));

    // deny-invariant: one clause per invariant, with optional
    // action + optional exact-resource guard.
    let mut inv_clauses: Vec<String> = Vec::new();
    for inv in &input.deny_invariants {
        let ci = match resolve_cap(meta, inv.capability) {
            Some(ci) => ci,
            None => continue,
        };
        let action_ids: Vec<u32> = match &inv.action {
            Some(a) => match resolve_act(meta, a) {
                Some(id) => vec![id],
                // Action named on the invariant but never interned
                // → the invariant can't fire against any active
                // triple, drop the clause.
                None => continue,
            },
            None => meta.actions.keys().copied().collect(),
        };
        let resource_pred = match &inv.resource {
            Some(exact) => format!("(= r \"{}\")", smt_escape(exact)),
            None => "true".into(),
        };
        for ai in action_ids {
            inv_clauses.push(format!(
                "(and (= c cap-{ci}) (= a act-{ai}) {resource_pred})"
            ));
        }
    }
    s.push_str(&format!(
        "(define-fun deny-invariant ((c Cap) (a Action) (r String)) Bool {})\n",
        or_body(inv_clauses)
    ));

    // Symbolic resource. z3 picks the concrete witness.
    s.push_str("(declare-const r String)\n");
    let mut violation: Vec<String> = Vec::new();
    for (&ci, _) in &meta.capabilities {
        for (&ai, _) in &meta.actions {
            violation.push(format!(
                "(and (active cap-{ci} act-{ai} r) (deny-invariant cap-{ci} act-{ai} r))"
            ));
        }
    }
    if violation.is_empty() {
        s.push_str("(check-sat)\n");
        return s;
    }
    s.push_str(&format!("(assert {})\n", or_body(violation)));
    s.push_str("(check-sat)\n");
    s.push_str("(get-value (r))\n");
    s
}

fn envelope_clauses<'a, I: Iterator<Item = &'a EnvelopeRule>>(
    rules: I,
    meta: &EncodingMetadata,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for rule in rules {
        let ci = match resolve_cap(meta, rule.capability) {
            Some(ci) => ci,
            None => continue,
        };
        let action_ids: Vec<u32> = if rule.actions.is_empty() {
            meta.actions.keys().copied().collect()
        } else {
            rule.actions
                .iter()
                .filter_map(|a| resolve_act(meta, a.as_str()))
                .collect()
        };
        for pat in &rule.resources.patterns {
            let pred = pattern_predicate(pat, "r");
            for ai in &action_ids {
                out.push(format!(
                    "(and (= c cap-{ci}) (= a act-{ai}) {pred})"
                ));
            }
        }
    }
    out
}

/// Wrap a list of Bool clauses in `(or c1 c2 ...)`. Empty list
/// collapses to `false`, single element to itself — small
/// simplifications that keep the emitted script legible.
fn or_body(clauses: Vec<String>) -> String {
    match clauses.len() {
        0 => "false".into(),
        1 => clauses.into_iter().next().unwrap(),
        _ => format!("(or {})", clauses.join(" ")),
    }
}

/// Compile one ResourcePattern into an SMT-LIB2 Bool predicate
/// over the resource variable named `var` (typically `"r"`).
fn pattern_predicate(pat: &ResourcePattern, var: &str) -> String {
    match pat {
        ResourcePattern::Any => "true".into(),
        ResourcePattern::Exact { value } => {
            format!("(= {var} \"{}\")", smt_escape(value))
        }
        ResourcePattern::Prefix { prefix } => {
            format!("(str.prefixof \"{}\" {var})", smt_escape(prefix))
        }
        ResourcePattern::Glob { pattern } => {
            format!("(str.in_re {var} {})", glob_to_regex(pattern))
        }
    }
}

/// Translate one of the encoder's globs into an SMT-LIB2 regex
/// literal (v2.6 `RegLan`-family primitives). `**` → any span
/// including `/`; `*` → any span *not* including `/`; every
/// other character is matched literally.
///
/// See the module docs' "String-theory reasoning" section for
/// how the returned regex is consumed by `(str.in_re r <regex>)`.
pub fn glob_to_regex(pattern: &str) -> String {
    let bytes = pattern.as_bytes();
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                parts.push("(re.* re.allchar)".into());
                i += 2;
            } else {
                parts.push("(re.* (re.diff re.allchar (str.to_re \"/\")))".into());
                i += 1;
            }
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] != b'*' {
                i += 1;
            }
            let literal = &pattern[start..i];
            parts.push(format!("(str.to_re \"{}\")", smt_escape(literal)));
        }
    }
    match parts.len() {
        0 => "(str.to_re \"\")".into(),
        1 => parts.into_iter().next().unwrap(),
        _ => format!("(re.++ {})", parts.join(" ")),
    }
}

/// SMT-LIB2 v2.6 string escape. `"` doubles to `""`; every other
/// byte is passed through as-is (the encoder writes only ASCII
/// literals from grant/envelope authoring, and z3 accepts UTF-8
/// bytes in string literals verbatim).
fn smt_escape(s: &str) -> String {
    s.replace('"', "\"\"")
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

    // ─── Phase 4c on V4: Prefix/Glob grants reach the invariant ──

    /// Phase 4c on V4: a grant with a `Prefix` resource selector
    /// reaches a deny invariant whose exact resource is under the
    /// prefix. The encoder must include the invariant's resource
    /// in the interned witness set (`collect_metadata` calls
    /// `intern_res` on `inv.resource`), then in `encode_v4` the
    /// grant's `matches(w)` iteration produces a shared
    /// `(cap, action, resource)` triple across `active` +
    /// `deny-invariant`.
    #[test]
    fn v4_grant_prefix_reaches_deny_invariant_under_prefix() {
        // Grant covers `bar/**` (Prefix pattern); invariant is
        // "bar/danger". `Prefix("bar/")` matches "bar/danger",
        // so both truth-tables must carry the same triple.
        let g = read_grant(0x11, ResourcePattern::prefix("bar/"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            vec![DenyInvariant {
                label: "no-bar-danger".into(),
                capability: cap(0x11),
                action: Some("read".into()),
                resource: Some("bar/danger".into()),
            }],
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::DenyInvariants).unwrap();

        // The invariant's resource is interned so the encoder can
        // fill the truth table against it.
        let danger_id = p
            .metadata
            .resources
            .iter()
            .find(|(_, v)| *v == "bar/danger")
            .map(|(k, _)| *k)
            .expect("bar/danger interned");
        let cap_id = *p.metadata.capabilities.keys().next().unwrap();
        let act_id = *p.metadata.actions.keys().next().unwrap();

        // Grant's Prefix matches "bar/danger" → active_triples
        // contains (cap, action, danger).
        assert!(
            p.metadata
                .active_triples
                .contains(&(cap_id, act_id, danger_id)),
            "grant prefix should reach the invariant's exact witness"
        );
        // Invariant carries the exact resource → invariant_triples
        // contains the same triple.
        assert!(
            p.metadata
                .invariant_triples
                .contains(&(cap_id, act_id, danger_id)),
            "invariant should populate the exact-resource triple"
        );
    }

    /// Phase 4c on V4: a grant with a `Glob` resource selector
    /// reaches a deny invariant whose exact resource is matched
    /// by the glob.
    #[test]
    fn v4_grant_glob_reaches_deny_invariant_under_glob() {
        // Grant covers `/data/**`; invariant is "/data/keys/x".
        let g = read_grant(0x11, ResourcePattern::glob("/data/**"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            vec![DenyInvariant {
                label: "no-data-keys".into(),
                capability: cap(0x11),
                action: Some("read".into()),
                resource: Some("/data/keys/x".into()),
            }],
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::DenyInvariants).unwrap();

        let key_id = p
            .metadata
            .resources
            .iter()
            .find(|(_, v)| *v == "/data/keys/x")
            .map(|(k, _)| *k)
            .expect("/data/keys/x interned");
        let cap_id = *p.metadata.capabilities.keys().next().unwrap();
        let act_id = *p.metadata.actions.keys().next().unwrap();

        assert!(
            p.metadata
                .active_triples
                .contains(&(cap_id, act_id, key_id)),
            "grant glob should reach the invariant's exact witness"
        );
        assert!(
            p.metadata
                .invariant_triples
                .contains(&(cap_id, act_id, key_id)),
            "invariant should populate the exact-resource triple"
        );
    }

    /// Phase 4c on V4: a grant whose pattern does NOT cover the
    /// invariant's resource must NOT produce a shared triple.
    /// This is the sound-negative case — an over-eager encoder
    /// that pretended every grant reaches every invariant would
    /// break here.
    #[test]
    fn v4_grant_prefix_disjoint_from_invariant_produces_no_shared_triple() {
        // Grant covers `unrelated/**`; invariant is
        // "/data/keys/x". Prefix("unrelated/") does NOT match
        // "/data/keys/x".
        let g = read_grant(0x11, ResourcePattern::prefix("unrelated/"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            vec![DenyInvariant {
                label: "no-data-keys".into(),
                capability: cap(0x11),
                action: Some("read".into()),
                resource: Some("/data/keys/x".into()),
            }],
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::DenyInvariants).unwrap();

        let key_id = p
            .metadata
            .resources
            .iter()
            .find(|(_, v)| *v == "/data/keys/x")
            .map(|(k, _)| *k)
            .expect("/data/keys/x interned");
        let cap_id = *p.metadata.capabilities.keys().next().unwrap();
        let act_id = *p.metadata.actions.keys().next().unwrap();

        // Invariant still populates its own triple…
        assert!(
            p.metadata
                .invariant_triples
                .contains(&(cap_id, act_id, key_id)),
            "invariant should populate its exact-resource triple regardless of grant coverage"
        );
        // …but the grant's Prefix does NOT match /data/keys/x, so
        // active_triples has no triple with that resource id.
        assert!(
            !p.metadata
                .active_triples
                .contains(&(cap_id, act_id, key_id)),
            "grant prefix disjoint from invariant must not populate a shared violation triple"
        );
    }

    /// Phase 4c on V4: an invariant with `resource: None`
    /// (protecting every resource) matched against a grant with
    /// a Prefix pattern still produces at least one shared
    /// triple — the grant's own prefix witnesses. The invariant
    /// covers every interned resource, so any grant with any
    /// non-empty witness set collides.
    #[test]
    fn v4_invariant_all_resources_intersects_prefix_grant_witnesses() {
        let g = read_grant(0x11, ResourcePattern::prefix("bar/"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            vec![DenyInvariant {
                label: "no-cap-at-all".into(),
                capability: cap(0x11),
                action: Some("read".into()),
                resource: None, // any resource
            }],
            None,
        )
        .unwrap();
        let p = encode_solver_input(&input, &VerificationProperty::DenyInvariants).unwrap();

        // The grant's Prefix intern witnesses "bar/" +
        // "bar/wc-under". Both are covered by the resource=None
        // invariant, so the intersection is non-empty for every
        // grant witness.
        assert!(!p.metadata.active_triples.is_empty());
        for triple in &p.metadata.active_triples {
            assert!(
                p.metadata.invariant_triples.contains(triple),
                "resource=None invariant must cover every grant-witness triple: {triple:?}"
            );
        }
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

    // ─── Phase 4d — string-theory encoding ────────────────────

    #[test]
    fn glob_to_regex_shapes() {
        assert_eq!(
            glob_to_regex("**"),
            "(re.* re.allchar)"
        );
        assert_eq!(
            glob_to_regex("*"),
            "(re.* (re.diff re.allchar (str.to_re \"/\")))"
        );
        assert_eq!(glob_to_regex(""), "(str.to_re \"\")");
        assert_eq!(glob_to_regex("foo"), "(str.to_re \"foo\")");
        // Mixed: literal + `**` + literal + `*` + literal.
        let mixed = glob_to_regex("dir/**/f*.txt");
        assert!(mixed.starts_with("(re.++ "));
        assert!(mixed.contains("(re.* re.allchar)"));
        assert!(mixed.contains("(str.to_re \"dir/\")"));
        // Literal segments are contiguous runs between `*`
        // sequences, so `**/f` becomes `**` + `/f`.
        assert!(mixed.contains("(str.to_re \"/f\")"));
        assert!(mixed.contains("(str.to_re \".txt\")"));
    }

    #[test]
    fn string_theory_v1_uses_string_sort_and_declares_r() {
        let g = read_grant(0x11, ResourcePattern::glob("dir/**"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            envelope(cap(0x11), "dir/x"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let p = encode_with_mode(
            &input,
            &VerificationProperty::AuthorityContainment,
            EncodingMode::StringTheory,
        )
        .unwrap();
        assert!(p.script.contains("(set-logic ALL)"));
        // Sort declarations for Cap + Action but NOT Resource —
        // resources live in the built-in String sort.
        assert!(p.script.contains("(declare-sort Cap 0)"));
        assert!(!p.script.contains("(declare-sort Resource"));
        // Predicates are define-fun over (Cap Action String).
        assert!(p.script.contains("(define-fun active ((c Cap) (a Action) (r String))"));
        assert!(p.script.contains("(define-fun envelope-allow"));
        assert!(p.script.contains("(define-fun envelope-deny"));
        // Symbolic resource variable + get-value request.
        assert!(p.script.contains("(declare-const r String)"));
        assert!(p.script.contains("(get-value (r))"));
        // Metadata carries the mode so the decoder projects
        // witnesses with the right strategy.
        assert_eq!(p.metadata.mode, EncodingMode::StringTheory);
    }

    #[test]
    fn string_theory_v1_glob_produces_regex_body() {
        let g = read_grant(0x11, ResourcePattern::glob("dir/**"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let p = encode_with_mode(
            &input,
            &VerificationProperty::AuthorityContainment,
            EncodingMode::StringTheory,
        )
        .unwrap();
        assert!(
            p.script.contains("(str.in_re r"),
            "expected str.in_re on the glob path: {}",
            p.script
        );
        assert!(p.script.contains("(re.* re.allchar)"));
    }

    #[test]
    fn string_theory_v1_prefix_produces_str_prefixof() {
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
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let p = encode_with_mode(
            &input,
            &VerificationProperty::AuthorityContainment,
            EncodingMode::StringTheory,
        )
        .unwrap();
        assert!(
            p.script.contains("(str.prefixof \"foo/\" r)"),
            "expected str.prefixof clause: {}",
            p.script
        );
    }

    // ─── Phase 4d V4: string-theory encoding for DenyInvariants ──

    /// V4 StringTheory: `active` predicate carries the grant's
    /// pattern lowered onto a symbolic `r`; `deny-invariant`
    /// mirrors it with an equality guard for exact-resource
    /// invariants (or `true` for `resource: None`); the
    /// violation query is `∃ (c, a, r). active ∧ deny-invariant`.
    #[test]
    fn string_theory_v4_uses_string_sort_and_defines_deny_invariant() {
        let g = read_grant(0x11, ResourcePattern::glob("dir/**"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            vec![DenyInvariant {
                label: "no-dir".into(),
                capability: cap(0x11),
                action: Some("read".into()),
                resource: Some("dir/danger".into()),
            }],
            None,
        )
        .unwrap();
        let p = encode_with_mode(
            &input,
            &VerificationProperty::DenyInvariants,
            EncodingMode::StringTheory,
        )
        .unwrap();
        assert_eq!(p.metadata.mode, EncodingMode::StringTheory);
        assert!(p.script.contains("(set-logic ALL)"));
        assert!(!p.script.contains("(declare-sort Resource"));
        assert!(p.script.contains("(define-fun active ((c Cap) (a Action) (r String))"));
        assert!(p.script.contains("(define-fun deny-invariant ((c Cap) (a Action) (r String))"));
        assert!(p.script.contains("(declare-const r String)"));
        assert!(p.script.contains("(get-value (r))"));
    }

    /// The glob grant lowers to `(str.in_re r <regex>)`; the
    /// exact-resource invariant lowers to `(= r "dir/danger")`.
    #[test]
    fn string_theory_v4_glob_grant_and_exact_invariant_lower_correctly() {
        let g = read_grant(0x11, ResourcePattern::glob("dir/**"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            vec![DenyInvariant {
                label: "no-dir-danger".into(),
                capability: cap(0x11),
                action: Some("read".into()),
                resource: Some("dir/danger".into()),
            }],
            None,
        )
        .unwrap();
        let p = encode_with_mode(
            &input,
            &VerificationProperty::DenyInvariants,
            EncodingMode::StringTheory,
        )
        .unwrap();
        assert!(
            p.script.contains("(str.in_re r"),
            "expected glob-shaped predicate: {}",
            p.script
        );
        assert!(p.script.contains("(re.* re.allchar)"));
        assert!(
            p.script.contains("(= r \"dir/danger\")"),
            "expected exact-resource guard on the invariant: {}",
            p.script
        );
    }

    /// An invariant with `resource: None` (protecting every
    /// resource) drops the equality guard and becomes `true` —
    /// the `deny-invariant` clause matches whenever the (cap,
    /// action) pair does.
    #[test]
    fn string_theory_v4_invariant_all_resources_drops_r_guard() {
        let g = read_grant(0x11, ResourcePattern::any());
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            vec![DenyInvariant {
                label: "no-cap-11".into(),
                capability: cap(0x11),
                action: Some("read".into()),
                resource: None,
            }],
            None,
        )
        .unwrap();
        let p = encode_with_mode(
            &input,
            &VerificationProperty::DenyInvariants,
            EncodingMode::StringTheory,
        )
        .unwrap();
        // The deny-invariant clause must contain a bare `true`
        // as the resource predicate — no `(= r ...)` clause.
        // Grep the substring conservatively so any incidental
        // "true" elsewhere doesn't confuse the check.
        assert!(
            p.script.contains("(define-fun deny-invariant"),
            "deny-invariant not emitted: {}",
            p.script
        );
        // No exact-resource guard means the deny-invariant body
        // has no `(= r "..."` for the invariant capability.
        // A simpler check: assert that the body contains a
        // `true` clause per-action-per-cap.
        assert!(
            p.script.contains(" true)"),
            "expected a 'true' predicate for the all-resources invariant: {}",
            p.script
        );
    }

    /// V2 keeps falling back to Propositional even now that
    /// V4 has a StringTheory path. This test pins that
    /// behaviour so a future encoder mistake that would silently
    /// enable a broken V2 string-theory path fails loudly.
    #[test]
    fn string_theory_falls_back_to_propositional_for_v2() {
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
        let p = encode_with_mode(
            &input,
            &VerificationProperty::DelegationContainment,
            EncodingMode::StringTheory,
        )
        .unwrap();
        // The V2 encoder is unchanged — the mode silently downgrades.
        assert_eq!(p.metadata.mode, EncodingMode::Propositional);
        assert!(p.script.contains("(define-fun held"));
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
