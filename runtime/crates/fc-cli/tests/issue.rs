//! Integration tests for `fc issue`.
//!
//! The positive tests write a small JSON manifest to a tempdir, run
//! the `fc` binary against it with a deterministic signing key, and
//! then assert the output bytes:
//!
//! 1. Round-trip through [`fc_artifact::Envelope::parse`] and
//!    [`fc_manifest::Manifest::parse_canonical`], recovering the
//!    same logical manifest.
//! 2. Pass `fc verify` when the corresponding public key is placed in a
//!    trust-store TOML — the same crypto path the reference verifier
//!    exercises. For PS256 (whose RSA-PSS key shape is not yet in the
//!    trust store) the round-trip terminates one layer down at
//!    [`fc_signature::SignatureTable::verify`] instead.
//!
//! The negative tests cover the operator-facing failure modes:
//! forgetting `--manifest`, passing a seed that is not 32 bytes, and
//! each algorithm's wrong-length / unknown-value paths.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

use assert_cmd::Command;
use fc_artifact::{external_aad, Envelope, ENVELOPE_VERSION_1};
use fc_manifest::Manifest;
use fc_signature::{PublicKey, SignatureTable};
use fc_signer_software::{Ed25519Signer, RsaPssSigner, RsaPssWidth};
use fc_manifest::Principal as ManifestPrincipal;

fn tempdir(name: &str) -> PathBuf {
    let mut base = std::env::temp_dir();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    base.push(format!("{name}-{}-{now}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}

fn write_file(path: &std::path::Path, contents: &str) {
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(contents.as_bytes()).unwrap();
}

/// Fixed deterministic Ed25519 seed used by every positive-path test.
/// A different bit pattern from any other test in the crate so a stray
/// key-reuse would show up quickly.
const TEST_SEED: [u8; 32] = [
    0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad,
    0xae, 0xaf, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba,
    0xbb, 0xbc, 0xbd, 0xbe, 0xbf, 0xc0,
];

fn trust_store_toml(host: &str, pubkey_hex: &str) -> String {
    format!(
        r#"
[[signer]]
label     = "{host}"
principal = {{ type = "did-web", value = "{host}" }}
algorithm = "EdDSA"
key       = "{pubkey_hex}"
"#,
    )
}

#[test]
fn issue_writes_envelope_that_roundtrips_and_verifies() {
    let dir = tempdir("fc-cli-issue-roundtrip");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    let trust_store = dir.join("trust-store.toml");

    // Minimal JSON manifest — one string attribute, no components, no
    // delegation. Enough to prove the schema flow works end-to-end.
    // `issued = 0` sits at the Unix epoch — always in the past for
    // every wall clock. `expires` omitted so the fixture never ages
    // out; the verifier's timing gate stays out of the way.
    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "issuer.example.com" },
            "issued": 0,
            "attributes": [
                { "key": "fc.audience",
                  "value": { "kind": "string", "value": "internal-docs" } }
            ],
            "components": []
        }"#,
    );

    let seed_hex = hex::encode(TEST_SEED);
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);

    // The stdout wire — pinned so downstream tooling can grep the
    // envelope-size summary. The `example_tail` on the task is a
    // snippet of this line.
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote"),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );
    assert!(
        stdout.contains(&output.display().to_string()),
        "expected output path in stdout, got:\n{stdout}",
    );

    // Round-trip: the bytes on disk parse cleanly through
    // fc_artifact::Envelope and the payload canonically decodes back
    // into the same logical manifest.
    let bytes = std::fs::read(&output).expect("issued envelope readable");
    let envelope = Envelope::parse(&bytes).expect("envelope parses");
    let table =
        SignatureTable::parse(&envelope.cose_sign_bytes).expect("cose parses");
    let manifest =
        Manifest::parse_canonical(&table.payload).expect("manifest canonical");
    assert_eq!(
        manifest.issuer,
        ManifestPrincipal::DidWeb("issuer.example.com".into()),
    );
    assert_eq!(manifest.issued, 0);
    assert!(manifest.expires.is_none());
    assert_eq!(manifest.metadata.len(), 1);

    // The output envelope must pass `fc verify` under a trust store
    // that carries the corresponding Ed25519 public key. Building the
    // Ed25519Signer inline is the shortest path to the public key —
    // we don't need the private half here.
    let signer = Ed25519Signer::from_seed(
        TEST_SEED,
        ManifestPrincipal::DidWeb("issuer.example.com".into()),
    );
    let pubkey_hex = hex::encode(signer.public_key_bytes());
    write_file(
        &trust_store,
        &trust_store_toml("issuer.example.com", &pubkey_hex),
    );

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg(&output)
        .assert()
        .code(0);
    let verify_stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        verify_stdout.contains("cryptographic"),
        "expected cryptographic note from verify, got:\n{verify_stdout}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_issued_at_flag_overrides_json() {
    // --issued-at wins over the JSON `issued` field. Confirms the
    // override semantics documented in the module docstring: an
    // explicit CLI flag beats a JSON default.
    let dir = tempdir("fc-cli-issue-issued-at");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");

    write_file(
        &manifest_json,
        r#"{
            "issuer": { "kind": "did-web", "value": "a.example.com" },
            "issued": 1000,
            "components": []
        }"#,
    );

    let seed_hex = hex::encode(TEST_SEED);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_hex)
        .arg("--output")
        .arg(&output)
        .arg("--issued-at")
        .arg("999999999")
        .assert()
        .code(0);

    let bytes = std::fs::read(&output).unwrap();
    let env = Envelope::parse(&bytes).unwrap();
    let table = SignatureTable::parse(&env.cose_sign_bytes).unwrap();
    let m = Manifest::parse_canonical(&table.payload).unwrap();
    assert_eq!(m.issued, 999_999_999);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_missing_manifest_flag_is_a_clap_usage_error() {
    // clap's own argument parser rejects the invocation before `run`
    // ever sees it. clap uses exit code 2 for usage errors by
    // convention — pinning that catches an accidental switch to a
    // custom bail code.
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--signer")
        .arg(&hex::encode(TEST_SEED))
        .arg("--output")
        .arg("/tmp/does-not-matter.fc")
        .assert()
        .code(2);
}

