//! FC-0005 Phase 6 role-export integration tests.
//!
//! Every FortuneCookie guest MAY opt into any subset of the four role
//! exports declared by the FC-0004 `verifier` world: `verify` (baseline),
//! plus `produce`, `explain`, and `delegate` (Phase 6 extensions). This
//! test file exercises the three new
//! [`WasmtimeExecutor::execute_produce`],
//! [`WasmtimeExecutor::execute_explain`], and
//! [`WasmtimeExecutor::execute_delegate`] methods against wat-authored
//! guests that opt into exactly one role each, plus a "no-role" guest
//! that opts into none of them.
//!
//! The load-bearing invariants:
//!
//! 1. A guest that exports the target role returns `Ok(Some(...))`
//!    with the value it produced (or, on its `result::err` branch, an
//!    error carrying the returned [`fc_context::Explanation`]).
//! 2. A guest that does NOT export the target role returns
//!    `Ok(None)` — the runtime asks the role for a value; the guest
//!    does not appear and the executor does not trap.
//!
//! Each guest is built at test time via `wit-component` from a WIT text
//! declaring a narrow single-role world plus a WAT core module that
//! emits the canonical-ABI return-area bytes the role's return type
//! expects. This mirrors the byte-for-byte encoding a wit-bindgen guest
//! would produce, without a `build.rs` or a pre-built `.wasm` fixture.

use std::collections::BTreeMap;

use fc_context::{AttributeValue, Decision, Explanation, ExplanationDetail, Severity};
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, Manifest, Principal, MANIFEST_VERSION,
};
use fc_runtime_wasmtime::{WasmtimeExecutor, WasmtimeExecutorError};
use fc_testing::{build_signed_envelope, StubSigner};
use fc_verify::Verification;

// ---------------------------------------------------------------------------
// Shared WIT — every guest world redeclares the FC-0004 vocabulary
// plus the ctx resource so the wit-component embed step has a
// self-contained package to resolve against. Each guest picks its own
// narrow world (produce-guest / explain-guest / delegate-guest /
// no-role-guest) and thereby opts into exactly one role export (or
// none).
// ---------------------------------------------------------------------------

const EMBED_WIT: &str = r#"
package fortunecookie:core@0.1.0;

interface types {
    type name = string;
    type attribute-key = string;
    type component-id = list<u8>;
    type posix-time = s64;

    variant attribute-value {
        boolean(bool),
        integer(s64),
        %string(string),
        bytes(list<u8>),
        list-string(list<string>),
    }
    record attribute { key: attribute-key, value: attribute-value }
    record attributes { entries: list<attribute> }
    variant decision {
        allow,
        deny(deny-reason),
        abstain,
        challenge(challenge-request),
    }
    record deny-reason { code: string, message: string }
    record challenge-request {
        code: string,
        message: string,
        params: list<attribute>,
    }
    enum severity { info, warning, error }
    record explanation-detail {
        component: string,
        severity:  severity,
        message:   string,
    }
    record explanation {
        summary: string,
        details: list<explanation-detail>,
    }
}

interface context {
    use types.{name, attribute-key, attribute-value, attributes, posix-time, component-id, severity};
    resource ctx {
        self-name: func() -> name;
        cookie-id: func() -> component-id;
        now: func() -> posix-time;
        get: func(key: attribute-key) -> option<attribute-value>;
        all: func() -> attributes;
        config: func(key: string) -> option<attribute-value>;
        log: func(severity: severity, message: string);
    }
}

interface verify {
    use types.{decision};
    use context.{ctx};
    verify: func(c: borrow<ctx>) -> decision;
}

interface produce {
    use types.{attribute, explanation};
    use context.{ctx};
    produce: func(c: borrow<ctx>) -> result<list<attribute>, explanation>;
}

interface explain {
    use types.{explanation};
    use context.{ctx};
    explain: func(c: borrow<ctx>) -> result<explanation, explanation>;
}

