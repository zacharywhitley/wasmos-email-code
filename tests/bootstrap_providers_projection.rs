//! Task #21 — end-to-end tests for
//! `wasmos.providers.discovered` SQL projection over the
//! runtime-owned [`wasmos_capability::ProviderRegistry`] carried on
//! [`wasmos_runtime::bootstrap::System`].
//!
//! Covers:
//!
//! 1. Baseline shape at boot — a fresh `init()` returns a `System`
//!    whose provider registry starts empty and whose projection
//!    scans to zero rows.
//! 2. Mutator contract — `System::register_providers(...)` returns
//!    the count of rows added and mutates the shared registry.
//! 3. End-to-end SQL round-trip — rows registered via
//!    `system.register_providers` become visible in
//!    `SELECT * FROM "wasmos.providers.discovered"` after a
//!    `CALL wasmos.system.refresh()`.

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};
use wasmos_runtime::bootstrap::init;
use wasmos_runtime::projections::Value;

fn mk_provider(id: &str, cap: &str, provenance: ProviderProvenance) -> Provider {
    Provider::new(
        ProviderId::new(id).unwrap(),
        CapabilityId::new(cap).unwrap(),
        provenance,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn bootstrap_registers_providers_starts_with_baseline() {
    // A fresh boot must expose the registry accessor and start
    // empty — Task #21's runtime side seeds no baseline rows
    // (consumers, not bootstrap, own the content). This locks the
    // baseline so a future "seed with X at boot" change shows up as
    // a test break.
    let system = init().await.expect("init");
    let reg = system.provider_registry();
    let guard = reg.lock().expect("registry mutex");
    assert!(
        guard.is_empty(),
        "fresh boot's provider registry must start empty; got {} rows",
        guard.len(),
    );
    assert_eq!(guard.len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn system_register_providers_returns_count() {
    let system = init().await.expect("init");
    let rows = vec![
        mk_provider(
            "mock-a",
            "crypto.sign",
            ProviderProvenance::SoftwareFallback,
        ),
        mk_provider(
            "mock-b",
            "crypto.sign",
            ProviderProvenance::SoftwareFallback,
        ),
        mk_provider(
            "mock-c",
            "crypto.attestation",
            ProviderProvenance::HardwareBacked,
        ),
    ];
    let n = system.register_providers(rows);
    assert_eq!(
        n, 3,
        "register_providers must return the number of rows added"
    );
    // The shared registry reflects the mutation.
    let reg = system.provider_registry();
    let guard = reg.lock().unwrap();
    assert_eq!(guard.len(), 3, "registry must contain all registered rows");
    assert!(
        guard.has_provider_for(&CapabilityId::new("crypto.sign").unwrap()),
        "crypto.sign providers must be reachable via has_provider_for"
    );
    assert_eq!(
        guard
            .providers_for(&CapabilityId::new("crypto.sign").unwrap())
            .len(),
        2,
        "two crypto.sign providers registered"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn providers_discovered_projection_returns_registered_rows() {
    // Round-trip: register rows via System::register_providers, then
    // execute `SELECT * FROM "wasmos.providers.discovered"` through
    // the same SqlService the boot flow constructed. The projection
    // is registered at boot but materialized against the current
    // registry state on refresh — so the test explicitly runs a
    // refresh (via `CALL wasmos.system.refresh()`) after the
    // mutation.
    let system = init().await.expect("init");
    let rows = vec![
        mk_provider(
            "citadel-tpm2",
            "crypto.sign",
            ProviderProvenance::HardwareBacked,
        )
        .with_trust(
            ProviderTrust::only(TrustProperty::HardwareBacked)
                .with(TrustProperty::NonExtractableKey),
        )
        .with_configuration("device", "/dev/tpmrm0"),
        mk_provider(
            "fc-signer-sw",
            "crypto.sign",
            ProviderProvenance::SoftwareFallback,
        ),
    ];
    let n = system.register_providers(rows);
    assert_eq!(n, 2);

    // Force re-materialization so the projection reflects the new
    // registry state. This mirrors what an operator would run before
    // querying after a live registration.
    system
        .sql()
        .execute("CALL wasmos.system.refresh()")
        .expect("refresh must succeed");

    let out = system
        .sql()
        .execute(
            "SELECT capability, provider_id, provenance, trust, configuration_json \
             FROM \"wasmos.providers.discovered\" \
             ORDER BY provider_id",
        )
        .expect("SELECT must reach the discovered projection");
    assert_eq!(
        out.rows.len(),
        2,
        "expected 2 rows for 2 registered providers; got {}",
        out.rows.len(),
    );

    // ORDER BY provider_id — citadel-tpm2 sorts before fc-signer-sw.
    let row0 = &out.rows[0];
    match &row0[0] {
        Value::String(s) => assert_eq!(s, "crypto.sign"),
        other => panic!("capability[0]: {other:?}"),
    }
    match &row0[1] {
        Value::String(s) => assert_eq!(s, "citadel-tpm2"),
        other => panic!("provider_id[0]: {other:?}"),
    }
    match &row0[2] {
        Value::String(s) => assert_eq!(s, "hardware-backed"),
        other => panic!("provenance[0]: {other:?}"),
    }
    match &row0[3] {
        Value::String(s) => {
            assert!(s.contains("hardware-backed"), "trust[0]: {s}");
            assert!(s.contains("non-extractable-key"), "trust[0]: {s}");
        }
        other => panic!("trust[0]: {other:?}"),
    }
    match &row0[4] {
        Value::String(s) => {
            assert!(s.contains("\"device\":\"/dev/tpmrm0\""), "cfg[0]: {s}");
        }
        other => panic!("configuration_json[0]: {other:?}"),
    }

    let row1 = &out.rows[1];
    match &row1[1] {
        Value::String(s) => assert_eq!(s, "fc-signer-sw"),
        other => panic!("provider_id[1]: {other:?}"),
    }
    match &row1[2] {
        Value::String(s) => assert_eq!(s, "software-fallback"),
        other => panic!("provenance[1]: {other:?}"),
    }
    match &row1[3] {
        Value::String(s) => assert_eq!(s, ""),
        other => panic!("trust[1]: {other:?}"),
    }
    match &row1[4] {
        Value::String(s) => assert_eq!(s, "{}"),
        other => panic!("configuration_json[1]: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn providers_discovered_projection_is_queryable_at_boot() {
    // Even before any consumer registers rows, the projection
    // relation must exist so a `SELECT` returns zero rows instead
    // of erroring on "relation not found". Guards against a
    // registration-order regression in build_service_graph.
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute("SELECT * FROM \"wasmos.providers.discovered\"")
        .expect("SELECT must reach the projection at boot");
    assert!(
        out.rows.is_empty(),
        "fresh boot must have 0 rows in wasmos.providers.discovered; got {}",
        out.rows.len(),
    );
}
