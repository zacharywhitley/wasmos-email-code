//! FC-0027 conformance fixture generator.
//!
//! Emits the fixture set at `spec/fixtures/jwt-bridge/`. Every file is
//! written from a fixed byte-level construction so re-running the
//! generator is idempotent — the second invocation shows no diff.
//!
//! ## Determinism
//!
//! - Ed25519 signer is derived from a fixed 32-byte seed (`[0x77; 32]`),
//!   so RFC 8032 signature bytes are byte-identical across runs.
//! - All timestamps are hardcoded (`ISSUED_AT`, `EXPIRES_AT`,
//!   `ADMISSION_TIME`) — no wall-clock enters the fixtures.
//! - JSON encodings go through `serde_json`, which preserves the
//!   `JwtClaims` struct-field order plus insertion order for
//!   `Map<String, Value>`. The `fc-jwt-bridge` crate's field order is
//!   the canonical serialization; a second implementation replicating
//!   byte-identity must serialise claims in the same order.
//!
//! ## Invocation
//!
//! ```text
//! cargo run -p fc-jwt-bridge --example gen_fixtures
//! ```
//!
//! The shell wrapper at `spec/fixtures/jwt-bridge/generate.sh` is what
//! implementations run to regenerate against a checked-in reference.
//!
//! ## Adding a fixture
//!
//! Add a new `emit_*` helper, wire it from `main`, then rerun. The
//! fixture directories are content-addressed to what this binary
//! writes — if the reference crate emits different bytes, `generate.sh`
//! regenerates and the diff is visible in git.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use fc_issuer::Signer;
use fc_jwt_bridge::{project, unwrap, wrap, JwtClaims};
use fc_manifest::{
    InterfaceId, Manifest, Principal, StaticGrant, MANIFEST_VERSION,
};
use fc_signature::PublicKey;
use fc_signer_software::Ed25519Signer;
use fc_verify::Verifier;

// ─── Frozen constants ─────────────────────────────────────────────────────

/// 32-byte Ed25519 seed for the canonical fixture signer. Every fixture
/// under `spec/fixtures/jwt-bridge/` was produced by a signer built
/// from this seed — a second implementation running its own generator
/// against the same seed MUST emit byte-identical files.
const SIGNER_SEED: [u8; 32] = [0x77; 32];

/// Canonical issuer principal for the fixture signer. Rendered on the
/// wire as `"did:web:conformance.example"`.
const SIGNER_PRINCIPAL: &str = "conformance.example";

/// Manifest `issued` timestamp (POSIX seconds).
const ISSUED_AT: i64 = 1_700_000_000;

/// Manifest `expires` timestamp (POSIX seconds).
const EXPIRES_AT: i64 = 1_900_000_000;

/// Verifier "now" (between `ISSUED_AT` and `EXPIRES_AT` so verification
/// succeeds without special-casing).
const ADMISSION_TIME: i64 = 1_800_000_000;

// ─── Shared builders ──────────────────────────────────────────────────────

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

/// Single-interface manifest used by the wrap and project happy-path
/// fixtures. Grants `read` + `stat` on `wasi:filesystem/types@0.2.3`.
fn single_iface_envelope() -> Vec<u8> {
    let mut grants = BTreeMap::new();
    grants.insert(
        InterfaceId::new("wasi", "filesystem", "types", "0.2.3"),
        StaticGrant {
            operations: vec!["read".into(), "stat".into()],
            constraints: vec![],
            resource: None,
            expires_at: None,
        },
    );
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::did_web(SIGNER_PRINCIPAL),
        issued: ISSUED_AT,
        not_before: None,
        expires: Some(EXPIRES_AT),
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: Default::default(),
        delegation_constraints: Default::default(),
        static_grants: Some(grants),
    };
    fc_issuer::issue(&manifest, &Default::default(), &signer()).expect("sign envelope")
}

