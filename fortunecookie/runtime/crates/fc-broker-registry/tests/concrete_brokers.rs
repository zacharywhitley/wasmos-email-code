//! Integration test — register real brokers from every downstream
//! broker crate into a single [`BrokerRegistry`] and verify the lookup
//! surface end-to-end.
//!
//! Living in `tests/` means the test compiles against the crates *from
//! the outside* — the same way a runtime host will pull them in when it
//! actually wires the registry — so it catches Cargo dependency-graph
//! regressions the crate's internal unit tests cannot see.
//!
//! The test fabricates minimal, real instances of each concrete broker
//! (no stubs, no mocks):
//!
//! * [`fc_broker_fs::RestrictedDirectory::materialise`] against a
//!   throwaway `tempfile::TempDir` grant;
//! * [`fc_broker_http::RestrictedOutgoingHandler::materialise`] against
//!   a canned grant with a single authority and method — no actual
//!   transport is invoked because the test never calls `send_request`;
//! * [`fc_broker_attenuation::AttenuationBroker::new`] against a
//!   `MemoryParentSource`-backed `Verifier` and an in-process
//!   `Ed25519Signer` — the broker is registered by identity only, so it
//!   never runs `attenuate`.
//!
//! After registration the test asserts:
//!
//! 1. `get(iface)` returns `Some` for each of the three interface-ids;
//! 2. `get_or_error(iface)` returns `Ok` for each;
//! 3. `known_interfaces()` matches the canonically-sorted vector of the
//!    three interfaces;
//! 4. registering a second `RestrictedDirectory` under the same
//!    `wasi:filesystem/types@0.2.6` id is rejected with
//!    [`RegistryError::DuplicateInterface`] and the incumbent broker
//!    stays in place.

use std::collections::BTreeMap;
use std::sync::Arc;

use fc_artifact::component_id;
use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef, COOKIE_ID_LEN,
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
use fc_manifest::{ComponentRole, Principal};
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::{MemoryParentSource, Verifier};

const NOW: i64 = 1_800_000_000;
const YEAR_2100: i64 = 4_102_444_800;
const PARENT_SIGNER_SEED: [u8; 32] = [0xAA; 32];
const CHILD_SIGNER_SEED: [u8; 32] = [0xBB; 32];

// ---------------------------------------------------------------------------
// Fixture builders — one per broker crate.
// ---------------------------------------------------------------------------

/// Interface-id constants as `InterfaceId` values. These MUST render as
/// the string constants each broker crate publishes; the assertions
/// below double-check the round-trip.
fn iface_fs() -> InterfaceId {
    InterfaceId::new("wasi", "filesystem", "types", "0.2.6")
}

fn iface_http() -> InterfaceId {
    InterfaceId::new("wasi", "http", "types", "0.2.6")
}

fn iface_attenuation() -> InterfaceId {
    InterfaceId::new("fortunecookie", "broker", "attenuation-broker", "0.1.0")
}

fn provenance() -> GrantProvenance {
    GrantProvenance {
        cookie_id: [0x21; COOKIE_ID_LEN],
        signers: vec![SignerRef::new("did:web", "auth.example.com")],
        delegation_chain: None,
        issued_at: 1_700_000_000,
    }
}

/// Materialise a real [`RestrictedDirectory`] against a tempdir grant.
///
/// The tempdir handle is returned alongside the broker so the caller
/// keeps it alive for the duration of the test — dropping it would
/// invalidate the canonicalised root the broker holds.
fn make_fs_broker() -> (Arc<RestrictedDirectory>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir for fs broker");
    let grant = EffectiveGrant {
        interface: iface_fs(),
        resource: Some(DESCRIPTOR_RESOURCE.into()),
        operations: vec!["read".into(), "stat".into()],
        constraints: vec![Constraint::StringValue(
            CONSTRAINT_ROOT.into(),
            dir.path().to_string_lossy().into_owned(),
        )],
        expires_at: None,
        provenance: provenance(),
        capability_ref: None,
    };
    let broker = RestrictedDirectory::materialise(&grant, 0).expect("fs broker materialise");
    (Arc::new(broker), dir)
}

/// Materialise a real [`RestrictedOutgoingHandler`] against a minimal
/// authority + method allowlist. No transport is ever invoked because
/// the test only exercises registry lookup.
fn make_http_broker() -> Arc<RestrictedOutgoingHandler> {
    let grant = EffectiveGrant {
        interface: iface_http(),
        resource: Some(OUTGOING_HANDLER_RESOURCE.into()),
        operations: vec!["send".into()],
        constraints: vec![
            Constraint::ListStringValue(
                CONSTRAINT_AUTHORITIES.into(),
                vec!["api.example.com:443".into()],
            ),
            Constraint::ListStringValue(CONSTRAINT_METHODS.into(), vec!["GET".into()]),
        ],
        expires_at: None,
        provenance: provenance(),
        capability_ref: None,
    };
    let handler =
        RestrictedOutgoingHandler::materialise(&grant, 0).expect("http broker materialise");
    Arc::new(handler)
}

