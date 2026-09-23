//! Integration tests for the `fortunecookie:broker/attenuation-broker`
//! interface.
//!
//! Every guest here is a real WebAssembly Component authored at test
//! time from a hand-written core WAT module + WIT world using the
//! `wit-component` embed/encode pipeline — the same pipeline used by
//! `fc-runtime-wasmtime` and by `fc-broker-fs-wasmtime`.
//!
//! ## Return convention for the `run` export
//!
//! Every test guest exports `run: func() -> s32` with the following
//! encoding:
//!
//! | value | meaning                                                     |
//! |-------|-------------------------------------------------------------|
//! | `0`   | Underlying WIT call returned `result::ok`                   |
//! | `1`   | `attenuation-error::parent-not-permitted(_)`               |
//! | `2`   | `attenuation-error::strategy-unavailable(_)`                |
//! | `3`   | `attenuation-error::non-monotone(_)`                        |
//! | `4`   | `attenuation-error::parent-expired(_)`                      |
//! | `5`   | `attenuation-error::parent-revoked(_)`                      |
//! | `6`   | `attenuation-error::broker-error(_)`                        |
//!
//! The encoding matches the variant discriminant order in the WIT
//! `attenuation-error` variant (`variant_disc + 1`, with `0` reserved
//! for the success branch).

use std::collections::BTreeMap;
use std::sync::Arc;

use fc_broker::{Constraint, InterfaceId};
use fc_broker_attenuation::{
    AttenuationBroker, GrantSpec, ScopeHint, GRANT_METADATA_KEY, OPERATIONS_KEY, ROOT_KEY,
};
use fc_manifest::{ComponentRole, Manifest, MetadataValue, Principal};
use fc_signature::SignatureTable;
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::{MemoryParentSource, Verifier};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

use super::{add_to_linker, AttenuationBrokerGuest, AttenuationBrokerHost};

// -------------------------------------------------------------------------
// Fixtures.
// -------------------------------------------------------------------------

const PARENT_SIGNER_SEED: [u8; 32] = [0xAA; 32];
const CHILD_SIGNER_SEED: [u8; 32] = [0xBB; 32];
const NOW: i64 = 1_800_000_000;
const YEAR_2100: i64 = 4_102_444_800;

fn parent_grant() -> GrantSpec {
    GrantSpec {
        interface: InterfaceId::new("wasi", "filesystem", "types", "0.2.6"),
        resource: Some("descriptor".into()),
        operations: vec!["read".into(), "stat".into(), "list".into()],
        constraints: vec![
            Constraint::StringValue(ROOT_KEY.into(), "/allowed".into()),
            Constraint::BooleanValue("follow-symlinks".into(), false),
        ],
        expires_at: Some(YEAR_2100),
        // FC-0029 §33 hash-binding: the wasmtime wrapper's test
        // grants are not hash-bound; the standalone crate has
        // dedicated tests for the hash-bound path.
        capability_binding: None,
        // FC-0033 §12 evidence-bounds: default empty for the
        // legacy wrapper tests; the standalone crate covers the
        // evidence-bound composition path directly.
        evidence_bounds: fc_broker_attenuation::EvidenceBoundsSet::empty(),
    }
}

fn make_parent_env(signer: &Ed25519Signer) -> Vec<u8> {
    let manifest = ManifestBuilder::new(Principal::did_web("parent.example.com"))
        .issued(0)
        .expires(YEAR_2100)
        .embed("scope", ComponentRole::Verify, b"parent-marker".to_vec())
        .verify_order(vec!["scope".into()])
        .metadata(GRANT_METADATA_KEY, parent_grant().to_metadata())
        .build();
    let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    bag.insert(
        fc_artifact::component_id(b"parent-marker"),
        b"parent-marker".to_vec(),
    );
    fc_issuer::issue(&manifest, &bag, signer).expect("parent issue")
}

fn make_host() -> (AttenuationBrokerHost, [u8; 32], Vec<u8>) {
    let parent_signer_principal = Principal::did_web("parent.signer.example.com");
    let child_signer_principal = Principal::did_web("child.signer.example.com");
    let parent_signer =
        Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
    let parent_env = make_parent_env(&parent_signer);

    let mut source = MemoryParentSource::new();
    source.insert(parent_env.clone());
    let verifier = Verifier::builder()
        .trusted_signer_key(parent_signer_principal, parent_signer.public_key())
        .parent_source(Arc::new(source))
        .now(NOW)
        .build()
        .expect("verifier build");

    let child_signer = Ed25519Signer::from_seed(CHILD_SIGNER_SEED, child_signer_principal.clone());
    let broker = AttenuationBroker::new(
        verifier,
        Box::new(child_signer),
        child_signer_principal,
        NOW,
    );
    let mut host = AttenuationBrokerHost::new(broker);
    let parent_id = host
        .register_parent(parent_env.clone())
        .expect("register parent");
    (host, parent_id, parent_env)
}

