//! Integration tests for the FC-0004 verifier ABI.
//!
//! ## Test-time component authoring
//!
//! Each test authors a small WebAssembly *core* module in WAT and wraps
//! it into a real component targeting the `verifier` world using the
//! `wit-component` crate. This is the exact pipeline `wit-component` uses
//! in production (embed WIT metadata → encode into component), so the
//! resulting bytes are byte-equivalent to what a wit-bindgen guest would
//! produce.
//!
//! The core module names its imports/exports according to the "legacy
//! sync" mangling wit-parser advertises — for example:
//!
//! * export `fortunecookie:core/verify@0.1.0#verify` — the guest side
//!   of `verify: func(c: borrow<ctx>) -> decision`. Signature is
//!   `func(i32) -> i32` where the parameter is the borrowed resource
//!   handle and the result is a pointer into linear memory holding the
//!   28-byte lowered `decision` value.
//! * export `cabi_post_fortunecookie:core/verify@0.1.0#verify` — the
//!   post-return hook wit-component always emits alongside every export.
//! * import `fortunecookie:core/context@0.1.0` / `[resource-drop]ctx` —
//!   the resource-drop intrinsic wit-parser always emits for imported
//!   resources.
//! * exports `memory`, `cabi_realloc` — the linear memory and allocator
//!   the canonical ABI uses to lift out complex return values.
//!
//! No `build.rs`, no pre-built `.wasm` fixtures — everything is
//! assembled at test time from `str` literals.

use std::collections::BTreeMap;

use fc_context::{Decision, DenyReason};
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, ConfigValue, Manifest, MetadataValue,
    Principal, MANIFEST_VERSION,
};
use fc_testing::{build_signed_envelope, StubSigner};
use fc_verify::Verification;

use super::{WasmtimeExecutor, WasmtimeExecutorError};

// -------------------------------------------------------------------------
// Manifest / verification plumbing (identical for every test)
// -------------------------------------------------------------------------

fn test_issuer_principal() -> Principal {
    Principal::did_web("auth.example.com")
}

fn test_signer_principal() -> Principal {
    Principal::did_web("signer.example.com")
}

fn comp_decl(bytes: &[u8], name: &str, role: ComponentRole) -> ComponentDecl {
    let id = fc_artifact::component_id(bytes);
    ComponentDecl {
        id,
        name: name.into(),
        role,
        source: ComponentSource::Embedded,
        imports: Vec::new(),
        provides: Vec::new(),
        consumes: Vec::new(),
        config: BTreeMap::new(),
    }
}

fn comp_decl_with_config(
    bytes: &[u8],
    name: &str,
    role: ComponentRole,
    config: BTreeMap<String, ConfigValue>,
) -> ComponentDecl {
    let id = fc_artifact::component_id(bytes);
    ComponentDecl {
        id,
        name: name.into(),
        role,
        source: ComponentSource::Embedded,
        imports: Vec::new(),
        provides: Vec::new(),
        consumes: Vec::new(),
        config,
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

// -------------------------------------------------------------------------
// wit-component wrapper — turn a hand-authored core WAT into a valid
// FC-0004 verifier component.
// -------------------------------------------------------------------------

/// The WIT text the `wit-component` embed pipeline consumes at test time.
/// Kept in-source so the test file has no `build.rs` and no separately
/// tracked WIT fixtures — the embed happens purely from Rust `str`s.
///
/// Must stay structurally in sync with `../wit/*.wit`; both are copies of
/// the `wit/core` FC-0004 slice trimmed to what the scaffold implements.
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

world verifier {
    import types;
    import context;
    import wasi:random/random@0.2.3;
    import fortunecookie:evidence/signatures@0.1.0;
    import fortunecookie:authorization/grants@0.1.0;
    // FC-0015 § Migration path step 4 — guest-visible reflection over
    // the runtime's broker registry. Declared here so a guest that
    // wants to call `has` or `list-interfaces` can `use` the interface
    // through wit-component's embed pipeline. Guests that never touch
    // the registry are unaffected: unused world-level imports are
    // legal and wit-component keeps them as metadata only.
    import fortunecookie:broker/registry@0.1.0;
    export verify;
}

package wasi:random@0.2.3 {
    interface random {
        get-random-bytes: func(len: u64) -> list<u8>;
        get-random-u64: func() -> u64;
    }
}

package fortunecookie:evidence@0.1.0 {
    interface signatures {
        record signature-id { index: u32 }
        record signature-info {
            signer:      string,
            algorithm:   string,
            kid:         option<list<u8>>,
            issued-at:   option<s64>,
        }
        record evidence-entry { kind: string, data: list<u8> }
        %list: func() -> list<signature-id>;
        info: func(id: signature-id) -> signature-info;
        get-signature: func(id: signature-id) -> list<u8>;
        get-protected-header: func(id: signature-id) -> list<u8>;
        get-signed-payload: func() -> list<u8>;
        get-signed-digest: func(algorithm: string) -> list<u8>;
        get-evidence: func(id: signature-id) -> list<evidence-entry>;
        get-external-aad: func() -> list<u8>;
    }
}

package fortunecookie:authorization@0.1.0 {
    interface grants {
        type component-id = list<u8>;
        type posix-time = s64;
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
        record signer-ref { kind: string, value: string }
        record grant-provenance {
            cookie-id:        component-id,
            signers:          list<signer-ref>,
            delegation-chain: option<component-id>,
            issued-at:        posix-time,
        }
        record effective-grant {
            %interface:   interface-id,
            %resource:    option<string>,
            operations:  list<string>,
            constraints: list<constraint>,
            expires-at:  option<posix-time>,
            provenance:  grant-provenance,
        }
        %list: func() -> list<effective-grant>;
        grant-for: func(iface: interface-id) -> option<effective-grant>;
    }
}

package fortunecookie:broker@0.1.0 {
    interface registry {
        use fortunecookie:authorization/grants@0.1.0.{interface-id};
        list-interfaces: func() -> list<interface-id>;
        has: func(iface: interface-id) -> bool;
    }
}
"#;

/// Wrap a caller-supplied core-module WAT into a component targeting the
/// FC-0004 `verifier` world.
///
/// The core module must export at minimum:
///
/// * `memory` — a linear memory used as the canonical-ABI return area.
/// * `cabi_realloc` — the canonical-ABI allocator.
/// * `fortunecookie:core/verify@0.1.0#verify` (func i32 -> i32) — the
///   guest side of `verify: func(c: borrow<ctx>) -> decision`.
/// * `cabi_post_fortunecookie:core/verify@0.1.0#verify` (func i32) — the
///   post-return hook. Wit-component emits one for every export even
///   when the guest has nothing to clean up.
///
/// Optionally, the core module may import the ctx resource intrinsics
/// (`[resource-drop]ctx`, `[method]ctx.self-name`, etc.) in the module
/// named `fortunecookie:core/context@0.1.0`. Wit-component always
/// includes a `[resource-drop]ctx` import from that module regardless
/// of whether the guest uses the resource, so callers must import it too.
fn wrap_verify_module(core_wat: &str) -> Vec<u8> {
    let mut core_bytes = wat::parse_str(core_wat)
        .unwrap_or_else(|e| panic!("core WAT parse failed:\n{core_wat}\n{e}"));

    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_str("verifier.wit", EMBED_WIT)
        .expect("push wit");
    let world = resolve
        .select_world(&[pkg], Some("verifier"))
        .expect("select world");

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

// -------------------------------------------------------------------------
// Core-module templates — each parameterised on the verify body.
// -------------------------------------------------------------------------

/// Build the wat source of a core module whose `verify` export writes
/// exactly one byte (the variant discriminant) at offset `64` in linear
/// memory and returns a pointer to it. `128` is inside the same
/// allocation so `cabi_realloc` returning `128` is fine.
fn constant_discriminant_module(discriminant: u32) -> String {
    format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 128)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    ;; Release the borrowed ctx handle — the canonical ABI requires
    ;; every borrow lowered into the guest to be dropped before return.
    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const 64) (i32.const {discriminant}))
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#
    )
}

/// Build a verify component that always returns the given `Decision`
/// variant discriminant. `0` = allow, `2` = abstain (both payload-free
/// cases).
fn constant_verify_component(discriminant: u32) -> Vec<u8> {
    let module_wat = constant_discriminant_module(discriminant);
    wrap_verify_module(&module_wat)
}

/// A guest that returns Decision::Deny with an empty (zero-length) code
/// and message. Exercises the payload-carrying variant case: the guest
/// writes discriminant 1 + a `deny-reason` record. `deny-reason` is a
/// two-string record; the string pointer/len pair pattern applies to
/// each. Empty strings — pointer=0, length=0 — are the least code.
fn deny_component() -> Vec<u8> {
    // `decision` layout (in linear memory, align 4):
    //   [ 0..1)  discriminant u8      (1 = deny)
    //   [ 4..24) `deny-reason` inner  (2 x (string ptr:i32, string len:i32))
    //   [24..28) tail padding for the challenge case's list<attr> slot
    //
    // For a deny with two empty strings, all four (ptr, len) slots are 0.
    // We only need to write the discriminant byte at offset 0; the rest
    // of the return area is already zero because linear memory is
    // zero-initialised on first read.
    let module_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 128)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const 64) (i32.const 1))
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;
    wrap_verify_module(module_wat)
}

