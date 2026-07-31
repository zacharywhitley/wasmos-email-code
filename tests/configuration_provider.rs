//! Integration test for the slice-2 configuration-provider host
//! resolver.
//!
//! Instantiates the reference `guest-config-provider-embedded`
//! component and verifies the returned [`SystemConfiguration`]
//! round-trips exactly the bytes + digest + metadata the guest
//! declared. Slice 2 keeps the payload opaque; this test checks the
//! byte-level shape only.
//!
//! Skips cleanly when the component hasn't been built, matching the
//! existing pattern in `wasip3_native_link.rs` and `e2e_smoke.rs`.
//! Build via:
//!
//!   cargo component build --release --package guest-config-provider-embedded

use std::path::PathBuf;

use wasmtime::{Config, Engine};

use wasmos_runtime::configuration::{
    resolve_configuration_from_component_bytes, BootContext, ConfigurationError,
};

fn embedded_provider_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // Componentized artefact lands under wasm32-wasip1 (cargo-component
    // default), not wasm32-unknown-unknown.
    p.push("target/wasm32-wasip1/release/guest_config_provider_embedded.wasm");
    p
}

fn make_engine() -> Engine {
    let mut config = Config::new();
    config.wasm_component_model(true);
    // Config::async_support is a no-op in wasmtime 47 (async is always
    // on when instantiate_async is called); left off intentionally.
    Engine::new(&config).expect("engine")
}

#[tokio::test(flavor = "multi_thread")]
async fn embedded_provider_returns_hardcoded_configuration() {
    let path = embedded_provider_path();
    if !path.exists() {
        eprintln!(
            "SKIP embedded_provider_returns_hardcoded_configuration: \
             {} not found. Build via:\n  \
             cargo component build --release \
             --package guest-config-provider-embedded",
            path.display()
        );
        return;
    }

    let bytes = std::fs::read(&path).expect("read provider bytes");
    let engine = make_engine();
    let ctx = BootContext {
        system_id: "test-system".into(),
        environment_hints: vec![("profile".into(), "test".into())],
    };

    let cfg = resolve_configuration_from_component_bytes(&engine, &bytes, &ctx)
        .await
        .expect("resolver must succeed against the embedded provider");

    // Guest declares these verbatim; slice 2 checks the exact
    // round-trip because there's no field-level agreement yet
    // between provider and consumer beyond the opaque body.
    assert_eq!(cfg.configuration_id, "embedded-default");
    assert_eq!(cfg.version, "1.0.0");
    assert_eq!(cfg.digest, "sha256:embedded-provider-slice2-stub");
    assert_eq!(cfg.body_content_type, "application/json");

    // Body is opaque bytes; verify it's the JSON blob the guest
    // hardcoded. Parse-check kept trivial (substring rather than
    // pulling in serde_json) — slice 3 will wire a real consumer
    // that parses the typed shape.
    let body_str = std::str::from_utf8(&cfg.body).expect("body is utf-8");
    assert!(
        body_str.contains("embedded-default"),
        "body should include the profile hint the guest hardcoded"
    );

    // Provenance round-trips too — slice 3 depends on this for the
    // eventual boot-record and audit views.
    assert_eq!(cfg.provenance.len(), 1);
    let p = &cfg.provenance[0];
    assert_eq!(p.source_id, "embedded");
    assert_eq!(p.source_type, "embedded-component");
    assert_eq!(p.priority, 0);
    assert!(p.signer.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn resolver_rejects_non_component_bytes_with_instantiate_error() {
    // Feed the resolver random bytes; wasmtime should reject compile
    // and the resolver should surface ProviderInstantiate rather
    // than trap or panic.
    let engine = make_engine();
    let ctx = BootContext::default();
    let garbage = b"\x00asm\x01\x00\x00\x00this-is-not-a-component";
    let err = resolve_configuration_from_component_bytes(&engine, garbage, &ctx)
        .await
        .expect_err("garbage bytes must not resolve");
    assert!(
        matches!(err, ConfigurationError::ProviderInstantiate(_)),
        "expected ProviderInstantiate, got {err:?}"
    );
}
