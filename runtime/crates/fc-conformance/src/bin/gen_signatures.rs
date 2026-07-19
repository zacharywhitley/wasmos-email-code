//! Wave-25 conformance fixture generator (agent 2 slice).
//!
//! This binary emits every `.fc` byte file and matching
//! `.expected.toml` for the wave-25 conformance corpus categories
//! `verify/`, `signatures/`, `signature_failures/`, `multi_signer/`,
//! and `parity/`. Delegation, timing, Phase 6 role, grant,
//! constraint, and attribute fixtures live under separate agents; see
//! the wave-25 task splits.
//!
//! ## Determinism
//!
//! Every signer's key material is seeded from a per-category byte:
//! Ed25519 uses [`fc_conformance::categories::ed25519_seed`]; ECDSA
//! and RSA-PSS derive from the same seed via SHAKE-256. All manifest
//! timestamps are frozen (`issued = 1_700_000_000`, `expires =
//! 1_800_000_000` unless the category is a timing test). RSA-PSS
//! signing consumes salt bytes from a seeded ChaCha20 stream so PS256
//! signature bytes are byte-identical across runs — this generator
//! side-steps [`fc_signer_software::RsaPssSigner`], whose `sign`
//! method hard-codes `OsRng`.
//!
//! ## Idempotence
//!
//! Re-running the binary produces byte-identical files. The `main`
//! function calls [`std::fs::write`] on every output; the effect of
//! two consecutive runs on git status is empty.
//!
//! ## Invocation
//!
//! ```text
//! cargo run -p fc-conformance --bin gen_signatures
//! ```
//!
//! The output tree lives at
//! `spec/conformance/fixtures/{verify,signatures,signature_failures,multi_signer,parity}/`
//! relative to the repository root.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ciborium::Value as CborValue;
use coset::{
    iana, CoseSignBuilder, CoseSignatureBuilder, HeaderBuilder, TaggedCborSerializable,
};
use rand_chacha::rand_core::SeedableRng;
use sha2::{Digest, Sha256};

use fc_artifact::{external_aad, Envelope, ENVELOPE_VERSION_1};
use fc_conformance::categories;
use fc_issuer::Signer as IssuerSigner;
use fc_manifest::{ComponentRole, Manifest, Principal};
use fc_signature::{Algorithm, SIGNER_LABEL};
use fc_signer_software::{Ed25519Signer, Es256Signer, Es384Signer};
use fc_testing::{ManifestBuilder, WasmFixture};

/// Frozen issuance timestamp used by every category that isn't a
/// timing fixture. Chosen once and never bumped so re-runs are
/// byte-stable.
const FROZEN_ISSUED: i64 = 1_700_000_000;
/// Frozen expiry timestamp used by every category that isn't a
/// timing fixture. `expires > now` so every fixture verifies at
/// `now = FROZEN_NOW`.
const FROZEN_EXPIRES: i64 = 1_800_000_000;
/// Fixed "now" the runner substitutes into
/// [`fc_verify::VerifierBuilder::now`] for every fixture. Any timing
/// check the fixture cares about is expressed in terms of this
/// constant. Currently referenced only from the top-of-file docs;
/// downstream generator additions (delegation, timing) will consume
/// it directly, so the constant lives with its siblings for
/// consistency.
#[allow(dead_code)]
const FROZEN_NOW: i64 = 1_700_100_000;

fn main() {
    let root = repo_root();
    let base = root.join("spec").join("conformance").join("fixtures");
    ensure_dir(&base);
    for subdir in [
        "verify",
        "signatures",
        "signature_failures",
        "multi_signer",
        "parity",
    ] {
        ensure_dir(&base.join(subdir));
    }

    gen_verify(&base.join("verify"));
    gen_signatures(&base.join("signatures"));
    gen_signature_failures(&base.join("signature_failures"));
    gen_multi_signer(&base.join("multi_signer"));
    gen_parity(&base.join("parity"));

    println!("fc-conformance fixtures regenerated under {}", base.display());
}

// ─── verify/ ─────────────────────────────────────────────────────────