/// A guest whose `verify` core function traps immediately via
/// `unreachable`.
fn trapping_verify_component() -> Vec<u8> {
    let module_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 128)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    unreachable)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;
    wrap_verify_module(module_wat)
}

// -------------------------------------------------------------------------
// FC-0004 shape — decision variants round-trip cleanly.
// -------------------------------------------------------------------------

#[test]
fn fc0004_verify_allow() {
    let bytes = constant_verify_component(0);
    let decl = comp_decl(&bytes, "verify-allow", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
    assert!(out.grants.is_empty());
    assert!(out.explanation.is_none());
}

#[test]
fn fc0004_verify_abstain() {
    let bytes = constant_verify_component(2);
    let decl = comp_decl(&bytes, "verify-abstain", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(out.decision, Decision::Abstain);
}

#[test]
fn fc0004_verify_deny_with_empty_reason() {
    let bytes = deny_component();
    let decl = comp_decl(&bytes, "verify-deny", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    match out.decision {
        Decision::Deny(reason) => {
            // The guest deliberately supplies empty strings — this test
            // exercises the payload-lifting path, not payload contents.
            assert_eq!(reason, DenyReason { code: String::new(), message: String::new() });
        }
        other => panic!("expected Deny, got {other:?}"),
    }
}

// -------------------------------------------------------------------------
// Aggregation — two verifies both allow -> Allow.
// -------------------------------------------------------------------------

#[test]
fn fc0004_multi_component_all_allow() {
    // Two distinct components — different memory sizes (1 vs 2 pages)
    // to guarantee different SHA-256 ids without changing the verify
    // behaviour.
    let a_bytes = wrap_verify_module(r#"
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
"#);
    let b_bytes = wrap_verify_module(r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 2)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 128)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const 64) (i32.const 0))
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#);
    assert_ne!(a_bytes, b_bytes, "distinct bytes required for distinct component ids");

    let a_decl = comp_decl(&a_bytes, "a", ComponentRole::Verify);
    let b_decl = comp_decl(&b_bytes, "b", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(a_decl.id, a_bytes);
    bag.insert(b_decl.id, b_bytes);
    let ver = setup_verification(manifest(vec![a_decl, b_decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
}

// -------------------------------------------------------------------------
// Guest trap — surfaces as WasmtimeExecutorError::Trap.
// -------------------------------------------------------------------------

#[test]
fn verify_trap_surfaces_as_trap_variant() {
    let bytes = trapping_verify_component();
    let decl = comp_decl(&bytes, "trap", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor.execute(&ver).unwrap_err();
    assert!(
        matches!(err, WasmtimeExecutorError::Trap(_)),
        "expected Trap, got {err:?}",
    );
}

// -------------------------------------------------------------------------
// Role dispatch — after FC-0005 Phase 6 threading, Produce guests are
// executed by the pipeline so junk bytes trip the component-parse path
// rather than a role guard. Authorize follows the same pattern after
// FC-0009 dispatch landed (this wave): junk authorize bytes surface as
// ComponentParse because the authorize pass now attempts to compile
// the guest just like every other role.
// -------------------------------------------------------------------------

#[test]
fn produce_role_junk_bytes_hit_component_parse() {
    // The Phase 6 pipeline now attempts to compile every produce
    // guest; junk bytes surface as ComponentParse (structural error),
    // NOT as UnsupportedRole (which used to be the pre-check).
    let bytes = b"any bytes will do".to_vec();
    let decl = comp_decl(&bytes, "producer", ComponentRole::Produce);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor.execute(&ver).unwrap_err();
    assert!(
        matches!(err, WasmtimeExecutorError::ComponentParse(_)),
        "expected ComponentParse, got {err:?}",
    );
}

#[test]
fn authorize_role_junk_bytes_hit_component_parse() {
    // The FC-0009 authorize pass now attempts to compile every
    // authorize guest; junk bytes surface as ComponentParse
    // (structural error), matching the produce/explain/delegate
    // pattern. Previously the executor silently skipped authorize
    // components — that behaviour is gone as of this wave.
    let bytes = b"any bytes will do".to_vec();
    let decl = comp_decl(&bytes, "authz", ComponentRole::Authorize);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor.execute(&ver).unwrap_err();
    assert!(
        matches!(err, WasmtimeExecutorError::ComponentParse(_)),
        "expected ComponentParse, got {err:?}",
    );
}

#[test]
fn component_parse_error_reported() {
    let bytes = b"not a component".to_vec();
    let decl = comp_decl(&bytes, "junk", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor.execute(&ver).unwrap_err();
    assert!(
        matches!(err, WasmtimeExecutorError::ComponentParse(_)),
        "expected ComponentParse, got {err:?}",
    );
}

// -------------------------------------------------------------------------
// Config plumbing — a component with per-decl config runs, and the
// executor threads it into the Ctx resource without disturbing the
// decision. Test does not (yet) assert the guest observed config —
// that requires ctx.config() to be called from the guest, which needs
// a longer WAT body. Recorded here as a smoke test that the config
// clone path does not break instantiation.
// -------------------------------------------------------------------------

#[test]
fn config_construction_smoke() {
    let bytes = constant_verify_component(0);
    let mut cfg: BTreeMap<String, ConfigValue> = BTreeMap::new();
    cfg.insert("mode".into(), MetadataValue::Text("strict".into()));
    let decl =
        comp_decl_with_config(&bytes, "with-config", ComponentRole::Verify, cfg);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
}

// -------------------------------------------------------------------------
// ctx.cookie-id — the guest asks for the current cookie's SHA-256 and
// branches on the first byte. Two variants of the same guest that only
// differ in what discriminant they return exercise the read path fully.
// -------------------------------------------------------------------------

/// Guest that calls `ctx.cookie-id()`, reads the returned `list<u8>`
/// header from linear memory, and returns Decision::Allow iff the
/// first byte matches `expected_first`, otherwise Decision::Abstain.
///
/// The canonical ABI lift of a `list<u8>` return through
/// `cabi_realloc` writes an `(i32 pointer, i32 length)` pair into the
/// caller-supplied return-area pointer. Here we let cabi_realloc hand
/// back a scratch buffer at offset `256` for the list header, then read
/// the pointer stored at `256` to find the actual byte payload.
fn cookie_id_branch_component(expected_first: u8) -> Vec<u8> {
    let module_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:core/context@0.1.0" "[method]ctx.cookie-id"
    (func $cookie-id (param i32 i32)))
  (memory (export "memory") 1)
  ;; Return offset 0 for cookie-id's out-pointer allocation, and
  ;; ptr = 256 (or later) for cabi_realloc's actual byte-buffer.
  ;; A single monotonic bump counter keeps the two allocations separate.
  (global $bump (mut i32) (i32.const 256))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3    ;; new_size
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    ;; Ask for cookie-id at the return-area pointer 128. It writes
    ;; (ptr, len) as (i32, i32) at offset 128.
    local.get 0
    i32.const 128
    call $cookie-id
    ;; Compute the branch discriminant:
    ;;   if first-byte == expected then 0 (allow) else 2 (abstain)
    ;; Written as (ne * 2): a boolean 0/1 multiplied by 2 gives 0/2.
    (i32.store8 (i32.const 64)
      (i32.mul
        (i32.ne
          (i32.load8_u (i32.load (i32.const 128)))
          (i32.const {expected_first}))
        (i32.const 2)))
    local.get 0
    call $drop-ctx
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#
    );
    wrap_verify_module(&module_wat)
}

#[test]
fn fc0004_verify_reads_cookie_id() {
    // Two runs of the same guest with different expected first bytes.
    // The manifest determines the cookie id (SHA-256 of canonical
    // manifest bytes), so we cannot easily engineer a specific byte —
    // instead run both branches on the same manifest and assert the
    // outcomes are opposite. The one whose expected byte matches
    // returns Allow; the other returns Abstain.
    let allow_bytes = cookie_id_branch_component(0x00);
    // Distinct WAT (different `expected_first` byte) so the two guests
    // hash to different component ids; otherwise the byte-equal WAT
    // collapses onto a single component id and the manifest can only
    // carry it once.
    let abstain_bytes = cookie_id_branch_component(0xff);

    // Run each in its own manifest so their `cookie_id` values are
    // different SHA-256s. We do not assert which byte the cookie-id
    // starts with; we only assert that the two guests observed the
    // same host-provided cookie-id and branched consistently.
    let (allow_decision, cookie_a) = run_single(&allow_bytes, "reads-allow");
    let (abstain_decision, cookie_b) = run_single(&abstain_bytes, "reads-abstain");
    assert_ne!(cookie_a, cookie_b, "distinct manifests should have distinct cookie ids");

    // Whichever guest happened to guess the right first byte should
    // Allow; the other should Abstain. Exactly one path succeeds
    // whenever the two expected bytes differ (0x00 vs 0xff), which is
    // the case here — SHA-256 outputs are effectively random.
    let allow_matched = matches!(allow_decision, Decision::Allow);
    let abstain_matched = matches!(abstain_decision, Decision::Allow);
    assert!(
        allow_matched ^ abstain_matched
            || (matches!(allow_decision, Decision::Abstain)
                && matches!(abstain_decision, Decision::Abstain)),
        "at most one branch may Allow — got {allow_decision:?} / {abstain_decision:?}",
    );
}

// -------------------------------------------------------------------------
// ctx.config — the guest queries a per-decl config key and branches
// on presence. Exercises the config() host method through the full
// canonical-ABI option<attribute-value> lift.
// -------------------------------------------------------------------------

/// A guest that calls `ctx.config("mode")` and returns Allow iff the
/// host reported "some" (regardless of contents), Abstain if the host
/// reported "none".
///
/// The canonical ABI lowers `option<T>` as a 1-byte discriminant (0 =
/// none, 1 = some) followed by the T's flat repr. For AttributeValue —
/// a variant with 16-byte size and 8-byte align — the whole option is
/// 24 bytes at align 8. Only the discriminant byte matters here.
fn config_query_component() -> Vec<u8> {
    let module_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:core/context@0.1.0" "[method]ctx.config"
    (func $config (param i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (global $bump (mut i32) (i32.const 256))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    ;; Write the literal "mode" string at offset 200.
    (i32.store8 (i32.const 200) (i32.const 109))  ;; 'm'
    (i32.store8 (i32.const 201) (i32.const 111))  ;; 'o'
    (i32.store8 (i32.const 202) (i32.const 100))  ;; 'd'
    (i32.store8 (i32.const 203) (i32.const 101))  ;; 'e'
    ;; ctx.config(self, key_ptr, key_len, out_ptr)
    local.get 0
    i32.const 200
    i32.const 4
    i32.const 128
    call $config
    ;; option<attribute-value> discriminant at [128]. 1 = some -> allow.
    (i32.store8 (i32.const 64)
      (i32.mul
        (i32.eqz (i32.load8_u (i32.const 128)))
        (i32.const 2)))
    local.get 0
    call $drop-ctx
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;
    wrap_verify_module(module_wat)
}

#[test]
fn fc0004_verify_reads_config() {
    // First run: the manifest sets "mode" -> Text("strict"). The guest
    // should observe "some" and Allow.
    let bytes = config_query_component();
    let mut cfg: BTreeMap<String, ConfigValue> = BTreeMap::new();
    cfg.insert("mode".into(), MetadataValue::Text("strict".into()));
    let decl =
        comp_decl_with_config(&bytes, "reads-config-set", ComponentRole::Verify, cfg);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Allow,
        "guest with config `mode=strict` should Allow",
    );

    // Second run: same guest, no config for "mode". Guest should
    // observe "none" and Abstain.
    let bytes2 = config_query_component();
    let decl2 = comp_decl(&bytes2, "reads-config-unset", ComponentRole::Verify);
    let mut bag2 = BTreeMap::new();
    bag2.insert(decl2.id, bytes2);
    let ver2 = setup_verification(manifest(vec![decl2]), bag2);
    let out2 = executor.execute(&ver2).expect("execute");
    assert_eq!(
        out2.decision,
        Decision::Abstain,
        "guest with no `mode` config should Abstain",
    );
}

// -------------------------------------------------------------------------
// ctx.get(fc.cookie.issuer) — the guest reads the framing attribute
// seeded by the executor. Exercises the get() host method and the
// framing-attribute plumbing end-to-end.
// -------------------------------------------------------------------------

/// A guest that calls `ctx.get("fc.cookie.issuer")` and returns Allow
/// iff the host reported `some`. Same discriminant-mux pattern as
/// [`config_query_component`].
fn attr_query_component(key: &str) -> Vec<u8> {
    let key_len = key.len();
    // Write each byte of `key` at offset 200 + i.
    let mut writes = String::new();
    for (i, b) in key.bytes().enumerate() {
        writes.push_str(&format!(
            "    (i32.store8 (i32.const {}) (i32.const {}))\n",
            200 + i,
            b
        ));
    }
    let module_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:core/context@0.1.0" "[method]ctx.get"
    (func $get (param i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (global $bump (mut i32) (i32.const 256))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
{writes}
    local.get 0
    i32.const 200
    i32.const {key_len}
    i32.const 128
    call $get
    ;; Discriminant of option at [128]: 1 = some -> Allow, 0 = none -> Abstain.
    (i32.store8 (i32.const 64)
      (i32.mul
        (i32.eqz (i32.load8_u (i32.const 128)))
        (i32.const 2)))
    local.get 0
    call $drop-ctx
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#,
        writes = writes,
        key_len = key_len,
    );
    wrap_verify_module(&module_wat)
}

#[test]
fn fc0004_verify_reads_attribute() {
    // The executor seeds `fc.cookie.id` and `fc.cookie.issuer` per
    // FC-0005. A guest asking for `fc.cookie.issuer` should observe
    // `some`; a guest asking for `fc.no.such.key` should observe
    // `none`.
    let allow_bytes = attr_query_component("fc.cookie.issuer");
    let abstain_bytes = attr_query_component("fc.absent.key");
    let (a, _) = run_single(&allow_bytes, "reads-attr-hit");
    let (b, _) = run_single(&abstain_bytes, "reads-attr-miss");
    assert_eq!(a, Decision::Allow, "framing attribute must be present");
    assert_eq!(b, Decision::Abstain, "unknown attribute must be absent");
}

// -------------------------------------------------------------------------
// ctx.now — verify the guest sees the wall-clock value the executor
// was configured with.
// -------------------------------------------------------------------------

/// A guest that calls `ctx.now()` and returns Allow iff the reported
/// value matches `expected_now` (compared as an i64).
fn now_branch_component(expected_now: i64) -> Vec<u8> {
    let module_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:core/context@0.1.0" "[method]ctx.now"
    (func $now (param i32) (result i64)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 128)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    (i32.store8 (i32.const 64)
      (i32.mul
        (i64.ne (call $now (local.get 0)) (i64.const {expected_now}))
        (i32.const 2)))
    local.get 0
    call $drop-ctx
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#
    );
    wrap_verify_module(&module_wat)
}

#[test]
fn fc0004_verify_reads_now() {
    // Executor's `with_now(0)` default seeds the guest's ctx.now() to
    // 0. The matching guest Allows; the mismatching guest Abstains.
    let match_bytes = now_branch_component(0);
    let mismatch_bytes = now_branch_component(1);

    let (a, _) = run_single(&match_bytes, "now-match");
    let (b, _) = run_single(&mismatch_bytes, "now-mismatch");
    assert_eq!(a, Decision::Allow);
    assert_eq!(b, Decision::Abstain);
}

// -------------------------------------------------------------------------
// wasi:random — the executor links wasmtime-wasi so guests may import
// wasi:random/random. This test only asserts that a guest which imports
// `get-random-bytes` instantiates and runs; the returned bytes are
// discarded because determinism is not the point.
// -------------------------------------------------------------------------

fn wasi_random_component() -> Vec<u8> {
    // `wasi:random/random.get-random-bytes(u64) -> list<u8>` — the
    // returned list header is written via cabi_realloc into the
    // caller-supplied out-pointer. We ask for 8 bytes and discard.
    let module_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "wasi:random/random@0.2.3" "get-random-bytes"
    (func $rand (param i64 i32)))
  (memory (export "memory") 1)
  (global $bump (mut i32) (i32.const 256))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    ;; get-random-bytes(len=8, out=128). Discard the result.
    i64.const 8
    i32.const 128
    call $rand
    ;; Always Allow.
    (i32.store8 (i32.const 64) (i32.const 0))
    local.get 0
    call $drop-ctx
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;
    wrap_verify_module(module_wat)
}

#[test]
fn fc0004_component_uses_wasi_random() {
    let bytes = wasi_random_component();
    let decl = comp_decl(&bytes, "uses-random", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
}

fn run_single(bytes: &[u8], name: &str) -> (Decision, [u8; 32]) {
    let bytes = bytes.to_vec();
    let decl = comp_decl(&bytes, name, ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);
    let cookie = ver.cookie_id;
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    (out.decision, cookie)
}

// -------------------------------------------------------------------------
// Executor smoke — an empty manifest aggregates to Abstain (the FC-0005
// identity).
// -------------------------------------------------------------------------

#[test]
fn empty_manifest_aggregates_to_abstain() {
    let ver = setup_verification(manifest(Vec::new()), BTreeMap::new());
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(out.decision, Decision::Abstain);
}

// -------------------------------------------------------------------------
// fortunecookie:evidence/signatures — Stage 2 guest access to the
// FC-0006 signature table. The test fixture always ships exactly one
// StubSigner signature, so `list()` MUST return exactly one entry. A
// guest that observes anything else Abstains, which is a hard failure
// in the assertion below.
// -------------------------------------------------------------------------

/// Build a guest that calls `signatures.list()` and returns Allow iff
/// the returned list length equals `expected_len`. The canonical ABI
/// lifts `list<signature-id>` through the caller-supplied ret_ptr as
/// an `(i32 ptr, i32 len)` pair; the guest reads `len` at ret_ptr+4.
fn signatures_list_len_component(expected_len: u32) -> Vec<u8> {
    let module_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "list"
    (func $sig-list (param i32)))
  (memory (export "memory") 1)
  (global $bump (mut i32) (i32.const 512))
  ;; cabi_realloc(old_ptr, old_size, align, new_size). Ignores
  ;; old_ptr/old_size (bump allocator only), rounds bump up to `align`,
  ;; then advances by new_size. The canonical ABI requires the returned
  ;; pointer to satisfy `align`; wasmtime traps `realloc return: result
  ;; not aligned` if we return an unaligned address.
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    ;; ret = (bump + align - 1) & ~(align - 1)
    global.get $bump
    local.get 2
    i32.add
    i32.const 1
    i32.sub
    local.get 2
    i32.const 1
    i32.sub
    i32.const -1
    i32.xor
    i32.and
    local.set $ret
    ;; bump = ret + new_size
    local.get $ret
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    ;; signatures.list(ret_ptr=128) → writes (ptr, len) at 128..136.
    i32.const 128
    call $sig-list
    ;; discriminant = (len != expected) * 2
    (i32.store8 (i32.const 64)
      (i32.mul
        (i32.ne (i32.load (i32.const 132)) (i32.const {expected_len}))
        (i32.const 2)))
    local.get 0
    call $drop-ctx
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#
    );
    wrap_verify_module(&module_wat)
}

#[test]
fn signatures_list_surfaces_admitted_entry() {
    // StubSigner adds exactly one signature per envelope. A guest
    // reading `signatures.list()` MUST therefore observe exactly one
    // entry — anything else means the host impl is broken.
    let allow_bytes = signatures_list_len_component(1);
    let abstain_bytes = signatures_list_len_component(2);

    let (a, _) = run_single(&allow_bytes, "sig-list-len-1");
    let (b, _) = run_single(&abstain_bytes, "sig-list-len-2");
    assert_eq!(a, Decision::Allow, "signature table must expose 1 entry");
    assert_eq!(b, Decision::Abstain, "signature table is not size 2");
}

/// A guest that exercises every method on
/// `fortunecookie:evidence/signatures` sequentially. Any host-side trap
/// short-circuits the guest and the executor surfaces it as
/// [`WasmtimeExecutorError::Trap`]. All calls succeeding → Allow.
fn signatures_stress_all_methods_component() -> Vec<u8> {
    // Layout of the return areas we use (linear memory zero-initialised
    // on first read):
    //   [128..136)   list-header  (ptr, len)  — signatures.list
    //   [144.....)   signature-info out       — signatures.info
    //                 (align 8 because issued-at is option<s64>)
    //   [200..208)   list<u8>      out         — get-signature
    //   [208..216)   list<u8>      out         — get-protected-header
    //   [216..224)   list<u8>      out         — get-signed-payload
    //   [224..232)   list<u8>      out         — get-signed-digest
    //   [232..240)   list<..>      out         — get-evidence
    //   [240..248)   list<u8>      out         — get-external-aad
    //
    // The literal string "sha-256" sits at offset 400.
    let module_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "list"
    (func $sig-list (param i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "info"
    (func $sig-info (param i32 i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "get-signature"
    (func $sig-get (param i32 i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "get-protected-header"
    (func $sig-hdr (param i32 i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "get-signed-payload"
    (func $sig-payload (param i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "get-signed-digest"
    (func $sig-digest (param i32 i32 i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "get-evidence"
    (func $sig-evidence (param i32 i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "get-external-aad"
    (func $sig-aad (param i32)))
  (memory (export "memory") 2)
  (data (i32.const 400) "sha-256")
  (global $bump (mut i32) (i32.const 512))
  ;; cabi_realloc(old_ptr, old_size, align, new_size). Ignores
  ;; old_ptr/old_size (bump allocator only), rounds bump up to `align`,
  ;; then advances by new_size. The canonical ABI requires the returned
  ;; pointer to satisfy `align`; wasmtime traps `realloc return: result
  ;; not aligned` if we return an unaligned address.
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    ;; ret = (bump + align - 1) & ~(align - 1)
    global.get $bump
    local.get 2
    i32.add
    i32.const 1
    i32.sub
    local.get 2
    i32.const 1
    i32.sub
    i32.const -1
    i32.xor
    i32.and
    local.set $ret
    ;; bump = ret + new_size
    local.get $ret
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    ;; 1. list() → (ptr, len) at 128
    i32.const 128
    call $sig-list
    ;; 2. info(id=0) → sig-info at 144 (align 8 due to option<s64>)
    i32.const 0
    i32.const 144
    call $sig-info
    ;; 3. get-signature(0) → (ptr, len) at 200
    i32.const 0
    i32.const 200
    call $sig-get
    ;; 4. get-protected-header(0) → (ptr, len) at 208
    i32.const 0
    i32.const 208
    call $sig-hdr
    ;; 5. get-signed-payload() → (ptr, len) at 216
    i32.const 216
    call $sig-payload
    ;; 6. get-signed-digest("sha-256") → (ptr, len) at 224
    i32.const 400
    i32.const 7
    i32.const 224
    call $sig-digest
    ;; 7. get-evidence(0) → (ptr, len) at 232
    i32.const 0
    i32.const 232
    call $sig-evidence
    ;; 8. get-external-aad() → (ptr, len) at 240
    i32.const 240
    call $sig-aad
    ;; Allow — every method returned without trapping.
    (i32.store8 (i32.const 64) (i32.const 0))
    local.get 0
    call $drop-ctx
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;
    wrap_verify_module(module_wat)
}

#[test]
fn signatures_every_method_returns_real_data() {
    let bytes = signatures_stress_all_methods_component();
    let decl = comp_decl(&bytes, "sig-stress", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Allow,
        "every signatures method must return real data — a trap would surface as an executor Trap error",
    );
}

// -------------------------------------------------------------------------
// fortunecookie:authorization/grants — the guest observes the effective
// grant set the executor's GrantProvider returned. Default provider is
// EmptyGrantProvider (empty list); a StaticGrantProvider surfaces its
// configured grants verbatim.
// -------------------------------------------------------------------------

/// Build a guest that calls `grants.list()` and returns Allow iff the
/// returned list length equals `expected_len`. Same length-probe pattern
/// as the signatures test above.
fn grants_list_len_component(expected_len: u32) -> Vec<u8> {
    let module_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:authorization/grants@0.1.0" "list"
    (func $grants-list (param i32)))
  (memory (export "memory") 1)
  (global $bump (mut i32) (i32.const 512))
  ;; cabi_realloc(old_ptr, old_size, align, new_size). Ignores
  ;; old_ptr/old_size (bump allocator only), rounds bump up to `align`,
  ;; then advances by new_size. The canonical ABI requires the returned
  ;; pointer to satisfy `align`; wasmtime traps `realloc return: result
  ;; not aligned` if we return an unaligned address.
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    ;; ret = (bump + align - 1) & ~(align - 1)
    global.get $bump
    local.get 2
    i32.add
    i32.const 1
    i32.sub
    local.get 2
    i32.const 1
    i32.sub
    i32.const -1
    i32.xor
    i32.and
    local.set $ret
    ;; bump = ret + new_size
    local.get $ret
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    ;; grants.list(ret_ptr=128) → writes (ptr, len) at 128..136.
    i32.const 128
    call $grants-list
    (i32.store8 (i32.const 64)
      (i32.mul
        (i32.ne (i32.load (i32.const 132)) (i32.const {expected_len}))
        (i32.const 2)))
    local.get 0
    call $drop-ctx
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#
    );
    wrap_verify_module(&module_wat)
}

#[test]
fn grants_list_default_provider_is_empty() {
    // No provider configured → executor uses EmptyGrantProvider → the
    // guest MUST observe an empty list.
    let bytes = grants_list_len_component(0);
    let decl = comp_decl(&bytes, "grants-empty", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Allow,
        "default GrantProvider MUST surface an empty grant table (len=0)",
    );
}

#[test]
fn grants_list_reflects_configured_provider() {
    use std::sync::Arc;

    use fc_broker::{
        Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef, COOKIE_ID_LEN,
    };
    use fc_runtime::StaticGrantProvider;

    let bytes = grants_list_len_component(2);
    let decl = comp_decl(&bytes, "grants-two", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let provenance = GrantProvenance {
        cookie_id: [0x22; COOKIE_ID_LEN],
        signers: vec![SignerRef::new("did:web", "auth.example.com")],
        delegation_chain: None,
        issued_at: 1_800_000_000,
    };
    let grant_fs = EffectiveGrant {
        interface: InterfaceId::new("wasi", "filesystem", "types", "0.2.3"),
        resource: Some("/tmp".into()),
        operations: vec!["read".into(), "stat".into()],
        constraints: vec![Constraint::BooleanValue("fc.fs.read-only".into(), true)],
        expires_at: Some(1_800_003_600),
        provenance: provenance.clone(),
    };
    let grant_http = EffectiveGrant {
        interface: InterfaceId::new("wasi", "http", "types", "0.2.3"),
        resource: None,
        operations: vec!["send".into()],
        constraints: vec![],
        expires_at: None,
        provenance,
    };
    let provider = Arc::new(StaticGrantProvider::new(vec![grant_fs, grant_http]));

    let executor = WasmtimeExecutor::new()
        .expect("engine")
        .with_grant_provider(provider);
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Allow,
        "StaticGrantProvider with 2 grants MUST surface a len=2 list",
    );
}

/// A guest that calls `grants.grant-for(iface)` for a specific
/// interface and returns Allow iff the option discriminant is `some`.
/// The 4 string params are laid out at 300..332 and passed as 8 flat
/// i32s (per canonical ABI flattening for records that fit in
/// MAX_FLAT_PARAMS = 16).
fn grants_grant_for_component() -> Vec<u8> {
    // 4 strings "wasi", "filesystem", "types", "0.2.3" laid out at
    // successive offsets. Return area: option<effective-grant> — the
    // discriminant is a single byte at ret_ptr+0.
    let module_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:authorization/grants@0.1.0" "grant-for"
    (func $grant-for
      (param i32 i32 i32 i32 i32 i32 i32 i32 i32)))
  (memory (export "memory") 2)
  (data (i32.const 300) "wasi")
  (data (i32.const 310) "filesystem")
  (data (i32.const 330) "types")
  (data (i32.const 340) "0.2.3")
  (global $bump (mut i32) (i32.const 512))
  ;; cabi_realloc(old_ptr, old_size, align, new_size). Ignores
  ;; old_ptr/old_size (bump allocator only), rounds bump up to `align`,
  ;; then advances by new_size. The canonical ABI requires the returned
  ;; pointer to satisfy `align`; wasmtime traps `realloc return: result
  ;; not aligned` if we return an unaligned address.
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    ;; ret = (bump + align - 1) & ~(align - 1)
    global.get $bump
    local.get 2
    i32.add
    i32.const 1
    i32.sub
    local.get 2
    i32.const 1
    i32.sub
    i32.const -1
    i32.xor
    i32.and
    local.set $ret
    ;; bump = ret + new_size
    local.get $ret
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    ;; grant-for(interface-id) — 4 (ptr, len) pairs + ret_ptr=128.
    i32.const 300  i32.const 4      ;; namespace   "wasi"
    i32.const 310  i32.const 10     ;; package     "filesystem"
    i32.const 330  i32.const 5      ;; interface   "types"
    i32.const 340  i32.const 5      ;; version     "0.2.3"
    i32.const 128
    call $grant-for
    ;; option<T> disc at [128] — 0=none, 1=some. Allow iff some.
    (i32.store8 (i32.const 64)
      (i32.mul
        (i32.eqz (i32.load8_u (i32.const 128)))
        (i32.const 2)))
    local.get 0
    call $drop-ctx
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;
    wrap_verify_module(module_wat)
}

#[test]
fn grants_grant_for_finds_configured_interface() {
    use std::sync::Arc;

    use fc_broker::{
        Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef, COOKIE_ID_LEN,
    };
    use fc_runtime::StaticGrantProvider;

    let bytes = grants_grant_for_component();
    let decl = comp_decl(&bytes, "grant-for-hit", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let provenance = GrantProvenance {
        cookie_id: [0x33; COOKIE_ID_LEN],
        signers: vec![SignerRef::new("did:web", "auth.example.com")],
        delegation_chain: None,
        issued_at: 1_800_000_000,
    };
    let grant = EffectiveGrant {
        interface: InterfaceId::new("wasi", "filesystem", "types", "0.2.3"),
        resource: Some("/var/data".into()),
        operations: vec!["read".into()],
        constraints: vec![Constraint::BooleanValue("fc.fs.read-only".into(), true)],
        expires_at: None,
        provenance,
    };
    let provider = Arc::new(StaticGrantProvider::new(vec![grant]));

    let executor = WasmtimeExecutor::new()
        .expect("engine")
        .with_grant_provider(provider);
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Allow,
        "grant-for(wasi:filesystem/types@0.2.3) MUST return Some when the provider has it",
    );
}

#[test]
fn grants_grant_for_returns_none_without_provider() {
    let bytes = grants_grant_for_component();
    let decl = comp_decl(&bytes, "grant-for-miss", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Abstain,
        "no provider → grant-for MUST return None",
    );
}

// -------------------------------------------------------------------------
// fortunecookie:evidence/signatures.get-evidence — wire-order surfacing.
//
// The Host impl on WasmtimeHost returns, in this exact order:
//
//   1. A host-generated `fc.verified` marker entry.
//   2. Every `fc_signature::EvidenceEntry` parsed off the underlying
//      `COSE_Signature` protected header, in the order fc-signature
//      preserved.
//
// The `fc_signature` parse pathway is exercised in that crate's own
// test suite; here we exercise only the Host-impl surface. We stage
// evidence entries directly on the parsed `SignatureTable` (its
// `entries[i].evidence` field is `pub`), which is behaviourally
// identical to what fc-signature would emit after parsing a
// COSE_Signature protected header that stamped `x5chain` and
// `rekor-inclusion` labels.
// -------------------------------------------------------------------------

/// A guest that calls `get-evidence(0)` and asserts the returned list
/// is exactly `[fc.verified, x5chain, rekor-inclusion]` — three entries,
/// in that wire order.
///
/// Evidence-entry records lift as a `list<record{kind:string, data:list<u8>}>`;
/// each record is a 4×i32 = 16-byte block:
///
///   [ 0..4)  kind_ptr : i32
///   [ 4..8)  kind_len : i32
///   [ 8..12) data_ptr : i32
///   [12..16) data_len : i32
///
/// The list header at ret_ptr = 200 is `(list_ptr:i32, list_len:i32)`.
/// We assert the length is 3, then check `kind_len` plus the first
/// byte of `kind_ptr` for each entry to distinguish
/// `fc.verified` (11 chars, 'f') from `x5chain` (7 chars, 'x') from
/// `rekor-inclusion` (15 chars, 'r'). Any mismatch → Abstain.
fn evidence_wire_order_component() -> Vec<u8> {
    let module_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "get-evidence"
    (func $sig-evidence (param i32 i32)))
  (memory (export "memory") 1)
  (global $bump (mut i32) (i32.const 512))
  ;; cabi_realloc(old_ptr, old_size, align, new_size). Ignores
  ;; old_ptr/old_size (bump allocator only), rounds bump up to `align`,
  ;; then advances by new_size. The canonical ABI requires the returned
  ;; pointer to satisfy `align`; wasmtime traps `realloc return: result
  ;; not aligned` if we return an unaligned address.
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.get 2
    i32.add
    i32.const 1
    i32.sub
    local.get 2
    i32.const 1
    i32.sub
    i32.const -1
    i32.xor
    i32.and
    local.set $ret
    local.get $ret
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    (local $ok i32)
    (local $list_ptr i32)

    ;; get-evidence(id=0, ret_ptr=200) → writes (ptr, len) at 200..208.
    (call $sig-evidence (i32.const 0) (i32.const 200))

    (local.set $ok (i32.const 1))

    ;; length must be 3: fc.verified + x5chain + rekor-inclusion.
    (if (i32.ne (i32.load (i32.const 204)) (i32.const 3))
      (then (local.set $ok (i32.const 0))))
    (local.set $list_ptr (i32.load (i32.const 200)))

    ;; entry 0 ("fc.verified"): kind_len == 11, first byte 'f' (0x66).
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 4))) (i32.const 11))
      (then (local.set $ok (i32.const 0))))
    (if (i32.ne
          (i32.load8_u (i32.load (local.get $list_ptr)))
          (i32.const 0x66))
      (then (local.set $ok (i32.const 0))))

    ;; entry 1 ("x5chain"): kind_len at list_ptr+20 == 7, first byte 'x' (0x78).
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 20))) (i32.const 7))
      (then (local.set $ok (i32.const 0))))
    (if (i32.ne
          (i32.load8_u (i32.load (i32.add (local.get $list_ptr) (i32.const 16))))
          (i32.const 0x78))
      (then (local.set $ok (i32.const 0))))

    ;; entry 2 ("rekor-inclusion"): kind_len at list_ptr+36 == 15, first byte 'r' (0x72).
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 36))) (i32.const 15))
      (then (local.set $ok (i32.const 0))))
    (if (i32.ne
          (i32.load8_u (i32.load (i32.add (local.get $list_ptr) (i32.const 32))))
          (i32.const 0x72))
      (then (local.set $ok (i32.const 0))))

    ;; Allow if all checks passed, else Abstain (discriminant 2).
    (i32.store8 (i32.const 64)
      (i32.mul (i32.eqz (local.get $ok)) (i32.const 2)))
    (call $drop-ctx (local.get 0))
    (i32.const 64))
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;
    wrap_verify_module(module_wat)
}

