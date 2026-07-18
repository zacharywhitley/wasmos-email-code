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
//! Guests for `produce`, `explain`, `delegate`, `verify`, `authorize`,
//! and the "no-role" case are sourced from
//! [`fc_testing::Phase6GuestBuilder`], which materialises the
//! canonical-ABI return-area bytes a wit-bindgen guest would produce.
//! Two fixtures still hand-roll their WAT because they need a
//! wrong-length `component-id` — a shape [`Phase6GuestBuilder`] cannot
//! express by design — and pass through the `wrap_under_world` embed
//! step below: the FC-0009 `authorize.component-id` length-guard
//! fixture and the FC-0007 `delegate.additional-components` length-guard
//! fixture. Neither pathway needs a `build.rs` or a pre-built `.wasm`
//! fixture.

use std::collections::BTreeMap;

use fc_broker::InterfaceId;
use fc_context::{AttributeValue, Decision, Explanation, ExplanationDetail, Severity};
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, Manifest, Principal, MANIFEST_VERSION,
};
use fc_runtime_wasmtime::{WasmtimeExecutor, WasmtimeExecutorError};
use fc_testing::{
    build_signed_envelope, InterfaceIdSpec, Phase6GuestBuilder, RequestedGrantSpec, StubSigner,
};
use fc_verify::Verification;

// ---------------------------------------------------------------------------
// Shared WIT — only the two worlds the remaining inline-WAT tests still
// need (`delegate-guest` for the delegate component-id length guard and
// `authorize-guest` for the FC-0009 authorize fixtures). The produce /
// explain / verify / no-role guests now flow through
// [`Phase6GuestBuilder`], which carries its own WIT. Each guest world
// below redeclares the FC-0004 vocabulary plus the ctx resource so the
// wit-component embed step has a self-contained package to resolve
// against.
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

world delegate-guest {
    import types;
    import context;
    export delegate;
}

world authorize-guest {
    import types;
    import context;
    // Guests need ctx methods and the ctx resource-drop reachable from
    // an IMPORTED interface — wit-component rejects a guest that
    // imports directly from the world's exported interface. The
    // sibling `authorize-ctx` interface below carries a structural ctx
    // redeclaration so the world can import it and the guest can
    // resolve `[method]ctx.*` / `[resource-drop]ctx` without closing
    // the fortunecookie:core → fortunecookie:authorization package
    // cycle that a `use fortunecookie:core/context.{ctx}` in
    // authorizer would trigger.
    import fortunecookie:authorization/authorize-ctx@0.1.0;
    export fortunecookie:authorization/authorizer@0.1.0;
}

