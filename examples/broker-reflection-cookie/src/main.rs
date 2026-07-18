//! End-to-end demo of the FC-0016 broker-registry reflection surface.
//!
//! Where [`examples/broker-cookie`](../broker-cookie/) drives the host
//! side of FC-0015 (build a broker, register it, look it up by
//! interface-id, then read a file through the returned handle), this
//! example drives the *guest*-visible half: a WebAssembly component
//! imports `fortunecookie:broker/registry@0.1.0`, calls
//! `list-interfaces()` and `has(iface)` to discover which brokers the
//! embedding runtime has wired up, and returns a `Decision` reflecting
//! whether the runtime advertises the interface the guest wants.
//!
//! ```text
//! ManifestBuilder ──► Ed25519Signer ──► fc_issuer::issue ──► .fc bytes
//!                                                                 │
//!                                                                 ▼
//!                              fc_verify::Verifier (trusted_signer_key)
//!                                                                 │
//!                                                                 ▼
//!                                       WasmtimeExecutor::execute
//!                                                                 │
//!                                       ┌───────────────────────┬─┴────────────────────────────┐
//!                                       ▼                       ▼                              ▼
//!               list-interfaces() ────► [wasi:filesystem/…      has(wasi:filesystem/…)         has(wasi:clocks/…)
//!               (host: sorted set)      wasi:http/…              → true                          → false
//!                                       fortunecookie:broker/…] guest returns Allow             guest returns Abstain
//! ```
//!
//! The guest is a small WAT-authored core module wrapped into a real
//! Component-Model component through `wit-component`'s embed / encode
//! pipeline — the same shape `fc-runtime-wasmtime`'s own reflection
//! guest tests use, kept inline so a reader can see the entire wire
//! path from `data` section to `has(...)` call.
//!
//! # What the demo walks through
//!
//! 1. Build a [`fc_broker_registry::BrokerRegistry`] with three
//!    heterogeneous brokers registered — a real
//!    [`fc_broker_fs::RestrictedDirectory`], a real
//!    [`fc_broker_http::RestrictedOutgoingHandler`], and a real
//!    [`fc_broker_attenuation::AttenuationBroker`]. Every entry is a
//!    normally-materialised broker, not a stub.
//! 2. Print the host-side view of the registry
//!    ([`fc_broker_registry::BrokerRegistry::known_interfaces`]) so
//!    the reflection surface can be compared against ground truth.
//! 3. Ask the registry, via
//!    [`fc_broker_registry::BrokerRegistry::get_or_error`], for each of
//!    the three expected interface-ids to prove the concrete broker
//!    types wire through the [`fc_broker_registry::Broker`] trait
//!    correctly.
//! 4. Build, sign, and verify a cookie whose sole `Authorize`
//!    component *would* emit a `wasi:filesystem/types@0.2.3` grant.
//!    Signature is a real Ed25519, keyed-trust verifier — matching
//!    every other broker example in the tree.
//! 5. Execute a WAT guest under
//!    [`fc_runtime_wasmtime::WasmtimeExecutor`] that imports
//!    `fortunecookie:broker/registry` and calls
//!    `list-interfaces()` + `has(wasi:filesystem/types@0.2.3)`. Assert
//!    the guest returned [`fc_context::Decision::Allow`], confirming
//!    both reflection methods rounded-tripped through the canonical
//!    ABI.
//! 6. Execute the *same-shape* guest asking about
//!    `wasi:clocks/wall-clock@0.2.3` — which is *not* in the registry.
//!    Assert the guest returned [`fc_context::Decision::Abstain`],
//!    proving `has()` is a real membership check, not a hard-coded
//!    "yes".
//! 7. Look the filesystem broker up dynamically by interface-id, then
//!    read a file through the returned handle to close the loop: the
//!    guest picked the interface via reflection, the host resolves it
//!    via the same registry, and the resulting handle is the exact
//!    `RestrictedDirectory` from step 1 (pointer-equal `Arc`).
//!
//! ## Guest strategy
//!
//! The example builds a WAT core module inline that imports both
//! `list-interfaces` and `has`, calls each, and encodes the result into
//! a `Decision` discriminant at return-area byte offset 64. The
//! canonical-ABI lowering matches the pattern in
//! `runtime/crates/fc-runtime-wasmtime/src/tests.rs::reflection_guest`
//! (the same reference test suite FC-0016's Host impl is verified
//! against). Because we cannot modify `fc-runtime-wasmtime` this wave,
//! we drive the guest through the shipped `WasmtimeExecutor` unchanged
//! and only pass an `Arc<BrokerRegistry>` via
//! [`fc_runtime_wasmtime::WasmtimeExecutor::with_broker_registry`].

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use fc_artifact::component_id;
use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef,
};
use fc_broker_attenuation::{
    AttenuationBroker, GrantSpec, ATTENUATION_BROKER_INTERFACE, GRANT_METADATA_KEY,
};
use fc_broker_fs::{
    RestrictedDirectory, CONSTRAINT_ROOT, DESCRIPTOR_RESOURCE, WASI_FILESYSTEM_TYPES,
};
use fc_broker_http::{
    RestrictedOutgoingHandler, CONSTRAINT_AUTHORITIES, CONSTRAINT_METHODS,
    OUTGOING_HANDLER_RESOURCE, WASI_HTTP_TYPES,
};
use fc_broker_registry::{Broker, BrokerRegistry, RegistryError};
use fc_context::Decision;
use fc_manifest::{ComponentRole, Principal};
use fc_runtime_wasmtime::WasmtimeExecutor;
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::{MemoryParentSource, Verifier};

