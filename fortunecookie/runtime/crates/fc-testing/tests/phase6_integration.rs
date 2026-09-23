//! End-to-end verification that `Phase6GuestBuilder`'s output drives
//! cleanly through the real wasmtime executor.
//!
//! The build side of `Phase6GuestBuilder` is already covered by unit
//! tests in `fc-testing/src/lib.rs` — bytes parse cleanly as a wasm
//! component, and the emitted world matches the intent. This test
//! closes the loop by handing a `produce` guest to
//! `fc_runtime_wasmtime_v48::WasmtimeExecutor::execute_produce` and
//! asserting the attribute list the guest emitted round-trips verbatim
//! through the canonical-ABI lift path.
//!
//! `fc-testing` depends on `fc-runtime-wasmtime-v48` as a dev-dep purely
//! to drive this test. `fc-runtime-wasmtime-v48` already depends on
//! `fc-testing` as a dev-dep; dev-dependency cycles are permitted by
//! cargo (they never participate in the library build graph) so both
//! coexist cleanly.

use std::collections::BTreeMap;

use fc_context::AttributeValue;
use fc_manifest::{ComponentDecl, ComponentRole, ComponentSource, Principal};
use fc_runtime_wasmtime_v48::{WasmtimeExecutor, WasmtimeExecutorError};
use fc_testing::{
    build_signed_envelope, DelegationResult, GuestPrincipal, InterfaceIdSpec, ManifestBuilder,
    Phase6GuestBuilder, RequestedGrantSpec, RequestedGrantSpecRaw, StubSigner,
};

#[test]
fn produce_guest_round_trips_attribute_list_through_execute_produce() {
    // Two attributes chosen to exercise:
    //   * Boolean: the smallest variant (1-byte payload).
    //   * Integer: the align-8 variant (widest payload alignment).
    // Getting both back verbatim across the canonical ABI is the
    // strongest single check for the layout writers in
    // `wat_templates::produce_ok_layout`.
    let input: &[(&str, AttributeValue)] = &[
        ("phase-6.boolean", AttributeValue::Boolean(true)),
        ("phase-6.count", AttributeValue::Integer(-1234)),
    ];

    let bytes = Phase6GuestBuilder::produce(input).expect("build produce guest");
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor
        .execute_produce(&bytes)
        .expect("execute_produce succeeds");
    let attrs = out.expect(
        "guest opts into the produce role, so execute_produce returns Ok(Some(..)); \
         got Ok(None) which would indicate the world / export wiring drifted",
    );

    assert_eq!(attrs.len(), input.len(), "attribute count round-trips");
    for (i, (expected_key, expected_value)) in input.iter().enumerate() {
        assert_eq!(&attrs[i].key, expected_key, "attr {i} key round-trips");
        assert_eq!(
            &attrs[i].value, expected_value,
            "attr {i} value round-trips"
        );
    }
}

#[test]
fn delegate_err_guest_round_trips_explanation_through_execute_delegate() {
    // The delegate role's err() branch is what
    // `runtime/crates/fc-runtime-wasmtime-v48/tests/phase6_exports.rs`
    // (`delegate_guest_err`) hand-rolls today. Driving the fc-testing
    // helper through the same execute_delegate entry point confirms
    // the byte layout `delegate_err_layout` writes matches the shape
    // wit-bindgen lift sees — the same invariant the hand-rolled
    // fixture proved.
    let bytes = Phase6GuestBuilder::delegate_err(fc_context::Explanation {
        summary: "delegate refused".into(),
        details: Vec::new(),
    })
    .expect("build delegate_err guest");
    let executor = WasmtimeExecutor::new().expect("engine");
    match executor.execute_delegate(&bytes) {
        Err(WasmtimeExecutorError::GuestExplanation(exp)) => {
            assert_eq!(exp.summary, "delegate refused");
            assert!(exp.details.is_empty());
        }
        other => panic!("expected GuestExplanation, got {other:?}"),
    }
}