// -------------------------------------------------------------------------
// wit-component wrapper.
// -------------------------------------------------------------------------

/// WIT text the embed pipeline consumes at test time. Must stay
/// structurally in sync with `../wit/attenuation-broker.wit`.
const EMBED_WIT: &str = r#"
package fortunecookie:broker@0.1.0;

interface attenuation-broker {
    attenuate: func(
        parent: cookie-id,
        additional-constraints: list<constraint>,
        scope-hint: scope-hint,
    ) -> result<list<u8>, attenuation-error>;

    type cookie-id = list<u8>;

    variant constraint {
        string-value(tuple<string, string>),
        bytes-value(tuple<string, list<u8>>),
        integer-value(tuple<string, s64>),
        boolean-value(tuple<string, bool>),
        list-string-value(tuple<string, list<string>>),
    }

    enum scope-hint {
        in-graph,
        same-host,
        cross-host,
        offline,
    }

    variant attenuation-error {
        parent-not-permitted(string),
        strategy-unavailable(scope-hint),
        non-monotone(string),
        parent-expired(s64),
        parent-revoked(string),
        broker-error(string),
    }
}

world attenuation-broker-guest {
    import attenuation-broker;
    export run: func() -> s32;
}
"#;

fn wrap_guest_module(core_wat: &str) -> Vec<u8> {
    let mut core_bytes = wat::parse_str(core_wat)
        .unwrap_or_else(|e| panic!("core WAT parse failed:\n{core_wat}\n{e}"));

    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_str("attenuation-broker.wit", EMBED_WIT)
        .expect("push wit");
    let world = resolve
        .select_world(&[pkg], Some("attenuation-broker-guest"))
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
// Core module templates.
//
// The guest lays out the `additional-constraints` list<constraint> plus
// the cookie-id list<u8> in linear memory, then calls `attenuate`. The
// canonical ABI passes the composite record by pointer (its flat form
// exceeds MAX_FLAT_PARAMS = 16), so the WAT builder puts everything at
// a fixed base address and passes that pointer straight through.
//
// Layout used below (little-endian; every extra byte-string is placed
// contiguously after the fixed record, tuple<ptr,len> style):
//
//   [0..8]                       cookie-id: (ptr, len)  = 32 bytes past base
//   [8..16]                      constraints list<constraint>: (list_ptr, list_len)
//   [16]                         scope-hint: u8 (variant discriminant)
//   [17..]                       constraint records + extra strings
//
// Each list<constraint> element is 24 bytes:
//   [0]                          variant disc (u8 padded to 4)
//   [4..8]                       key_ptr
//   [8..12]                      key_len
//   [12..16]                     value_ptr (or value for scalar)
//   [16..20]                     value_len (or 0 for scalar)
//   [20..24]                     padding
//
// Scalar variants (integer-value / boolean-value) fold the value into
// the tail eight bytes; the pointer-carrying variants store (ptr, len).
// -------------------------------------------------------------------------

/// Encode `bytes` as a WAT string literal (`\XX` per byte).
fn wat_data_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 4);
    for &b in bytes {
        s.push_str(&format!("\\{:02x}", b));
    }
    s
}

/// Fixed base address where the guest lays out the attenuate params.
const PARAMS_BASE: u32 = 512;

/// Encoding of a WIT constraint value inside the guest's constraint
/// list. This is a first-draft, only the string-value and
/// list-string-value cases are exercised — the example / test only
/// need to build "root" (string) and "operations" (list<string>).
#[derive(Debug, Clone)]
enum GuestConstraint {
    StringValue(String, String),
    ListStringValue(String, Vec<String>),
}

impl GuestConstraint {
    fn disc(&self) -> u8 {
        match self {
            Self::StringValue(_, _) => 0,
            Self::ListStringValue(_, _) => 4,
        }
    }
}

/// Absolute address and length of an in-memory placement.
#[derive(Debug, Clone, Copy)]
struct Placement {
    ptr: u32,
    len: u32,
}