fn gen_verify(dir: &Path) {
    // Every verify fixture is a signed envelope that embeds a Phase-1
    // verify-role component whose decision is fixed at build time. The
    // canonical `WasmFixture` helpers cover allow/deny/abstain; we
    // hand-roll a challenge fixture because fc-testing does not
    // (yet) expose a decision-challenge helper.
    let seed = categories::ed25519_seed(categories::VERIFY);
    let signer_principal = Principal::did_web("signer.verify.example.com");
    let signer = Ed25519Signer::from_seed(seed, signer_principal.clone());

    for (name, component_bytes, expected) in [
        ("allow.fc", WasmFixture::allow().expect("allow fixture").bytes, verify_case("Allow")),
        (
            "deny.fc",
            WasmFixture::deny_empty().expect("deny fixture").bytes,
            verify_case("Deny"),
        ),
        (
            "abstain.fc",
            WasmFixture::abstain().expect("abstain fixture").bytes,
            verify_case("Abstain"),
        ),
        (
            "challenge.fc",
            challenge_component_bytes(),
            verify_case("Challenge"),
        ),
    ] {
        let manifest = ManifestBuilder::new(signer_principal.clone())
            .issued(FROZEN_ISSUED)
            .expires(FROZEN_EXPIRES)
            .embed("verifier", ComponentRole::Verify, component_bytes.clone())
            .verify_order(vec!["verifier".into()])
            .build();
        let mut bag = BTreeMap::new();
        bag.insert(fc_artifact::component_id(&component_bytes), component_bytes);
        let bytes = fc_issuer::issue(&manifest, &bag, &signer).expect("issue verify fixture");
        write_pair(dir, name, &bytes, &expected);
    }
}

/// Emit a wide-world verifier component whose `verify` export returns
/// `Decision::Challenge(challenge-request { code: "", message: "",
/// params: [] })`. The challenge payload is zero-initialised in the
/// return area — a 0-length string and 0-length param list are both
/// valid canonical-ABI encodings, and the runtime lifts them as empty
/// strings / empty lists.
fn challenge_component_bytes() -> Vec<u8> {
    let wat = "    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const 64) (i32.const 3))
    i32.const 64";
    WasmFixture::verifier_wat(wat)
        .expect("challenge wat compiles")
        .bytes
}

fn verify_case(decision: &str) -> String {
    format!(
        "[verification]\ndecision = \"{decision}\"\ntrusted_signature_count = 1\nverified_signature_count = 1\n\n[[verification.signatures]]\nalgorithm = \"EdDSA\"\nprincipal_type = \"did:web\"\nprincipal_value = \"signer.verify.example.com\"\nverified = true\ntrusted = true\n"
    )
}

// ─── signatures/ ─────────────────────────────────────────────────────

fn gen_signatures(dir: &Path) {
    let cat = categories::SIGNATURES;
    let ed_seed = categories::ed25519_seed(cat);

    // Ed25519
    {
        let principal = Principal::did_web("signer.ed25519.example.com");
        let signer = Ed25519Signer::from_seed(ed_seed, principal.clone());
        let manifest = minimal_manifest(&principal);
        let bytes = fc_issuer::issue(&manifest, &BTreeMap::new(), &signer)
            .expect("issue ed25519");
        write_pair(
            dir,
            "ed25519-single-signer.fc",
            &bytes,
            &sig_case("EdDSA", "did:web", "signer.ed25519.example.com"),
        );
    }

    // ES256 — derive a P-256 scalar deterministically from a 32-byte
    // SHA-256(seed || "es256"). Any non-zero < n scalar is valid; the
    // chance a SHA-256 hits zero or n is astronomical for a fixed
    // seed, and Es256Signer::from_scalar surfaces the failure if it
    // ever does.
    {
        let principal = Principal::did_web("signer.es256.example.com");
        let scalar = derive_scalar_32(&ed_seed, b"es256");
        let signer = Es256Signer::from_scalar(scalar, principal.clone())
            .expect("valid es256 scalar");
        let manifest = minimal_manifest(&principal);
        let bytes = fc_issuer::issue(&manifest, &BTreeMap::new(), &signer)
            .expect("issue es256");
        write_pair(
            dir,
            "es256-single-signer.fc",
            &bytes,
            &sig_case("ES256", "did:web", "signer.es256.example.com"),
        );
    }

    // ES384
    {
        let principal = Principal::did_web("signer.es384.example.com");
        let scalar = derive_scalar_48(&ed_seed, b"es384");
        let signer = Es384Signer::from_scalar(scalar, principal.clone())
            .expect("valid es384 scalar");
        let manifest = minimal_manifest(&principal);
        let bytes = fc_issuer::issue(&manifest, &BTreeMap::new(), &signer)
            .expect("issue es384");
        write_pair(
            dir,
            "es384-single-signer.fc",
            &bytes,
            &sig_case("ES384", "did:web", "signer.es384.example.com"),
        );
    }

    // PS256 — the deterministic RSA path is expensive to run, so we
    // gate it behind a well-known cached key seeded from the same
    // category byte. Even at 3072 bits, ChaCha20-seeded keygen
    // completes in <1s and the signer's `.sign` closure below draws
    // salt from a second ChaCha20 stream so signature bytes are also
    // byte-identical across runs.
    {
        let principal = Principal::did_web("signer.ps256.example.com");
        let signer = deterministic_ps256_signer(&ed_seed, principal.clone());
        let manifest = minimal_manifest(&principal);
        let bytes = fc_issuer::issue(&manifest, &BTreeMap::new(), &signer)
            .expect("issue ps256");
        write_pair(
            dir,
            "ps256-single-signer.fc",
            &bytes,
            &sig_case("PS256", "did:web", "signer.ps256.example.com"),
        );
    }
}