#[test]
fn issue_bad_seed_length_maps_to_config_exit_code() {
    // A 62-char inline signer is neither a valid 64-char hex string
    // nor an existing file. Because 62 chars doesn't look like an
    // inline seed OR resolve as a path, the load path returns
    // SignerLoadError::Io — which maps to ExitCode::Config (65).
    let dir = tempdir("fc-cli-issue-bad-seed");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    write_file(
        &manifest_json,
        r#"{ "issuer": { "kind": "did-web", "value": "a.example.com" },
             "issued": 0, "components": [] }"#,
    );

    let too_short = "0".repeat(62);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&too_short)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_seed_file_with_wrong_binary_length_maps_to_config() {
    // A 20-byte file is neither valid hex nor a 32-byte raw seed. The
    // load path returns SignerLoadError::BadLength which maps to
    // ExitCode::Config (65). Distinct from the "not a valid path"
    // case above — both surface as 65 by design.
    let dir = tempdir("fc-cli-issue-seed-bad-len");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    let seed_file = dir.join("seed.bin");
    write_file(
        &manifest_json,
        r#"{ "issuer": { "kind": "did-web", "value": "a.example.com" },
             "issued": 0, "components": [] }"#,
    );
    std::fs::write(&seed_file, [0u8; 20]).unwrap();

    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&seed_file)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&seed_file);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn issue_bad_json_maps_to_framing() {
    // Malformed JSON hits load_manifest's serde_json::from_str path
    // and surfaces as IssueError::Framing → ExitCode::Framing (64).
    let dir = tempdir("fc-cli-issue-bad-json");
    let manifest_json = dir.join("manifest.json");
    let output = dir.join("cookie.fc");
    write_file(&manifest_json, "{ not valid json");

    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&hex::encode(TEST_SEED))
        .arg("--output")
        .arg(&output)
        .assert()
        .code(64);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

// ─── --algorithm coverage ───────────────────────────────────────────
//
// Each algorithm has: (a) a round-trip positive test, (b) a wrong-
// length negative test. There is also one shared negative test for
// an unknown --algorithm value (rejected by clap as exit 2 — its
// help text enumerates the accepted values).