/// Materialise the cookie-id bytes + additional-constraints list<constraint>
/// in linear memory starting at `PARAMS_BASE`.
///
/// Returns the raw bytes to be placed at `PARAMS_BASE` plus the flat
/// (ptr, len) placement of the cookie-id and the (list_ptr, list_len)
/// placement of the constraint record array.
fn encode_attenuate_operands(
    cookie_id: &[u8],
    constraints: &[GuestConstraint],
) -> (Vec<u8>, Placement, Placement) {
    let extra_base = PARAMS_BASE;
    let mut extra: Vec<u8> = Vec::new();

    // Cookie-id bytes.
    let cookie_ptr = extra_base + extra.len() as u32;
    extra.extend_from_slice(cookie_id);

    // Pad to 4 for the list<constraint> alignment.
    while extra.len() % 4 != 0 {
        extra.push(0);
    }
    let list_ptr = extra_base + extra.len() as u32;

    // Reserve the record slot array.
    let record_count = constraints.len();
    // Each constraint record is a variant with `tuple<string, X>`
    // payload. The variant tag is 1 byte, padded to 4 for the pointer-
    // carrying payloads. The payloads for string-value / list-string-
    // value are two `(ptr, len)` pairs, so 16 bytes; add 4 for the
    // tag+padding for 20 bytes total. bytes-value follows the same
    // layout. integer-value and boolean-value are scalar tails: s64 is
    // 8 bytes so its variant size is 16 (align 8, tag+padding to 8 +
    // 8), bool is 1 byte so its variant size is 8 (tag+padding to 4 + 4).
    //
    // The variant's overall size is the max of every case's payload
    // size + alignment. String/list payloads are 8 bytes; integer is 8
    // (with align 8 requiring the whole variant to align 8) so the
    // whole variant is align 8, size 24 (tag at 0, padding 1..8,
    // payload at 8..24).
    let record_stride = 24;
    let record_bytes = record_count * record_stride;
    let record_slot_offset = extra.len();
    extra.extend(std::iter::repeat(0).take(record_bytes));

    for (i, c) in constraints.iter().enumerate() {
        let slot = record_slot_offset + i * record_stride;
        extra[slot] = c.disc();
        match c {
            GuestConstraint::StringValue(k, v) => {
                let key = place_bytes(&mut extra, extra_base, k.as_bytes());
                let val = place_bytes(&mut extra, extra_base, v.as_bytes());
                // Payload starts at offset 8 inside the variant.
                extra[slot + 8..slot + 12].copy_from_slice(&key.ptr.to_le_bytes());
                extra[slot + 12..slot + 16].copy_from_slice(&key.len.to_le_bytes());
                extra[slot + 16..slot + 20].copy_from_slice(&val.ptr.to_le_bytes());
                extra[slot + 20..slot + 24].copy_from_slice(&val.len.to_le_bytes());
            }
            GuestConstraint::ListStringValue(k, v) => {
                let key = place_bytes(&mut extra, extra_base, k.as_bytes());
                let inner_placements: Vec<Placement> = v
                    .iter()
                    .map(|s| place_bytes(&mut extra, extra_base, s.as_bytes()))
                    .collect();
                // Pad to 4 before the tuple array.
                while extra.len() % 4 != 0 {
                    extra.push(0);
                }
                let inner_list_ptr = extra_base + extra.len() as u32;
                for p in &inner_placements {
                    extra.extend_from_slice(&p.ptr.to_le_bytes());
                    extra.extend_from_slice(&p.len.to_le_bytes());
                }
                let inner_list_len = v.len() as u32;
                extra[slot + 8..slot + 12].copy_from_slice(&key.ptr.to_le_bytes());
                extra[slot + 12..slot + 16].copy_from_slice(&key.len.to_le_bytes());
                extra[slot + 16..slot + 20].copy_from_slice(&inner_list_ptr.to_le_bytes());
                extra[slot + 20..slot + 24].copy_from_slice(&inner_list_len.to_le_bytes());
            }
        }
    }

    let cookie = Placement {
        ptr: cookie_ptr,
        len: cookie_id.len() as u32,
    };
    let list = Placement {
        ptr: list_ptr,
        len: record_count as u32,
    };
    (extra, cookie, list)
}

fn place_bytes(buf: &mut Vec<u8>, base: u32, bytes: &[u8]) -> Placement {
    let ptr = base + buf.len() as u32;
    buf.extend_from_slice(bytes);
    Placement {
        ptr,
        len: bytes.len() as u32,
    }
}

