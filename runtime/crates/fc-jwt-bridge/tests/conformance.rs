//! FC-0027 conformance test — asserts the reference `fc-jwt-bridge`
//! implementation stays byte-identical to the checked-in fixture set
//! at `spec/fixtures/jwt-bridge/`.
//!
//! ## Purpose
//!
//! A second implementation of FC-0027 (in any language) claims
//! conformance by producing byte-equal output against these fixtures.
//! For that claim to be meaningful, the reference implementation
//! itself must always match. This test is that guard.
//!
//! ## Regeneration
//!
//! If any assertion in this file fails after an intentional change to
//! `fc-jwt-bridge`, regenerate the fixtures with:
//!
//! ```text
//! bash spec/fixtures/jwt-bridge/generate.sh
//! ```
//!
//! …review the diff (byte-for-byte diff of the JWT strings the
//! implementation now emits), then re-run the test. Every fixture is
//! content-addressed to the crate version that produced it — a
//! `generate.sh` bump and this test are always paired.

use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use fc_jwt_bridge::{project, unwrap, wrap, JwtClaims};
use fc_manifest::Principal;
use fc_signature::PublicKey;
use fc_signer_software::Ed25519Signer;
use fc_verify::Verifier;

// ─── Frozen constants ─────────────────────────────────────────────────────

/// Mirror of the generator's [`SIGNER_SEED`] constant — kept as a
/// separate literal here so the conformance test is standalone and
/// documents in-source what the fixtures assume.
const SIGNER_SEED: [u8; 32] = [0x77; 32];
const SIGNER_PRINCIPAL: &str = "conformance.example";
const ADMISSION_TIME: i64 = 1_800_000_000;

fn signer() -> Ed25519Signer {
    Ed25519Signer::from_seed(SIGNER_SEED, Principal::did_web(SIGNER_PRINCIPAL))
}

fn verifier() -> Verifier {
    let s = signer();
    let pubkey = PublicKey::Ed25519(s.public_key_bytes());
    Verifier::builder()
        .trusted_signer_key(Principal::did_web(SIGNER_PRINCIPAL), pubkey)
        .now(ADMISSION_TIME)
        .build()
        .expect("verifier")
}

// ─── Path helpers ─────────────────────────────────────────────────────────

fn fixtures_root() -> PathBuf {
    // runtime/crates/fc-jwt-bridge → three up is the repo root.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(|p| p.join("spec").join("fixtures").join("jwt-bridge"))
        .expect("fixtures root resolves relative to CARGO_MANIFEST_DIR")
}