#[test]
fn delegate_ok_populated_result_round_trips_through_execute_delegate() {
    // The delegate role's ok() branch is the most fiddly canonical-ABI
    // layout in the Phase 6 surface: `delegation-result` mixes an
    // align-4 list<principal>, an align-8 option<s64>, and a u32.
    // Driving a fully-populated fixture through `execute_delegate`
    // confirms `delegate_ok_layout` writes bytes wit-bindgen lift can
    // recover — the strongest single check for the layout writer.
    let bytes = Phase6GuestBuilder::delegate_ok(DelegationResult {
        permitted_signers: vec![
            GuestPrincipal::DidWeb("child.example.com".into()),
            GuestPrincipal::DidKey("z6MkExample".into()),
        ],
        permitted_depth: 3,
        expires_at: Some(1_800_000_000),
        ..DelegationResult::default()
    })
    .expect("build delegate_ok guest");
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor
        .execute_delegate(&bytes)
        .expect("execute_delegate succeeds");
    let dr = out.expect("delegate guest opts into role so Ok(Some(..))");
    assert_eq!(dr.permitted_depth, 3);
    assert_eq!(dr.expires_at, Some(1_800_000_000));
    assert_eq!(dr.permitted_signers.len(), 2);
}

#[test]
fn delegate_ok_additional_components_round_trip_through_execute_delegate() {
    // Wave-12 regression guard for the `delegation-result` layout writer.
    // Historically the layout writer in `wat_templates::write_delegation_result`
    // shifted the `additional-components` list header (and every field
    // after `permitted-depth`) by 4 bytes past the canonical-ABI offset.
    // The empty case masked it — writing zeros at the wrong offset still
    // matched zeros at the right one — but a non-empty
    // `additional-components` list surfaced immediately: the runtime's
    // bindgen lift read (ptr, len) from the correct offset, saw
    // whatever bytes the layout writer scribbled there instead, and
    // either read an unrelated pointer or a bogus length.
    //
    // Driving two 32-byte component ids through `execute_delegate` and
    // asserting they land verbatim in the lifted `DelegationResult` is
    // the strongest single check for the fix — it exercises the outer
    // list header, the inner `list<u8>` `(ptr, len)` pairs, and the
    // 32-byte-length guard the runtime enforces on every
    // `additional-components` entry.
    let a = [0xabu8; 32];
    let b = [0xcdu8; 32];
    let bytes = Phase6GuestBuilder::delegate_ok(DelegationResult {
        additional_components: vec![a.to_vec(), b.to_vec()],
        ..DelegationResult::default()
    })
    .expect("build delegate_ok with populated additional_components");
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor
        .execute_delegate(&bytes)
        .expect("execute_delegate succeeds");
    let dr = out.expect("delegate guest opts into role so Ok(Some(..))");
    assert_eq!(
        dr.additional_components.len(),
        2,
        "both component ids must round-trip"
    );
    assert_eq!(
        dr.additional_components[0], a,
        "first 32-byte component id must round-trip verbatim"
    );
    assert_eq!(
        dr.additional_components[1], b,
        "second 32-byte component id must round-trip verbatim"
    );
}

#[test]
fn authorize_ok_guest_round_trips_grant_through_execute_authorize() {
    // The FC-0009 wave-11 `authorize` widened its signature to
    // `borrow<ctx>` and added `component-id` to `requested-grant`.
    // Driving `Phase6GuestBuilder::authorize_ok` through
    // `execute_authorize` confirms the fc-testing layout writer emits
    // bytes wit-bindgen's lift path recovers — the same round-trip the
    // hand-rolled `authorize_guest_ok_one_grant` fixture in
    // `fc-runtime-wasmtime-v48`'s phase6_exports.rs test asserts, but via
    // the shared fc-testing helper.
    let spec = RequestedGrantSpec {
        component_id: [0xA5u8; 32],
        interface: InterfaceIdSpec::new("wasi", "filesystem", "types", "0.2.6"),
        resource: Some("descriptor".into()),
        operations: vec!["read".into(), "stat".into()],
        constraints: Vec::new(),
        expires_at: Some(1_800_003_600),
    };
    let bytes =
        Phase6GuestBuilder::authorize_ok(&[spec.clone()]).expect("build authorize_ok guest");
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor
        .execute_authorize(&bytes)
        .expect("execute_authorize succeeds");
    let grants = out.expect(
        "guest opts into the authorize role, so execute_authorize returns Ok(Some(..)); \
         got Ok(None) which would indicate the world / export wiring drifted",
    );

    assert_eq!(grants.len(), 1, "guest emitted exactly one requested grant");
    assert_eq!(
        grants[0].component, spec.component_id,
        "the guest's canonical 32-byte component-id must round-trip verbatim",
    );
    assert_eq!(
        grants[0].interface.canonical(),
        "wasi:filesystem/types@0.2.6",
        "the guest's interface-id must round-trip verbatim",
    );
    assert_eq!(grants[0].resource.as_deref(), Some("descriptor"));
    assert_eq!(grants[0].operations, spec.operations);
    assert!(grants[0].constraints.is_empty());
    assert_eq!(grants[0].expires_at, spec.expires_at);
}