/// Multi-interface manifest for the project/multi-interface fixture.
/// Interfaces are inserted in a deliberately non-sorted order so the
/// generated scope proves sort determinism (FC-0027 §Variant 2).
fn multi_iface_envelope() -> Vec<u8> {
    let mut grants = BTreeMap::new();
    grants.insert(
        InterfaceId::new("wasi", "http", "outgoing-handler", "0.2.0"),
        StaticGrant {
            operations: vec!["send".into()],
            constraints: vec![],
            resource: None,
            expires_at: None,
        },
    );
    grants.insert(
        InterfaceId::new("wasi", "filesystem", "types", "0.2.3"),
        StaticGrant {
            operations: vec!["read".into()],
            constraints: vec![],
            resource: None,
            expires_at: None,
        },
    );
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::did_web(SIGNER_PRINCIPAL),
        issued: ISSUED_AT,
        not_before: None,
        expires: Some(EXPIRES_AT),
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: Default::default(),
        delegation_constraints: Default::default(),
        static_grants: Some(grants),
    };
    fc_issuer::issue(&manifest, &Default::default(), &signer()).expect("sign envelope")
}

// ─── Emission helpers ─────────────────────────────────────────────────────

fn repo_root() -> PathBuf {
    // runtime/crates/fc-jwt-bridge → three levels up is the repo root.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(PathBuf::from)
        .expect("workspace root resolves relative to CARGO_MANIFEST_DIR")
}

fn ensure_dir(p: &Path) {
    fs::create_dir_all(p).unwrap_or_else(|e| panic!("mkdir {}: {e}", p.display()));
}

fn write_bytes(p: &Path, bytes: &[u8]) {
    fs::write(p, bytes).unwrap_or_else(|e| panic!("write {}: {e}", p.display()));
}

fn write_str(p: &Path, s: &str) {
    write_bytes(p, s.as_bytes());
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

// ─── Fixture emitters ─────────────────────────────────────────────────────

fn emit_top_level(root: &Path) {
    ensure_dir(root);

    // signer.json documents the canonical Ed25519 signer every fixture
    // shares — implementations rebuild an equivalent signer from `seed`
    // + `principal` and expect byte-identical wrapped / projected JWTs.
    let s = signer();
    let pk = s.public_key_bytes();
    let signer_json = serde_json::json!({
        "algorithm": "EdDSA",
        "seed_hex": hex_lower(&SIGNER_SEED),
        "principal": format!("did:web:{SIGNER_PRINCIPAL}"),
        "kid": null,
        "public_key_hex": hex_lower(&pk),
    });
    write_str(
        &root.join("signer.json"),
        &format!("{}\n", serde_json::to_string_pretty(&signer_json).unwrap()),
    );

    // verifier.json documents the constants a re-runner uses to
    // reconstruct the same Verification a `project/*` fixture assumes.
    let verifier_json = serde_json::json!({
        "trusted_signer": {
            "principal": format!("did:web:{SIGNER_PRINCIPAL}"),
            "algorithm": "EdDSA",
            "public_key_hex": hex_lower(&pk),
        },
        "now": ADMISSION_TIME,
        "issued_at": ISSUED_AT,
        "expires_at": EXPIRES_AT,
    });
    write_str(
        &root.join("verifier.json"),
        &format!(
            "{}\n",
            serde_json::to_string_pretty(&verifier_json).unwrap()
        ),
    );
}

fn emit_wrap_happy_path(root: &Path) {
    let dir = root.join("wrap").join("happy-path");
    ensure_dir(&dir);

    let envelope = single_iface_envelope();
    let jwt = wrap(&envelope, JwtClaims::default(), &signer()).expect("wrap");

    write_bytes(&dir.join("input.fc"), &envelope);
    write_str(
        &dir.join("input.claims.json"),
        "{\n  \"custom\": {}\n}\n",
    );
    // expected.jwt is the JWT string with no trailing newline — a
    // trailing newline would change the byte-length of the file and
    // break the byte-equality assertion the conformance test performs.
    write_str(&dir.join("expected.jwt"), &jwt);
    write_str(&dir.join("input.md"), WRAP_HAPPY_INPUT_MD);
}

fn emit_wrap_roundtrip_identity(root: &Path) {
    let dir = root.join("wrap").join("roundtrip-identity");
    ensure_dir(&dir);

    let envelope = single_iface_envelope();
    // Prove the property before writing: unwrap(wrap(envelope)) == envelope.
    let jwt = wrap(&envelope, JwtClaims::default(), &signer()).expect("wrap");
    let recovered = unwrap(&jwt).expect("unwrap");
    assert_eq!(
        recovered, envelope,
        "roundtrip identity broken — generator refuses to emit a fixture that doesn't hold",
    );

    write_bytes(&dir.join("input.fc"), &envelope);
    write_bytes(&dir.join("expected.fc"), &envelope);
    write_str(&dir.join("input.md"), WRAP_ROUNDTRIP_INPUT_MD);
}

fn emit_project_happy_path(root: &Path) {
    let dir = root.join("project").join("happy-path");
    ensure_dir(&dir);

    let envelope = single_iface_envelope();
    let verification = verifier().verify(&envelope).expect("verify");
    let jwt = project(&verification, None, &signer()).expect("project");

    write_bytes(&dir.join("input.fc"), &envelope);
    write_str(&dir.join("expected.jwt"), &jwt);
    write_str(&dir.join("input.md"), PROJECT_HAPPY_INPUT_MD);
}

fn emit_project_multi_interface(root: &Path) {
    let dir = root.join("project").join("multi-interface");
    ensure_dir(&dir);

    let envelope = multi_iface_envelope();
    let verification = verifier().verify(&envelope).expect("verify");
    let jwt = project(&verification, None, &signer()).expect("project");

    // Assert the scope ordering property FC-0027 §Variant 2 pins
    // (sorted lexicographically, space-separated). Fails the generator
    // rather than write a fixture that would silently drift if the
    // sort disappeared.
    let payload_b64 = jwt.split('.').nth(1).expect("payload segment");
    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_b64).expect("payload b64");
    let payload: serde_json::Value =
        serde_json::from_slice(&payload_bytes).expect("payload json");
    let scope = payload["scope"].as_str().expect("scope");
    assert_eq!(
        scope,
        "wasi:filesystem/types@0.2.3 wasi:http/outgoing-handler@0.2.0",
        "scope must be lexicographically sorted per FC-0027 §Variant 2",
    );

    write_bytes(&dir.join("input.fc"), &envelope);
    write_str(&dir.join("expected.jwt"), &jwt);
    write_str(&dir.join("input.md"), PROJECT_MULTI_INPUT_MD);
}