/// Deterministic P-256 test scalar. The final `0x02` is the smallest
/// non-trivial scalar; matches the fixtures used by `fc-signer-
/// software`'s own ES256 tests so a mismatch here would show up as
/// two failing suites, not one.
const TEST_ES256_SCALAR: [u8; 32] = {
    let mut s = [0u8; 32];
    s[31] = 0x02;
    s
};

/// Deterministic P-384 test scalar.
const TEST_ES384_SCALAR: [u8; 48] = {
    let mut s = [0u8; 48];
    s[47] = 0x05;
    s
};

/// Build a PKCS#8 DER-encoded P-256 private key from a deterministic
/// scalar. The result is exactly the wire form
/// [`p256::SecretKey::from_pkcs8_der`] accepts, so the CLI is
/// exercised through its canonical form.
fn make_es256_pkcs8_der(scalar: [u8; 32]) -> Vec<u8> {
    use p256::pkcs8::EncodePrivateKey;
    let secret = p256::SecretKey::from_slice(&scalar).expect("valid P-256 scalar");
    secret
        .to_pkcs8_der()
        .expect("PKCS#8 DER encode")
        .as_bytes()
        .to_vec()
}

fn make_es384_pkcs8_der(scalar: [u8; 48]) -> Vec<u8> {
    use p384::pkcs8::EncodePrivateKey;
    let secret = p384::SecretKey::from_slice(&scalar).expect("valid P-384 scalar");
    secret
        .to_pkcs8_der()
        .expect("PKCS#8 DER encode")
        .as_bytes()
        .to_vec()
}