#[test]
fn authorize_ok_raw_guest_with_canonical_component_round_trips_through_execute_authorize() {
    // The RAW variant of the authorize_ok round-trip. When the caller
    // supplies exactly 32 canonical bytes for `component`, the raw
    // helper's layout is byte-identical (at the header) to what
    // `authorize_ok` emits — the runtime's length guard passes and the
    // grant lifts back to the host with the caller's bytes verbatim.
    //
    // This test proves two things at once:
    //   * `authorize_ok_raw`'s layout writer places the `component-id`
    //     list<u8> header at the right canonical-ABI offset (or the
    //     runtime lift would recover garbage bytes).
    //   * a 32-byte fill lifts cleanly — the raw helper is not "guard
    //     tests only" in the sense of being unable to represent a
    //     canonical grant.
    let spec = RequestedGrantSpecRaw {
        component: vec![0xa5u8; 32],
        interface: InterfaceIdSpec::new("wasi", "filesystem", "types", "0.2.6"),
        resource: Some("descriptor".into()),
        operations: vec!["read".into(), "stat".into()],
        constraints: Vec::new(),
        expires_at: Some(1_800_003_600),
    };
    let bytes = Phase6GuestBuilder::authorize_ok_raw(&[spec.clone()])
        .expect("build authorize_ok_raw guest");
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor
        .execute_authorize(&bytes)
        .expect("execute_authorize succeeds — canonical 32-byte component passes the guard");
    let grants =
        out.expect("guest opts into the authorize role, so execute_authorize returns Ok(Some(..))");

    assert_eq!(grants.len(), 1, "guest emitted exactly one requested grant");
    assert_eq!(
        grants[0].component, [0xa5u8; 32],
        "the guest's 32 caller-supplied bytes must round-trip verbatim",
    );
    assert_eq!(
        grants[0].interface.canonical(),
        "wasi:filesystem/types@0.2.6",
        "the guest's interface-id must round-trip verbatim",
    );
    assert_eq!(grants[0].resource.as_deref(), Some("descriptor"));
    assert_eq!(grants[0].operations, spec.operations);
    assert!(grants[0].constraints.is_empty());
    assert_eq!(grants[0].expires_at, spec.expires_at);
}

#[test]
fn authorize_deny_guest_round_trips_explanation_through_execute_authorize() {
    // The `deny(explanation)` branch surfaces to callers as
    // `WasmtimeExecutorError::GuestExplanation`. Locks in that the
    // fc-testing helper's layout writer matches the wit-bindgen lift
    // shape end-to-end.
    let bytes = Phase6GuestBuilder::authorize_deny(fc_context::Explanation {
        summary: "authorize refused".into(),
        details: Vec::new(),
    })
    .expect("build authorize_deny guest");
    let executor = WasmtimeExecutor::new().expect("engine");
    match executor.execute_authorize(&bytes) {
        Err(WasmtimeExecutorError::GuestExplanation(exp)) => {
            assert_eq!(exp.summary, "authorize refused");
            assert!(exp.details.is_empty());
        }
        other => panic!("expected GuestExplanation, got {other:?}"),
    }
}