fn emit_unwrap_reject_non_canonical_base64(root: &Path) {
    let dir = root
        .join("unwrap")
        .join("reject-non-canonical-base64");
    ensure_dir(&dir);

    // Construct a JWT whose payload is well-formed JSON with an
    // fc-envelope claim value that carries a base64url padding
    // character. The signature is a placeholder — unwrap does not
    // check JWT signatures, only base64url canonicity of the claim.
    let header = URL_SAFE_NO_PAD.encode(b"{\"alg\":\"EdDSA\",\"typ\":\"JWT\"}");
    let payload = URL_SAFE_NO_PAD.encode(b"{\"fc-envelope\":\"AAAA=\"}");
    let jwt = format!("{header}.{payload}.xxxx");

    // Sanity-check that the fixture actually triggers the expected
    // error variant before writing it out.
    let err = unwrap(&jwt).expect_err("must reject non-canonical base64");
    assert_eq!(
        format!("{err:?}"),
        "NonCanonicalBase64",
        "fixture only survives if it drives the pinned error variant",
    );

    write_str(&dir.join("input.jwt"), &jwt);
    write_str(&dir.join("expected.error"), "NonCanonicalBase64\n");
    write_str(&dir.join("input.md"), UNWRAP_NON_CANONICAL_INPUT_MD);
}