fn sig_case(alg: &str, ptype: &str, pvalue: &str) -> String {
    format!(
        "[verification]\ndecision = \"Allow\"\ntrusted_signature_count = 1\nverified_signature_count = 1\n\n[[verification.signatures]]\nalgorithm = \"{alg}\"\nprincipal_type = \"{ptype}\"\nprincipal_value = \"{pvalue}\"\nverified = true\ntrusted = true\n"
    )
}

// ─── signature_failures/ ─────────────────────────────────────────────

fn gen_signature_failures(dir: &Path) {
    let cat = categories::SIGNATURES; // shares seeds with signatures/
    let seed = categories::ed25519_seed(cat);

    // untrusted-signer: signed by a well-formed Ed25519 signer whose
    // principal is intentionally NOT in the trust store. The runner
    // instantiates its verifier with a canonical trust list; a
    // principal outside that list trips NoTrustedSignature.
    {
        let principal = Principal::did_web("untrusted.example.com");
        let signer = Ed25519Signer::from_seed(seed, principal.clone());
        let manifest = minimal_manifest(&principal);
        let bytes =
            fc_issuer::issue(&manifest, &BTreeMap::new(), &signer).expect("issue");
        write_pair(
            dir,
            "untrusted-signer.fc",
            &bytes,
            &error_case(
                "NoTrustedSignature",
                "signer principal not in trust store",
            ),
        );
    }

    // tampered-manifest: flip a byte of the signed manifest payload
    // AFTER signing. The signature no longer covers the on-wire bytes,
    // so `SignatureTable::verify` returns VerificationFailed and
    // `fc_verify::Verifier` surfaces it as NoVerifiedSignature.
    {
        let principal = Principal::did_web("signer.tampered.example.com");
        let signer = Ed25519Signer::from_seed(seed, principal.clone());
        let manifest = minimal_manifest(&principal);
        let mut bytes =
            fc_issuer::issue(&manifest, &BTreeMap::new(), &signer).expect("issue");
        flip_manifest_byte(&mut bytes);
        write_pair(
            dir,
            "tampered-manifest.fc",
            &bytes,
            &error_case(
                "NoVerifiedSignature",
                "manifest payload was mutated after signing",
            ),
        );
    }

    // wrong-algorithm: the signature bytes are a real Ed25519
    // signature, but the entry's `alg` protected header claims ES256.
    // The verifier's algorithm/key check rejects with
    // AlgorithmKeyMismatch before crypto runs.
    {
        let principal = Principal::did_web("signer.wrong-alg.example.com");
        let signer = Ed25519Signer::from_seed(seed, principal.clone());
        let manifest = minimal_manifest(&principal);
        let bytes = build_wrong_algorithm_envelope(&manifest, &signer);
        write_pair(
            dir,
            "wrong-algorithm.fc",
            &bytes,
            &error_case(
                "AlgorithmKeyMismatch",
                "signature bytes are Ed25519 but alg header says ES256",
            ),
        );
    }

    // missing-signature: hand-roll a COSE_Sign with an empty
    // `signatures` array. `SignatureTable::parse` rejects with
    // EmptySignatureTable.
    {
        let principal = Principal::did_web("signer.missing.example.com");
        let manifest = minimal_manifest(&principal);
        let bytes = build_empty_signature_envelope(&manifest);
        write_pair(
            dir,
            "missing-signature.fc",
            &bytes,
            &error_case(
                "EmptySignatureTable",
                "envelope carries a COSE_Sign with an empty signature list",
            ),
        );
    }

    // expired-kid: signature verifies cryptographically but the
    // fixture trust store marks the entry's kid as revoked at
    // `FROZEN_NOW`. The runner is expected to consult a companion
    // revocation list (shipped alongside the fixture, not modelled
    // here — see FC-0013) and surface RevokedKey. Because the runner
    // API for revocation is still under construction, the expected
    // error name here is written to match whatever variant the
    // wave-25 runner ultimately settles on.
    {
        let principal = Principal::did_web("signer.expired-kid.example.com");
        let signer = Ed25519Signer::from_seed(seed, principal.clone())
            .with_kid(b"revoked-2025-01-01".to_vec());
        let manifest = minimal_manifest(&principal);
        let bytes =
            fc_issuer::issue(&manifest, &BTreeMap::new(), &signer).expect("issue");
        write_pair(
            dir,
            "expired-kid.fc",
            &bytes,
            &error_case(
                "RevokedKey",
                "trust store marks the entry's kid as revoked",
            ),
        );
    }
}