interface delegate {
    use types.{explanation, component-id, attribute-value, posix-time};
    use context.{ctx};
    record delegation-result {
        permitted-signers: list<principal>,
        permitted-constraint-additions: list<constraint>,
        permitted-depth: u32,
        permitted-scope-hints: list<scope-hint>,
        additional-components: list<component-id>,
        config-overrides: list<config-override>,
        expires-at: option<posix-time>,
    }
    record config-override {
        component: string,
        key:       string,
        value:     attribute-value,
    }
    variant principal {
        did-web(string),
        did-key(string),
        spiffe(string),
        opaque(string),
    }
    variant constraint {
        string-value(tuple<string, string>),
        bytes-value(tuple<string, list<u8>>),
        integer-value(tuple<string, s64>),
        boolean-value(tuple<string, bool>),
        list-string-value(tuple<string, list<string>>),
    }
    enum scope-hint { in-graph, same-host, cross-host, offline }
    delegate: func(c: borrow<ctx>) -> result<delegation-result, explanation>;
}

world verify-guest {
    import types;
    import context;
    export verify;
}

world produce-guest {
    import types;
    import context;
    export produce;
}

world explain-guest {
    import types;
    import context;
    export explain;
}

world delegate-guest {
    import types;
    import context;
    export delegate;
}

world no-role-guest {
    import types;
    import context;
}
"#;

// ---------------------------------------------------------------------------
// wit-component wrappers — one per narrow world. Each takes a core-WAT
// string and returns a valid component wrapping it under the given
// single-role world.
// ---------------------------------------------------------------------------

fn wrap_under_world(core_wat: &str, world_name: &str) -> Vec<u8> {
    let mut core_bytes = wat::parse_str(core_wat)
        .unwrap_or_else(|e| panic!("core WAT parse failed:\n{core_wat}\n{e}"));

    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_str("phase6.wit", EMBED_WIT)
        .expect("push wit");
    let world = resolve
        .select_world(&[pkg], Some(world_name))
        .unwrap_or_else(|e| panic!("select world `{world_name}`: {e}"));

    wit_component::embed_component_metadata(
        &mut core_bytes,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )
    .expect("embed metadata");

    let mut encoder = wit_component::ComponentEncoder::default()
        .validate(true)
        .module(&core_bytes)
        .expect("encoder module");
    encoder.encode().expect("encode component")
}

// ---------------------------------------------------------------------------
// Produce guest — returns `Ok(list<attribute>)` with exactly one entry:
// `Attribute { key: "phase-6.produce", value: Boolean(true) }`.
//
// Canonical-ABI return layout for
// `result<list<attribute>, explanation>`:
//
//   * ok payload = list<attribute> — 8 bytes at align 4
//   * err payload = explanation — 16 bytes at align 4
//   * max_align of the two = 4; max_size = 16.
//
// The result total size is disc(1) + padding_to_align_4(3) +
// payload(16) = 20 bytes at align 4:
//
//   [ 0..1)   disc = 0 (ok)
//   [ 1..4)   padding
//   [ 4..12)  ok payload — list<attribute> = (ptr, len)
//
// The one Attribute the guest returns lives at offset `attr_off = 256`
// (Attribute has align 8; 256 is 8-aligned). The guest emits its key
// bytes `"phase-6.produce"` at offset 400.
// ---------------------------------------------------------------------------

fn produce_guest_one_attr() -> Vec<u8> {
    // Attribute layout (24 bytes, align 8) — see the shared vocabulary
    // `wit/types/types.wit` and the bindgen size assertions.
    //   [0..4)   key.ptr = 400
    //   [4..8)   key.len = 15  ("phase-6.produce")
    //   [8..9)   value.disc = 0 (Boolean)
    //   [9..16)  padding to align 8 for value payload
    //   [16..24) value.payload — Boolean uses byte 0 = 1 (true); the
    //            remaining 7 bytes are undefined and left zero.
    //
    // Result return area at offset 64 (align 4):
    //   [64..65) disc = 0 (ok)
    //   [65..68) padding to align 4
    //   [68..72) list.ptr = 256 (attr_off)
    //   [72..76) list.len = 1
    let core_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  ;; The key bytes "phase-6.produce" live in a data section at 400.
  (data (i32.const 400) "phase-6.produce")
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 800)
  (func (export "fortunecookie:core/produce@0.1.0#produce") (param i32) (result i32)
    ;; Drop the borrowed ctx before returning.
    local.get 0
    call $drop-ctx

    ;; ---- Build the one Attribute at offset 256 (align 8) ----
    ;; key.ptr, key.len
    (i32.store (i32.const 256) (i32.const 400))
    (i32.store (i32.const 260) (i32.const 15))
    ;; value.disc = 0 (Boolean)
    (i32.store8 (i32.const 264) (i32.const 0))
    ;; value.payload byte 0 = 1 (true). Payload starts at offset 272
    ;; because align 8 after disc byte 264.
    (i32.store8 (i32.const 272) (i32.const 1))

    ;; ---- Result variant at offset 64 (align 4, payload starts at 68) ----
    ;; disc = 0 (ok)
    (i32.store8 (i32.const 64) (i32.const 0))
    ;; list<attribute>.ptr = 256
    (i32.store (i32.const 68) (i32.const 256))
    ;; list<attribute>.len = 1
    (i32.store (i32.const 72) (i32.const 1))

    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/produce@0.1.0#produce") (param i32))
)
"#;
    wrap_under_world(core_wat, "produce-guest")
}