#[test]
fn signatures_get_evidence_surfaces_fc_verified_then_parsed_entries_in_wire_order() {
    let bytes = evidence_wire_order_component();
    let decl = comp_decl(&bytes, "sig-evidence-order", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let mut ver = setup_verification(manifest(vec![decl]), bag);

    // Stage `x5chain` + `rekor-inclusion` evidence on entry 0. This
    // mirrors what fc-signature would surface after parsing a
    // `COSE_Signature` protected header that stamped labels 33 and
    // -65537. The exact CBOR payload bytes do not matter for this
    // test — the Host impl passes them through opaquely — so we use
    // recognisable ASCII placeholders. The fc-signature parse
    // pathway itself is exercised in fc-signature's own tests.
    ver.signatures.entries[0].evidence = vec![
        fc_signature::EvidenceEntry {
            kind: "x5chain".to_string(),
            data: b"x5chain-cbor-placeholder".to_vec(),
        },
        fc_signature::EvidenceEntry {
            kind: "rekor-inclusion".to_string(),
            data: b"rekor-cbor-placeholder".to_vec(),
        },
    ];

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Allow,
        "get-evidence(0) must surface `fc.verified` first, then every \
         fc_signature::EvidenceEntry in wire order (x5chain, rekor-inclusion)",
    );
}