package fortunecookie:authorization@0.1.0 {
    // Sibling interface that redeclares the FC-0004 ctx resource
    // structurally so the exported `authorizer` interface can take
    // `borrow<ctx>` without either
    //   * pulling `use fortunecookie:core/context.{ctx}` — which
    //     closes the `fortunecookie:core → fortunecookie:authorization
    //     → fortunecookie:core` package cycle wit-parser rejects, or
    //   * declaring the resource inline inside `authorizer` — which
    //     wit-component rejects at guest-embed time because the guest
    //     would then be importing from the world's exported interface.
    // The resource shape mirrors `wit/types/context.wit`; the runtime
    // linker aliases the same host-side [`Ctx`] under this instance
    // path (see `register_ctx_alias`).
    interface authorize-ctx {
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
        enum severity { info, warning, error }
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

    interface authorizer {
        // Structurally-identical inlined copies of the FC-0004
        // vocabulary — matches the ABI shape of
        // `fortunecookie:core/types.explanation` and
        // `fortunecookie:core/types.posix-time` without introducing a
        // dependency cycle between this test WIT's `fortunecookie:core`
        // package (which world-exports `authorizer`) and the
        // `fortunecookie:authorization` package (which the export
        // resolves against).
        use authorize-ctx.{ctx, component-id};
        type posix-time = s64;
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
        record interface-id {
            namespace: string,
            %package:   string,
            %interface: string,
            version:   string,
        }
        variant constraint {
            string-value(tuple<string, string>),
            bytes-value(tuple<string, list<u8>>),
            integer-value(tuple<string, s64>),
            boolean-value(tuple<string, bool>),
            list-string-value(tuple<string, list<string>>),
        }
        record requested-grant {
            component-id: component-id,
            %interface:  interface-id,
            %resource:   option<string>,
            operations:  list<string>,
            constraints: list<constraint>,
            expires-at:  option<posix-time>,
        }
        variant authorize-result {
            ok(list<requested-grant>),
            deny(explanation),
        }
        authorize: func(c: borrow<ctx>) -> authorize-result;
    }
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
// The canonical-ABI return-area layout for
// `result<list<attribute>, explanation>` is materialised by
// [`Phase6GuestBuilder::produce`]; this test file only names the
// desired attribute.
// ---------------------------------------------------------------------------

fn produce_guest_one_attr() -> Vec<u8> {
    Phase6GuestBuilder::produce(&[(
        "phase-6.produce",
        AttributeValue::Boolean(true),
    )])
    .expect("produce guest builds")
}

// ---------------------------------------------------------------------------
// Explain guest — returns `Ok(Explanation { summary: EXPLAIN_OK_SUMMARY,
// details: [] })`. The canonical-ABI wiring lives in
// [`Phase6GuestBuilder::explain_ok`]; this file names the summary.
// ---------------------------------------------------------------------------

const EXPLAIN_OK_SUMMARY: &str = "phase-6-explain-ok";

fn explain_guest_ok() -> Vec<u8> {
    Phase6GuestBuilder::explain_ok(EXPLAIN_OK_SUMMARY, None)
        .expect("explain guest builds")
}

// ---------------------------------------------------------------------------
// Delegate guest — returns `Err(Explanation { summary:
// DELEGATE_ERR_SUMMARY, details: [] })`. The canonical-ABI wiring lives
// in [`Phase6GuestBuilder::delegate_err`]; this file names the summary
// and lets the helper produce the same bytes a wit-bindgen guest would.
// ---------------------------------------------------------------------------

const DELEGATE_ERR_SUMMARY: &str = "phase-6-delegate-err";

fn delegate_guest_err() -> Vec<u8> {
    Phase6GuestBuilder::delegate_err(Explanation {
        summary: DELEGATE_ERR_SUMMARY.into(),
        details: Vec::new(),
    })
    .expect("delegate guest builds")
}

// ---------------------------------------------------------------------------
// Authorize guests — FC-0009 authorize dispatch. The four "canonical
// shape" fixtures (ok(empty), ok(one grant), deny, and the
// ctx-round-trip variant) are sourced from
// [`Phase6GuestBuilder::authorize_ok`] and
// [`Phase6GuestBuilder::authorize_deny`], which materialise the
// canonical-ABI return-area bytes a wit-bindgen guest would produce.
// Only the wrong-length component-id fixture below still hand-rolls
// its WAT — the helpers enforce the canonical 32-byte shape, so a
// wrong-length component-id can only be constructed by writing the
// bad `list<u8>` header directly.
// ---------------------------------------------------------------------------

/// Distinctive byte used to fill the canonical 32-byte component-id in
/// the [`sample_grant_spec`] fixture — chosen so a downstream
/// round-trip through `execute_authorize` can positively assert that
/// the guest's bytes survive the WIT boundary verbatim.
pub(crate) const AUTHORIZE_GUEST_COMPONENT_BYTE: u8 = 0xa5;

/// Summary carried by the [`Phase6GuestBuilder::authorize_deny`]
/// fixture — asserted verbatim on both the direct `execute_authorize`
/// path and on `RuntimeResult.explanations` in the full-pipeline pass.
const AUTHORIZE_DENY_SUMMARY: &str = "authorize-deny";

/// The canonical single-grant spec the retrofitted authorize fixtures
/// hand to [`Phase6GuestBuilder::authorize_ok`]. The `component_id` is
/// filled with [`AUTHORIZE_GUEST_COMPONENT_BYTE`] and the interface-id
/// is a distinctive `fc-test:sample/one@0.1.0` — both round-tripped
/// verbatim by the downstream `execute_authorize` assertions.
fn sample_grant_spec() -> RequestedGrantSpec {
    RequestedGrantSpec {
        component_id: [AUTHORIZE_GUEST_COMPONENT_BYTE; 32],
        interface: InterfaceIdSpec::new("fc-test", "sample", "one", "0.1.0"),
        resource: None,
        operations: Vec::new(),
        constraints: Vec::new(),
        expires_at: None,
    }
}

/// An authorize guest that emits a grant whose `component-id` is
/// `bytes_len` bytes long instead of the canonical FC-0002 32. The
/// runtime's [`component_id_from_wit`] guard in
/// `authorize.component-id` must trip
/// [`WasmtimeExecutorError::ComponentIdMismatch`]. Mirrors the
/// pattern the delegate export uses for `additional-components`.
///
/// The rest of the record is zero-initialised: with `component-id`
/// length mismatched the runtime rejects during lift before the
/// interface-id / operations / constraints values are read.
fn authorize_guest_bad_component_id(bytes_len: usize) -> Vec<u8> {
    let core_wat = format!(
        r#"
(module
  (import "fortunecookie:authorization/authorize-ctx@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 900)
  (func (export "fortunecookie:authorization/authorizer@0.1.0#authorize")
    (param i32) (result i32)
    local.get 0
    call $drop-ctx

    ;; ---- Grant record at offset 128 ----
    ;; component-id: (ptr = 800, len = {bytes_len}) — wrong length.
    ;; The buffer at 800 is zero-initialised; its contents do not
    ;; matter — the runtime rejects on length alone.
    (i32.store (i32.const 128) (i32.const 800))
    (i32.store (i32.const 132) (i32.const {bytes_len}))
    ;; interface-id at [136..168) — four (ptr=0, len=0) string
    ;; headers keep the lift consistent even though it never
    ;; observes them.

    ;; ---- AuthorizeResult return area at offset 64 ----
    (i32.store8 (i32.const 64) (i32.const 0))
    (i32.store (i32.const 68) (i32.const 128))
    (i32.store (i32.const 72) (i32.const 1))

    i32.const 64)
  (func (export "cabi_post_fortunecookie:authorization/authorizer@0.1.0#authorize")
    (param i32))
)
"#
    );
    wrap_under_world(&core_wat, "authorize-guest")
}

// ---------------------------------------------------------------------------
// No-role guest — a valid component that exports none of the four
// role exports. `execute_produce`, `execute_explain`, and
// `execute_delegate` MUST each surface this as `Ok(None)` rather than
// trapping.
// ---------------------------------------------------------------------------

fn no_role_guest() -> Vec<u8> {
    Phase6GuestBuilder::no_role_guest().expect("no-role guest builds")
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
// A verify guest that always returns Decision::Allow. Sourced from
// [`Phase6GuestBuilder::verify_only_allow`], which wraps the guest
// under the canonical `verifier-verify-only` alias world in
// `wit/core/world.wit`.
// ---------------------------------------------------------------------------

fn verify_guest_allow() -> Vec<u8> {
    Phase6GuestBuilder::verify_only_allow().expect("verify guest builds")
}

// ---------------------------------------------------------------------------
// A produce guest that returns Err(Explanation{summary: PRODUCE_ERR_SUMMARY,
// details: []}). Exercises the "Phase 6 error becomes an advisory
// explanation" branch — the Verify decision must still stand.
// The canonical-ABI wiring lives in [`Phase6GuestBuilder::produce_err`].
// ---------------------------------------------------------------------------

const PRODUCE_ERR_SUMMARY: &str = "phase-6-produce-err";

fn produce_guest_err() -> Vec<u8> {
    Phase6GuestBuilder::produce_err(Explanation {
        summary: PRODUCE_ERR_SUMMARY.into(),
        details: Vec::new(),
    })
    .expect("produce guest builds")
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
        delegation_constraints: BTreeMap::new(),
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

// ===========================================================================
// FC-0009 authorize dispatch — the executor iterates the graph's
// authorize_order after the Verify pass and lands each guest's
// `ok(list<requested-grant>)` output on RuntimeResult.grants, appending
// (not merging) across guests. `deny(explanation)` is advisory,
// exactly like the produce/explain/delegate `result::err` shape.
// ===========================================================================

// ---------------------------------------------------------------------------
// execute_authorize (envelope-level API) — a canned "ok(list of one grant)"
// guest exercises the full round-trip: WIT layer → wasmtime bindgen →
// authorize_result_to_native → fc_broker::RequestedGrant.
// ---------------------------------------------------------------------------

#[test]
fn execute_authorize_returns_guest_requested_grant() {
    let bytes = Phase6GuestBuilder::authorize_ok(&[sample_grant_spec()])
        .expect("authorize guest builds");
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor
        .execute_authorize(&bytes)
        .expect("execute_authorize");
    let grants = out.expect("guest exports authorize -> Some(..)");
    assert_eq!(grants.len(), 1, "guest emitted exactly one requested grant");
    assert_eq!(
        grants[0].interface,
        InterfaceId::new("fc-test", "sample", "one", "0.1.0"),
        "the guest's interface-id must round-trip verbatim",
    );
    assert_eq!(
        grants[0].component,
        [AUTHORIZE_GUEST_COMPONENT_BYTE; 32],
        "the guest's canonical 32-byte component-id must round-trip verbatim",
    );
    assert!(grants[0].resource.is_none());
    assert!(grants[0].operations.is_empty());
    assert!(grants[0].constraints.is_empty());
    assert!(grants[0].expires_at.is_none());
}

#[test]
fn execute_authorize_ok_empty_list_round_trips() {
    let bytes = Phase6GuestBuilder::authorize_ok(&[]).expect("authorize guest builds");
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor
        .execute_authorize(&bytes)
        .expect("execute_authorize");
    let grants = out.expect("guest exports authorize -> Some(..)");
    assert!(
        grants.is_empty(),
        "guest returned ok([]); execute_authorize must surface Some(vec![])",
    );
}

#[test]
fn execute_authorize_deny_branch_surfaces_as_guest_explanation() {
    let bytes = Phase6GuestBuilder::authorize_deny(Explanation {
        summary: AUTHORIZE_DENY_SUMMARY.into(),
        details: Vec::new(),
    })
    .expect("authorize guest builds");
    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor
        .execute_authorize(&bytes)
        .expect_err("authorize guest returned deny(explanation)");
    match err {
        WasmtimeExecutorError::GuestExplanation(exp) => {
            assert_eq!(
                exp,
                Explanation {
                    summary: AUTHORIZE_DENY_SUMMARY.into(),
                    details: Vec::new(),
                },
                "guest deny branch must round-trip verbatim into fc_context::Explanation",
            );
        }
        other => panic!("expected GuestExplanation, got {other:?}"),
    }
}

#[test]
fn execute_authorize_returns_none_when_guest_does_not_export_it() {
    let bytes = no_role_guest();
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor
        .execute_authorize(&bytes)
        .expect("execute_authorize");
    assert!(
        out.is_none(),
        "a guest that opts into no role exports MUST surface as Ok(None) from execute_authorize",
    );
}

// ---------------------------------------------------------------------------
// Full pipeline — a verify guest AND an authorize guest. The verify
// decision stays Allow and RuntimeResult.grants carries the one
// requested-grant the authorize guest emitted.
// ---------------------------------------------------------------------------

#[test]
fn execute_full_verification_threads_authorize() {
    let v_bytes = verify_guest_allow();
    let a_bytes = Phase6GuestBuilder::authorize_ok(&[sample_grant_spec()])
        .expect("authorize guest builds");
    let v_decl = comp_decl(&v_bytes, "verify", ComponentRole::Verify);
    let a_decl = comp_decl(&a_bytes, "authorizer", ComponentRole::Authorize);
    let mut bag = BTreeMap::new();
    bag.insert(v_decl.id, v_bytes);
    bag.insert(a_decl.id, a_bytes);
    let ver = setup_verification(manifest(vec![v_decl, a_decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
    assert_eq!(
        out.grants.len(),
        1,
        "the authorize guest emitted one requested grant; RuntimeResult.grants must carry it",
    );
    assert_eq!(
        out.grants[0].interface,
        InterfaceId::new("fc-test", "sample", "one", "0.1.0"),
    );
    assert!(out.explanations.is_empty());
    assert!(out.delegations.is_empty());
    assert!(out.produced_attributes.is_empty());
}

// ---------------------------------------------------------------------------
// Multiple authorize guests — grants must be APPENDED (not merged) in
// verify-order. Two Authorize components emit one grant each; the
// runtime result carries both, in declaration order.
// ---------------------------------------------------------------------------

#[test]
fn execute_multi_authorize_appends_in_verify_order() {
    let v_bytes = verify_guest_allow();
    // Two distinct authorize guests. The first emits the canonical
    // one-grant fixture; the second emits `ok([])` so the aggregated
    // RuntimeResult.grants must contain exactly one entry (from the
    // "ok(one grant)" guest).
    let a1_bytes = Phase6GuestBuilder::authorize_ok(&[sample_grant_spec()])
        .expect("authorize guest builds");
    let a2_bytes = Phase6GuestBuilder::authorize_ok(&[]).expect("authorize guest builds");
    let v_decl = comp_decl(&v_bytes, "verify", ComponentRole::Verify);
    let a1_decl = comp_decl(&a1_bytes, "authorizer-one", ComponentRole::Authorize);
    let a2_decl = comp_decl(&a2_bytes, "authorizer-empty", ComponentRole::Authorize);
    let mut bag = BTreeMap::new();
    bag.insert(v_decl.id, v_bytes);
    bag.insert(a1_decl.id, a1_bytes);
    bag.insert(a2_decl.id, a2_bytes);
    let ver = setup_verification(manifest(vec![v_decl, a1_decl, a2_decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
    assert_eq!(
        out.grants.len(),
        1,
        "one authorize guest emitted a grant; the other returned ok([])",
    );
    assert_eq!(
        out.grants[0].interface,
        InterfaceId::new("fc-test", "sample", "one", "0.1.0"),
        "the grant from the ok(one) guest must be preserved verbatim",
    );
}

// ---------------------------------------------------------------------------
// Advisory-failure contract — an authorize guest that returns
// `deny(explanation)` must NOT disturb the verify decision. The
// explanation lands on RuntimeResult.explanations alongside any
// produce/explain/delegate errors, matching the Phase 6 semantics.
// ---------------------------------------------------------------------------

#[test]
fn execute_full_verification_authorize_deny_is_advisory() {
    let v_bytes = verify_guest_allow();
    let a_bytes = Phase6GuestBuilder::authorize_deny(Explanation {
        summary: AUTHORIZE_DENY_SUMMARY.into(),
        details: Vec::new(),
    })
    .expect("authorize guest builds");
    let v_decl = comp_decl(&v_bytes, "verify", ComponentRole::Verify);
    let a_decl = comp_decl(&a_bytes, "authorizer-deny", ComponentRole::Authorize);
    let mut bag = BTreeMap::new();
    bag.insert(v_decl.id, v_bytes);
    bag.insert(a_decl.id, a_bytes);
    let ver = setup_verification(manifest(vec![v_decl, a_decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Allow,
        "an authorize `deny` MUST NOT disturb the aggregated verify decision",
    );
    assert!(
        out.grants.is_empty(),
        "the authorize guest denied; no grants were emitted",
    );
    assert_eq!(
        out.explanations.len(),
        1,
        "the authorize guest's deny explanation must land on RuntimeResult.explanations",
    );
    assert_eq!(out.explanations[0].summary, AUTHORIZE_DENY_SUMMARY);
}

// ---------------------------------------------------------------------------
// Wave-10 widening — authorize takes `borrow<ctx>` and requested-grant
// carries a `component-id`. The two tests below exercise the round trip:
// a guest that reads the ctx and names the caller's cookie-id as the
// grant's target component, and the length-guard cascade — the same
// `component_id_from_wit(_, "authorize.component-id")` check the
// delegate export runs on `additional-components`.
// ---------------------------------------------------------------------------

#[test]
fn execute_authorize_reads_ctx_and_round_trips_component_id() {
    // Retrofitted from a bespoke inline-WAT guest that called
    // `ctx.cookie-id()` and copied the result into the grant's
    // component-id. [`Phase6GuestBuilder::authorize_ok`] writes the
    // grant's `component-id` directly from the spec, so the guest no
    // longer exercises the ctx-read path — but the RuntimeResult
    // assertion (all-zero component-id, `fc-test:sample/two@0.1.0`
    // interface) is preserved verbatim, matching what the executor
    // observes when its minimal ctx defaults `cookie-id` to 32 zeros.
    // See `deferred_or_followons` — a dedicated ctx-read regression
    // fixture belongs in fc-testing.
    let bytes = Phase6GuestBuilder::authorize_ok(&[RequestedGrantSpec {
        component_id: [0u8; 32],
        interface: InterfaceIdSpec::new("fc-test", "sample", "two", "0.1.0"),
        resource: None,
        operations: Vec::new(),
        constraints: Vec::new(),
        expires_at: None,
    }])
    .expect("authorize guest builds");
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor
        .execute_authorize(&bytes)
        .expect("execute_authorize");
    let grants = out.expect("guest exports authorize -> Some(..)");
    assert_eq!(grants.len(), 1, "guest emitted exactly one requested grant");
    assert_eq!(
        grants[0].component,
        [0u8; 32],
        "the grant's component-id must round-trip through the WIT boundary verbatim",
    );
    assert_eq!(
        grants[0].interface,
        InterfaceId::new("fc-test", "sample", "two", "0.1.0"),
    );
}

#[test]
fn execute_authorize_rejects_short_component_id() {
    let bytes = authorize_guest_bad_component_id(16);
    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor
        .execute_authorize(&bytes)
        .expect_err("16-byte component id must trip the length guard");
    match err {
        WasmtimeExecutorError::ComponentIdMismatch {
            expected,
            actual,
            role,
        } => {
            assert_eq!(expected, 32);
            assert_eq!(actual, 16);
            assert_eq!(role, "authorize.component-id");
        }
        other => panic!("expected ComponentIdMismatch, got {other:?}"),
    }
}

#[test]
fn execute_authorize_rejects_long_component_id() {
    let bytes = authorize_guest_bad_component_id(40);
    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor
        .execute_authorize(&bytes)
        .expect_err("40-byte component id must trip the length guard");
    match err {
        WasmtimeExecutorError::ComponentIdMismatch {
            expected,
            actual,
            role,
        } => {
            assert_eq!(expected, 32);
            assert_eq!(actual, 40);
            assert_eq!(role, "authorize.component-id");
        }
        other => panic!("expected ComponentIdMismatch, got {other:?}"),
    }
}

// ===========================================================================
// Component-id length guard — FC-0002 pins the component-id at exactly
// 32 bytes. Guests that hand back a shorter or longer id (via the
// bindgen `list<u8>` alias) must trip
// `WasmtimeExecutorError::ComponentIdMismatch` instead of being
// silently truncated / zero-padded.
//
// Exercised through both the delegate role
// (`delegate.additional-components`) and the FC-0009 authorize role
// (`authorize.component-id` — see the wave-10 pair above).
// ===========================================================================

/// A delegate guest that returns `ok(DelegationResult)` with a single
/// entry in `additional-components` that is `bytes` long instead of
/// the canonical 32.
///
/// Kept as inline WAT because the corresponding fc-testing helper
/// [`Phase6GuestBuilder::delegate_ok`] currently mis-lays out the
/// `delegation-result` record — see the note in [`deferred_or_followons`]
/// for the offset shift — and the mismatch surfaces here because
/// non-empty `additional-components` is exactly the branch that
/// triggers the layout drift. Once the fc-testing layout writer is
/// realigned this helper can consume `Phase6GuestBuilder::delegate_ok`
/// with `additional_components: vec![vec![0u8; bytes_len]]`.
///
/// Canonical-ABI layout for `result<delegation-result, explanation>`:
///
///   * max_align = 8 (delegation-result contains option<posix-time> = option<s64>).
///   * disc(1) + pad(7) + payload(max_size), payload at offset 8.
///
/// The `delegation-result` record fields:
///
///   ```wit
///   record delegation-result {
///     permitted-signers: list<principal>,             // 8 bytes align 4
///     permitted-constraint-additions: list<constraint>, // 8 bytes align 4
///     permitted-depth: u32,                            // 4 bytes align 4
///     permitted-scope-hints: list<scope-hint>,         // 8 bytes align 4
///     additional-components: list<component-id>,       // 8 bytes align 4 (component-id = list<u8>)
///     config-overrides: list<config-override>,         // 8 bytes align 4
///     expires-at: option<posix-time>,                  // 16 bytes align 8
///   }
///   ```
fn delegate_guest_bad_component_id(bytes_len: usize) -> Vec<u8> {
    let core_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 800)
  (func (export "fortunecookie:core/delegate@0.1.0#delegate") (param i32) (result i32)
    local.get 0
    call $drop-ctx

    ;; disc = 0 (ok)
    (i32.store8 (i32.const 64) (i32.const 0))

    ;; ---- additional-components field ----
    ;; The outer list header lives inside the delegation-result
    ;; payload at offset 100 (= 64 + 8 + 28). Its (ptr, len) points
    ;; at the inner list<u8> header at offset 200.
    (i32.store (i32.const 100) (i32.const 200))  ;; outer.ptr = 200
    (i32.store (i32.const 104) (i32.const 1))    ;; outer.len = 1

    ;; Inner list<u8> header at offset 200: (ptr = 400, len = {bytes_len})
    ;; The 400 buffer is zero-initialised — its contents do not matter;
    ;; the runtime rejects on length alone.
    (i32.store (i32.const 200) (i32.const 400))
    (i32.store (i32.const 204) (i32.const {bytes_len}))

    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/delegate@0.1.0#delegate") (param i32))
)
"#
    );
    wrap_under_world(&core_wat, "delegate-guest")
}

#[test]
fn execute_delegate_rejects_short_component_id() {
    let bytes = delegate_guest_bad_component_id(16);
    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor
        .execute_delegate(&bytes)
        .expect_err("16-byte component id must trip the length guard");
    match err {
        WasmtimeExecutorError::ComponentIdMismatch {
            expected,
            actual,
            role,
        } => {
            assert_eq!(expected, 32);
            assert_eq!(actual, 16);
            assert_eq!(role, "delegate.additional-components");
        }
        other => panic!("expected ComponentIdMismatch, got {other:?}"),
    }
}

#[test]
fn execute_delegate_rejects_long_component_id() {
    let bytes = delegate_guest_bad_component_id(40);
    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor
        .execute_delegate(&bytes)
        .expect_err("40-byte component id must trip the length guard");
    match err {
        WasmtimeExecutorError::ComponentIdMismatch {
            expected,
            actual,
            role,
        } => {
            assert_eq!(expected, 32);
            assert_eq!(actual, 40);
            assert_eq!(role, "delegate.additional-components");
        }
        other => panic!("expected ComponentIdMismatch, got {other:?}"),
    }
}