#[test]
fn authorize_ok_uses_cookie_id_drives_through_execute_and_lands_on_grants() {
    // Wave 13 wired the FC-0009 authorize path through
    // `WasmtimeExecutor::execute` end-to-end but the wave-11 regression
    // test that exercised `ctx.cookie-id()` inside the authorize retrofit
    // lost its bespoke fixture. `Phase6GuestBuilder::authorize_ok_uses_cookie_id`
    // rebuilds that ctx-read coverage as a shared helper: the emitted
    // guest calls `ctx.cookie-id()`, overwrites the grant's `component-id`
    // in place, and returns `Ok(vec![the grant])`.
    //
    // The end-to-end assertion is `RuntimeResult.grants[0].component ==
    // verification.cookie_id`. The caller's canned
    // `RequestedGrantSpec::component_id` is a "would-have-been" value
    // the guest discards; the assertion `assert_ne!` below locks that
    // in so a future regression that stops overwriting the field would
    // fail the test rather than silently return the caller's stub.

    // The canned "expected" value the caller passes in. Distinct from
    // the envelope's cookie-id (a SHA-256 hash — statistically no chance
    // of collision with all-0x42) so the assert_ne! guard below has
    // teeth.
    let caller_stub_component_id = [0x42u8; 32];
    let spec = RequestedGrantSpec {
        component_id: caller_stub_component_id,
        interface: InterfaceIdSpec::new("wasi", "filesystem", "types", "0.2.6"),
        resource: Some("descriptor".into()),
        operations: vec!["read".into(), "stat".into()],
        constraints: Vec::new(),
        expires_at: Some(1_800_003_600),
    };
    let bytes = Phase6GuestBuilder::authorize_ok_uses_cookie_id(&spec)
        .expect("build authorize_ok_uses_cookie_id");
    let guest_id = fc_artifact::component_id(&bytes);

    // Assemble a manifest carrying the authorize guest. The FC-0009
    // aggregate execute path picks it up from `graph.authorize_order()`,
    // dispatches it as an authorize role, and appends its
    // `ok(list<requested-grant>)` output to `RuntimeResult.grants`.
    let issuer = Principal::did_web("auth.example.com");
    let signer_principal = Principal::did_web("signer.example.com");
    let manifest = ManifestBuilder::new(issuer)
        .issued(1_800_000_000)
        .expires(1_800_003_600)
        .component(ComponentDecl {
            id: guest_id,
            name: "authorizer".into(),
            role: ComponentRole::Authorize,
            source: ComponentSource::Embedded,
            imports: Vec::new(),
            provides: Vec::new(),
            consumes: Vec::new(),
            config: BTreeMap::new(),
        })
        .build();

    let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    bag.insert(guest_id, bytes);
    let signer = StubSigner::ed25519(signer_principal.clone());
    let (envelope_bytes, _cookie_id) =
        build_signed_envelope(&manifest, bag, &signer).expect("issue");

    let verifier = fc_verify::Verifier::builder()
        .trusted_signer(signer_principal)
        .now(1_800_000_100)
        .build()
        .expect("verifier builds");
    let verification = verifier.verify(&envelope_bytes).expect("verify");

    // Drive the whole verification through the FC-0009 aggregate path.
    let executor = WasmtimeExecutor::new().expect("engine");
    let result = executor
        .execute(&verification)
        .expect("execute succeeds — the authorize guest returns ok(...)");

    assert_eq!(
        result.grants.len(),
        1,
        "the authorize guest emitted exactly one requested grant",
    );
    // The main assertion — the guest copied ctx.cookie-id() over the
    // grant's `component-id` field, so the grant that lands on
    // RuntimeResult must carry the envelope's canonical cookie id.
    assert_eq!(
        result.grants[0].component, verification.cookie_id,
        "grant.component MUST equal the envelope's cookie id (the guest \
         reads ctx.cookie-id() and writes it into the grant's component-id \
         field before returning)",
    );
    // Belt-and-braces: the caller's stub value MUST have been discarded.
    // If a future regression skips the ctx.cookie-id() copy, the fixture
    // would return the caller's baked-in stub instead — this assert
    // catches that regression.
    assert_ne!(
        result.grants[0].component, caller_stub_component_id,
        "the caller-supplied RequestedGrantSpec.component_id ({:02x?}) \
         must have been overwritten by ctx.cookie-id()",
        caller_stub_component_id,
    );
    // And the non-component-id fields flow through unchanged.
    assert_eq!(
        result.grants[0].interface.canonical(),
        "wasi:filesystem/types@0.2.6",
    );
    assert_eq!(result.grants[0].resource.as_deref(), Some("descriptor"));
    assert_eq!(result.grants[0].operations, spec.operations);
    assert!(result.grants[0].constraints.is_empty());
    assert_eq!(result.grants[0].expires_at, spec.expires_at);
}

#[test]
fn no_role_guest_surfaces_as_ok_none_in_execute_produce() {
    // The complementary path — a guest that opts into no role exports
    // surfaces as Ok(None) rather than a trap. Locks in the
    // opt-out contract for Phase 6 helpers.
    let bytes = Phase6GuestBuilder::no_role_guest().expect("build no-role guest");
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor
        .execute_produce(&bytes)
        .expect("execute_produce succeeds");
    assert!(
        out.is_none(),
        "no-role guest MUST surface as Ok(None) from execute_produce",
    );
}