fn emit_unwrap_reject_missing_envelope(root: &Path) {
    let dir = root.join("unwrap").join("reject-missing-envelope");
    ensure_dir(&dir);

    // Build a valid JWT (real Ed25519 signature over the canonical
    // signing input) whose payload has an `iss` claim but no
    // `fc-envelope` — the unwrap path rejects for missing envelope,
    // not for signature or JSON shape.
    let header = URL_SAFE_NO_PAD.encode(b"{\"alg\":\"EdDSA\",\"typ\":\"JWT\"}");
    let claims = JwtClaims {
        iss: Some(format!("did:web:{SIGNER_PRINCIPAL}")),
        ..Default::default()
    };
    let payload_bytes = serde_json::to_vec(&claims).expect("serialize claims");
    let payload = URL_SAFE_NO_PAD.encode(&payload_bytes);
    let signing_input = format!("{header}.{payload}");
    let sig_bytes = signer()
        .sign(signing_input.as_bytes())
        .expect("Ed25519 sign is infallible");
    let sig = URL_SAFE_NO_PAD.encode(&sig_bytes);
    let jwt = format!("{signing_input}.{sig}");

    let err = unwrap(&jwt).expect_err("must reject missing fc-envelope");
    assert_eq!(
        format!("{err:?}"),
        "MissingEnvelope",
        "fixture only survives if it drives the pinned error variant",
    );

    write_str(&dir.join("input.jwt"), &jwt);
    write_str(&dir.join("expected.error"), "MissingEnvelope\n");
    write_str(&dir.join("input.md"), UNWRAP_MISSING_INPUT_MD);
}

// ─── Per-fixture input.md strings ─────────────────────────────────────────

const WRAP_HAPPY_INPUT_MD: &str = "\
# wrap / happy-path

Exercises `wrap(envelope, JwtClaims::default(), signer)` on a signed FC
envelope declaring one static-grants entry
(`wasi:filesystem/types@0.2.3` with operations `[read, stat]`).

**Inputs**

- `input.fc` — the signed FC envelope bytes.
- `input.claims.json` — the `JwtClaims` value passed to `wrap`. For the
  happy path the entire structure is empty apart from an empty `custom`
  map; the bridge injects `fc-envelope` on the caller's behalf.
- The canonical signer at `../../signer.json` produces the outer JWT
  signature (deterministic Ed25519, RFC 8032).

**Expected**

- `expected.jwt` — the exact JWT string `wrap` returns. Byte-identical
  across implementations: JSON key order for the JWS header is
  `{\"alg\":\"EdDSA\",\"typ\":\"JWT\"}`; the payload contains only the
  `fc-envelope` custom claim.

**Guarantee**

The reference implementation guarantees byte-equality
(`wrap(envelope, {}, signer) == expected.jwt`) across runs and
platforms. A second FC-0027 implementation claims wrap-mode conformance
when its output matches `expected.jwt` byte-for-byte.
";

const WRAP_ROUNDTRIP_INPUT_MD: &str = "\
# wrap / roundtrip-identity

Same signed FC envelope as `wrap/happy-path`. This fixture proves the
identity property `unwrap(wrap(envelope)) == envelope` at the byte
level.

**Inputs**

- `input.fc` — the signed FC envelope bytes.

**Expected**

- `expected.fc` — the same envelope bytes. A conforming implementation
  computes `unwrap(wrap(input.fc, {}, signer))` and asserts the
  returned `Vec<u8>` is byte-equal to `expected.fc`.