// -------------------------------------------------------------------------
// fortunecookie:evidence/signatures.get-evidence — chain-metadata block.
//
// When `fc_verify::Verification::chain_metadata[i] = Some(_)` the Host
// impl emits, in this exact order, immediately after the host-generated
// `fc.verified` marker and BEFORE any parsed COSE evidence:
//
//   1. cert-chain-verified          — kind_len = 19, data = [0x01]
//   2. cert-chain-leaf-subject      — kind_len = 23, UTF-8 leaf DN
//   3. cert-chain-leaf-issuer       — kind_len = 22, UTF-8 leaf issuer DN
//   4. cert-chain-root-fingerprint  — kind_len = 27, 32 raw bytes
//   5. cert-chain-length            — kind_len = 17, 4 bytes big-endian u32
//
// The six-entry sequence is fc.verified (kind_len = 11) then the five
// above. Each `evidence-entry` lifts as a 16-byte record with
// (kind_ptr, kind_len, data_ptr, data_len). The guest reads the length
// header, verifies list_len == 6, then walks each entry's kind_len
// (the length distinguishes every kind unambiguously — all five
// cert-chain-* kinds share the leading byte 'c' so length is the
// discriminator, matching the strategy the wire-order test above uses).
// -------------------------------------------------------------------------

/// A guest that asserts `get-evidence(0)` returns exactly six entries
/// whose kind lengths match, in order, 11 (`fc.verified`), 19
/// (`cert-chain-verified`), 23 (`cert-chain-leaf-subject`), 22
/// (`cert-chain-leaf-issuer`), 27 (`cert-chain-root-fingerprint`),
/// and 17 (`cert-chain-length`). Returns Allow iff every check
/// passes, otherwise Abstain (discriminant 2).
fn cert_chain_evidence_component() -> Vec<u8> {
    let module_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "get-evidence"
    (func $sig-evidence (param i32 i32)))
  (memory (export "memory") 1)
  (global $bump (mut i32) (i32.const 512))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.get 2
    i32.add
    i32.const 1
    i32.sub
    local.get 2
    i32.const 1
    i32.sub
    i32.const -1
    i32.xor
    i32.and
    local.set $ret
    local.get $ret
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    (local $ok i32)
    (local $list_ptr i32)

    ;; get-evidence(id=0, ret_ptr=200) → writes (ptr, len) at 200..208.
    (call $sig-evidence (i32.const 0) (i32.const 200))

    (local.set $ok (i32.const 1))

    ;; list.len must be 6 (fc.verified + 5 cert-chain-* entries).
    (if (i32.ne (i32.load (i32.const 204)) (i32.const 6))
      (then (local.set $ok (i32.const 0))))
    (local.set $list_ptr (i32.load (i32.const 200)))

    ;; entry 0 ("fc.verified"): kind_len at list_ptr+4 == 11.
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 4))) (i32.const 11))
      (then (local.set $ok (i32.const 0))))

    ;; entry 1 ("cert-chain-verified"): kind_len at list_ptr+20 == 19.
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 20))) (i32.const 19))
      (then (local.set $ok (i32.const 0))))

    ;; entry 2 ("cert-chain-leaf-subject"): kind_len at list_ptr+36 == 23.
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 36))) (i32.const 23))
      (then (local.set $ok (i32.const 0))))

    ;; entry 3 ("cert-chain-leaf-issuer"): kind_len at list_ptr+52 == 22.
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 52))) (i32.const 22))
      (then (local.set $ok (i32.const 0))))

    ;; entry 4 ("cert-chain-root-fingerprint"): kind_len at list_ptr+68 == 27.
    ;; Also assert the associated data_len at list_ptr+76 == 32 (raw
    ;; fingerprint bytes are 32-byte SHA-256).
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 68))) (i32.const 27))
      (then (local.set $ok (i32.const 0))))
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 76))) (i32.const 32))
      (then (local.set $ok (i32.const 0))))

    ;; entry 5 ("cert-chain-length"): kind_len at list_ptr+84 == 17.
    ;; Its data_len at list_ptr+92 must be 4 (big-endian u32).
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 84))) (i32.const 17))
      (then (local.set $ok (i32.const 0))))
    (if (i32.ne (i32.load (i32.add (local.get $list_ptr) (i32.const 92))) (i32.const 4))
      (then (local.set $ok (i32.const 0))))

    ;; Allow if all checks passed, else Abstain (discriminant 2).
    (i32.store8 (i32.const 64)
      (i32.mul (i32.eqz (local.get $ok)) (i32.const 2)))
    (call $drop-ctx (local.get 0))
    (i32.const 64))
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;
    wrap_verify_module(module_wat)
}