/// Build a guest that calls
/// `attenuate(cookie_ptr, cookie_len, constraints_ptr, constraints_len,
/// scope_hint, ret_ptr)` and returns:
///
///   * `0` on success (list<u8> return dropped);
///   * `variant_disc + 1` on error (per the module-level return convention).
fn attenuate_only_guest(
    cookie_id: &[u8],
    constraints: &[GuestConstraint],
    scope_hint: u8,
) -> Vec<u8> {
    let (bytes, cookie, list) = encode_attenuate_operands(cookie_id, constraints);
    let bytes_wat = wat_data_bytes(&bytes);
    let module = format!(
        r#"
(module
  (import "fortunecookie:broker/attenuation-broker@0.1.0" "attenuate"
    (func $attenuate (param i32 i32 i32 i32 i32 i32)))
  (memory (export "memory") 2)
  (data (i32.const {params_base}) "{bytes_wat}")
  (global $bump (mut i32) (i32.const 16384))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "run") (result i32)
    ;; attenuate(cookie_ptr, cookie_len, list_ptr, list_len, scope_hint, ret_ptr=128)
    i32.const {cookie_ptr}
    i32.const {cookie_len}
    i32.const {list_ptr}
    i32.const {list_len}
    i32.const {scope_hint}
    i32.const 128
    call $attenuate
    ;; result<list<u8>, attenuation-error>:
    ;;   disc at ret_ptr+0
    ;;   payload align = 8 (attenuation-error has an s64 case), so
    ;;   payload starts at ret_ptr+8. For err, that's the err variant tag.
    (block $done (result i32)
      (block $err
        (br_if $err (i32.load8_u (i32.const 128)))
        i32.const 0
        br $done)
      i32.const 136
      i32.load8_u
      i32.const 1
      i32.add))
)
"#,
        params_base = PARAMS_BASE,
        cookie_ptr = cookie.ptr,
        cookie_len = cookie.len,
        list_ptr = list.ptr,
        list_len = list.len,
        scope_hint = scope_hint,
    );
    wrap_guest_module(&module)
}

// -------------------------------------------------------------------------
// End-to-end driver.
// -------------------------------------------------------------------------

fn run_guest(bytes: &[u8], host: AttenuationBrokerHost) -> i32 {
    let engine = Engine::default();
    let component = Component::new(&engine, bytes).expect("component parse");
    let mut linker: Linker<AttenuationBrokerHost> = Linker::new(&engine);
    add_to_linker(&mut linker).expect("attach attenuation");
    let mut store = Store::new(&engine, host);
    let guest =
        AttenuationBrokerGuest::instantiate(&mut store, &component, &linker).expect("instantiate");
    guest.call_run(&mut store).expect("call run")
}

// -------------------------------------------------------------------------
// Host-side sanity.
// -------------------------------------------------------------------------

#[test]
fn host_registers_parent_and_returns_id() {
    let (host, id, envelope) = make_host();
    // Round-trip: the returned id must equal the SHA-256 of the parent
    // manifest embedded in the envelope.
    let env = fc_artifact::Envelope::parse(&envelope).unwrap();
    let table = SignatureTable::parse(&env.cose_sign_bytes).unwrap();
    let manifest = Manifest::parse_canonical(&table.payload).unwrap();
    assert_eq!(id, manifest.cookie_id());
    assert_eq!(host.parent_count(), 1);
}

#[test]
fn host_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<AttenuationBrokerHost>();
}

// -------------------------------------------------------------------------
// End-to-end wasm tests.
// -------------------------------------------------------------------------

#[test]
fn guest_attenuates_parent_narrowly() {
    // Positive path: guest calls attenuate with a narrowed root +
    // ops = [read]. Expect return 0.
    let (host, parent_id, _parent_env) = make_host();
    let constraints = vec![
        GuestConstraint::StringValue(ROOT_KEY.into(), "/allowed/sub".into()),
        GuestConstraint::ListStringValue(OPERATIONS_KEY.into(), vec!["read".into()]),
    ];
    // scope-hint 1 = same-host (WitScopeHint variant order matches WIT
    // declaration: in-graph=0, same-host=1, cross-host=2, offline=3).
    let bytes = attenuate_only_guest(&parent_id, &constraints, 1);
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "narrow-then-attenuate should return result::ok (0)",);
}

#[test]
fn guest_widening_attenuation_returns_non_monotone() {
    // Widening ops must fold to attenuation-error::non-monotone
    // (variant disc 2 -> return 3).
    let (host, parent_id, _parent_env) = make_host();
    let constraints = vec![GuestConstraint::ListStringValue(
        OPERATIONS_KEY.into(),
        vec!["read".into(), "write".into()],
    )];
    let bytes = attenuate_only_guest(&parent_id, &constraints, 1);
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 3, "widening must surface as non-monotone (disc 2)");
}

#[test]
fn guest_unregistered_parent_returns_parent_not_permitted() {
    // Guest passes a cookie id the host has never seen. WIT variant
    // disc 0 (parent-not-permitted) -> return 1.
    let (host, _parent_id, _parent_env) = make_host();
    let fake_id = [0u8; 32];
    let constraints: Vec<GuestConstraint> = Vec::new();
    let bytes = attenuate_only_guest(&fake_id, &constraints, 1);
    let ret = run_guest(&bytes, host);
    assert_eq!(
        ret, 1,
        "unknown parent must surface as parent-not-permitted"
    );
}

// Keep the MetadataValue import consumed even if we do not directly
// materialise metadata inside the test module.
const _: fn() -> MetadataValue = || MetadataValue::Null;

// Silence the "unused" warning on the ScopeHint import when only
// numeric wire values reach the guest ABI.
const _: fn() -> ScopeHint = || ScopeHint::SameHost;