/// PKCS#8 DER of a deterministic RSA-3072 private key. Generated once
/// with a fixed ChaCha20-seeded RNG and pasted inline so the test does
/// **not** repeat the ~1-second RSA-3072 keygen every `cargo test`
/// run (in debug mode the same generation takes >2 min, badly stalling
/// `cargo test -p fc-cli`). Any consumer wanting to regenerate this
/// fixture can run the following six-line program:
///
/// ```ignore
/// use rand_chacha::rand_core::SeedableRng;
/// use rsa::pkcs8::EncodePrivateKey;
/// let mut rng = rand_chacha::ChaCha20Rng::from_seed([0xC3u8; 32]);
/// let key = rsa::RsaPrivateKey::new(&mut rng, 3072).unwrap();
/// let der = key.to_pkcs8_der().unwrap();
/// println!("{}", hex::encode(der.as_bytes()));
/// ```
///
/// The seed `[0xC3u8; 32]` matches the seed `fc-signer-software`'s
/// PS256 tests use for the same width, so anyone tempted to cross-
/// reference test cases sees identical key material.
const TEST_PS256_PKCS8_DER_HEX: &str = concat!(
    "308206fd020100300d06092a864886f70d0101010500048206e7308206e30201000282018100",
    "deb432249e80ca9dd61eefcfd43f79c7842227f13cf6f7d5c4e4d1cc58e8a4fcb958a975f20a",
    "e377ec32caac2b1d4454f5b9bc13f48bc0b0e5f6510957ebe6500c7064225826f30129afb241",
    "dee089ca51ed61e4a54b5c85d3021cc1208073098f9f79acbcb521f695ff4c230ec8c0b9b3f9",
    "a20554c8cae7c4709304405f47a9d94391784ce3a4f3f27397bf4468be360a7cec456d893367",
    "ba0424e02ba246695dc5d443896dc5abdb0eee6045897697933faf4857bac05371c14dfca0b2",
    "d69e8e30729fff239880f4f7c3b99878fa5b8c960dedc3fcc1c6fc5592d87e8e264ff3ac2d7f",
    "3a4646dac865c08420aa07085b19af79d5e1fec9075d2f63ba45303d28959b1aea7c9382e057",
    "63227fb26ccaca4ee83974aee62eb8834a1a993527e8545320260e1ca4a0b56521f7027d1c59",
    "3a7ad5731920a04b470086ee91da0019b922a19ab2930a17b0d48c9316487a6cf5ed7398eae5",
    "6dd4f24816bdc64f5aac0a778b8bf5e47c94bc77f7c32567247e39a18221dee806cd849f430a",
    "654ecc7302030100010282018017d14bbf90d8135358100cf3bc2e61b6cdd1dd55b6806f3704",
    "8cb8475386e60645484f2f570885155144895a6a6e01ddd83dd9f88461e1e4c963537d5d52d4",
    "59e14aafdae074a1ee90e7c277baff669d25afee95467c4dd3de224eb2f4e7e7e5b0df8c62c5",
    "f7d53f0b01b7c1d415f24eaa09dba3185335281e612fc7f79e790a983adab6f3fa30ad0a5404",
    "79a7365089750bb13527a6d1c1992a524b4b3f5aaa7025f53297e30e8df7aa9c21ddadfae9f1",
    "0c91917a1875f336aa46cdeaddd58802646a03c25ae3c7b733bd0cc79b01d0c498dd17a66637",
    "7b7868fd889150bd7fb28ffc665533803e5a0396466bf2398ea68e3e33578b16019fc07fa1a3",
    "b37ada80559b431cc927a514ad015afab61f7c4758ecca22c936132669c5cb28c3b81d6ec0ff",
    "38c750f76da14df5252605237a9f114dbdb89f78313532c75b44c30336d7494dde1b564ab3bf",
    "47d1e8477d87f26337ce866d4f7e2c70fc96360568975da7aad129b3cf863af37f64a2241684",
    "0f65ec1dd185bbbad6fa3eacc3ade5e7f90281c100e1f3b74294394fb139a1b4cf1de240813b",
    "85dfdc43a3878b462a06d96e7ad9532be589046b2840994f13b037a4a175dd52e585737a1c45",
    "1298e5e5a4e02395f96790c443d3c82d02c1543d1bdc38d354d8c1e918f3d30b8ab7c7d6e51e",
    "2ce8961d7e25c4c1479b456f56241ee2ef908d2a5324bd4cca530cb19368bd2af58f68f40c9a",
    "5d7520b7e0d4fef7007e62ef5b950836728a83e222a30853392831d956492417547d8bae7df6",
    "ebb2a244e1173a8909d23021c6ac96e16ea0759b1f67950281c100fc51e6b68f73d4a43b567c",
    "c33a46e796f3517f3e55e01ddd7b7eb71328223efb894b4cfdf24be20763fe1556bd637e9e43",
    "3b2f8e21193346d251c370a41b723c0a5b2949432e85c1be703ef90333af36f1e8984ef10344",
    "e08ae838b2feabbc3ab27cf478a7f85419af7bb5603517846d8de959992fad3c99e16f249e9b",
    "1356a766bcf0818886bca529cb184a42a7cd08b7577f2d77de83c5ead7a0112d7cea557636e5",
    "e5fc27c9a6f195782b8d680f501bd899c981549ca0274fca45371dc1e70281c011d0743f648e",
    "4c312dd908f75764d22f1e3144e009d927c39c498df6b09630f234c0c917b7171a58bbfa5267",
    "60ac762d77eeaea1d71bc97a58e1af445b8392bc7224e0c4743b11096992a9aabba7234a4a38",
    "a797170a299bcb378f42cb2941412c9c188035b8de8e0fe41bbeefa7719f1f9a248864388369",
    "b9ca64749da174a812adb7b1ec9d22c23028d5f28d0461d8b79c4926a8b3132e25ea6f1d4f84",
    "f69cadf1918150d0a5763af48445f4e6463d90365d02fc76bc7ebcd14b075aae942d0281c100",
    "b310b4b92ec937496e4b0cb3c831f5bd2ce4d376bb9f17d2cd07ba893fdc3df269172586bb63",
    "9aff3fb95c0f78cc99595bc12f18a0e8af793d5d8563f532fd391ae8633e790d1523d030fc9f",
    "dfe3d81f1842c7848e8a9161017398797f3f05906a873f40398484bacdccef855d6859351e97",
    "525ce2770120fbd9d29534dcde8c62df079805fa08faf5d40a62f936f8cd8cbfeda3a9042364",
    "5c2bb68f3a47024eb05c797f641a2083f7c2e9cb8ec920c4eb5e2695d8d0e16ecf37530717fc",
    "68550281c072bce850e304a1e96e1a3fb34c6b6effa701119a2bf7fc192b88a7819b742629fc",
    "a8a926f5cbbdc4c1df6db5b1bb4548e3718ec258ac1e599005531473f980b2183fe82083b822",
    "58c335c71b7af316bbe8b349e8fd8db41fcab6263674f6acd94a8befcb694aa545c51890dafb",
    "9d4bb3a2c6da28ffae2bbb2cd7d27aef165a7f2e063860beaba9529b70a5a645a6533ad5d2fd",
    "08dcfce7b148238e34920f3fdcc1223b85fe19ff4db9a47cb87e4208c592affca172011b6deb",
    "308fdc3ddfe162",
);