fn read(p: &Path) -> Vec<u8> {
    fs::read(p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

fn read_str(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

/// Regeneration-hint suffix appended to every assertion diagnostic so a
/// developer who sees a red test knows exactly which command to run.
const REGEN_HINT: &str =
    "\nRegenerate with: bash spec/fixtures/jwt-bridge/generate.sh";

// ─── Preconditions ────────────────────────────────────────────────────────

#[test]
fn fixture_tree_present() {
    let root = fixtures_root();
    for rel in [
        "README.md",
        "generate.sh",
        "signer.json",
        "verifier.json",
        "wrap/happy-path/input.fc",
        "wrap/happy-path/expected.jwt",
        "wrap/roundtrip-identity/input.fc",
        "wrap/roundtrip-identity/expected.fc",
        "project/happy-path/input.fc",
        "project/happy-path/expected.jwt",
        "project/multi-interface/input.fc",
        "project/multi-interface/expected.jwt",
        "unwrap/reject-non-canonical-base64/input.jwt",
        "unwrap/reject-non-canonical-base64/expected.error",
        "unwrap/reject-missing-envelope/input.jwt",
        "unwrap/reject-missing-envelope/expected.error",
    ] {
        let p = root.join(rel);
        assert!(
            p.is_file(),
            "missing conformance fixture file {}.{REGEN_HINT}",
            p.display(),
        );
    }
}

// ─── Wrap fixtures ────────────────────────────────────────────────────────

#[test]
fn wrap_happy_path_matches_fixture() {
    let dir = fixtures_root().join("wrap").join("happy-path");
    let envelope = read(&dir.join("input.fc"));
    let expected = read_str(&dir.join("expected.jwt"));

    let actual = wrap(&envelope, JwtClaims::default(), &signer()).expect("wrap");
    assert_eq!(
        actual, expected,
        "wrap/happy-path expected.jwt drift.{REGEN_HINT}",
    );
}

#[test]
fn wrap_roundtrip_identity_matches_fixture() {
    let dir = fixtures_root()
        .join("wrap")
        .join("roundtrip-identity");
    let input = read(&dir.join("input.fc"));
    let expected = read(&dir.join("expected.fc"));

    // Two invariants: input.fc == expected.fc (property statement) and
    // unwrap(wrap(input.fc)) == expected.fc (roundtrip identity).
    assert_eq!(
        input, expected,
        "roundtrip fixture: input.fc and expected.fc must be byte-identical.{REGEN_HINT}",
    );
    let jwt = wrap(&input, JwtClaims::default(), &signer()).expect("wrap");
    let recovered = unwrap(&jwt).expect("unwrap");
    assert_eq!(
        recovered, expected,
        "roundtrip identity broken: unwrap(wrap(input)) != expected.{REGEN_HINT}",
    );
}

// ─── Project fixtures ─────────────────────────────────────────────────────

#[test]
fn project_happy_path_matches_fixture() {
    let dir = fixtures_root().join("project").join("happy-path");
    let envelope = read(&dir.join("input.fc"));
    let expected = read_str(&dir.join("expected.jwt"));

    let verification = verifier().verify(&envelope).expect("verify");
    let actual = project(&verification, None, &signer()).expect("project");
    assert_eq!(
        actual, expected,
        "project/happy-path expected.jwt drift.{REGEN_HINT}",
    );
}

#[test]
fn project_multi_interface_matches_fixture() {
    let dir = fixtures_root().join("project").join("multi-interface");
    let envelope = read(&dir.join("input.fc"));
    let expected = read_str(&dir.join("expected.jwt"));

    let verification = verifier().verify(&envelope).expect("verify");
    let actual = project(&verification, None, &signer()).expect("project");
    assert_eq!(
        actual, expected,
        "project/multi-interface expected.jwt drift.{REGEN_HINT}",
    );

    // Second-order check: decode the expected JWT and prove the scope
    // string obeys FC-0027 §Variant 2 sort. Fails the test rather than
    // let a drifting scope-sort silently regenerate under a rebuild.
    let payload_b64 = expected.split('.').nth(1).expect("payload segment");
    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_b64).expect("payload b64");
    let payload: serde_json::Value =
        serde_json::from_slice(&payload_bytes).expect("payload json");
    assert_eq!(
        payload["scope"].as_str().expect("scope claim"),
        "wasi:filesystem/types@0.2.3 wasi:http/outgoing-handler@0.2.0",
        "scope not sorted per FC-0027 §Variant 2.{REGEN_HINT}",
    );
}

// ─── Unwrap-reject fixtures ───────────────────────────────────────────────

#[test]
fn unwrap_reject_non_canonical_base64_matches_fixture() {
    let dir = fixtures_root()
        .join("unwrap")
        .join("reject-non-canonical-base64");
    let jwt = read_str(&dir.join("input.jwt"));
    let expected = read_str(&dir.join("expected.error"));

    let err = unwrap(&jwt).expect_err("must reject non-canonical base64");
    let actual = format!("{err:?}\n");
    assert_eq!(
        actual, expected,
        "unwrap/reject-non-canonical-base64 error variant drift.{REGEN_HINT}",
    );
}

#[test]
fn unwrap_reject_missing_envelope_matches_fixture() {
    let dir = fixtures_root()
        .join("unwrap")
        .join("reject-missing-envelope");
    let jwt = read_str(&dir.join("input.jwt"));
    let expected = read_str(&dir.join("expected.error"));

    let err = unwrap(&jwt).expect_err("must reject missing fc-envelope");
    let actual = format!("{err:?}\n");
    assert_eq!(
        actual, expected,
        "unwrap/reject-missing-envelope error variant drift.{REGEN_HINT}",
    );
}