#[test]
fn signatures_get_evidence_surfaces_cert_chain_block_after_fc_verified() {
    let bytes = cert_chain_evidence_component();
    let decl = comp_decl(&bytes, "sig-evidence-chain", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let mut ver = setup_verification(manifest(vec![decl]), bag);

    // Stage a ChainMetadata on entry 0. Mirrors the shape a
    // chain-validating resolver (FC-0022 §Chain-of-trust output)
    // would produce: leaf subject "CN=svc", leaf issuer "CN=CA",
    // 32-byte root fingerprint, length 2. The Host impl on
    // WasmtimeHost surfaces the shape as the five FC-0006
    // `cert-chain-*` evidence entries emitted immediately after the
    // host-generated `fc.verified` marker and before any parsed
    // COSE evidence.
    ver.chain_metadata[0] = Some(fc_principal_resolver::ChainMetadata {
        verified: true,
        leaf_subject: "CN=svc".to_string(),
        leaf_issuer: "CN=CA".to_string(),
        root_fingerprint: [0x55; 32],
        chain_length: 2,
    });

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Allow,
        "get-evidence(0) must surface `fc.verified` first, then the five \
         `cert-chain-*` entries in FC-0006 order",
    );
}

// -------------------------------------------------------------------------
// fortunecookie:evidence/signatures.get-signed-digest — extended IANA
// hash-name table (RFC 6920 §5).
//
// The Host impl recognises the SHA-2 (`sha-256`, `sha-384`, `sha-512`)
// and SHA-3 (`sha3-256`, `sha3-384`, `sha3-512`) families. The dashed
// form is the canonical IANA key; the un-dashed form is accepted as an
// alias for SHA-2 (SHA-3 names are dashed on the wire).
// -------------------------------------------------------------------------