// ---------------------------------------------------------------------------
// Explain guest — returns `Ok(Explanation { summary: "phase-6-explain-ok",
// details: [] })`.
//
// Result return-area layout (result<explanation, explanation>,
// max_align=4 — Explanation contains only string+list<...> at align 4):
//
//   [ 0..1)   disc = 0 (ok)
//   [ 1..4)   padding
//   [ 4..8)   explanation.summary.ptr
//   [ 8..12)  explanation.summary.len
//   [12..16)  explanation.details.ptr = 0
//   [16..20)  explanation.details.len = 0
//
// The summary bytes "phase-6-explain-ok" live at offset 400.
// ---------------------------------------------------------------------------

const EXPLAIN_OK_SUMMARY: &str = "phase-6-explain-ok";

fn explain_guest_ok() -> Vec<u8> {
    let summary = EXPLAIN_OK_SUMMARY;
    let summary_len = summary.len();
    let core_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (data (i32.const 400) "{summary}")
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 800)
  (func (export "fortunecookie:core/explain@0.1.0#explain") (param i32) (result i32)
    local.get 0
    call $drop-ctx

    ;; disc = 0 (ok)
    (i32.store8 (i32.const 64) (i32.const 0))
    ;; summary.ptr = 400, summary.len = {summary_len}
    (i32.store (i32.const 68) (i32.const 400))
    (i32.store (i32.const 72) (i32.const {summary_len}))
    ;; details.ptr = 0, details.len = 0 (leave zero)

    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/explain@0.1.0#explain") (param i32))
)
"#
    );
    wrap_under_world(&core_wat, "explain-guest")
}

// ---------------------------------------------------------------------------
// Delegate guest — returns `Err(Explanation { summary:
// "phase-6-delegate-err", details: [] })`. Uses the Err branch because
// the delegation-result record is large and hand-authoring its
// canonical-ABI layout is fiddly; the Err path exercises the same
// bindgen wiring plus the guest-explanation classification the
// executor performs on the value.
//
// Result return-area layout (result<delegation-result, explanation>,
// max_align=8 because delegation-result contains option<posix-time> =
// option<s64>):
//
//   [ 0..1)   disc = 1 (err)
//   [ 1..8)   padding
//   [ 8..12)  err.summary.ptr
//   [12..16)  err.summary.len
//   [16..20)  err.details.ptr = 0
//   [20..24)  err.details.len = 0
// ---------------------------------------------------------------------------

const DELEGATE_ERR_SUMMARY: &str = "phase-6-delegate-err";

fn delegate_guest_err() -> Vec<u8> {
    let summary = DELEGATE_ERR_SUMMARY;
    let summary_len = summary.len();
    let core_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (data (i32.const 400) "{summary}")
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 800)
  (func (export "fortunecookie:core/delegate@0.1.0#delegate") (param i32) (result i32)
    local.get 0
    call $drop-ctx

    ;; disc = 1 (err)
    (i32.store8 (i32.const 64) (i32.const 1))
    ;; err.summary.ptr = 400 at offset 72 (align 8 after disc)
    (i32.store (i32.const 72) (i32.const 400))
    (i32.store (i32.const 76) (i32.const {summary_len}))
    ;; err.details.ptr = 0, err.details.len = 0 (leave zero)

    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/delegate@0.1.0#delegate") (param i32))
)
"#
    );
    wrap_under_world(&core_wat, "delegate-guest")
}