/// The static PKCS#8 DER above, decoded once and cached. Cheap even
/// in debug mode — hex decode of ~3.6 kB is milliseconds.
fn cached_ps256_pkcs8_der() -> &'static Vec<u8> {
    static DER: OnceLock<Vec<u8>> = OnceLock::new();
    DER.get_or_init(|| hex::decode(TEST_PS256_PKCS8_DER_HEX).expect("hex fixture"))
}

/// The [`rsa::RsaPrivateKey`] decoded from the PKCS#8 fixture, cached
/// per test binary so downstream helpers (public-key extraction,
/// PKCS#1 re-encoding for the fc-signer-software constructor) do not
/// pay the PKCS#8 parse cost more than once.
fn cached_rsa3072_key() -> &'static rsa::RsaPrivateKey {
    use rsa::pkcs8::DecodePrivateKey;
    static KEY: OnceLock<rsa::RsaPrivateKey> = OnceLock::new();
    KEY.get_or_init(|| {
        rsa::RsaPrivateKey::from_pkcs8_der(cached_ps256_pkcs8_der())
            .expect("PKCS#8 fixture parses")
    })
}

/// PKCS#8 DER-encoded RSA private key for the CLI to consume.
fn make_ps256_pkcs8_der() -> Vec<u8> {
    cached_ps256_pkcs8_der().clone()
}

fn trust_store_toml_for(
    host: &str,
    algorithm: &str,
    pubkey_hex: &str,
) -> String {
    format!(
        r#"
[[signer]]
label     = "{host}"
principal = {{ type = "did-web", value = "{host}" }}
algorithm = "{algorithm}"
key       = "{pubkey_hex}"
"#,
    )
}

fn write_manifest(dir: &std::path::Path, host: &str) -> PathBuf {
    let manifest_json = dir.join("manifest.json");
    write_file(
        &manifest_json,
        &format!(
            r#"{{
                "issuer": {{ "kind": "did-web", "value": "{host}" }},
                "issued": 0,
                "attributes": [
                    {{ "key": "fc.audience",
                       "value": {{ "kind": "string", "value": "internal-docs" }} }}
                ],
                "components": []
            }}"#,
        ),
    );
    manifest_json
}