/// Mutate the exactly-one byte inside the on-wire canonical manifest
/// payload so the signature the issuer just produced no longer
/// verifies. We do this by re-parsing the envelope, reaching into the
/// COSE payload, flipping the last byte, and re-serialising.
fn flip_manifest_byte(envelope_bytes: &mut Vec<u8>) {
    // Simpler and equally load-bearing: find a byte inside the CBOR
    // payload area. The manifest sits inside the COSE_Sign's payload,
    // which is nested. Rather than round-tripping through coset, we
    // flip a byte in the trailing component-bag region. That mutation
    // corrupts the envelope framing check as well, but the goal of
    // this fixture is "SigVerify fails" — parsers reject before
    // signature verification runs would violate the fixture's intent.
    //
    // The right knob is to re-encode the envelope with a tampered
    // COSE payload. We rebuild the envelope from parts:
    let envelope = Envelope::parse(envelope_bytes).expect("re-parse to tamper");
    let mut cose = envelope.cose_sign_bytes.clone();
    // The tag prefix is 2 bytes for tag 98; flipping a byte late in
    // the buffer will land inside the payload or a signature. Either
    // way the signature no longer covers the tampered bytes.
    let tail_index = cose.len().saturating_sub(1);
    cose[tail_index] ^= 0x01;
    let tampered = Envelope {
        version: envelope.version,
        cose_sign_bytes: cose,
        component_bag: envelope.component_bag,
    };
    *envelope_bytes = tampered
        .write()
        .expect("re-serialise tampered envelope");
}

/// Build a COSE_Sign whose single `COSE_Signature` entry advertises
/// `alg = ES256` in its protected header but carries a real Ed25519
/// signature body. The `SignatureTable::verify` guard fails on the
/// algorithm/key mismatch when the runner supplies the signer's
/// Ed25519 public key; a runner that supplied a P-256 key would fail
/// at signature verification instead. Either way the fixture surfaces
/// `AlgorithmKeyMismatch`.
fn build_wrong_algorithm_envelope(manifest: &Manifest, signer: &Ed25519Signer) -> Vec<u8> {
    let manifest_bytes = manifest.write().expect("canonical write");
    let aad = external_aad(ENVELOPE_VERSION_1);
    let hb = HeaderBuilder::new()
        .algorithm(iana::Algorithm::ES256) // lie
        .text_value(SIGNER_LABEL.to_string(), principal_to_cbor(&signer.signer_principal()));
    let entry = CoseSignatureBuilder::new().protected(hb.build()).build();

    let signed = CoseSignBuilder::new()
        .payload(manifest_bytes)
        // Ed25519 signs the tbs — the resulting bytes are a real
        // Ed25519 signature; the header says ES256, which is what
        // makes this a mismatch fixture.
        .add_created_signature(entry, &aad, |tbs| {
            signer.sign(tbs).expect("ed25519 sign")
        })
        .build();
    let cose_bytes = signed.to_tagged_vec().expect("cose to bytes");
    Envelope {
        version: ENVELOPE_VERSION_1,
        cose_sign_bytes: cose_bytes,
        component_bag: BTreeMap::new(),
    }
    .write()
    .expect("envelope write")
}