`input.fc` and `expected.fc` are byte-identical files. They are kept
separate so the assertion in a second implementation reads as a
direction (\"wrap then unwrap must return this\"), not as a self-check.
";

const PROJECT_HAPPY_INPUT_MD: &str = "\
# project / happy-path

Exercises `project(&verification, None, signer)` on a `Verification`
built from a single-interface static-grant envelope.

**Inputs**

- `input.fc` — the signed FC envelope. Feed it through
  `Verifier::verify` (using the trusted-signer key at
  `../../verifier.json`) to obtain the `Verification` argument.
- `aud = None` (no `aud` claim in the projected JWT).
- The canonical signer at `../../signer.json` signs the projected JWT.

**Expected**

- `expected.jwt` — the exact JWT string `project` returns. The payload
  populates:
  - `iss` = `did:web:conformance.example`
  - `iat` = 1700000000
  - `exp` = 1900000000
  - `jti` = `sha256:<hex>` of the cookie id
  - `scope` = the sole interface's canonical form
    (`wasi:filesystem/types@0.2.3`)
  - `fc.grants` = a single-entry array with `interface`, `operations`
  - `fc.cookie-id` = same as `jti`
  - `fc.chain` = `[]` (root cookie)

Custom-claim insertion order is `scope`, `fc.grants`, `fc.cookie-id`,
`fc.chain` — a second implementation must preserve that order to hit
the byte-equality bar.
";

const PROJECT_MULTI_INPUT_MD: &str = "\
# project / multi-interface

Exercises `project` on a cookie whose `static_grants` cover two
interfaces:

- `wasi:filesystem/types@0.2.3` (operations `[read]`)
- `wasi:http/outgoing-handler@0.2.0` (operations `[send]`)

The interfaces are inserted into the generator's `BTreeMap` in
non-sorted order (`wasi:http...` first, then `wasi:filesystem...`), so
the fixture proves that projection sorts by canonical WIT identity
before joining. Per FC-0027 §Variant 2 § `scope` derivation the
expected `scope` is:

```
wasi:filesystem/types@0.2.3 wasi:http/outgoing-handler@0.2.0
```

**Inputs**

- `input.fc` — the signed FC envelope with the two grants.

**Expected**

- `expected.jwt` — the projected JWT. `fc.grants` also renders sorted
  by interface identity (a byproduct of the same `BTreeMap` iteration
  order).
";

const UNWRAP_NON_CANONICAL_INPUT_MD: &str = "\
# unwrap / reject-non-canonical-base64

Constructs a well-formed three-segment JWT whose payload contains a
`fc-envelope` claim value with a base64url padding character (`=`).
FC-0027 §Variant 1 §Encoding requires the claim to be canonical
base64url (RFC 4648 §5, no padding), so `unwrap` MUST reject.

**Inputs**

- `input.jwt` — the malformed JWT string.

**Expected**

- `expected.error` — the error variant name (`NonCanonicalBase64`).

Implementations SHOULD surface an error with a name matching the
`expected.error` file. Non-Rust implementations MAY use a different
label, but the check they perform must be equivalent — reject any
`fc-envelope` value that carries `=`, `+`, or `/`.
";

const UNWRAP_MISSING_INPUT_MD: &str = "\
# unwrap / reject-missing-envelope

A valid Ed25519-signed JWT whose payload carries only the `iss` claim
(`did:web:conformance.example`) — no `fc-envelope`. The `unwrap` path
MUST reject with the pinned error variant.

**Inputs**

- `input.jwt` — the valid-but-non-wrapping JWT string.

**Expected**

- `expected.error` — the error variant name (`MissingEnvelope`).

A second implementation reports the same-shaped rejection: \"payload
parsed but the fc-envelope claim is absent — not a wrapped envelope.\"
";

// ─── README ───────────────────────────────────────────────────────────────

const ROOT_README: &str = r##"# FC-0027 JWT-bridge conformance fixtures

This tree is the source of truth for FC-0027 §Reference crate
conformance. A second implementation of the JWT bridge (in Go, Python,
Java, TypeScript, …) claims wrap / unwrap / project conformance when
its output matches the fixtures below **byte-for-byte**.

The fixtures are content-addressed to the `fc-jwt-bridge` crate at
`runtime/crates/fc-jwt-bridge/`. If that crate emits different bytes
(algorithm swap, JSON key-order change, header shape shift), rerun
`bash generate.sh` and the diff will be visible in git.

## Determinism

- **Signer.** Every fixture is minted by an Ed25519 signer built from
  a fixed 32-byte seed (`0x77` repeated). Ed25519 signing is
  deterministic per RFC 8032 §5.1.6, so signature bytes are stable
  across implementations that use the same seed and canonical
  `signing_input`.
- **Principal.** Signer principal is `did:web:conformance.example`.
- **Timestamps.** `issued = 1_700_000_000`, `expires = 1_900_000_000`,
  verifier `now = 1_800_000_000`. All in POSIX seconds. No wall-clock
  enters the fixtures.
- **JSON.** `fc-jwt-bridge` writes the JWS header as
  `{"alg":"EdDSA","typ":"JWT"}` (in that key order) and serialises
  `JwtClaims` in struct-field order (`iss`, `sub`, `aud`, `iat`,
  `nbf`, `exp`, `jti`, then `custom` insertion-order). A second
  implementation matching byte-identity must serialise in the same
  order.

## Layout

- `signer.json` — the canonical signer (algorithm, seed, principal,
  public key hex). Every wrap / project fixture shares this signer.
- `verifier.json` — the constants a re-runner uses to reconstruct the
  same `Verification` a `project/*` fixture assumes (trusted signer
  key + verifier `now`).
- `wrap/`
  - `happy-path/` — canonical wrap flow: envelope → JWT.
  - `roundtrip-identity/` — `unwrap(wrap(envelope)) == envelope`.
- `project/`
  - `happy-path/` — single-interface static-grants projection.
  - `multi-interface/` — two interfaces; proves `scope` is
    space-separated and lexicographically sorted per FC-0027
    §Variant 2.
- `unwrap/`
  - `reject-non-canonical-base64/` — `fc-envelope` claim with `=`
    padding must reject.
  - `reject-missing-envelope/` — well-formed JWT without an
    `fc-envelope` claim must reject.

Every fixture directory carries:

- `input.md` — human description of what the fixture tests.
- `input.<ext>` — the actual input (envelope bytes `.fc`, JWT
  string `.jwt`, claims JSON `.claims.json`, verifier JSON `.json`).
- `expected.<ext>` — the reference output (JWT string `.jwt`,
  envelope bytes `.fc`, error variant name `.error`).

## Regenerating

```
bash generate.sh
```

The script is a thin wrapper over
`cargo run -p fc-jwt-bridge --example gen_fixtures` and MUST be
idempotent — running it twice produces no diff. If it does, the
generator has a nondeterminism bug (typically a signer that pulls
fresh randomness).

## Conformance test

The reference implementation's own conformance test lives at
`runtime/crates/fc-jwt-bridge/tests/conformance.rs`. It reads every
fixture in this tree and asserts byte-equality against the reference
`fc-jwt-bridge` output. Second implementations replicate that harness
in their own language.
"##;

const GENERATE_SH: &str = "\
#!/usr/bin/env bash
# Regenerate the FC-0027 conformance fixture set.
#
# The generator is a Rust example under the fc-jwt-bridge crate; this
# script is the invocation contract implementations follow so the
# command is stable across cargo layout changes. Idempotent: two
# consecutive runs produce no git diff.
set -euo pipefail

# Locate the repo root from this script's own path so callers can run
# `bash generate.sh` from any cwd.
SCRIPT_DIR=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\"
# spec/fixtures/jwt-bridge → three levels up is the repo root.
REPO_ROOT=\"$(cd \"$SCRIPT_DIR/../../..\" && pwd)\"

cd \"$REPO_ROOT/runtime\"
cargo run --quiet -p fc-jwt-bridge --example gen_fixtures
";

fn emit_generate_script(root: &Path) {
    let path = root.join("generate.sh");
    write_str(&path, GENERATE_SH);
    // Best-effort chmod +x so `bash generate.sh` isn't the only
    // invocation shape (`./generate.sh` also works on Unix). Windows
    // rechecks execute bits from filesystem ACL, not this bit, so no
    // harm on that platform.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&path)
            .expect("stat generate.sh")
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod generate.sh");
    }
}

fn emit_readme(root: &Path) {
    write_str(&root.join("README.md"), ROOT_README);
}

// ─── main ─────────────────────────────────────────────────────────────────

fn main() {
    let root = repo_root().join("spec").join("fixtures").join("jwt-bridge");
    ensure_dir(&root);

    emit_readme(&root);
    emit_generate_script(&root);
    emit_top_level(&root);

    emit_wrap_happy_path(&root);
    emit_wrap_roundtrip_identity(&root);

    emit_project_happy_path(&root);
    emit_project_multi_interface(&root);

    emit_unwrap_reject_non_canonical_base64(&root);
    emit_unwrap_reject_missing_envelope(&root);

    println!("wrote FC-0027 JWT-bridge fixtures to {}", root.display());
}