// ---------------------------------------------------------------------------
// No-role guest — a valid component that exports none of the four
// role exports. `execute_produce`, `execute_explain`, and
// `execute_delegate` MUST each surface this as `Ok(None)` rather than
// trapping.
// ---------------------------------------------------------------------------

fn no_role_guest() -> Vec<u8> {
    let core_wat = r#"
(module
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 800)
)
"#;
    wrap_under_world(core_wat, "no-role-guest")
}

// ---------------------------------------------------------------------------
// Tests — one per role plus the "guest opted into nothing" case.
// ---------------------------------------------------------------------------

#[test]
fn execute_produce_returns_guest_attribute_list() {
    let bytes = produce_guest_one_attr();
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute_produce(&bytes).expect("execute_produce");
    let attrs = out.expect("guest exports produce → Some(..)");
    assert_eq!(attrs.len(), 1, "guest emitted exactly one attribute");
    assert_eq!(attrs[0].key, "phase-6.produce");
    assert_eq!(attrs[0].value, AttributeValue::Boolean(true));
}

#[test]
fn execute_explain_returns_guest_ok_explanation() {
    let bytes = explain_guest_ok();
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute_explain(&bytes).expect("execute_explain");
    let exp = out.expect("guest exports explain → Some(..)");
    assert_eq!(
        exp,
        Explanation {
            summary: EXPLAIN_OK_SUMMARY.into(),
            details: Vec::<ExplanationDetail>::new(),
        },
        "guest ok branch must round-trip verbatim into fc_context::Explanation",
    );
    // Sanity — Severity is exercised by explain_from_wit's `details`
    // branch, which is empty here; keep the import live so future
    // tests that add a detail entry compile without churn.
    let _ = Severity::Info;
}

#[test]
fn execute_delegate_err_branch_surfaces_as_guest_explanation() {
    let bytes = delegate_guest_err();
    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor
        .execute_delegate(&bytes)
        .expect_err("delegate guest returned Err(explanation)");
    match err {
        WasmtimeExecutorError::GuestExplanation(exp) => {
            assert_eq!(
                exp,
                Explanation {
                    summary: DELEGATE_ERR_SUMMARY.into(),
                    details: Vec::new(),
                },
                "guest err branch must round-trip verbatim into fc_context::Explanation",
            );
        }
        other => panic!("expected GuestExplanation, got {other:?}"),
    }
}

#[test]
fn execute_produce_returns_none_when_guest_does_not_export_it() {
    let bytes = no_role_guest();
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute_produce(&bytes).expect("execute_produce");
    assert!(
        out.is_none(),
        "a guest that opts into no role exports MUST surface as Ok(None) from every execute_*",
    );
}

#[test]
fn execute_explain_returns_none_when_guest_does_not_export_it() {
    let bytes = no_role_guest();
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute_explain(&bytes).expect("execute_explain");
    assert!(out.is_none());
}

#[test]
fn execute_delegate_returns_none_when_guest_does_not_export_it() {
    let bytes = no_role_guest();
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute_delegate(&bytes).expect("execute_delegate");
    assert!(out.is_none());
}

// ===========================================================================
// FC-0005 Phase 6 threading — the executor iterates the graph's
// produce/explain/delegate orders after the Verify pass and lands the
// per-guest outputs on RuntimeResult.produced_attributes /
// .explanations / .delegations.
//
// These tests exercise the full pipeline: a manifest carrying a Verify
// guest AND one or more Phase 6 guests, packed into a signed envelope,
// verified end-to-end, and inspected on the RuntimeResult surface.
// ===========================================================================

// ---------------------------------------------------------------------------
// A verify guest that always returns Decision::Allow. The core WAT
// pattern mirrors src/tests.rs::constant_verify_component but is
// redeclared here so the tests file stays self-contained (fc-testing
// exposure kept minimal — only the manifest signer helpers cross the
// boundary).
// ---------------------------------------------------------------------------

fn verify_guest_allow() -> Vec<u8> {
    let core_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 128)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const 64) (i32.const 0))
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;
    wrap_under_world(core_wat, "verify-guest")
}