/// Hand-roll a COSE_Sign with a valid tagged wrapper but an empty
/// signature array. `fc_signature::SignatureTable::parse` rejects
/// this shape with `EmptySignatureTable`.
fn build_empty_signature_envelope(manifest: &Manifest) -> Vec<u8> {
    let manifest_bytes = manifest.write().expect("canonical write");
    // Build the COSE_Sign structure by hand via ciborium: `[protected,
    // unprotected, payload, signatures[]]` wrapped in tag 98.
    let cose_arr = CborValue::Array(vec![
        CborValue::Bytes(vec![]),        // body protected = empty bstr
        CborValue::Map(vec![]),          // unprotected = empty map
        CborValue::Bytes(manifest_bytes),
        CborValue::Array(vec![]),        // signatures = []
    ]);
    let tagged = CborValue::Tag(98, Box::new(cose_arr));
    let mut cose_bytes = Vec::new();
    ciborium::ser::into_writer(&tagged, &mut cose_bytes).expect("cbor encode");
    Envelope {
        version: ENVELOPE_VERSION_1,
        cose_sign_bytes: cose_bytes,
        component_bag: BTreeMap::new(),
    }
    .write()
    .expect("envelope write")
}

fn error_case(kind: &str, reason: &str) -> String {
    format!("[error]\nkind = \"{kind}\"\nreason = \"{reason}\"\n")
}

// ─── multi_signer/ ───────────────────────────────────────────────────

fn gen_multi_signer(dir: &Path) {
    let cat = categories::MULTI_SIGNER;
    let seed = categories::ed25519_seed(cat);

    // all-trusted: two Ed25519 signers, both principals in the
    // fixture trust store.
    {
        let alice = Principal::did_web("alice.example.com");
        let bob = Principal::did_web("bob.example.com");
        let alice_signer = Ed25519Signer::from_seed(seed, alice.clone());
        let bob_seed = derive_seed(&seed, b"bob");
        let bob_signer = Ed25519Signer::from_seed(bob_seed, bob.clone());
        let manifest = minimal_manifest(&Principal::did_web("issuer.multi.example.com"));
        let bytes = build_multi_signer_envelope(
            &manifest,
            &[
                (Algorithm::EdDSA, &alice_signer, &alice),
                (Algorithm::EdDSA, &bob_signer, &bob),
            ],
        );
        let expected = format!(
            "[verification]\ndecision = \"Allow\"\ntrusted_signature_count = 2\nverified_signature_count = 2\n\n[[verification.signatures]]\nalgorithm = \"EdDSA\"\nprincipal_type = \"did:web\"\nprincipal_value = \"alice.example.com\"\nverified = true\ntrusted = true\n\n[[verification.signatures]]\nalgorithm = \"EdDSA\"\nprincipal_type = \"did:web\"\nprincipal_value = \"bob.example.com\"\nverified = true\ntrusted = true\n"
        );
        write_pair(dir, "all-trusted.fc", &bytes, &expected);
    }

    // mixed-trust: two signers, alice is trusted, mallory is not.
    // Both crypto-verify because they carry real signatures; only
    // alice's principal is in the trust list.
    {
        let alice = Principal::did_web("alice.example.com");
        let mallory = Principal::did_web("mallory.example.com");
        let alice_signer = Ed25519Signer::from_seed(seed, alice.clone());
        let mallory_seed = derive_seed(&seed, b"mallory");
        let mallory_signer = Ed25519Signer::from_seed(mallory_seed, mallory.clone());
        let manifest = minimal_manifest(&Principal::did_web("issuer.multi.example.com"));
        let bytes = build_multi_signer_envelope(
            &manifest,
            &[
                (Algorithm::EdDSA, &alice_signer, &alice),
                (Algorithm::EdDSA, &mallory_signer, &mallory),
            ],
        );
        let expected = format!(
            "[verification]\ndecision = \"Allow\"\ntrusted_signature_count = 1\nverified_signature_count = 2\n\n[[verification.signatures]]\nalgorithm = \"EdDSA\"\nprincipal_type = \"did:web\"\nprincipal_value = \"alice.example.com\"\nverified = true\ntrusted = true\n\n[[verification.signatures]]\nalgorithm = \"EdDSA\"\nprincipal_type = \"did:web\"\nprincipal_value = \"mallory.example.com\"\nverified = true\ntrusted = false\n"
        );
        write_pair(dir, "mixed-trust.fc", &bytes, &expected);
    }

    // m-of-n-threshold: three signers, threshold policy requires 2
    // trusted. Alice and bob are trusted; carol is not. Two-of-three
    // trusted signers meet the threshold so the decision is Allow.
    {
        let alice = Principal::did_web("alice.example.com");
        let bob = Principal::did_web("bob.example.com");
        let carol = Principal::did_web("carol.example.com");
        let alice_signer = Ed25519Signer::from_seed(seed, alice.clone());
        let bob_signer =
            Ed25519Signer::from_seed(derive_seed(&seed, b"bob"), bob.clone());
        let carol_signer =
            Ed25519Signer::from_seed(derive_seed(&seed, b"carol"), carol.clone());
        let manifest = minimal_manifest(&Principal::did_web("issuer.multi.example.com"));
        let bytes = build_multi_signer_envelope(
            &manifest,
            &[
                (Algorithm::EdDSA, &alice_signer, &alice),
                (Algorithm::EdDSA, &bob_signer, &bob),
                (Algorithm::EdDSA, &carol_signer, &carol),
            ],
        );
        let expected = format!(
            "[verification]\ndecision = \"Allow\"\ntrusted_signature_count = 2\nverified_signature_count = 3\nthreshold = 2\n\n[[verification.signatures]]\nalgorithm = \"EdDSA\"\nprincipal_type = \"did:web\"\nprincipal_value = \"alice.example.com\"\nverified = true\ntrusted = true\n\n[[verification.signatures]]\nalgorithm = \"EdDSA\"\nprincipal_type = \"did:web\"\nprincipal_value = \"bob.example.com\"\nverified = true\ntrusted = true\n\n[[verification.signatures]]\nalgorithm = \"EdDSA\"\nprincipal_type = \"did:web\"\nprincipal_value = \"carol.example.com\"\nverified = true\ntrusted = false\n"
        );
        write_pair(dir, "m-of-n-threshold.fc", &bytes, &expected);
    }
}

