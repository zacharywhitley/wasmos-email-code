//! Wave-25 retrofit of the wave-24 principal-resolver and
//! chain-metadata surfacing tests from the crate's own `src/tests.rs`.
//!
//! The three behaviours locked in here:
//!
//! * `signatures_get_evidence_surfaces_cert_chain_block_after_fc_verified`
//!   — a guest that calls `get-evidence(0)` sees, in exact wire order,
//!   the host-generated `fc.verified` marker followed by the five
//!   FC-0006 `cert-chain-*` evidence entries the Host impl emits from
//!   [`fc_verify::Verification::chain_metadata`]. The wat guest below
//!   asserts on the length of every kind name (they are all
//!   unambiguously distinguishable by length) plus the
//!   `root_fingerprint` payload length (32 bytes) and the
//!   `chain_length` payload length (4 bytes, big-endian u32).
//! * `wasmtime_executor_defaults_to_no_principal_resolver_registry` —
//!   a fresh executor has no registry stashed; the getter returns
//!   `None` so embedders can tell "no registry configured" apart from
//!   "empty registry configured".
//! * `wasmtime_executor_round_trips_principal_resolver_registry` —
//!   what goes in via
//!   [`WasmtimeExecutor::with_principal_resolver_registry`] MUST come
//!   back byte-identical via
//!   [`WasmtimeExecutor::principal_resolver_registry`]. The round-trip
//!   is asserted by pointer identity: the executor stashes the exact
//!   `Arc` embedders hand it, no defensive clone or rebuild.
//!
//! Where the wave-24 originals hand-rolled a
//! `fc_principal_resolver::ChainMetadata` literal and instantiated
//! `PrincipalResolverRegistry` directly, this retrofit routes both
//! through the shared fc-testing helpers so the "wave-23 fixture
//! surface + wave-24 wire pipeline" story is documented in exactly
//! one place:
//!
//! * [`fc_testing::fixture_chain_metadata`] supplies the
//!   [`fc_principal_resolver::ChainMetadata`] shape staged on
//!   `ver.chain_metadata[0]` — same `verified`/`leaf_subject`/
//!   `leaf_issuer`/`root_fingerprint`/`chain_length` field set,
//!   different literal values, and the wire-format assertions
//!   downstream (kind-name lengths, 32-byte root-fingerprint,
//!   4-byte chain-length payload) hold regardless.
//! * [`fc_testing::PrincipalResolverRegistryBuilder::real`] wraps the
//!   real [`fc_principal_resolver::DidKeyResolver`] into the
//!   round-trip test's registry — same registered scheme as the
//!   inline `PrincipalResolverRegistry::new()` + `register(...)` the
//!   wave-24 original called.
//!
//! The wat guest is authored inline (no helper covers a bespoke
//! `get-evidence` assertion), and wrapped into a real component via
//! the same `wit-component` embed / encode pipeline the crate's own
//! tests use. The WIT text below is a copy of the crate's
//! `src/tests.rs::EMBED_WIT` — the wide FC-0004 `verifier` world with
//! every FC-0005 Phase 6 sibling-package import wired in.

use std::collections::BTreeMap;
use std::sync::Arc;

use fc_context::Decision;
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, Manifest, Principal,
    MANIFEST_VERSION,
};
use fc_principal_resolver::{DidKeyResolver, PrincipalResolverRegistry};
use fc_runtime_wasmtime::WasmtimeExecutor;
use fc_testing::{
    build_signed_envelope, fixture_chain_metadata,
    PrincipalResolverRegistryBuilder, StubSigner,
};
use fc_verify::{Verification, Verifier};

// ---------------------------------------------------------------------------
// Manifest / verification plumbing — mirrors the shape the crate's own
// `src/tests.rs` uses. Duplicated here (rather than exported from the
// library surface) because these helpers are pure test scaffolding.
// ---------------------------------------------------------------------------

const NOW: i64 = 1_800_000_000;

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

fn manifest(components: Vec<ComponentDecl>) -> Manifest {
    Manifest {
        version: MANIFEST_VERSION,
        issuer: test_issuer_principal(),
        issued: NOW,
        not_before: None,
        expires: Some(NOW + 3600),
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
    let (envelope_bytes, _) =
        build_signed_envelope(&m, bag, &signer).expect("issue");
    let verifier = Verifier::builder()
        .trusted_signer(test_signer_principal())
        .now(NOW + 100)
        .build()
        .expect("verifier build");
    verifier.verify(&envelope_bytes).expect("verify")
}

// ---------------------------------------------------------------------------
// wit-component wrapper — mirrors `src/tests.rs::wrap_verify_module`.
// The WIT text is the wide `verifier` world so guests may import
// `fortunecookie:evidence/signatures@0.1.0` (needed for the
// `get-evidence` call the cert-chain guest makes) alongside the FC-0004
// baseline.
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

    ;; get-evidence(id=0, ret_ptr=200) -> writes (ptr, len) at 200..208.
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

    // Stage the shared `fixture_chain_metadata()` on entry 0. Mirrors
    // the shape a chain-validating resolver (FC-0022 § Chain-of-trust
    // output) would produce; every downstream assertion below is on
    // the wire format the Host impl emits, so the specific text of
    // `leaf_subject` / `leaf_issuer` and the specific integer of
    // `chain_length` (all sourced from the fixture) do not affect
    // the guest's length-based checks. The 32-byte root fingerprint
    // is the load-bearing invariant the guest asserts on the
    // `cert-chain-root-fingerprint` `data_len` slot.
    ver.chain_metadata[0] = Some(fixture_chain_metadata());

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
    // apart from "empty registry configured". No fc-testing helper
    // naturally applies here — the assertion is about the executor's
    // default state, not about a resolver's response shape.
    let executor = WasmtimeExecutor::new().expect("engine");
    assert!(executor.principal_resolver_registry().is_none());
}

#[test]
fn wasmtime_executor_round_trips_principal_resolver_registry() {
    // Registry pre-populated with the default did:key resolver via
    // the shared `PrincipalResolverRegistryBuilder::real` helper.
    // The builder returns an `Arc<PrincipalResolverRegistry>`
    // directly, giving us a stable pointer to compare against — the
    // executor MUST NOT clone the underlying registry, only the
    // `Arc`.
    let arc: Arc<PrincipalResolverRegistry> =
        PrincipalResolverRegistryBuilder::new()
            .real(DidKeyResolver::new())
            .build();
    let arc_ptr = Arc::as_ptr(&arc) as *const () as usize;

    let executor = WasmtimeExecutor::new()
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