/// Construct a real [`AttenuationBroker`] with a `MemoryParentSource`-
/// backed verifier and a software-backed child signer.
///
/// The broker is registered by identity; the test never invokes
/// `attenuate`, but a real broker instance is essential so a future
/// change to the trait's `Send + Sync + 'static` bound trips a compile
/// error here instead of at the runtime call site.
fn make_attenuation_broker() -> Arc<AttenuationBroker> {
    let parent_signer_principal = Principal::did_web("parent.signer.example.com");
    let child_signer_principal = Principal::did_web("child.signer.example.com");
    let parent_signer =
        Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
    let child_signer = Ed25519Signer::from_seed(CHILD_SIGNER_SEED, child_signer_principal.clone());

    // Mint a parent envelope carrying a well-formed grant surface so a
    // future `attenuate` call would have something to narrow. This is
    // scaffolding only; the test does not sign or verify anything with
    // the broker.
    let parent_grant = GrantSpec {
        interface: iface_fs(),
        resource: Some("descriptor".into()),
        operations: vec!["read".into(), "stat".into()],
        constraints: vec![Constraint::StringValue(
            fc_broker_attenuation::ROOT_KEY.into(),
            "/allowed".into(),
        )],
        expires_at: Some(YEAR_2100),
        capability_binding: None,
        evidence_bounds: fc_broker_attenuation::EvidenceBoundsSet::empty(),
    };
    let parent_manifest = ManifestBuilder::new(Principal::did_web("parent.issuer.example.com"))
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
    let parent_env =
        fc_issuer::issue(&parent_manifest, &bag, &parent_signer).expect("parent issue");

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
// Tests
// ---------------------------------------------------------------------------

#[test]
fn concrete_brokers_register_and_look_up() {
    // Sanity: the string constants each crate exports round-trip
    // through `InterfaceId::canonical`, matching the keys the registry
    // stores under. If either side drifts the lookups below would fail
    // for the wrong reason.
    assert_eq!(iface_fs().canonical(), WASI_FILESYSTEM_TYPES);
    assert_eq!(iface_http().canonical(), WASI_HTTP_TYPES);
    assert_eq!(
        iface_attenuation().canonical(),
        ATTENUATION_BROKER_INTERFACE
    );

    let (fs, _tempdir) = make_fs_broker();
    let http = make_http_broker();
    let attenuation = make_attenuation_broker();

    let mut registry = BrokerRegistry::new();
    registry
        .register(fs.clone())
        .expect("register RestrictedDirectory under wasi:filesystem/types@0.2.6");
    registry
        .register(http.clone())
        .expect("register RestrictedOutgoingHandler under wasi:http/types@0.2.6");
    registry
        .register(attenuation.clone())
        .expect("register AttenuationBroker under fortunecookie:broker/attenuation-broker@0.1.0");

    // get returns Some for each interface, and hands back the same
    // Arc we registered — pointer identity confirms no cloning of the
    // underlying broker value.
    let fs_lookup = registry.get(&iface_fs()).expect("fs registered");
    assert_eq!(fs_lookup.interface_id(), &iface_fs());
    let fs_dyn: Arc<dyn Broker> = fs.clone();
    assert!(Arc::ptr_eq(&fs_lookup, &fs_dyn));

    let http_lookup = registry.get(&iface_http()).expect("http registered");
    assert_eq!(http_lookup.interface_id(), &iface_http());

    let att_lookup = registry
        .get(&iface_attenuation())
        .expect("attenuation registered");
    assert_eq!(att_lookup.interface_id(), &iface_attenuation());

    // get_or_error returns Ok for each interface.
    assert_eq!(
        registry
            .get_or_error(&iface_fs())
            .expect("fs get_or_error")
            .interface_id(),
        &iface_fs(),
    );
    assert_eq!(
        registry
            .get_or_error(&iface_http())
            .expect("http get_or_error")
            .interface_id(),
        &iface_http(),
    );
    assert_eq!(
        registry
            .get_or_error(&iface_attenuation())
            .expect("attenuation get_or_error")
            .interface_id(),
        &iface_attenuation(),
    );

    // known_interfaces is sorted by canonical form.
    // Canonical strings:
    //   "fortunecookie:broker/attenuation-broker@0.1.0"
    //   "wasi:filesystem/types@0.2.6"
    //   "wasi:http/types@0.2.6"
    // — which sort lexicographically in that order (`f` < `w`, and
    // within `wasi:` `filesystem` < `http`).
    let known = registry.known_interfaces();
    assert_eq!(
        known,
        vec![iface_attenuation(), iface_fs(), iface_http()],
        "known_interfaces must be sorted by canonical form",
    );
}

#[test]
fn concrete_brokers_reject_duplicate_registration() {
    // Register a first RestrictedDirectory, then attempt to register a
    // second (materially different) RestrictedDirectory under the same
    // wasi:filesystem/types@0.2.6 id. The registry must refuse the
    // duplicate with RegistryError::DuplicateInterface and leave the
    // incumbent broker in place — silent overwrites would corrupt the
    // "one interface, one broker" FC-0010 invariant.
    let (fs_one, _tempdir_one) = make_fs_broker();
    let (fs_two, _tempdir_two) = make_fs_broker();

    let mut registry = BrokerRegistry::new();
    registry
        .register(fs_one.clone())
        .expect("first registration must succeed");

    let err = registry
        .register(fs_two.clone())
        .expect_err("duplicate registration must fail");
    match err {
        RegistryError::DuplicateInterface(iface) => {
            assert_eq!(iface, iface_fs());
        }
        other => panic!("expected DuplicateInterface, got {other:?}"),
    }

    // The incumbent broker is still there.
    let incumbent = registry.get(&iface_fs()).expect("incumbent still present");
    let fs_one_dyn: Arc<dyn Broker> = fs_one.clone();
    assert!(
        Arc::ptr_eq(&incumbent, &fs_one_dyn),
        "duplicate registration must NOT evict the incumbent broker",
    );
    // The rejected duplicate is not somewhere else in the registry.
    assert_eq!(registry.known_interfaces(), vec![iface_fs()]);
}