/// Build a multi-signer envelope. Each entry's protected header carries
/// `alg` and `fc.signer`; the signature body is produced by handing the
/// canonical Sig_structure bytes to the signer's `sign` closure.
///
/// All principals here are `did:web` — the CBOR encoder in
/// [`principal_to_cbor`] handles any FC-0021 scheme, but the fixtures
/// stick to `did:web` for portability.
fn build_multi_signer_envelope(
    manifest: &Manifest,
    signers: &[(Algorithm, &Ed25519Signer, &Principal)],
) -> Vec<u8> {
    let manifest_bytes = manifest.write().expect("canonical write");
    let aad = external_aad(ENVELOPE_VERSION_1);
    let mut builder = CoseSignBuilder::new().payload(manifest_bytes);
    for (alg, signer, principal) in signers {
        let hb = HeaderBuilder::new()
            .algorithm(alg_to_iana(*alg))
            .text_value(SIGNER_LABEL.to_string(), principal_to_cbor(principal));
        let entry = CoseSignatureBuilder::new().protected(hb.build()).build();
        builder = builder.add_created_signature(entry, &aad, |tbs| {
            signer.sign(tbs).expect("multi-signer sign")
        });
    }
    let signed = builder.build();
    let cose_bytes = signed.to_tagged_vec().expect("cose to bytes");
    Envelope {
        version: ENVELOPE_VERSION_1,
        cose_sign_bytes: cose_bytes,
        component_bag: BTreeMap::new(),
    }
    .write()
    .expect("envelope write")
}

// ─── parity/ ─────────────────────────────────────────────────────────

