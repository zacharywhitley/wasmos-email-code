//! Integration tests for the wave-23 `[[principal_resolver]]` TOML
//! schema.
//!
//! These tests exercise the parser + registry build in
//! [`fc_cli::trust_config_resolver::build_registry_from_str`] directly
//! rather than driving the whole `fc verify` binary — the resolver
//! surface is a library-level admission-time check and every failure
//! case wants to land on a specific error variant.
//!
//! The CLI-facing wiring is covered by the existing `tests/verify.rs`
//! `--trust-config` end-to-end suite; those already spawn the compiled
//! `fc` binary and confirm the `ExitCode::Config` mapping. What the
//! parser-level tests here add is fine-grained coverage of the six
//! shapes wave-23 must accept or reject.

use std::io::sink;

use fc_cli::trust_config_resolver::{
    build_registry_from_str, TrustConfigResolverError,
};

use rcgen::{
    date_time_ymd, BasicConstraints as RcBasicConstraints, CertificateParams, DnType,
    IsCa, KeyPair, PKCS_ED25519,
};

/// Ephemeral scratch dir path — everything under here is cleaned up at
/// the end of each test.
fn tempdir(name: &str) -> std::path::PathBuf {
    let mut base = std::env::temp_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    base.push(format!("{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}

/// Build a self-signed CA and write its PEM to `path`. Returns the DER
/// bytes so callers who want to build the same anchor in memory (e.g.
/// pin `TrustStore::from_ders` against the on-disk file) can.
fn write_self_signed_ca_pem(path: &std::path::Path, cn: &str) -> Vec<u8> {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(RcBasicConstraints::Unconstrained);
    params.not_before = date_time_ymd(2000, 1, 1);
    params.not_after = date_time_ymd(2100, 1, 1);
    params.distinguished_name.push(DnType::CommonName, cn);
    let key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
    let cert = params.self_signed(&key).unwrap();
    let der = cert.der().as_ref().to_vec();
    let pem_text = pem::encode(&pem::Pem::new("CERTIFICATE", der.clone()));
    std::fs::write(path, pem_text).unwrap();
    der
}

#[test]
fn trust_config_registers_pkcs11_x509_with_stub_fetcher() {
    let dir = tempdir("trust-config-resolver-pkcs11-stub");
    let anchor_path = dir.join("root-ca.pem");
    write_self_signed_ca_pem(&anchor_path, "Root CA");

    let toml = format!(
        r#"
[[principal_resolver]]
scheme = "pkcs11"
type = "pkcs11-x509"
trust_anchors = ["{}"]
cert_fetcher = {{ type = "stub" }}
"#,
        anchor_path.display(),
    );

    let mut warnings: Vec<u8> = Vec::new();
    let registry = build_registry_from_str(&toml, &mut warnings)
        .expect("resolver parses")
        .expect("registry populated");
    let resolver = registry.get("pkcs11").expect("pkcs11 scheme registered");
    assert_eq!(resolver.scheme(), "pkcs11");

    // The stub cert_fetcher documented behaviour is a stderr warning at
    // start-up. The wave-23 impl writes exactly one warning line.
    let warnings = String::from_utf8(warnings).unwrap();
    assert!(
        warnings.contains("stub cert_fetcher"),
        "expected stub-cert_fetcher warning; got {warnings:?}",
    );

    let _ = std::fs::remove_file(&anchor_path);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn trust_config_registers_did_web_with_stub_transport() {
    let toml = r#"
[[principal_resolver]]
scheme = "did:web"
type = "did-web"
transport = { type = "stub", canned_json = "{}" }
"#;

    let registry = build_registry_from_str(toml, &mut sink())
        .expect("resolver parses")
        .expect("registry populated");
    let resolver = registry.get("did:web").expect("did:web registered");
    assert_eq!(resolver.scheme(), "did:web");
}

#[test]
fn trust_config_registers_did_key() {
    let toml = r#"
[[principal_resolver]]
scheme = "did:key"
type = "did-key"
"#;

    let registry = build_registry_from_str(toml, &mut sink())
        .expect("resolver parses")
        .expect("registry populated");
    let resolver = registry.get("did:key").expect("did:key registered");
    assert_eq!(resolver.scheme(), "did:key");
}

#[test]
fn trust_config_unknown_resolver_kind_returns_config_error() {
    // The parser flags unknown `type` values. Serde's default handling
    // for a tagged enum surfaces the error as `Toml` (parser can't
    // route the tag) — either shape is a config error the CLI maps to
    // ExitCode::Config.
    let toml = r#"
[[principal_resolver]]
scheme = "did:whatever"
type = "not-a-real-kind"
"#;

    match build_registry_from_str(toml, &mut sink()) {
        Err(TrustConfigResolverError::Toml(msg)) => {
            assert!(
                msg.to_lowercase().contains("not-a-real-kind")
                    || msg.to_lowercase().contains("unknown variant")
                    || msg.to_lowercase().contains("variant"),
                "diagnostic should mention the bad `type` value or unknown-variant; got {msg}",
            );
        }
        Err(TrustConfigResolverError::UnknownKind { ty, .. }) => {
            assert_eq!(ty, "not-a-real-kind");
        }
        other => panic!("expected UnknownKind or Toml, got {other:?}"),
    }
}

#[test]
fn trust_config_pkcs11_x509_missing_trust_anchors_returns_config_error() {
    let toml = r#"
[[principal_resolver]]
scheme = "pkcs11"
type = "pkcs11-x509"
cert_fetcher = { type = "stub" }
"#;

    match build_registry_from_str(toml, &mut sink()) {
        Err(TrustConfigResolverError::Pkcs11MissingTrustAnchors(0)) => {}
        other => panic!("expected Pkcs11MissingTrustAnchors, got {other:?}"),
    }
}

#[test]
fn trust_config_did_web_reqwest_transport_parses() {
    // The reqwest transport shape must PARSE and yield a registered
    // resolver. Wave-23 does not actually exercise the HTTPS path
    // — see deferred_or_followons on the task brief — but the config
    // shape is committed to.
    let toml = r#"
[[principal_resolver]]
scheme = "did:web"
type = "did-web"
transport = { type = "reqwest", user_agent = "fc/0.1", timeout_ms = 5000 }
"#;

    let registry = build_registry_from_str(toml, &mut sink())
        .expect("resolver parses")
        .expect("registry populated");
    let resolver = registry.get("did:web").expect("did:web registered");
    assert_eq!(resolver.scheme(), "did:web");
}

#[test]
fn trust_config_registers_spiffe() {
    // Optional but exercises the fourth wave-23 kind. Both the parse
    // and the registration must succeed.
    let toml = r#"
[[principal_resolver]]
scheme = "spiffe"
type = "spiffe"
"#;

    let registry = build_registry_from_str(toml, &mut sink())
        .expect("resolver parses")
        .expect("registry populated");
    let resolver = registry.get("spiffe").expect("spiffe registered");
    assert_eq!(resolver.scheme(), "spiffe");
}

#[test]
fn trust_config_signer_only_yields_empty_registry() {
    // The existing `[[signer]]` blocks in a trust-config file must not
    // trigger a resolver registration on their own — an operator who
    // has not opted into wave-23 keeps the wave-22 verifier posture.
    let toml = r#"
[[signer]]
principal = { type = "did-web", value = "auth.example.com" }
algorithm = "EdDSA"
key = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
"#;

    let registry = build_registry_from_str(toml, &mut sink()).expect("parse");
    assert!(registry.is_none(), "signer-only file must yield no registry");
}

#[test]
fn trust_config_pkcs11_missing_trust_anchor_file_returns_config_error() {
    // If `trust_anchors` names a path that does not exist on disk, the
    // parser surfaces `Pkcs11File` with source_kind = "trust_anchor" so
    // an operator sees exactly which anchor is broken.
    let toml = r#"
[[principal_resolver]]
scheme = "pkcs11"
type = "pkcs11-x509"
trust_anchors = ["/definitely/does/not/exist/ca.pem"]
cert_fetcher = { type = "stub" }
"#;

    match build_registry_from_str(toml, &mut sink()) {
        Err(TrustConfigResolverError::Pkcs11File {
            source_kind: "trust_anchor",
            ..
        }) => {}
        other => panic!("expected Pkcs11File(trust_anchor), got {other:?}"),
    }
}