// ---------------------------------------------------------------------------
// Constants — every wall-clock, every seed, every principal fixed so the
// transcript is byte-deterministic wherever it can be.
// ---------------------------------------------------------------------------

/// Fixed Ed25519 seed used by the primary signer. Deterministic keys
/// keep the transcript's signature bytes stable across runs.
const ED25519_SEED: [u8; 32] = [77u8; 32];

/// Ed25519 seed used by the parent envelope the `AttenuationBroker`
/// verifies against — kept separate so a future refactor cannot silently
/// merge the two identities.
const PARENT_SIGNER_SEED: [u8; 32] = [0xAA; 32];

/// Ed25519 seed used to sign the child cookies the `AttenuationBroker`
/// would emit. The example never calls `attenuate`, but the seed keeps
/// the broker's identity stable.
const CHILD_SIGNER_SEED: [u8; 32] = [0xBB; 32];

/// Fixed POSIX wall-clock time (Jan 15 2027 08:00:00 UTC) used by every
/// verifier, the broker registry's `AttenuationBroker` entry, and the
/// `WasmtimeExecutor`'s `ctx.now()`.
const NOW: i64 = 1_800_000_000;

/// Far-future manifest expiry so the transcript stays valid regardless
/// of the machine clock.
const YEAR_2100: i64 = 4_102_444_800;

/// Placeholder bytes for the (unused) `authorize` component embedded in
/// the cookie. The example never executes the authorizer — it drives
/// the reflection surface, not FC-0005 Phase 6 — but the manifest still
/// needs a stable content-addressed id.
const AUTHORIZER_BYTES: &[u8] = b"grant-fs-read-authorizer-broker-reflection";

// ---------------------------------------------------------------------------
// Interface-id helpers.
// ---------------------------------------------------------------------------

fn iface_fs() -> InterfaceId {
    InterfaceId::new("wasi", "filesystem", "types", "0.2.3")
}

fn iface_http() -> InterfaceId {
    InterfaceId::new("wasi", "http", "types", "0.2.3")
}

fn iface_attenuation() -> InterfaceId {
    InterfaceId::new("fortunecookie", "broker", "attenuation-broker", "0.1.0")
}