// ---------------------------------------------------------------------------
// A produce guest that returns Err(Explanation{summary: PRODUCE_ERR_SUMMARY,
// details: []}). Exercises the "Phase 6 error becomes an advisory
// explanation" branch — the Verify decision must still stand.
//
// Layout mirrors `explain_guest_ok` (result<..., explanation>). The err
// branch's payload is an explanation record — 4 bytes summary.ptr + 4
// bytes summary.len + 4 bytes details.ptr + 4 bytes details.len = 16
// bytes at align 4. Discriminant + padding = 4 bytes → payload starts
// at offset 4. Result total 20 bytes at align 4.
// ---------------------------------------------------------------------------

const PRODUCE_ERR_SUMMARY: &str = "phase-6-produce-err";

fn produce_guest_err() -> Vec<u8> {
    let summary = PRODUCE_ERR_SUMMARY;
    let summary_len = summary.len();
    let core_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (data (i32.const 400) "{summary}")
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 800)
  (func (export "fortunecookie:core/produce@0.1.0#produce") (param i32) (result i32)
    local.get 0
    call $drop-ctx

    ;; disc = 1 (err)
    (i32.store8 (i32.const 64) (i32.const 1))
    ;; err.summary.ptr = 400, err.summary.len
    (i32.store (i32.const 68) (i32.const 400))
    (i32.store (i32.const 72) (i32.const {summary_len}))
    ;; err.details.ptr = 0, err.details.len = 0 (leave zero)

    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/produce@0.1.0#produce") (param i32))
)
"#
    );
    wrap_under_world(&core_wat, "produce-guest")
}

// ---------------------------------------------------------------------------
// Manifest / verification plumbing — build a signed envelope carrying
// arbitrary components and re-parse it through fc-verify so the
// executor sees a full [`Verification`] with signatures, framing, and
// graph already assembled.
// ---------------------------------------------------------------------------

fn test_issuer_principal() -> Principal {
    Principal::DidWeb("auth.example.com".into())
}

fn test_signer_principal() -> Principal {
    Principal::DidWeb("signer.example.com".into())
}

fn comp_decl(bytes: &[u8], name: &str, role: ComponentRole) -> ComponentDecl {
    ComponentDecl {
        id: fc_artifact::component_id(bytes),
        name: name.into(),
        role,
        source: ComponentSource::Embedded,
        imports: Vec::new(),
        provides: Vec::new(),
        consumes: Vec::new(),
        config: BTreeMap::new(),
    }
}

fn manifest(components: Vec<ComponentDecl>) -> Manifest {
    Manifest {
        version: MANIFEST_VERSION,
        issuer: test_issuer_principal(),
        issued: 1_800_000_000,
        not_before: None,
        expires: Some(1_800_003_600),
        nonce: None,
        components,
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
    }
}

fn setup_verification(m: Manifest, bag: BTreeMap<[u8; 32], Vec<u8>>) -> Verification {
    let signer = StubSigner::ed25519(test_signer_principal());
    let (envelope_bytes, _) = build_signed_envelope(&m, bag, &signer).expect("issue");
    let verifier = fc_verify::Verifier::builder()
        .trusted_signer(test_signer_principal())
        .now(1_800_000_100)
        .build()
        .unwrap();
    verifier.verify(&envelope_bytes).expect("verify")
}

// ---------------------------------------------------------------------------
// Test 1: a verify guest AND a produce guest — Decision must stay Allow
// (verify succeeded) and RuntimeResult.produced_attributes must carry
// the attribute the produce guest emitted.
// ---------------------------------------------------------------------------