/// End-to-end: PKCS#8 DER on the CLI → issued envelope → `fc verify`
/// against a trust store carrying the ES256 public key. Locks the
/// wire encoding of `fc.signer` for P-256 as well as the CLI's
/// PKCS#8 → scalar decoding.
#[test]
fn issue_es256_pkcs8_der_roundtrips_through_fc_verify() {
    let dir = tempdir("fc-cli-issue-es256");
    let host = "issuer.example.com";
    let manifest_json = write_manifest(&dir, host);
    let output = dir.join("cookie.fc");
    let trust_store = dir.join("trust-store.toml");

    let pkcs8_hex = hex::encode(make_es256_pkcs8_der(TEST_ES256_SCALAR));
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("ES256") // case-insensitive; smoke-test the mixed case.
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&pkcs8_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote") && stdout.contains(&output.display().to_string()),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );

    // Build the corresponding public key from the same scalar and
    // hand it to the trust store.
    let signer = fc_signer_software::Es256Signer::from_scalar(
        TEST_ES256_SCALAR,
        ManifestPrincipal::DidWeb(host.into()),
    )
    .expect("valid scalar");
    let pubkey_hex = hex::encode(signer.public_key_sec1());
    write_file(
        &trust_store,
        &trust_store_toml_for(host, "ES256", &pubkey_hex),
    );

    let verify = Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg(&output)
        .assert()
        .code(0);
    let verify_stdout = String::from_utf8(verify.get_output().stdout.clone()).unwrap();
    assert!(
        verify_stdout.contains("cryptographic"),
        "expected cryptographic note from verify, got:\n{verify_stdout}",
    );

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

/// ES384 counterpart. Same shape as the ES256 test — different curve,
/// different scalar length.
#[test]
fn issue_es384_pkcs8_der_roundtrips_through_fc_verify() {
    let dir = tempdir("fc-cli-issue-es384");
    let host = "issuer.example.com";
    let manifest_json = write_manifest(&dir, host);
    let output = dir.join("cookie.fc");
    let trust_store = dir.join("trust-store.toml");

    let pkcs8_hex = hex::encode(make_es384_pkcs8_der(TEST_ES384_SCALAR));
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("es384")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&pkcs8_hex)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);

    let signer = fc_signer_software::Es384Signer::from_scalar(
        TEST_ES384_SCALAR,
        ManifestPrincipal::DidWeb(host.into()),
    )
    .expect("valid scalar");
    let pubkey_hex = hex::encode(signer.public_key_sec1());
    write_file(
        &trust_store,
        &trust_store_toml_for(host, "ES384", &pubkey_hex),
    );

    Command::cargo_bin("fc")
        .unwrap()
        .arg("verify")
        .arg("--trust-config")
        .arg(&trust_store)
        .arg(&output)
        .assert()
        .code(0);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&trust_store);
    let _ = std::fs::remove_dir(&dir);
}

/// PS256 round-trip. `fc-trust-store` does not yet accept RSA-PSS
/// keys (an operator-facing shape decision for how to spell modulus +
/// exponent in TOML — deferred to a follow-on wave), so this test
/// verifies at the `fc-signature` layer directly: the envelope is
/// parsed, the signature table is extracted, and the single entry is
/// verified against the deterministic RSA public key. That closes the
/// same wire-format loop `fc verify` would close for an EdDSA / ES256
/// / ES384 envelope, minus the TOML config surface.
#[test]
fn issue_ps256_pkcs8_der_roundtrips_through_fc_signature() {
    use rsa::traits::PublicKeyParts;

    let dir = tempdir("fc-cli-issue-ps256");
    let host = "issuer.example.com";
    let manifest_json = write_manifest(&dir, host);
    let output = dir.join("cookie.fc");

    let pkcs8_hex = hex::encode(make_ps256_pkcs8_der());
    // 3072-bit PKCS#8 DER hex is ~3600 chars — too long for a
    // comfortable command line on some shells (macOS `execve` in
    // particular caps ARG_MAX at 256 KiB, still enough for us, but
    // keeping the test's shape close to the ES256 / ES384 case makes
    // the tempdir cleanup simpler). We write to a file for
    // consistency instead.
    let signer_file = dir.join("signer.pkcs8.hex");
    write_file(&signer_file, &pkcs8_hex);

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("ps256")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&signer_file)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("wrote"),
        "expected envelope-size line on stdout, got:\n{stdout}",
    );

    // Verify at the fc-signature layer directly. The signer produced
    // an RSA-3072 public key; wire it into fc-signature's PublicKey
    // shape and verify the single COSE signature entry.
    let bytes = std::fs::read(&output).expect("issued envelope readable");
    let envelope = Envelope::parse(&bytes).expect("envelope parses");
    let table = SignatureTable::parse(&envelope.cose_sign_bytes).expect("cose parses");
    assert_eq!(table.entries.len(), 1);

    // Rebuild an RsaPssSigner from the cached RSA key so we can pull
    // out the matching public key. Everything up to `.public_key()`
    // is deterministic given the cached RSA key.
    use rsa::pkcs1::EncodeRsaPrivateKey;
    let pkcs1_der = cached_rsa3072_key()
        .to_pkcs1_der()
        .expect("PKCS#1 DER encode");
    let signer = RsaPssSigner::from_pkcs1_der(
        pkcs1_der.as_bytes(),
        ManifestPrincipal::DidWeb(host.into()),
        Vec::new(),
    )
    .expect("RsaPssSigner from cached key");
    assert_eq!(signer.width(), RsaPssWidth::Rsa3072);

    let aad = external_aad(ENVELOPE_VERSION_1);
    table
        .verify(&table.entries[0], &aad, &signer.public_key())
        .expect("PS256 signature must verify against the signer's own key");

    // Sanity-check the modulus width matches the RSA key we
    // generated. Guards against the width-inference machinery
    // silently accepting a smaller modulus.
    let expected_modulus_bytes = cached_rsa3072_key().n().bits() / 8;
    match signer.public_key() {
        PublicKey::Rsa3072Pss { n_be, .. } => {
            assert_eq!(n_be.len(), expected_modulus_bytes);
        }
        other => panic!("expected Rsa3072Pss public key, got {other:?}"),
    }

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&signer_file);
    let _ = std::fs::remove_dir(&dir);
}

