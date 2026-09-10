//! Integration coverage for the Phase-7.2.next + Phase-7.3.next
//! surfaces on `wasmos-security`.
//!
//! Exercises the public API from a downstream-crate perspective — the
//! typed `pkcs11_meta` accessors that read PKCS#11 module URL / slot
//! index / URI / algorithm / kid / object counts back out of a
//! resolved `Provider`, and the `Pkcs11Walker` trait + `StaticPkcs11Walker`
//! populator that feeds `Pkcs11Details::objects`.
//!
//! The inline tests in `src/lib.rs` already cover every code path; the
//! duplication here is deliberate — it protects the *public shape*
//! (the accessors, the walker trait, the details field) from being
//! demoted to `pub(crate)` in a future refactor without the compiler
//! shouting.

use wasmos_security::{
    caps, config_keys, discover_security_providers, pkcs11_meta, pkcs11_providers_from,
    render_pkcs11_objects, software_providers, Pkcs11Details, Pkcs11Key, Pkcs11Object,
    Pkcs11ObjectClass, Pkcs11Presence, Pkcs11Walker, StaticPkcs11Walker, StaticProbe,
};

#[test]
fn accessors_are_reachable_from_downstream_crates() {
    // Every accessor must be reachable via `pkcs11_meta::...` — this
    // will fail to compile if the module is renamed / made
    // `pub(crate)` in a future refactor.
    let details = Pkcs11Details::just(Pkcs11Presence::Available)
        .with_module_url("file:///opt/hsm/mod.so")
        .with_slot_index(11);
    let rows = pkcs11_providers_from(&details);
    let sign = &rows[0];
    assert_eq!(
        pkcs11_meta::module_url(sign),
        Some("file:///opt/hsm/mod.so")
    );
    assert_eq!(pkcs11_meta::slot_index(sign), Some(11));
    assert_eq!(pkcs11_meta::uri(sign), None);
    assert_eq!(pkcs11_meta::algorithm(sign), None);
    assert_eq!(pkcs11_meta::kid(sign), None);
    assert_eq!(pkcs11_meta::object_count_public_key(sign), None);
    assert_eq!(pkcs11_meta::object_count_certificate(sign), None);
}

#[test]
fn per_key_accessors_round_trip_through_details_and_row() {
    let details = Pkcs11Details::just(Pkcs11Presence::Available)
        .with_module_url("file:///opt/hsm/mod.so")
        .with_slot_index(2)
        .with_key(Pkcs11Key {
            pkcs11_uri: String::from("pkcs11:object=signer-α"),
            algorithm: Some(String::from("PS256")),
            kid: Some(String::from("kid-α")),
        });
    let rows = pkcs11_providers_from(&details);
    let sign = &rows[0];
    assert_eq!(pkcs11_meta::uri(sign), Some("pkcs11:object=signer-α"));
    assert_eq!(pkcs11_meta::algorithm(sign), Some("PS256"));
    assert_eq!(pkcs11_meta::kid(sign), Some("kid-α"));
    assert_eq!(
        pkcs11_meta::module_url(sign),
        Some("file:///opt/hsm/mod.so")
    );
    assert_eq!(pkcs11_meta::slot_index(sign), Some(2));
}

#[test]
fn accessors_yield_none_for_non_pkcs11_rows() {
    // Presence-enum-absent path: accessors are total, non-panicking.
    for r in software_providers() {
        assert_eq!(pkcs11_meta::module_url(&r), None);
        assert_eq!(pkcs11_meta::slot_index(&r), None);
    }
}

#[test]
fn walker_trait_object_is_usable() {
    // `Pkcs11Walker` must be dyn-safe so real backends (that build
    // walkers in a boxed indirection) can plug in.
    let objects = vec![
        Pkcs11Object::new(Pkcs11ObjectClass::PublicKey).with_label("k"),
        Pkcs11Object::new(Pkcs11ObjectClass::Certificate).with_label("c"),
    ];
    let dyn_walker: Box<dyn Pkcs11Walker> = Box::new(StaticPkcs11Walker::new(objects));
    let walked = dyn_walker.walk();
    assert_eq!(walked.len(), 2);
}

#[test]
fn walker_output_stamps_counts_reachable_via_accessors() {
    let walker = StaticPkcs11Walker::new(vec![
        Pkcs11Object::new(Pkcs11ObjectClass::PublicKey).with_label("k1"),
        Pkcs11Object::new(Pkcs11ObjectClass::PublicKey).with_label("k2"),
        Pkcs11Object::new(Pkcs11ObjectClass::Certificate).with_label("c1"),
    ]);
    let details = Pkcs11Details::just(Pkcs11Presence::Available)
        .with_module_url("file:///opt/hsm/mod.so")
        .with_slot_index(0)
        .walk_with(&walker);
    let probe = StaticProbe::none().with_pkcs11_details(details);
    let rows = discover_security_providers(&probe);
    let aggregate = rows
        .iter()
        .find(|r| r.id.as_str() == "fc-pkcs11" && r.capability.as_str() == caps::SIGN)
        .expect("aggregate PKCS#11 sign row");
    assert_eq!(pkcs11_meta::object_count_public_key(aggregate), Some(2));
    assert_eq!(pkcs11_meta::object_count_certificate(aggregate), Some(1));
    // Also stamped in the raw config for legacy readers.
    assert_eq!(
        aggregate
            .configuration
            .get(config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY)
            .map(String::as_str),
        Some("2"),
    );
}

#[test]
fn render_pkcs11_objects_is_diagnostic_only_and_omits_secrets() {
    // Sanity: the renderer must never emit anything shaped like a
    // private-material dump. It writes labels, class tags, hex CKA_ID,
    // and constructed URIs — nothing else.
    let rendered = render_pkcs11_objects(&[Pkcs11Object::new(Pkcs11ObjectClass::PublicKey)
        .with_label("op-signer")
        .with_id(vec![0x01, 0x02, 0x03])
        .with_uri("pkcs11:object=op-signer")]);
    assert!(rendered.contains("[public-key] op-signer"));
    assert!(rendered.contains("id=010203"));
    assert!(rendered.contains("uri=pkcs11:object=op-signer"));
    // Sentinel: nothing that looks like a PIN / private exponent /
    // secret bytes should ever appear — the renderer only reads the
    // handful of public fields we constructed.
    for banned in ["PRIVATE", "CKA_VALUE", "PIN"] {
        assert!(
            !rendered.contains(banned),
            "renderer emitted banned token {banned}",
        );
    }
}