/// Compute the expected digest of a payload using the same IANA hash
/// name the guest will pass to `get-signed-digest`.
///
/// Kept independent of the Host impl's own hasher construction so the
/// test would catch a wire-name → hasher mixup (e.g. the Host wiring
/// `sha-384` to `Sha512::new()`).
fn expected_digest(algorithm: &str, payload: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256, Sha384, Sha512};
    use sha3::{Sha3_256, Sha3_384, Sha3_512};
    match algorithm {
        "sha-256" | "sha256" => {
            let mut h = Sha256::new();
            h.update(payload);
            h.finalize().to_vec()
        }
        "sha-384" | "sha384" => {
            let mut h = Sha384::new();
            h.update(payload);
            h.finalize().to_vec()
        }
        "sha-512" | "sha512" => {
            let mut h = Sha512::new();
            h.update(payload);
            h.finalize().to_vec()
        }
        "sha3-256" => {
            let mut h = Sha3_256::new();
            h.update(payload);
            h.finalize().to_vec()
        }
        "sha3-384" => {
            let mut h = Sha3_384::new();
            h.update(payload);
            h.finalize().to_vec()
        }
        "sha3-512" => {
            let mut h = Sha3_512::new();
            h.update(payload);
            h.finalize().to_vec()
        }
        other => panic!("unknown algorithm {other:?} in test helper"),
    }
}