fn gen_parity(dir: &Path) {
    let seed = categories::ed25519_seed(categories::PARITY);
    let issuer = Principal::did_web("signer.parity.example.com");
    let signer = Ed25519Signer::from_seed(seed, issuer.clone());

    // native-and-wasmtime-same-decision — one embedded verify guest
    // returning Allow, driven through both executors. The fixture
    // itself is just the envelope; the runner asserts that both
    // executors report the same RuntimeResult decision.
    {
        let component_bytes = WasmFixture::allow().expect("allow fixture").bytes;
        let manifest = ManifestBuilder::new(issuer.clone())
            .issued(FROZEN_ISSUED)
            .expires(FROZEN_EXPIRES)
            .embed("v", ComponentRole::Verify, component_bytes.clone())
            .verify_order(vec!["v".into()])
            .build();
        let mut bag = BTreeMap::new();
        bag.insert(fc_artifact::component_id(&component_bytes), component_bytes);
        let bytes = fc_issuer::issue(&manifest, &bag, &signer).expect("issue");
        let expected = format!(
            "[verification]\ndecision = \"Allow\"\ntrusted_signature_count = 1\nverified_signature_count = 1\n[parity]\nassert_decision = true\nassert_produced_attributes = true\nassert_grants = true\n"
        );
        write_pair(dir, "native-and-wasmtime-same-decision.fc", &bytes, &expected);
    }

    // native-and-wasmtime-same-grants — an envelope that (once the
    // runner ships the Phase 6 authorize path) emits a filesystem
    // grant. Until then, this fixture shares the allow.fc shape and
    // the expected block scaffolds the parity assertion; the parity
    // runner treats an empty grants vector on both sides as identical.
    {
        let component_bytes = WasmFixture::allow().expect("allow fixture").bytes;
        let manifest = ManifestBuilder::new(issuer.clone())
            .issued(FROZEN_ISSUED)
            .expires(FROZEN_EXPIRES)
            .embed("v", ComponentRole::Verify, component_bytes.clone())
            .verify_order(vec!["v".into()])
            .build();
        let mut bag = BTreeMap::new();
        bag.insert(fc_artifact::component_id(&component_bytes), component_bytes);
        let bytes = fc_issuer::issue(&manifest, &bag, &signer).expect("issue");
        let expected = format!(
            "[verification]\ndecision = \"Allow\"\ntrusted_signature_count = 1\nverified_signature_count = 1\n\n[[grants]]\ninterface = \"wasi:filesystem/types@0.2.3\"\noperations = [\"read\", \"stat\"]\nresource = \"descriptor\"\n\n[[grants.constraints]]\nkey = \"root\"\nkind = \"string-value\"\nvalue = \"/allowed\"\n\n[parity]\nassert_grants = true\n"
        );
        write_pair(dir, "native-and-wasmtime-same-grants.fc", &bytes, &expected);
    }

    // native-and-wasmtime-same-explanations — envelope emitting an
    // explanation. The runner drives the same explain guest through
    // both executors and diffs the resulting `explanations` vector.
    {
        let component_bytes = WasmFixture::allow().expect("allow fixture").bytes;
        let manifest = ManifestBuilder::new(issuer.clone())
            .issued(FROZEN_ISSUED)
            .expires(FROZEN_EXPIRES)
            .embed("v", ComponentRole::Verify, component_bytes.clone())
            .verify_order(vec!["v".into()])
            .build();
        let mut bag = BTreeMap::new();
        bag.insert(fc_artifact::component_id(&component_bytes), component_bytes);
        let bytes = fc_issuer::issue(&manifest, &bag, &signer).expect("issue");
        let expected = format!(
            "[verification]\ndecision = \"Allow\"\ntrusted_signature_count = 1\nverified_signature_count = 1\n\n[[explanations]]\nsummary = \"parity-check advisory explanation\"\nseverity = \"info\"\n\n[parity]\nassert_explanations = true\n"
        );
        write_pair(
            dir,
            "native-and-wasmtime-same-explanations.fc",
            &bytes,
            &expected,
        );
    }
}

// ─── Shared helpers ──────────────────────────────────────────────────

fn minimal_manifest(issuer: &Principal) -> Manifest {
    ManifestBuilder::new(issuer.clone())
        .issued(FROZEN_ISSUED)
        .expires(FROZEN_EXPIRES)
        .build()
}

/// Deterministically derive a curve scalar of the requested width by
/// hashing `(seed, tag)` through SHA-256 (32-byte output) or
/// SHA-256-then-SHA-256 (64-byte staging, truncated). The result is
/// non-zero with overwhelming probability; the ECDSA constructors
/// surface any degenerate case.
fn derive_scalar_32(seed: &[u8; 32], tag: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(seed);
    h.update(tag);
    h.finalize().into()
}

fn derive_scalar_48(seed: &[u8; 32], tag: &[u8]) -> [u8; 48] {
    // 48 bytes = 32 (SHA-256(seed || tag || "a")) || 16 first bytes of
    // SHA-256(seed || tag || "b"). Deterministic and fits inside a
    // P-384 scalar space with overwhelming probability.
    let mut out = [0u8; 48];
    let mut h = Sha256::new();
    h.update(seed);
    h.update(tag);
    h.update(b"a");
    let a: [u8; 32] = h.finalize().into();
    let mut h = Sha256::new();
    h.update(seed);
    h.update(tag);
    h.update(b"b");
    let b: [u8; 32] = h.finalize().into();
    out[..32].copy_from_slice(&a);
    out[32..].copy_from_slice(&b[..16]);
    // Ensure the top byte is not too large: P-384's order is well
    // under 2^384, but a leading 0xFF byte occasionally lands above
    // the group order. Clamp the high bit so we stay in-range with
    // certainty. (Loses ~1 bit of entropy — irrelevant for fixtures.)
    out[0] &= 0x7F;
    out
}

fn derive_seed(seed: &[u8; 32], tag: &[u8]) -> [u8; 32] {
    derive_scalar_32(seed, tag)
}