fn iface_clocks() -> InterfaceId {
    InterfaceId::new("wasi", "clocks", "wall-clock", "0.2.3")
}

// ---------------------------------------------------------------------------
// Concrete broker fixtures.
// ---------------------------------------------------------------------------

/// Provenance stub used by every grant the example builds. In a real
/// deployment the runtime would stamp this at materialisation time;
/// hand-writing it here keeps the walk-through focused on reflection.
fn provenance(cookie_id: [u8; 32]) -> GrantProvenance {
    GrantProvenance {
        cookie_id,
        signers: vec![SignerRef::new("did:web", "signer.example.com")],
        delegation_chain: None,
        issued_at: 0,
    }
}

/// Materialise a real [`RestrictedDirectory`] over a fresh tempdir.
///
/// The tempdir handle is returned alongside the broker so `main` can
/// keep it alive for the length of the demo — dropping it would
/// invalidate the canonicalised root the broker holds.
fn make_fs_broker(cookie_id: [u8; 32]) -> (Arc<RestrictedDirectory>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir for fs broker");
    std::fs::write(dir.path().join("data.txt"), b"hello from broker-reflection-cookie")
        .expect("write <tempdir>/data.txt");
    let grant = EffectiveGrant {
        interface: iface_fs(),
        resource: Some(DESCRIPTOR_RESOURCE.into()),
        operations: vec!["read".into(), "stat".into(), "list".into()],
        constraints: vec![Constraint::StringValue(
            CONSTRAINT_ROOT.into(),
            dir.path().to_string_lossy().into_owned(),
        )],
        expires_at: None,
        provenance: provenance(cookie_id),
    };
    let broker = RestrictedDirectory::materialise(&grant, NOW)
        .expect("fs broker materialise");
    (Arc::new(broker), dir)
}

/// Materialise a real [`RestrictedOutgoingHandler`] under a minimal
/// authority + method allowlist. The example never invokes
/// `send_request`; the handler exists so `wasi:http/types@0.2.3` shows
/// up in the reflection surface.
fn make_http_broker(cookie_id: [u8; 32]) -> Arc<RestrictedOutgoingHandler> {
    let grant = EffectiveGrant {
        interface: iface_http(),
        resource: Some(OUTGOING_HANDLER_RESOURCE.into()),
        operations: vec!["send".into()],
        constraints: vec![
            Constraint::ListStringValue(
                CONSTRAINT_AUTHORITIES.into(),
                vec!["api.example.com:443".into()],
            ),
            Constraint::ListStringValue(
                CONSTRAINT_METHODS.into(),
                vec!["GET".into()],
            ),
        ],
        expires_at: None,
        provenance: provenance(cookie_id),
    };
    let handler = RestrictedOutgoingHandler::materialise(&grant, NOW)
        .expect("http broker materialise");
    Arc::new(handler)
}

/// Construct a real [`AttenuationBroker`] with a
/// `MemoryParentSource`-backed verifier and an in-process signer. As
/// with the http broker, the example never invokes `attenuate` — the
/// broker's presence is what matters for the reflection surface.
fn make_attenuation_broker() -> Arc<AttenuationBroker> {
    let parent_signer_principal =
        Principal::DidWeb("parent.signer.example.com".into());
    let child_signer_principal =
        Principal::DidWeb("child.signer.example.com".into());
    let parent_signer =
        Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
    let child_signer =
        Ed25519Signer::from_seed(CHILD_SIGNER_SEED, child_signer_principal.clone());

    let parent_grant = GrantSpec {
        interface: iface_fs(),
        resource: Some("descriptor".into()),
        operations: vec!["read".into(), "stat".into()],
        constraints: vec![Constraint::StringValue(
            fc_broker_attenuation::ROOT_KEY.into(),
            "/allowed".into(),
        )],
        expires_at: Some(YEAR_2100),
    };
    let parent_manifest = ManifestBuilder::new(Principal::DidWeb(
        "parent.issuer.example.com".into(),
    ))
    .issued(0)
    .expires(YEAR_2100)
    .embed(
        "scope",
        ComponentRole::Verify,
        b"parent-scope-marker".to_vec(),
    )
    .verify_order(vec!["scope".into()])
    .metadata(GRANT_METADATA_KEY, parent_grant.to_metadata())
    .build();
    let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    bag.insert(
        component_id(b"parent-scope-marker"),
        b"parent-scope-marker".to_vec(),
    );
    let parent_env = fc_issuer::issue(&parent_manifest, &bag, &parent_signer)
        .expect("parent issue");

    let mut source = MemoryParentSource::new();
    source.insert(parent_env);
    let verifier = Verifier::builder()
        .trusted_signer_key(parent_signer_principal, parent_signer.public_key())
        .parent_source(Arc::new(source))
        .now(NOW)
        .build()
        .expect("verifier build");
    Arc::new(AttenuationBroker::new(
        verifier,
        Box::new(child_signer),
        child_signer_principal,
        NOW,
    ))
}