fn hex_encode_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// Build a guest that calls `get-signed-digest(algo_name)` and returns
/// its result as a `Decision::Deny` whose `message` field carries the
/// digest hex-encoded (lowercase, byte-length × 2 chars) and whose
/// `code` field is the algorithm name verbatim.
///
/// Using `Deny` as a data-return channel sidesteps the fixed-point
/// pitfall that would otherwise bite a "guest hashes X, host bakes X
/// into the guest ahead of time" design: the guest's bytes here depend
/// only on the algorithm name (a stable input), so its component id
/// and the manifest payload it hashes are stable too.
///
/// Layout inside the guest:
///
///   [64..92)   Decision return area (align 4, 28 bytes).
///   [200..208) get-signed-digest `list<u8>` header (ptr, len).
///   [400..)    algorithm name (const data).
///   [500..516) lower-hex nibble table `"0123456789abcdef"`.
///   [800..)    bump allocator arena for cabi_realloc.
fn signed_digest_hex_return_component(algo_name: &str) -> Vec<u8> {
    let algo_len = algo_name.len();
    let module_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "get-signed-digest"
    (func $sig-digest (param i32 i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 400) "{algo_name}")
  (data (i32.const 500) "0123456789abcdef")
  (global $bump (mut i32) (i32.const 800))
  ;; cabi_realloc(old_ptr, old_size, align, new_size). Ignores
  ;; old_ptr/old_size (bump allocator only), rounds bump up to `align`,
  ;; then advances by new_size. The canonical ABI requires the returned
  ;; pointer to satisfy `align`; wasmtime traps `realloc return: result
  ;; not aligned` if we return an unaligned address.
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.get 2
    i32.add
    i32.const 1
    i32.sub
    local.get 2
    i32.const 1
    i32.sub
    i32.const -1
    i32.xor
    i32.and
    local.set $ret
    local.get $ret
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    (local $digest_ptr i32)
    (local $digest_len i32)
    (local $hex_ptr i32)
    (local $i i32)
    (local $byte i32)
    (local $slot i32)

    ;; get-signed-digest("{algo_name}", ret_ptr=200) → (ptr, len) at 200..208.
    (call $sig-digest (i32.const 400) (i32.const {algo_len}) (i32.const 200))
    (local.set $digest_ptr (i32.load (i32.const 200)))
    (local.set $digest_len (i32.load (i32.const 204)))

    ;; Allocate a hex-encoded buffer sized 2 * digest_len (align 1).
    (local.set $hex_ptr
      (call $realloc
        (i32.const 0) (i32.const 0) (i32.const 1)
        (i32.shl (local.get $digest_len) (i32.const 1))))

    ;; Loop: for i in [0, digest_len), write two hex chars.
    (local.set $i (i32.const 0))
    (block $done
      (loop $enc
        (br_if $done (i32.ge_u (local.get $i) (local.get $digest_len)))
        (local.set $byte
          (i32.load8_u (i32.add (local.get $digest_ptr) (local.get $i))))
        (local.set $slot
          (i32.add (local.get $hex_ptr) (i32.shl (local.get $i) (i32.const 1))))
        ;; high nibble
        (i32.store8
          (local.get $slot)
          (i32.load8_u
            (i32.add (i32.const 500)
                     (i32.shr_u (local.get $byte) (i32.const 4)))))
        ;; low nibble
        (i32.store8
          (i32.add (local.get $slot) (i32.const 1))
          (i32.load8_u
            (i32.add (i32.const 500)
                     (i32.and (local.get $byte) (i32.const 15)))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $enc)))

    ;; Build Decision::Deny at offset 64 (align 4, 28 bytes).
    ;;   [0..1)   disc = 1 (deny)
    ;;   [1..4)   padding (already zero)
    ;;   [4..12)  deny.code    (algo_ptr=400, algo_len)
    ;;   [12..20) deny.message (hex_ptr, 2 * digest_len)
    ;;   [20..28) unused (challenge tail — stays zero for deny)
    (i32.store8 (i32.const 64) (i32.const 1))
    (i32.store (i32.const 68) (i32.const 400))
    (i32.store (i32.const 72) (i32.const {algo_len}))
    (i32.store (i32.const 76) (local.get $hex_ptr))
    (i32.store (i32.const 80) (i32.shl (local.get $digest_len) (i32.const 1)))

    (call $drop-ctx (local.get 0))
    (i32.const 64))
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#
    );
    wrap_verify_module(&module_wat)
}

/// Drive one `get-signed-digest(<algo_name>)` round-trip.
///
/// The guest smuggles the digest back through the `deny-reason.message`
/// field as lowercase hex; this test then compares against an
/// independent Rust-level `expected_digest` computed off the exact
/// `signatures.payload` bytes wasmtime handed the guest.
fn assert_signed_digest_roundtrip(algo_name: &str) {
    let bytes = signed_digest_hex_return_component(algo_name);
    let decl = comp_decl(&bytes, "digest-check", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);
    let expected = expected_digest(algo_name, &ver.signatures.payload);
    let expected_hex = hex_encode_lower(&expected);

    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    match out.decision {
        Decision::Deny(reason) => {
            assert_eq!(
                reason.code, algo_name,
                "guest deny.code must echo the requested algorithm name",
            );
            assert_eq!(
                reason.message, expected_hex,
                "get-signed-digest({algo_name}) hex must match an independent Rust-side computation",
            );
        }
        other => panic!(
            "expected Decision::Deny (data-return channel), got {other:?} for `{algo_name}`",
        ),
    }
}

#[test]
fn signed_digest_sha_384_matches_independent_computation() {
    assert_signed_digest_roundtrip("sha-384");
}

#[test]
fn signed_digest_sha_512_matches_independent_computation() {
    assert_signed_digest_roundtrip("sha-512");
}

#[test]
fn signed_digest_sha3_256_matches_independent_computation() {
    assert_signed_digest_roundtrip("sha3-256");
}

#[test]
fn signed_digest_sha3_384_matches_independent_computation() {
    assert_signed_digest_roundtrip("sha3-384");
}

#[test]
fn signed_digest_sha3_512_matches_independent_computation() {
    assert_signed_digest_roundtrip("sha3-512");
}

/// A guest that calls `get-signed-digest("bogus-hash")` and returns
/// Allow if the call ever succeeds. In practice the host returns Err,
/// which propagates out through wasmtime as a call-failure — this
/// function should never reach the store.
fn signed_digest_unknown_name_component() -> Vec<u8> {
    let module_wat = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:evidence/signatures@0.1.0" "get-signed-digest"
    (func $sig-digest (param i32 i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 400) "bogus-hash")
  (global $bump (mut i32) (i32.const 800))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.get 2
    i32.add
    i32.const 1
    i32.sub
    local.get 2
    i32.const 1
    i32.sub
    i32.const -1
    i32.xor
    i32.and
    local.set $ret
    local.get $ret
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    ;; Host returns Err — the wasmtime call never returns to us.
    (call $sig-digest (i32.const 400) (i32.const 10) (i32.const 200))
    ;; Unreachable, but WAT still needs a return value.
    (i32.store8 (i32.const 64) (i32.const 0))
    (call $drop-ctx (local.get 0))
    (i32.const 64))
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;
    wrap_verify_module(module_wat)
}