#[test]
fn execute_full_verification_threads_phase_6() {
    let v_bytes = verify_guest_allow();
    let p_bytes = produce_guest_one_attr();
    let v_decl = comp_decl(&v_bytes, "verify", ComponentRole::Verify);
    let p_decl = comp_decl(&p_bytes, "producer", ComponentRole::Produce);
    let mut bag = BTreeMap::new();
    bag.insert(v_decl.id, v_bytes);
    bag.insert(p_decl.id, p_bytes);
    let ver = setup_verification(manifest(vec![v_decl, p_decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
    assert!(
        out.explanation.is_none(),
        "verify pass did not run any explain component; RuntimeResult.explanation must stay None",
    );
    assert_eq!(
        out.produced_attributes.len(),
        1,
        "the produce guest emits exactly one attribute",
    );
    assert_eq!(out.produced_attributes[0].key, "phase-6.produce");
    assert_eq!(
        out.produced_attributes[0].value,
        AttributeValue::Boolean(true)
    );
    assert!(
        out.explanations.is_empty(),
        "no Phase 6 explain guest ran and no produce guest returned err",
    );
    assert!(out.delegations.is_empty(), "no delegate guest present");
}

// ---------------------------------------------------------------------------
// Test 2: a manifest with all four roles opted in — verify + produce +
// explain + delegate. Every Phase 6 surface must carry its guest's
// output.
// ---------------------------------------------------------------------------

#[test]
fn execute_full_verification_threads_all_four_roles() {
    let v_bytes = verify_guest_allow();
    let p_bytes = produce_guest_one_attr();
    let e_bytes = explain_guest_ok();
    let d_bytes = delegate_guest_err();
    let v_decl = comp_decl(&v_bytes, "verify", ComponentRole::Verify);
    let p_decl = comp_decl(&p_bytes, "producer", ComponentRole::Produce);
    let e_decl = comp_decl(&e_bytes, "explainer", ComponentRole::Explain);
    let d_decl = comp_decl(&d_bytes, "delegator", ComponentRole::Delegate);
    let mut bag = BTreeMap::new();
    bag.insert(v_decl.id, v_bytes);
    bag.insert(p_decl.id, p_bytes);
    bag.insert(e_decl.id, e_bytes);
    bag.insert(d_decl.id, d_bytes);
    let ver = setup_verification(
        manifest(vec![v_decl, p_decl, e_decl, d_decl]),
        bag,
    );

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(out.decision, Decision::Allow);

    // Produce → produced_attributes.
    assert_eq!(out.produced_attributes.len(), 1);
    assert_eq!(out.produced_attributes[0].key, "phase-6.produce");

    // Explain(ok) → explanations. Delegate(err) also lands on
    // explanations (per the task's advisory-error rule): the delegate
    // guest here returns Err(explanation) so it never contributes a
    // delegation descriptor — its explanation is appended alongside
    // the explain guest's own.
    assert_eq!(
        out.explanations.len(),
        2,
        "one Explain::Ok explanation plus one Delegate::Err explanation",
    );
    let summaries: Vec<&str> = out.explanations.iter().map(|e| e.summary.as_str()).collect();
    assert!(
        summaries.contains(&EXPLAIN_OK_SUMMARY),
        "explain guest's ok summary must appear; got: {summaries:?}",
    );
    assert!(
        summaries.contains(&DELEGATE_ERR_SUMMARY),
        "delegate guest's err summary must appear; got: {summaries:?}",
    );

    // Delegate(err) → no descriptor lands on delegations.
    assert!(
        out.delegations.is_empty(),
        "delegate guest returned err; RuntimeResult.delegations must stay empty",
    );

    // Silence the ExplanationDetail / Severity imports that would
    // otherwise go unused when the ok branch has no details.
    let _ = Severity::Info;
    let _: Vec<ExplanationDetail> = Vec::new();
}

// ---------------------------------------------------------------------------
// Test 3: a produce guest that returns result::err. The verify decision
// must still stand (Allow), and the error explanation must appear on
// RuntimeResult.explanations. FC-0005 § Phase 6 is advisory — a Phase 6
// failure MUST NOT disturb the aggregated verify decision.
// ---------------------------------------------------------------------------

#[test]
fn execute_full_verification_phase_6_error_does_not_break_verify() {
    let v_bytes = verify_guest_allow();
    let p_bytes = produce_guest_err();
    let v_decl = comp_decl(&v_bytes, "verify", ComponentRole::Verify);
    let p_decl = comp_decl(&p_bytes, "producer-err", ComponentRole::Produce);
    let mut bag = BTreeMap::new();
    bag.insert(v_decl.id, v_bytes);
    bag.insert(p_decl.id, p_bytes);
    let ver = setup_verification(manifest(vec![v_decl, p_decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Allow,
        "a Phase 6 error MUST NOT disturb the aggregated verify decision",
    );
    assert!(
        out.produced_attributes.is_empty(),
        "the produce guest returned err; no attributes were emitted",
    );
    assert_eq!(
        out.explanations.len(),
        1,
        "the produce guest's error explanation must land on RuntimeResult.explanations",
    );
    assert_eq!(out.explanations[0].summary, PRODUCE_ERR_SUMMARY);
}