/// ES256 negative: a 30-byte scalar (60 hex chars) is neither valid
/// PKCS#8 DER nor a 32-byte P-256 scalar; the loader surfaces
/// `BadKey → ExitCode::Config`.
#[test]
fn issue_es256_wrong_length_scalar_maps_to_config() {
    let dir = tempdir("fc-cli-issue-es256-badlen");
    let manifest_json = write_manifest(&dir, "a.example.com");
    let output = dir.join("cookie.fc");

    let bad = hex::encode([0x11u8; 30]); // 60 hex chars, 30 bytes.
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("es256")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&bad)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

/// ES384 negative: 46-byte input is neither PKCS#8 nor a 48-byte
/// scalar. Same Config exit as ES256.
#[test]
fn issue_es384_wrong_length_scalar_maps_to_config() {
    let dir = tempdir("fc-cli-issue-es384-badlen");
    let manifest_json = write_manifest(&dir, "a.example.com");
    let output = dir.join("cookie.fc");

    let bad = hex::encode([0x22u8; 46]);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("es384")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&bad)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

/// PS256 negative: garbage bytes fail the PKCS#8 parse; loader
/// returns `BadKey → ExitCode::Config`.
#[test]
fn issue_ps256_bad_pkcs8_maps_to_config() {
    let dir = tempdir("fc-cli-issue-ps256-badlen");
    let manifest_json = write_manifest(&dir, "a.example.com");
    let output = dir.join("cookie.fc");

    // A short all-zero byte string is not valid PKCS#8 DER.
    let bad = hex::encode([0u8; 20]);
    Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("ps256")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&bad)
        .arg("--output")
        .arg(&output)
        .assert()
        .code(65);

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}

/// Unknown --algorithm value: clap rejects it before `run` is
/// reached. clap's own error path exits with code 2 by convention;
/// the help/error text enumerates the accepted values ("eddsa",
/// "es256", "es384", "ps256") so an operator learns the supported
/// set from a single failed invocation.
#[test]
fn issue_unknown_algorithm_maps_to_clap_usage_error() {
    let dir = tempdir("fc-cli-issue-unknown-alg");
    let manifest_json = write_manifest(&dir, "a.example.com");
    let output = dir.join("cookie.fc");

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("issue")
        .arg("--algorithm")
        .arg("mayfly-dsa")
        .arg("--manifest")
        .arg(&manifest_json)
        .arg("--signer")
        .arg(&hex::encode(TEST_SEED))
        .arg("--output")
        .arg(&output)
        .assert()
        .code(2);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    // The error text should name each accepted value. clap 4 prints
    // `[possible values: eddsa, es256, es384, ps256]` in its usage
    // block; assert the four canonical names surface so an operator
    // learns the set without reading the source.
    for name in ["eddsa", "es256", "es384", "ps256"] {
        assert!(
            stderr.contains(name),
            "expected `{name}` in clap error, got:\n{stderr}",
        );
    }

    let _ = std::fs::remove_file(&manifest_json);
    let _ = std::fs::remove_dir(&dir);
}