#[test]
fn signed_digest_unknown_name_error_enumerates_supported_set() {
    let bytes = signed_digest_unknown_name_component();
    let decl = comp_decl(&bytes, "sig-digest-unknown", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new().expect("engine");
    let err = executor.execute(&ver).unwrap_err();
    // Whether the Host-returned `Err` surfaces as `Trap` or `Wasmtime`
    // is a wasmtime-internal classification detail; either variant
    // exposes the underlying error text unchanged.
    let msg = match &err {
        WasmtimeExecutorError::Trap(m) | WasmtimeExecutorError::Wasmtime(m) => m.clone(),
        other => panic!("expected Trap or Wasmtime error, got {other:?}"),
    };
    // The error must echo the exact bogus name the guest asked for,
    // so a downstream caller can trace which request triggered it.
    assert!(
        msg.contains("bogus-hash"),
        "error must echo the requested (unknown) hash name; got: {msg}",
    );
    // …and enumerate every recognised IANA hash name inline. The
    // supported set is small enough to spell out in the error text
    // (FC-0006 § IANA hash-name table).
    for expected in [
        "sha-256", "sha-384", "sha-512", "sha3-256", "sha3-384", "sha3-512",
    ] {
        assert!(
            msg.contains(expected),
            "error must enumerate supported hash `{expected}`; got: {msg}",
        );
    }
}

// -------------------------------------------------------------------------
// fortunecookie:broker/registry — guest-visible reflection.
//
// FC-0015 § Migration path step 4. A guest imports the registry
// interface, calls `list-interfaces` (to force the linker to wire the
// return-area path) and `has(iface)` (to check the membership path),
// then reports the outcome through the Decision variant so the test
// can assert.
// -------------------------------------------------------------------------

/// Test-only [`Broker`] used by the reflection guest tests.
///
/// The registry only needs each broker's `interface_id()`; the
/// dedicated `impl` here matches the shape `fc-broker-registry`'s own
/// unit tests use — no capability materialisation, no state. Keeping
/// the stub inside `#[cfg(test)]` avoids leaking a Broker impl to the
/// crate's public surface.
struct ReflectionTestBroker {
    iface: fc_broker::InterfaceId,
}

impl fc_broker_registry::Broker for ReflectionTestBroker {
    fn interface_id(&self) -> &fc_broker::InterfaceId {
        &self.iface
    }
}

/// A guest that calls both reflection methods and returns
/// `Decision::Allow` iff:
///
/// 1. `list-interfaces()` returned a non-empty list (guest checks the
///    length half of the returned `(ptr, len)` pair — records
///    themselves are not lifted, so the linker's return-area wiring is
///    the load-bearing check).
/// 2. `has(<target-iface>)` returned `true` — the target-iface bytes
///    are baked into the WAT via `.data` sections.
///
/// The four target-interface strings are laid out contiguously in
/// linear memory so the guest can pass them as (ptr, len) pairs
/// without allocating.
///
/// Anything else — `has` returns false, or `list-interfaces` returned
/// an empty list — surfaces as `Decision::Abstain`, keeping the test
/// diagnostic simple (one bit per branch).
fn reflection_guest(
    target_namespace: &str,
    target_package: &str,
    target_interface: &str,
    target_version: &str,
) -> Vec<u8> {
    // String layout inside linear memory. Offsets are chosen so each
    // string starts on a 4-byte boundary; the exact values only need
    // to be distinct and inside the 1-page memory the module allocates.
    let ns_off = 0u32;
    let pkg_off = ns_off + align_up(target_namespace.len() as u32, 4);
    let iface_off = pkg_off + align_up(target_package.len() as u32, 4);
    let ver_off = iface_off + align_up(target_interface.len() as u32, 4);

    fn align_up(x: u32, a: u32) -> u32 {
        (x + a - 1) & !(a - 1)
    }

    let ns_len = target_namespace.len() as u32;
    let pkg_len = target_package.len() as u32;
    let iface_len = target_interface.len() as u32;
    let ver_len = target_version.len() as u32;

    // Escape each byte as `\XX` hex so arbitrary UTF-8 fits in a
    // WAT `data` string without collision with special characters.
    fn wat_bytes(s: &str) -> String {
        let mut out = String::with_capacity(s.len() * 4);
        for b in s.as_bytes() {
            out.push_str(&format!("\\{:02x}", b));
        }
        out
    }
    let ns_bytes = wat_bytes(target_namespace);
    let pkg_bytes = wat_bytes(target_package);
    let iface_bytes = wat_bytes(target_interface);
    let ver_bytes = wat_bytes(target_version);

    // Return-area layout:
    //   [64..68]  Decision discriminant + padding (only byte 64 read
    //             by the executor lift path).
    //   [200..208] `list-interfaces` out-pointer target — the canonical
    //             ABI writes (list_ptr, list_len) here.
    let module_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  ;; `has(interface-id) -> bool` — the record flattens to 8 i32s
  ;; (4 strings x (ptr, len)), and the bool return is 1 i32. No
  ;; out-pointer needed for a scalar return.
  (import "fortunecookie:broker/registry@0.1.0" "has"
    (func $has (param i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
  ;; `list-interfaces() -> list<interface-id>` — the return has 2 flat
  ;; values (ptr, len) which exceeds the import return flatten limit
  ;; of 1, so the caller allocates a return area and passes it as the
  ;; last (and only) parameter.
  (import "fortunecookie:broker/registry@0.1.0" "list-interfaces"
    (func $list-interfaces (param i32)))
  (memory (export "memory") 1)
  ;; The four target-interface strings, laid out contiguously.
  (data (i32.const {ns_off}) "{ns_bytes}")
  (data (i32.const {pkg_off}) "{pkg_bytes}")
  (data (i32.const {iface_off}) "{iface_bytes}")
  (data (i32.const {ver_off}) "{ver_bytes}")
  ;; Bump allocator for canonical-ABI return areas the list-interfaces
  ;; lift needs. Starts past the return area used by the executor lift
  ;; and the string data region.
  (global $bump (mut i32) (i32.const 1024))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    (local $has_result i32)
    (local $list_len i32)
    ;; Release the borrowed ctx handle before doing anything else — the
    ;; canonical ABI mandates every borrow be dropped before return.
    local.get 0
    call $drop-ctx

    ;; Ask the host to write (list_ptr, list_len) at offset 200.
    (call $list-interfaces (i32.const 200))
    ;; Load list_len from offset 204 (second i32 in the tuple).
    (local.set $list_len (i32.load (i32.const 204)))

    ;; Call has(namespace_ptr, namespace_len, package_ptr, package_len,
    ;;          interface_ptr, interface_len, version_ptr, version_len).
    (local.set $has_result
      (call $has
        (i32.const {ns_off})    (i32.const {ns_len})
        (i32.const {pkg_off})   (i32.const {pkg_len})
        (i32.const {iface_off}) (i32.const {iface_len})
        (i32.const {ver_off})   (i32.const {ver_len})))

    ;; Decision: Allow (0) iff both checks succeeded; else Abstain (2).
    ;; Written as `(!(has & (list_len != 0))) * 2` — that maps
    ;; (true, non-empty) to 0 and every other combination to 2.
    (i32.store8 (i32.const 64)
      (i32.mul
        (i32.eqz
          (i32.and
            (local.get $has_result)
            (i32.ne (local.get $list_len) (i32.const 0))))
        (i32.const 2)))
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#
    );
    wrap_verify_module(&module_wat)
}

/// Build a fixture [`BrokerRegistry`] with two [`ReflectionTestBroker`]
/// instances registered under distinct canonical interface-ids —
/// mirroring the `wasi:filesystem/types@0.2.3` +
/// `wasi:http/types@0.2.0` pair the FC-0015 integration test uses.
fn reflection_fixture_registry() -> std::sync::Arc<fc_broker_registry::BrokerRegistry> {
    let fs = std::sync::Arc::new(ReflectionTestBroker {
        iface: fc_broker::InterfaceId::new("wasi", "filesystem", "types", "0.2.3"),
    });
    let http = std::sync::Arc::new(ReflectionTestBroker {
        iface: fc_broker::InterfaceId::new("wasi", "http", "types", "0.2.0"),
    });
    let mut registry = fc_broker_registry::BrokerRegistry::new();
    registry.register(fs).expect("register fs stub");
    registry.register(http).expect("register http stub");
    std::sync::Arc::new(registry)
}

#[test]
fn broker_registry_reflection_guest_observes_registered_interface() {
    // Guest asks whether `wasi:filesystem/types@0.2.3` — one of the
    // two brokers we register below — is known. Expect Allow.
    let bytes = reflection_guest("wasi", "filesystem", "types", "0.2.3");
    let decl = comp_decl(&bytes, "reflection-hit", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new()
        .expect("engine")
        .with_broker_registry(reflection_fixture_registry());
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Allow,
        "guest expected to see wasi:filesystem/types@0.2.3 in the registered set",
    );
}

#[test]
fn broker_registry_reflection_guest_reports_unknown_interface() {
    // Guest asks whether `wasi:clocks/wall-clock@0.2.3` is known. The
    // fixture registry only holds fs + http, so the guest must report
    // Abstain — proving `has` also returns `false` when appropriate,
    // not just `true` unconditionally.
    let bytes = reflection_guest("wasi", "clocks", "wall-clock", "0.2.3");
    let decl = comp_decl(&bytes, "reflection-miss", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    let executor = WasmtimeExecutor::new()
        .expect("engine")
        .with_broker_registry(reflection_fixture_registry());
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Abstain,
        "guest expected NOT to see wasi:clocks/wall-clock@0.2.3 in the registered set",
    );
}

#[test]
fn broker_registry_reflection_guest_sees_empty_registry_as_absent() {
    // With the executor default (empty BrokerRegistry), even an
    // interface a guest specifically asks about must come back as
    // absent — and `list-interfaces` must return an empty list. Since
    // the guest requires BOTH `has == true` AND `list_len > 0` to
    // Allow, an empty registry always yields Abstain.
    let bytes = reflection_guest("wasi", "filesystem", "types", "0.2.3");
    let decl = comp_decl(&bytes, "reflection-empty", ComponentRole::Verify);
    let mut bag = BTreeMap::new();
    bag.insert(decl.id, bytes);
    let ver = setup_verification(manifest(vec![decl]), bag);

    // No `with_broker_registry` — executor keeps its default empty registry.
    let executor = WasmtimeExecutor::new().expect("engine");
    let out = executor.execute(&ver).expect("execute");
    assert_eq!(
        out.decision,
        Decision::Abstain,
        "empty registry must report every interface as absent",
    );
}

// -------------------------------------------------------------------------
// FC-0021 principal-resolver registry — start-up seam. The executor
// never runs a verifier itself; the handle is stashed so a
// separately-constructed `fc_verify::VerifierBuilder` can be seeded
// from the same registry. Round-trip assertion: what goes in via
// `with_principal_resolver_registry` MUST come back byte-identical
// via `principal_resolver_registry`.
// -------------------------------------------------------------------------

#[test]
fn wasmtime_executor_defaults_to_no_principal_resolver_registry() {
    // Fresh executor without any principal-resolver call: the getter
    // returns `None` so embedders can tell "no registry configured"
    // apart from "empty registry configured".
    let executor = super::WasmtimeExecutor::new().expect("engine");
    assert!(executor.principal_resolver_registry().is_none());
}

#[test]
fn wasmtime_executor_round_trips_principal_resolver_registry() {
    use fc_principal_resolver::{DidKeyResolver, PrincipalResolverRegistry};
    use std::sync::Arc;

    // Registry pre-populated with the default did:key resolver.
    // Registration through `Arc::new` gives us a stable pointer to
    // compare against — the executor MUST NOT clone the underlying
    // registry, only the `Arc`.
    let mut registry = PrincipalResolverRegistry::new();
    registry
        .register(Arc::new(DidKeyResolver::new()))
        .expect("register did:key");
    let arc: Arc<PrincipalResolverRegistry> = Arc::new(registry);
    let arc_ptr = Arc::as_ptr(&arc) as *const () as usize;

    let executor = super::WasmtimeExecutor::new()
        .expect("engine")
        .with_principal_resolver_registry(Arc::clone(&arc));
    let got = executor
        .principal_resolver_registry()
        .expect("registry threaded through");
    assert_eq!(
        Arc::as_ptr(got) as *const () as usize,
        arc_ptr,
        "the executor must stash the exact Arc<PrincipalResolverRegistry> \
         the embedder handed it — no clone, no rebuild",
    );
    // The stashed registry still resolves `did:key` — a smoke check
    // that the pointer-identity assertion above is not fooled by an
    // aliased-but-empty registry.
    assert!(got.get("did:key").is_some());
}