// ---------------------------------------------------------------------------
// WAT reflection guest.
//
// Two WIT packages are relevant here:
//   fortunecookie:broker@0.1.0    -> registry.{list-interfaces, has}
//   fortunecookie:authorization@0.1.0 -> grants.{interface-id, ...}
//
// The WIT text below is the same shape `fc-runtime-wasmtime`'s own
// reflection guest tests embed — kept in-source so a reader sees the
// whole guest without chasing external fixtures.
// ---------------------------------------------------------------------------

/// The FC-0004 verifier world, augmented with the three world-level
/// imports the runtime's Host impls answer: `wasi:random/random`,
/// `fortunecookie:evidence/signatures`,
/// `fortunecookie:authorization/grants`, and the FC-0016
/// `fortunecookie:broker/registry`. World-level imports the guest never
/// actually calls are legal — `wit-component` keeps them as metadata
/// only, and the linker is happy to leave them unresolved.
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

/// Wrap a core-module WAT string into a real Component-Model
/// component targeting the FC-0004 `verifier` world declared in
/// [`EMBED_WIT`].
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

/// Build a `Decision`-returning WAT guest that asks the runtime whether
/// `<namespace>:<package>/<interface>@<version>` is registered.
///
/// The guest:
///   1. drops the borrowed `ctx` handle (required by the canonical
///      ABI before any return);
///   2. calls `list-interfaces()` and captures the returned list length
///      (proves the return-area lifting path works);
///   3. calls `has(interface-id)` with the caller-supplied identity
///      (proves the input-record lowering path works);
///   4. returns `Decision::Allow` iff both `has == true` and
///      `list_len > 0`, else `Decision::Abstain`.
fn reflection_guest(
    target_namespace: &str,
    target_package: &str,
    target_interface: &str,
    target_version: &str,
) -> Vec<u8> {
    // String layout inside linear memory. Offsets are chosen so each
    // string starts on a 4-byte boundary; the exact values only need
    // to be distinct and inside the 1-page memory the module allocates.
    fn align_up(x: u32, a: u32) -> u32 {
        (x + a - 1) & !(a - 1)
    }
    let ns_off = 0u32;
    let pkg_off = ns_off + align_up(target_namespace.len() as u32, 4);
    let iface_off = pkg_off + align_up(target_package.len() as u32, 4);
    let ver_off = iface_off + align_up(target_interface.len() as u32, 4);

    let ns_len = target_namespace.len() as u32;
    let pkg_len = target_package.len() as u32;
    let iface_len = target_interface.len() as u32;
    let ver_len = target_version.len() as u32;

    /// Escape each byte as `\XX` hex so arbitrary UTF-8 fits in a WAT
    /// `data` string without collision with special characters.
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

    let module_wat = format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  ;; `has(interface-id) -> bool` — the record flattens to 8 i32s
  ;; (4 strings x (ptr, len)); the bool return is 1 i32, so no
  ;; out-pointer is needed for the return value.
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

// ---------------------------------------------------------------------------
// Pipeline glue.
// ---------------------------------------------------------------------------

/// Issue and verify a cookie whose sole component is the given
/// pre-encoded guest bytes, run through `fc_runtime_wasmtime`'s
/// executor with the supplied broker registry, and return the final
/// [`Decision`]. `component_name` names the guest inside the manifest.
fn run_reflection_guest(
    guest_bytes: Vec<u8>,
    component_name: &str,
    registry: Arc<BrokerRegistry>,
) -> Decision {
    let issuer = Principal::DidWeb("broker.example.com".into());
    let signer_principal = Principal::DidWeb("signer.example.com".into());
    let signer = Ed25519Signer::from_seed(ED25519_SEED, signer_principal.clone());

    let manifest = ManifestBuilder::new(issuer)
        .issued(0)
        .expires(YEAR_2100)
        .embed(component_name, ComponentRole::Verify, guest_bytes.clone())
        .verify_order(vec![component_name.to_string()])
        .build();

    let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    bag.insert(component_id(&guest_bytes), guest_bytes.clone());

    let envelope_bytes = fc_issuer::issue(&manifest, &bag, &signer)
        .expect("issuer must accept the reflection guest manifest");

    let verifier = Verifier::builder()
        .now(NOW)
        .trusted_signer_key(signer_principal, signer.public_key())
        .build()
        .expect("verifier builder inputs are complete");
    let verification = verifier
        .verify(&envelope_bytes)
        .expect("keyed-trust path must accept the reflection guest signature");

    let executor = WasmtimeExecutor::new()
        .expect("wasmtime engine builds under the default config")
        .with_now(NOW)
        .with_broker_registry(registry);
    let out = executor
        .execute(&verification)
        .expect("wasmtime executor must accept the reflection guest");
    out.decision
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() {
    println!("broker-reflection-cookie — FC-0016 registry reflection demo");
    println!("============================================================");
    println!();

    // ── 1. Build a BrokerRegistry with three concrete brokers ───────
    //
    // The three brokers cover the currently-shipping range: filesystem
    // (state), HTTP (transport), and attenuation (a meta-broker that
    // narrows other cookies). Registering all three shows the sorted
    // `known_interfaces()` output and lets the guest ask about any
    // of them.
    println!("## 1. Build a BrokerRegistry with three concrete brokers");
    // The FS grant reuses this cookie id in its provenance so the
    // trace back to a real envelope is realistic. Deterministic bytes.
    let fs_cookie_id: [u8; 32] = [0x11; 32];
    let http_cookie_id: [u8; 32] = [0x22; 32];
    let (fs_broker, _tempdir) = make_fs_broker(fs_cookie_id);
    let http_broker = make_http_broker(http_cookie_id);
    let attenuation_broker = make_attenuation_broker();
    let mut registry = BrokerRegistry::new();
    registry
        .register(fs_broker.clone())
        .expect("register RestrictedDirectory");
    registry
        .register(http_broker.clone())
        .expect("register RestrictedOutgoingHandler");
    registry
        .register(attenuation_broker.clone())
        .expect("register AttenuationBroker");
    let registry = Arc::new(registry);
    println!("  fs.root              = {}", fs_broker.root().display());
    println!("  fs.allowed_ops       = {}", fs_broker.allowed_ops());
    println!(
        "  http.interface       = {}",
        http_broker.interface_id().canonical()
    );
    println!(
        "  attenuation.iface    = {}",
        attenuation_broker.interface_id().canonical()
    );
    println!();

    // ── 2. Show the sorted known_interfaces() view ──────────────────
    //
    // The registry's `known_interfaces()` sorts by canonical
    // `namespace:package/interface@version` form. That's the same
    // ordering the guest observes through the FC-0016 reflection
    // surface — an operator can eyeball this list and the guest's
    // `list-interfaces` output side-by-side.
    println!("## 2. host view: registry.known_interfaces()");
    let known = registry.known_interfaces();
    println!("  count                = {}", known.len());
    for iface in &known {
        println!("    - {}", iface.canonical());
    }
    // Sanity: the string constants each broker crate exports must
    // round-trip through the sorted list. If either side drifts, the
    // guest's `has(...)` call downstream would fail for the wrong
    // reason — surface it here instead.
    let canonical: Vec<String> =
        known.iter().map(InterfaceId::canonical).collect();
    assert_eq!(
        canonical,
        vec![
            ATTENUATION_BROKER_INTERFACE.to_string(),
            WASI_FILESYSTEM_TYPES.to_string(),
            WASI_HTTP_TYPES.to_string(),
        ],
        "known_interfaces must be sorted by canonical form",
    );
    println!();

    // ── 3. get_or_error() each expected id ──────────────────────────
    //
    // Lookups by interface-id are the shape a runtime uses on the hot
    // path (FC-0010 § Root interface). A successful lookup hands back
    // an `Arc<dyn Broker>` — pointer equality confirms the registry
    // never clones the underlying value.
    println!("## 3. host lookup: registry.get_or_error() by interface-id");
    for iface in [iface_fs(), iface_http(), iface_attenuation()] {
        let broker = registry
            .get_or_error(&iface)
            .expect("registered interface must resolve");
        println!(
            "  ok {} -> broker.interface_id = {}",
            iface.canonical(),
            broker.interface_id().canonical(),
        );
    }
    // Negative lookup surfaces the structured error verbatim so the
    // operator's diagnostic view names the known set.
    let miss_iface = iface_clocks();
    let miss = registry
        .get_or_error(&miss_iface)
        .err()
        .expect("wasi:clocks/wall-clock@0.2.3 was never registered");
    match miss {
        RegistryError::UnknownInterface { requested, known } => {
            println!(
                "  err {} -> UnknownInterface, known = {:?}",
                requested.canonical(),
                known.into_iter().map(|i| i.canonical()).collect::<Vec<_>>(),
            );
        }
        other => panic!("expected UnknownInterface, got {other:?}"),
    }
    println!();

    // ── 4. Build, sign, and verify a filesystem-grant cookie ─────────
    //
    // The cookie carries a single `Authorize` component that *would*
    // emit a `wasi:filesystem/types@0.2.3` grant. The example never
    // runs the authorizer — the reflection surface is what we're
    // exercising — but building a real envelope makes the walk-through
    // recognisable to anyone who has driven the FortuneCookie pipeline
    // through `fc_issuer` + `fc_verify` before.
    println!("## 4. Build, sign, and verify a cookie granting wasi:filesystem/types");
    let issuer = Principal::DidWeb("broker.example.com".into());
    let manifest = ManifestBuilder::new(issuer.clone())
        .issued(0)
        .expires(YEAR_2100)
        .embed(
            "grant-fs-read",
            ComponentRole::Authorize,
            AUTHORIZER_BYTES.to_vec(),
        )
        .build();
    let cookie_id = manifest.cookie_id();
    let signer_principal = Principal::DidWeb("signer.example.com".into());
    let signer = Ed25519Signer::from_seed(ED25519_SEED, signer_principal.clone());
    let mut embedded: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    embedded.insert(component_id(AUTHORIZER_BYTES), AUTHORIZER_BYTES.to_vec());
    let envelope_bytes = fc_issuer::issue(&manifest, &embedded, &signer)
        .expect("issuer must accept the authorize-only manifest");
    let verifier = Verifier::builder()
        .now(NOW)
        .trusted_signer_key(signer_principal.clone(), signer.public_key())
        .build()
        .expect("verifier builder inputs are complete");
    let verification = verifier
        .verify(&envelope_bytes)
        .expect("keyed-trust path must accept the real Ed25519 signature");
    println!("  issuer                = {:?}", manifest.issuer);
    println!("  cookie_id             = {}", hex::encode(cookie_id));
    println!("  envelope bytes        = {}", envelope_bytes.len());
    println!(
        "  verified signatures   = {}",
        verification.verified_signatures.len(),
    );
    println!();

    // ── 5. Guest reflection: hit case (wasi:filesystem/types@0.2.3) ─
    //
    // The WAT guest imports `fortunecookie:broker/registry` and calls
    // both `list-interfaces` and `has` before deciding. Passing the
    // registry through `with_broker_registry` is the only host-side
    // wire needed — the FC-0016 Host impl in `fc-runtime-wasmtime`
    // does the rest (see the guest tests in that crate for coverage
    // of the same shape).
    println!("## 5. guest reflection: has(wasi:filesystem/types@0.2.3)");
    let hit_bytes = reflection_guest("wasi", "filesystem", "types", "0.2.3");
    let hit_component_id = component_id(&hit_bytes);
    println!("  guest component bytes = {}", hit_bytes.len());
    println!("  guest component id    = {}", hex::encode(hit_component_id));
    let hit_decision = run_reflection_guest(
        hit_bytes,
        "reflection-hit",
        Arc::clone(&registry),
    );
    println!("  guest decision        = {:?}", hit_decision);
    assert_eq!(
        hit_decision,
        Decision::Allow,
        "guest expected to see wasi:filesystem/types@0.2.3 as registered",
    );
    println!();

    // ── 6. Guest reflection: miss case (wasi:clocks/wall-clock@0.2.3)
    //
    // Same guest shape, different interface-id. The registry never had
    // a clocks broker, so `has()` returns `false`, `list-interfaces()`
    // still returns the three registered interfaces, and the guest's
    // combined check falls through to `Decision::Abstain`.
    println!("## 6. guest reflection: has(wasi:clocks/wall-clock@0.2.3)");
    let miss_bytes = reflection_guest("wasi", "clocks", "wall-clock", "0.2.3");
    let miss_component_id = component_id(&miss_bytes);
    println!("  guest component bytes = {}", miss_bytes.len());
    println!("  guest component id    = {}", hex::encode(miss_component_id));
    let miss_decision = run_reflection_guest(
        miss_bytes,
        "reflection-miss",
        Arc::clone(&registry),
    );
    println!("  guest decision        = {:?}", miss_decision);
    assert_eq!(
        miss_decision,
        Decision::Abstain,
        "guest expected NOT to see wasi:clocks/wall-clock@0.2.3 as registered",
    );
    println!();

    // ── 7. Dynamic host materialisation ─────────────────────────────
    //
    // The guest picked an interface via reflection. The host resolves
    // the same interface through the same registry, hands back the
    // concrete broker, and — because `RestrictedDirectory` is a real
    // filesystem broker with a real tempdir root — reads `data.txt`
    // through the resolved handle to close the loop. Pointer equality
    // over the two Arcs proves the registry did not clone the broker
    // value: the guest and the host are looking at exactly one broker.
    println!("## 7. dynamic materialisation via registry lookup");
    let looked_up = registry
        .get(&iface_fs())
        .expect("wasi:filesystem/types@0.2.3 must resolve after registration");
    let fs_dyn: Arc<dyn Broker> = fs_broker.clone();
    assert!(
        Arc::ptr_eq(&looked_up, &fs_dyn),
        "registry must hand back the same Arc that was registered",
    );
    let bytes = fs_broker
        .read_file(Path::new("data.txt"))
        .expect("read of an authorised path must succeed");
    println!(
        "  looked-up broker      = {}",
        looked_up.interface_id().canonical(),
    );
    println!("  read bytes            = {}", bytes.len());
    println!(
        "  read contents         = {:?}",
        String::from_utf8_lossy(&bytes),
    );
    println!();

    println!("All steps completed — broker-reflection-cookie demo done.");
}