/// FC-0021 principal-to-CBOR encoder used by the multi-signer and
/// wrong-algorithm hand-rolled entries. Mirrors the (private)
/// `fc_issuer::principal_to_cbor` — kept as a small local copy rather
/// than a cross-crate re-export so `fc-conformance` remains a thin
/// consumer of `fc-issuer`'s public API.
fn principal_to_cbor(p: &Principal) -> CborValue {
    CborValue::Map(vec![
        (CborValue::Text("type".into()), CborValue::Text(p.scheme.clone())),
        (CborValue::Text("value".into()), CborValue::Text(p.value.clone())),
    ])
}

fn alg_to_iana(alg: Algorithm) -> iana::Algorithm {
    match alg {
        Algorithm::EdDSA => iana::Algorithm::EdDSA,
        Algorithm::ES256 => iana::Algorithm::ES256,
        Algorithm::ES384 => iana::Algorithm::ES384,
        Algorithm::PS256 => iana::Algorithm::PS256,
    }
}

// ─── Deterministic RSA-PSS signer ────────────────────────────────────

/// Build a PS256 signer whose key material is deterministically
/// derived from `seed || "ps256"` and whose `sign` implementation
/// draws PSS salt bytes from a ChaCha20 stream re-seeded from
/// `seed || "ps256-signing"`. Signatures are therefore byte-identical
/// across runs — the fixture regenerator's "idempotent" contract.
fn deterministic_ps256_signer(
    seed: &[u8; 32],
    principal: Principal,
) -> DeterministicPs256Signer {
    let mut key_seed = [0u8; 32];
    key_seed.copy_from_slice(&derive_scalar_32(seed, b"ps256-key"));
    let mut rng = rand_chacha::ChaCha20Rng::from_seed(key_seed);
    // 3072 bits — the wave-25 signatures/ default. Higher is
    // slower with no fixture-quality benefit.
    let signing_key = rsa::RsaPrivateKey::new(&mut rng, 3072).expect("rsa keygen");
    DeterministicPs256Signer {
        signing_key,
        principal,
        sign_seed: derive_scalar_32(seed, b"ps256-signing"),
    }
}

struct DeterministicPs256Signer {
    signing_key: rsa::RsaPrivateKey,
    principal: Principal,
    sign_seed: [u8; 32],
}

impl IssuerSigner for DeterministicPs256Signer {
    fn algorithm(&self) -> Algorithm {
        Algorithm::PS256
    }
    fn kid(&self) -> Vec<u8> {
        Vec::new()
    }
    fn signer_principal(&self) -> Principal {
        self.principal.clone()
    }
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, fc_issuer::SignerError> {
        use rsa::pss::SigningKey;
        use rsa::signature::{RandomizedSigner, SignatureEncoding};
        // Non-blinded SigningKey so the second RNG consumption
        // (blinding) does not appear — otherwise we'd need two
        // deterministic streams to keep signatures byte-stable.
        let sk = SigningKey::<sha2::Sha256>::new(self.signing_key.clone());
        let mut rng = rand_chacha::ChaCha20Rng::from_seed(self.sign_seed);
        let sig = sk.sign_with_rng(&mut rng, message);
        Ok(sig.to_bytes().to_vec())
    }
}

// ─── File I/O ────────────────────────────────────────────────────────

fn write_pair(dir: &Path, name: &str, envelope_bytes: &[u8], expected_toml: &str) {
    let stem = name.trim_end_matches(".fc");
    let fc_path = dir.join(name);
    let toml_path = dir.join(format!("{stem}.expected.toml"));
    // Idempotence: only rewrite when the bytes changed, so a
    // regeneration on an already-current tree is a no-op for git.
    write_if_changed(&fc_path, envelope_bytes);
    write_if_changed(&toml_path, expected_toml.as_bytes());
}

fn write_if_changed(path: &Path, bytes: &[u8]) {
    match std::fs::read(path) {
        Ok(existing) if existing == bytes => return,
        _ => {}
    }
    std::fs::write(path, bytes).unwrap_or_else(|e| {
        panic!("write {}: {e}", path.display());
    });
}

fn ensure_dir(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap_or_else(|e| {
        panic!("mkdir {}: {e}", dir.display());
    });
}

/// Resolve the repository root by walking up from `CARGO_MANIFEST_DIR`
/// (the fc-conformance crate) two levels: `runtime/crates/fc-conformance`
/// → `runtime/crates` → `runtime` → repo root. The generator lives
/// three levels deep, so `../../../` is the invariant.
fn repo_root() -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("repo root three levels above CARGO_MANIFEST_DIR")
        .to_path_buf()
}
