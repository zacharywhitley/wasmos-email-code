//! Implementation of `fc issue`.
//!
//! `fc issue` is the reference producer path: it consumes a JSON
//! manifest description, a signing key chosen by `--algorithm`
//! (Ed25519 by default; ES256, ES384, or PS256 also accepted),
//! assembles the FC-0002 envelope via [`fc_issuer::issue`], and writes
//! the envelope bytes to a caller-chosen path.
//!
//! ## Algorithms
//!
//! FC-0006 §Registered algorithms names the four COSE algorithms this
//! subcommand accepts on `--algorithm`. Match is case-insensitive; the
//! canonical form is lower-case.
//!
//! | `--algorithm` | Backend                                      | `--signer` accepts                             |
//! |---------------|----------------------------------------------|------------------------------------------------|
//! | `eddsa`       | [`fc_signer_software::Ed25519Signer`]        | 32-byte Ed25519 seed (RFC 8032 §5.1.5).        |
//! | `es256`       | [`fc_signer_software::Es256Signer`]          | PKCS#8 DER P-256 private key, or 32-byte scalar. |
//! | `es384`       | [`fc_signer_software::Es384Signer`]          | PKCS#8 DER P-384 private key, or 48-byte scalar. |
//! | `ps256`       | [`fc_signer_software::RsaPssSigner`]         | PKCS#8 DER RSA private key ≥ 3072 bits.        |
//!
//! Every algorithm accepts its material in three shapes:
//!
//! 1. **Inline hex on the command line** — the `--signer` argument
//!    is entirely composed of hex nibbles (even length) and does not
//!    resolve to a file on disk. Decoded to bytes and then handed to
//!    the per-algorithm parser.
//! 2. **A path to a hex-encoded file** — the file's UTF-8 contents
//!    are trimmed and decoded as hex.
//! 3. **A path to a raw-bytes file** — the file's bytes are handed
//!    directly to the per-algorithm parser. Used for the raw
//!    Ed25519 seed and raw ECDSA scalar forms.
//!
//! For ES256 / ES384 the decoded bytes are first tried against
//! `SecretKey::from_pkcs8_der` (the canonical form); if that fails
//! and the byte length matches the raw-scalar size, the bytes are
//! interpreted as a big-endian scalar. This mirrors the Ed25519
//! raw-seed path and makes small deterministic test vectors easy to
//! write.
//!
//! ## JSON manifest schema
//!
//! The producer JSON is intentionally a light dressing on top of
//! [`fc_manifest::Manifest`]. Every field maps directly to its Rust
//! counterpart; missing required fields surface as
//! [`ExitCode::Framing`] with a diagnostic naming the offending field.
//!
//! ```json
//! {
//!   "issuer":     { "kind": "did-web", "value": "auth.example.com" },
//!   "issued":     1789430400,
//!   "expires":    1789516800,
//!   "attributes": [
//!     { "key": "fc.audience",
//!       "value": { "kind": "string", "value": "internal-docs" } }
//!   ],
//!   "components": [
//!     { "id":     "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20",
//!       "name":   "policy",
//!       "role":   "verify",
//!       "source": { "kind": "oci", "ref": "oci://registry/example:1.0" } }
//!   ],
//!   "delegation": { "parent": "…hex…", "depth": 1 },
//!   "constraints": []
//! }
//! ```
//!
//! - `issuer.kind` is one of `did-web`, `did-key`, `spiffe`, or
//!   `opaque`.
//! - `attributes[]` populate the manifest's `metadata` bag. Value kinds
//!   are `string`, `integer`, `boolean`, `bytes-hex`, `list-string`.
//! - `components[].role` is one of `verify`, `produce`, `explain`,
//!   `delegate`, `authorize`.
//! - `components[].source` is either `{ "kind": "inline-hex", "data": … }`
//!   (bytes ride in the envelope's component bag) or
//!   `{ "kind": "oci", "ref": … }` (referenced by URL). `components[].id`
//!   for inline sources MUST equal the SHA-256 of `data`.
//! - `delegation.parent` and `components[].id` are 64-hex-char strings.
//! - `constraints[]` is accepted in the JSON so that operators can
//!   forward-declare it, but the field is not yet wired into the
//!   manifest schema; a non-empty array is currently rejected.
//!
//! ## Exit codes
//!
//! - [`ExitCode::Allow`] (0) on success.
//! - [`ExitCode::Config`] (65) when the signing key cannot be loaded
//!   or is malformed for the selected algorithm. This includes an
//!   unknown / unsupported `--algorithm` value (surfaced through clap
//!   as exit 2, or through the loader as `Config` if the enum ever
//!   accepts a value the loader cannot map).
//! - [`ExitCode::Framing`] (64) when the JSON manifest is malformed or
//!   the issuer refuses to sign (schema / bag-integrity failures).
//! - [`ExitCode::IssueOutput`] (71) when writing the envelope bytes to
//!   `--output` fails.
//!
//! The output path is chosen by the operator; every write goes through
//! `std::fs::write`, so a directory create-required parent must exist
//! already.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use fc_issuer::{IssuerError, Signer};
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, DelegationRecord, Manifest,
    MetadataValue, Principal, COMPONENT_ID_LEN, MANIFEST_VERSION,
};
use fc_signer_software::{Ed25519Signer, Es256Signer, Es384Signer, RsaPssSigner};
use serde::Deserialize;
use thiserror::Error;

use crate::{ExitCode, IssueArgs, SignerAlgorithm};

/// Ed25519 seed length per RFC 8032 §5.1.5 (also the length of a
/// 32-byte SHA-256 digest, which is why it comes up twice below).
const ED25519_SEED_LEN: usize = 32;

/// P-256 private-scalar length in bytes (big-endian). Matches the
/// `p256::SecretKey::to_bytes` fixed-width output.
const P256_SCALAR_LEN: usize = 32;

/// P-384 private-scalar length in bytes (big-endian). Matches the
/// `p384::SecretKey::to_bytes` fixed-width output.
const P384_SCALAR_LEN: usize = 48;

/// Minimum RSA modulus width accepted for PS256, per FC-0006
/// §Registered algorithms. `fc-signature`'s verifier accepts 2048 too,
/// but the producer path deliberately refuses to mint anything weaker
/// than 3072 bits so operators cannot silently downgrade themselves.
const RSA_MIN_MODULUS_BITS: usize = 3072;

/// Run `fc issue`. Returns the exit code.
///
/// Steps:
///
/// 1. Read and parse the JSON manifest description.
/// 2. Materialise the [`fc_manifest::Manifest`] and the embedded-
///    component bag from that description.
/// 3. Apply `--issued-at`, if supplied.
/// 4. Load the signing key from `--signer` according to `--algorithm`.
/// 5. Call [`fc_issuer::issue`] to assemble the envelope bytes.
/// 6. Write the bytes to `--output`.
pub fn run(
    args: &IssueArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    // 1 + 2. Load and parse the JSON manifest into an in-memory Manifest.
    let (mut manifest, bag) = match load_manifest(&args.manifest) {
        Ok(v) => v,
        Err(IssueError::Framing(msg)) => {
            let _ = writeln!(stderr, "fc issue: {msg}");
            return ExitCode::Framing;
        }
        Err(IssueError::Config(msg)) => {
            let _ = writeln!(stderr, "fc issue: {msg}");
            return ExitCode::Config;
        }
        Err(IssueError::IssueOutput(msg)) => {
            let _ = writeln!(stderr, "fc issue: {msg}");
            return ExitCode::IssueOutput;
        }
    };

    // 3. Apply --issued-at when set. It's an explicit override; a
    //    JSON manifest that also supplies `issued` loses.
    if let Some(ts) = args.issued_at {
        manifest.issued = ts;
    }

    // 4. Load the signing key from --signer. The dispatch is one
    //    step out of `run` so the top-level function stays a flat
    //    six-step outline.
    let signer = match load_signer(args.algorithm, &args.signer, manifest.issuer.clone()) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "fc issue: signer: {e}");
            return ExitCode::Config;
        }
    };

    // 5. Assemble the envelope through fc_issuer.
    let bytes = match fc_issuer::issue(&manifest, &bag, signer.as_ref()) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(stderr, "fc issue: assemble: {e}");
            return exit_code_for_issuer(&e);
        }
    };

    // 6. Write the bytes out. This is a distinct exit code so an
    //    operator can wire disk-full / permission errors to a
    //    dedicated retry path.
    if let Err(e) = std::fs::write(&args.output, &bytes) {
        let _ = writeln!(
            stderr,
            "fc issue: writing output {}: {e}",
            args.output.display(),
        );
        return ExitCode::IssueOutput;
    }

    let _ = writeln!(
        stdout,
        "fc issue: wrote {} bytes to {}",
        bytes.len(),
        args.output.display(),
    );
    ExitCode::Allow
}

/// Read and decode the JSON manifest description at `path`.
///
/// Returns the [`Manifest`] plus the embedded-component bag ready to
/// hand to [`fc_issuer::issue`]. A missing required field is surfaced
/// as [`IssueError::Framing`] with a diagnostic naming the field.
fn load_manifest(
    path: &Path,
) -> Result<(Manifest, BTreeMap<[u8; 32], Vec<u8>>), IssueError> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        IssueError::Framing(format!(
            "reading manifest {}: {e}",
            path.display()
        ))
    })?;
    let json: JsonManifest = serde_json::from_str(&text)
        .map_err(|e| IssueError::Framing(format!("parsing manifest JSON: {e}")))?;
    json.into_manifest()
}

// ─── Signer loading ─────────────────────────────────────────────────
//
// The load path is intentionally narrow: read raw bytes from the
// `--signer` argument (inline hex or a file), then dispatch to a
// per-algorithm parser that decides whether those bytes are PKCS#8
// DER, a raw scalar, or an Ed25519 seed. Every downstream failure
// funnels through [`SignerLoadError`] so `run` can report a stable
// exit code without knowing which algorithm was in play.

/// Dispatch to the algorithm-specific loader. The signer is returned
/// as a [`Box<dyn Signer>`] so [`fc_issuer::issue`] can drive it
/// polymorphically.
fn load_signer(
    alg: SignerAlgorithm,
    signer_arg: &str,
    principal: Principal,
) -> Result<Box<dyn Signer>, SignerLoadError> {
    match alg {
        SignerAlgorithm::Eddsa => load_ed25519_signer(signer_arg, principal),
        SignerAlgorithm::Es256 => load_es256_signer(signer_arg, principal),
        SignerAlgorithm::Es384 => load_es384_signer(signer_arg, principal),
        SignerAlgorithm::Ps256 => load_ps256_signer(signer_arg, principal),
    }
}

/// Read the raw bytes the `--signer` argument refers to.
///
/// The disambiguation between "inline hex" and "path" is deterministic:
///
/// 1. If the argument is non-empty, of even length, and every byte is
///    an ASCII hex digit, **and** no file exists at that path, treat
///    it as inline hex.
/// 2. Otherwise, read the path from disk. If the file's bytes decode
///    as UTF-8 whose trimmed form is even-length ASCII hex, hex-decode
///    them; otherwise return the raw bytes verbatim.
///
/// The "does not exist as a file" fallback in step 1 lets a caller
/// name a file whose stem happens to be pure hex (e.g. `abcd`) — the
/// file wins over the hex reading.
fn read_signer_material(signer_arg: &str) -> Result<Vec<u8>, SignerLoadError> {
    let looks_like_hex = !signer_arg.is_empty()
        && signer_arg.len() % 2 == 0
        && signer_arg.bytes().all(|b| b.is_ascii_hexdigit());
    if looks_like_hex && !Path::new(signer_arg).exists() {
        return hex::decode(signer_arg)
            .map_err(|e| SignerLoadError::Hex(e.to_string()));
    }

    let contents = std::fs::read(signer_arg).map_err(|e| SignerLoadError::Io {
        path: signer_arg.to_string(),
        source: e,
    })?;
    if let Ok(text) = std::str::from_utf8(&contents) {
        let trimmed = text.trim();
        if !trimmed.is_empty()
            && trimmed.len() % 2 == 0
            && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return hex::decode(trimmed)
                .map_err(|e| SignerLoadError::Hex(e.to_string()));
        }
    }
    Ok(contents)
}

/// Legacy Ed25519 loader. Preserves the wave-10 behaviour: 64-char
/// inline hex, hex-text file, or raw 32-byte binary file.
///
/// Ed25519 seeds are a *fixed* 32 bytes with no PKCS#8 alternative on
/// the CLI, so we stay with the existing tight-length check rather
/// than routing through [`read_signer_material`]'s hex-with-fallback
/// path. The unit test `load_seed_rejects_63_char_inline` locks the
/// "63-char inline is a path" behaviour that shell scripts already
/// depend on.
fn load_ed25519_signer(
    signer_arg: &str,
    principal: Principal,
) -> Result<Box<dyn Signer>, SignerLoadError> {
    let seed = load_ed25519_seed(signer_arg)?;
    Ok(Box::new(Ed25519Signer::from_seed(seed, principal)))
}

/// The exact byte-for-byte decoder used by [`load_ed25519_signer`],
/// factored out so the unit tests below can drive it without wiring a
/// full [`Signer`] trait object.
fn load_ed25519_seed(signer_arg: &str) -> Result<[u8; ED25519_SEED_LEN], SignerLoadError> {
    // 1. Inline hex on the command line? 64 chars is exact; anything
    //    else has to be a path (which may itself be shorter but hex-
    //    decodes cleanly). Rejecting non-64-char inline strings is
    //    the friendly behaviour: the user asked for a seed on the
    //    command line, and a truncated hex string is almost certainly
    //    a typo.
    if signer_arg.len() == 64 && signer_arg.bytes().all(|b| b.is_ascii_hexdigit()) {
        return decode_hex_seed(signer_arg);
    }

    // 2. Otherwise a filesystem path.
    let contents = std::fs::read(signer_arg).map_err(|e| SignerLoadError::Io {
        path: signer_arg.to_string(),
        source: e,
    })?;
    // First try trimmed-hex.
    let trimmed = std::str::from_utf8(&contents)
        .map(|s| s.trim())
        .unwrap_or("");
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return decode_hex_seed(trimmed);
    }
    // Fall back to raw 32-byte binary.
    if contents.len() == ED25519_SEED_LEN {
        let mut out = [0u8; ED25519_SEED_LEN];
        out.copy_from_slice(&contents);
        return Ok(out);
    }
    Err(SignerLoadError::BadLength(contents.len()))
}

fn decode_hex_seed(text: &str) -> Result<[u8; ED25519_SEED_LEN], SignerLoadError> {
    let raw = hex::decode(text).map_err(|e| SignerLoadError::Hex(e.to_string()))?;
    if raw.len() != ED25519_SEED_LEN {
        return Err(SignerLoadError::BadLength(raw.len()));
    }
    let mut out = [0u8; ED25519_SEED_LEN];
    out.copy_from_slice(&raw);
    Ok(out)
}

/// ES256 loader. Accepts either a PKCS#8 DER-encoded P-256 private
/// key or a 32-byte raw scalar, in either the inline or the file
/// shape.
///
/// The PKCS#8 branch is tried first because it is the canonical form
/// most external tooling (openssl, OpenSSH) emits. Only if the bytes
/// fail the PKCS#8 parse *and* their length matches
/// [`P256_SCALAR_LEN`] do we fall through to the raw-scalar path.
fn load_es256_signer(
    signer_arg: &str,
    principal: Principal,
) -> Result<Box<dyn Signer>, SignerLoadError> {
    use p256::pkcs8::DecodePrivateKey;
    let bytes = read_signer_material(signer_arg)?;

    // Try PKCS#8 DER first.
    if let Ok(secret) = p256::SecretKey::from_pkcs8_der(&bytes) {
        let scalar_bytes = secret.to_bytes();
        let mut arr = [0u8; P256_SCALAR_LEN];
        arr.copy_from_slice(&scalar_bytes);
        return Es256Signer::from_scalar(arr, principal)
            .map(|s| Box::new(s) as Box<dyn Signer>)
            .map_err(|e| SignerLoadError::BadKey {
                alg: SignerAlgorithm::Es256,
                detail: e.to_string(),
            });
    }

    // Fall back to raw big-endian scalar.
    if bytes.len() == P256_SCALAR_LEN {
        let mut arr = [0u8; P256_SCALAR_LEN];
        arr.copy_from_slice(&bytes);
        return Es256Signer::from_scalar(arr, principal)
            .map(|s| Box::new(s) as Box<dyn Signer>)
            .map_err(|e| SignerLoadError::BadKey {
                alg: SignerAlgorithm::Es256,
                detail: e.to_string(),
            });
    }

    Err(SignerLoadError::BadKey {
        alg: SignerAlgorithm::Es256,
        detail: format!(
            "expected PKCS#8 DER P-256 private key or {P256_SCALAR_LEN}-byte raw scalar; got {} bytes that matched neither",
            bytes.len(),
        ),
    })
}

/// ES384 loader. Same shape as [`load_es256_signer`] but for P-384
/// (48-byte scalar).
fn load_es384_signer(
    signer_arg: &str,
    principal: Principal,
) -> Result<Box<dyn Signer>, SignerLoadError> {
    use p384::pkcs8::DecodePrivateKey;
    let bytes = read_signer_material(signer_arg)?;

    if let Ok(secret) = p384::SecretKey::from_pkcs8_der(&bytes) {
        let scalar_bytes = secret.to_bytes();
        let mut arr = [0u8; P384_SCALAR_LEN];
        arr.copy_from_slice(&scalar_bytes);
        return Es384Signer::from_scalar(arr, principal)
            .map(|s| Box::new(s) as Box<dyn Signer>)
            .map_err(|e| SignerLoadError::BadKey {
                alg: SignerAlgorithm::Es384,
                detail: e.to_string(),
            });
    }

    if bytes.len() == P384_SCALAR_LEN {
        let mut arr = [0u8; P384_SCALAR_LEN];
        arr.copy_from_slice(&bytes);
        return Es384Signer::from_scalar(arr, principal)
            .map(|s| Box::new(s) as Box<dyn Signer>)
            .map_err(|e| SignerLoadError::BadKey {
                alg: SignerAlgorithm::Es384,
                detail: e.to_string(),
            });
    }

    Err(SignerLoadError::BadKey {
        alg: SignerAlgorithm::Es384,
        detail: format!(
            "expected PKCS#8 DER P-384 private key or {P384_SCALAR_LEN}-byte raw scalar; got {} bytes that matched neither",
            bytes.len(),
        ),
    })
}

/// PS256 loader. Accepts only a PKCS#8 DER-encoded RSA private key.
///
/// The modulus width must be at least [`RSA_MIN_MODULUS_BITS`] bits;
/// weaker keys are refused up-front so an operator cannot silently
/// mint envelopes below FC-0006's minimum. The parsed
/// `rsa::RsaPrivateKey` is re-encoded to PKCS#1 DER (a round-trip via
/// `rsa::pkcs1::EncodeRsaPrivateKey`) so we can reuse the existing
/// [`RsaPssSigner::from_pkcs1_der`] constructor without duplicating
/// the width-inference logic.
fn load_ps256_signer(
    signer_arg: &str,
    principal: Principal,
) -> Result<Box<dyn Signer>, SignerLoadError> {
    use rsa::pkcs1::EncodeRsaPrivateKey;
    use rsa::pkcs8::DecodePrivateKey;
    use rsa::traits::PublicKeyParts;

    let bytes = read_signer_material(signer_arg)?;
    let key = rsa::RsaPrivateKey::from_pkcs8_der(&bytes).map_err(|e| {
        SignerLoadError::BadKey {
            alg: SignerAlgorithm::Ps256,
            detail: format!("PKCS#8 DER decode: {e}"),
        }
    })?;

    let bits = key.n().bits();
    if bits < RSA_MIN_MODULUS_BITS {
        return Err(SignerLoadError::WeakKey {
            alg: SignerAlgorithm::Ps256,
            actual_bits: bits,
            minimum_bits: RSA_MIN_MODULUS_BITS,
        });
    }

    // Route through PKCS#1 DER so RsaPssSigner's existing width
    // inference does the heavy lifting; the double encode-decode
    // cost is dwarfed by the actual RSA signing operation.
    let pkcs1_der = key.to_pkcs1_der().map_err(|e| SignerLoadError::BadKey {
        alg: SignerAlgorithm::Ps256,
        detail: format!("PKCS#1 re-encode: {e}"),
    })?;
    RsaPssSigner::from_pkcs1_der(pkcs1_der.as_bytes(), principal, Vec::new())
        .map(|s| Box::new(s) as Box<dyn Signer>)
        .map_err(|e| SignerLoadError::BadKey {
            alg: SignerAlgorithm::Ps256,
            detail: e.to_string(),
        })
}

/// Error surface for the per-algorithm signer loaders. Kept separate
/// from [`IssueError`] so the caller can print a signer-specific
/// prefix on stderr.
#[derive(Debug, Error)]
enum SignerLoadError {
    #[error("could not read key file {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("hex decode: {0}")]
    Hex(String),
    #[error(
        "expected {ED25519_SEED_LEN} bytes of Ed25519 seed material, got {0}"
    )]
    BadLength(usize),
    #[error(
        "{alg} private key parse failed: {detail}",
        alg = alg.canonical_name(),
    )]
    BadKey {
        alg: SignerAlgorithm,
        detail: String,
    },
    #[error(
        "{alg} modulus width {actual_bits} bits is below the FC-0006 minimum of {minimum_bits} bits",
        alg = alg.canonical_name(),
    )]
    WeakKey {
        alg: SignerAlgorithm,
        actual_bits: usize,
        minimum_bits: usize,
    },
}

/// Bridge an [`IssuerError`] into the corresponding CLI exit code.
///
/// Every error the issuer surfaces is either a manifest / bag /
/// signer failure (all Framing), or a signer backend failure (also
/// Framing — the seed decoded cleanly, so any downstream signing
/// failure is a schema-shape issue).
fn exit_code_for_issuer(_err: &IssuerError) -> ExitCode {
    ExitCode::Framing
}

/// Internal error surface for the load-manifest → manifest+bag path.
///
/// Every variant is projected onto exactly one [`ExitCode`] by the
/// top-level `run` dispatcher. Only [`IssueError::Framing`] fires
/// today; [`IssueError::Config`] and [`IssueError::IssueOutput`] exist
/// so future validation stages can route those categories through the
/// same helper without an ABI-shaped break.
#[derive(Debug, Error)]
#[allow(dead_code)]
enum IssueError {
    #[error("{0}")]
    Framing(String),
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    IssueOutput(String),
}

// ─── JSON schema ────────────────────────────────────────────────────

/// Top-level JSON manifest description consumed by `fc issue`.
///
/// `#[serde(deny_unknown_fields)]` keeps typos loud: an operator who
/// writes `attribute` for `attributes` gets a hard error rather than a
/// silently-empty metadata bag.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonManifest {
    issuer: JsonPrincipal,
    #[serde(default)]
    issued: Option<i64>,
    #[serde(default)]
    expires: Option<i64>,
    #[serde(default)]
    attributes: Vec<JsonAttribute>,
    #[serde(default)]
    components: Vec<JsonComponent>,
    #[serde(default)]
    delegation: Option<JsonDelegation>,
    #[serde(default)]
    constraints: Vec<JsonConstraint>,
}

impl JsonManifest {
    fn into_manifest(
        self,
    ) -> Result<(Manifest, BTreeMap<[u8; 32], Vec<u8>>), IssueError> {
        // The Manifest struct requires `issued`; if the JSON omits it
        // AND the caller did not pass --issued-at, we default to
        // wall-clock time. `run` will still overlay --issued-at after
        // we return, so `now` here is the last-resort default.
        let issued = self.issued.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        });

        let issuer = self.issuer.into_principal()?;

        // Reject constraints[] when non-empty — the runtime does not
        // yet consume this field, so silently discarding would let an
        // operator ship a "constrained" cookie that carries no
        // constraint at all.
        if !self.constraints.is_empty() {
            return Err(IssueError::Framing(
                "constraints[] is not yet supported by `fc issue` (leave the array empty for now)"
                    .to_string(),
            ));
        }

        let (components, bag) = build_components(self.components)?;

        let metadata = build_metadata(self.attributes)?;

        let delegation = match self.delegation {
            Some(d) => Some(d.into_record()?),
            None => None,
        };

        let manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer,
            issued,
            not_before: None,
            expires: self.expires,
            nonce: None,
            components,
            graph: None,
            delegation,
            metadata,
        };
        Ok((manifest, bag))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonPrincipal {
    kind: String,
    value: String,
}

impl JsonPrincipal {
    fn into_principal(self) -> Result<Principal, IssueError> {
        Ok(match self.kind.as_str() {
            "did-web" => Principal::DidWeb(self.value),
            "did-key" => Principal::DidKey(self.value),
            "spiffe" => Principal::Spiffe(self.value),
            "opaque" => Principal::Opaque(self.value),
            other => {
                return Err(IssueError::Framing(format!(
                    "unknown issuer.kind `{other}` (expected did-web, did-key, spiffe, or opaque)"
                )))
            }
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonAttribute {
    key: String,
    value: JsonAttrValue,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum JsonAttrValue {
    String { value: String },
    Integer { value: i128 },
    Boolean { value: bool },
    BytesHex { value: String },
    ListString { value: Vec<String> },
}

impl JsonAttrValue {
    fn into_metadata(self) -> Result<MetadataValue, IssueError> {
        Ok(match self {
            JsonAttrValue::String { value } => MetadataValue::Text(value),
            JsonAttrValue::Integer { value } => MetadataValue::Int(value),
            JsonAttrValue::Boolean { value } => MetadataValue::Bool(value),
            JsonAttrValue::BytesHex { value } => {
                let bytes = hex::decode(&value).map_err(|e| {
                    IssueError::Framing(format!(
                        "attribute value bytes-hex decode: {e}"
                    ))
                })?;
                MetadataValue::Bytes(bytes)
            }
            JsonAttrValue::ListString { value } => MetadataValue::Array(
                value.into_iter().map(MetadataValue::Text).collect(),
            ),
        })
    }
}

fn build_metadata(
    attrs: Vec<JsonAttribute>,
) -> Result<BTreeMap<String, MetadataValue>, IssueError> {
    let mut out: BTreeMap<String, MetadataValue> = BTreeMap::new();
    for attr in attrs {
        if out.contains_key(&attr.key) {
            return Err(IssueError::Framing(format!(
                "duplicate attribute key `{}`",
                attr.key,
            )));
        }
        out.insert(attr.key, attr.value.into_metadata()?);
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonComponent {
    id: String,
    role: String,
    source: JsonComponentSource,
    /// Component name for logs / graphs. Required by
    /// [`ComponentDecl`], so the CLI enforces it — omitting `name`
    /// surfaces as a Framing error via serde.
    name: String,
    #[serde(default)]
    imports: Vec<String>,
    #[serde(default)]
    provides: Vec<String>,
    #[serde(default)]
    consumes: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum JsonComponentSource {
    InlineHex {
        data: String,
    },
    Oci {
        #[serde(rename = "ref")]
        reference: String,
    },
}

fn build_components(
    components: Vec<JsonComponent>,
) -> Result<(Vec<ComponentDecl>, BTreeMap<[u8; 32], Vec<u8>>), IssueError> {
    let mut decls = Vec::with_capacity(components.len());
    let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    for comp in components {
        let id = decode_hex_id(&comp.id, "components[].id")?;
        let role = match comp.role.as_str() {
            "verify" => ComponentRole::Verify,
            "produce" => ComponentRole::Produce,
            "explain" => ComponentRole::Explain,
            "delegate" => ComponentRole::Delegate,
            "authorize" => ComponentRole::Authorize,
            other => {
                return Err(IssueError::Framing(format!(
                    "unknown components[].role `{other}`"
                )))
            }
        };
        let source = match comp.source {
            JsonComponentSource::InlineHex { data } => {
                let raw = hex::decode(&data).map_err(|e| {
                    IssueError::Framing(format!(
                        "components[].source.data hex decode: {e}"
                    ))
                })?;
                bag.insert(id, raw);
                ComponentSource::Embedded
            }
            JsonComponentSource::Oci { reference } => {
                ComponentSource::Oci(reference)
            }
        };
        decls.push(ComponentDecl {
            id,
            name: comp.name,
            role,
            source,
            imports: comp.imports,
            provides: comp.provides,
            consumes: comp.consumes,
            config: BTreeMap::new(),
        });
    }
    Ok((decls, bag))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonDelegation {
    parent: String,
    #[serde(default)]
    depth: Option<u32>,
}

impl JsonDelegation {
    fn into_record(self) -> Result<DelegationRecord, IssueError> {
        let parent = decode_hex_id(&self.parent, "delegation.parent")?;
        Ok(DelegationRecord {
            parent,
            via: Vec::new(),
            depth: self.depth.map(|d| d as u64),
        })
    }
}

/// Currently unused — `constraints[]` is accepted in JSON for
/// forward-compatibility but rejected if non-empty.
#[derive(Debug, Deserialize)]
struct JsonConstraint {
    #[allow(dead_code)]
    interface: String,
}

fn decode_hex_id(hex_str: &str, field: &'static str) -> Result<[u8; 32], IssueError> {
    let raw = hex::decode(hex_str).map_err(|e| {
        IssueError::Framing(format!("{field} hex decode: {e}"))
    })?;
    if raw.len() != COMPONENT_ID_LEN {
        return Err(IssueError::Framing(format!(
            "{field} must be {COMPONENT_ID_LEN} bytes ({} hex chars), got {} bytes",
            COMPONENT_ID_LEN * 2,
            raw.len(),
        )));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&raw);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_hex_seed_accepts_64_chars() {
        let s = "0".repeat(64);
        let seed = decode_hex_seed(&s).expect("decode");
        assert_eq!(seed, [0u8; 32]);
    }

    #[test]
    fn decode_hex_seed_rejects_wrong_length() {
        let s = "aa".repeat(31);
        let err = decode_hex_seed(&s).unwrap_err();
        assert!(matches!(err, SignerLoadError::BadLength(31)));
    }

    #[test]
    fn load_ed25519_seed_accepts_inline_64_char_hex() {
        let hex = "01".repeat(32);
        let seed = load_ed25519_seed(&hex).expect("load");
        assert_eq!(seed, [0x01; 32]);
    }

    #[test]
    fn load_ed25519_seed_rejects_63_char_inline() {
        // 63 chars is neither 64 (inline hex) nor a valid path in the
        // fs, so we should surface an I/O error and NOT a hex error —
        // the load path treats non-64-char values as paths.
        let hex = "0".repeat(63);
        let err = load_ed25519_seed(&hex).unwrap_err();
        assert!(
            matches!(err, SignerLoadError::Io { .. }),
            "expected Io error for 63-char input, got {err:?}",
        );
    }

    #[test]
    fn issuer_kind_projection_covers_all_principals() {
        let cases = [
            ("did-web", "a.example.com"),
            ("did-key", "z6MkExample"),
            ("spiffe", "spiffe://example.com/x"),
            ("opaque", "legacy"),
        ];
        for (kind, value) in cases {
            let p = JsonPrincipal {
                kind: kind.to_string(),
                value: value.to_string(),
            }
            .into_principal()
            .expect("valid kind");
            let (returned_kind, returned_value) = match p {
                Principal::DidWeb(v) => ("did-web", v),
                Principal::DidKey(v) => ("did-key", v),
                Principal::Spiffe(v) => ("spiffe", v),
                Principal::Opaque(v) => ("opaque", v),
            };
            assert_eq!(returned_kind, kind);
            assert_eq!(returned_value, value);
        }
    }

    #[test]
    fn attr_value_projection_covers_all_kinds() {
        assert!(matches!(
            JsonAttrValue::String {
                value: "hi".into()
            }
            .into_metadata()
            .unwrap(),
            MetadataValue::Text(_),
        ));
        assert!(matches!(
            JsonAttrValue::Integer { value: -7 }.into_metadata().unwrap(),
            MetadataValue::Int(-7),
        ));
        assert!(matches!(
            JsonAttrValue::Boolean { value: true }.into_metadata().unwrap(),
            MetadataValue::Bool(true),
        ));
        assert!(matches!(
            JsonAttrValue::BytesHex {
                value: "deadbeef".into(),
            }
            .into_metadata()
            .unwrap(),
            MetadataValue::Bytes(_),
        ));
        assert!(matches!(
            JsonAttrValue::ListString {
                value: vec!["a".into(), "b".into()],
            }
            .into_metadata()
            .unwrap(),
            MetadataValue::Array(_),
        ));
    }

    #[test]
    fn build_metadata_rejects_duplicate_keys() {
        let attrs = vec![
            JsonAttribute {
                key: "k".into(),
                value: JsonAttrValue::String { value: "a".into() },
            },
            JsonAttribute {
                key: "k".into(),
                value: JsonAttrValue::String { value: "b".into() },
            },
        ];
        let err = build_metadata(attrs).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref m) if m.contains("duplicate")),
            "expected duplicate-key framing error, got {err:?}",
        );
    }

    #[test]
    fn constraints_non_empty_is_rejected() {
        let m = JsonManifest {
            issuer: JsonPrincipal {
                kind: "did-web".into(),
                value: "auth.example.com".into(),
            },
            issued: Some(0),
            expires: None,
            attributes: vec![],
            components: vec![],
            delegation: None,
            constraints: vec![JsonConstraint {
                interface: "fortunecookie:core/verify".into(),
            }],
        };
        let err = m.into_manifest().unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("constraints")),
            "expected constraints-related framing error, got {err:?}",
        );
    }

    #[test]
    fn inline_hex_component_populates_bag() {
        let comp = JsonComponent {
            id: hex::encode(fc_artifact::component_id(b"hello")),
            role: "verify".into(),
            source: JsonComponentSource::InlineHex {
                data: hex::encode(b"hello"),
            },
            name: "greeter".into(),
            imports: vec![],
            provides: vec![],
            consumes: vec![],
        };
        let (decls, bag) = build_components(vec![comp]).expect("build");
        assert_eq!(decls.len(), 1);
        assert_eq!(bag.len(), 1);
        // The bag key is the SHA-256 of the inline bytes.
        let (k, v) = bag.into_iter().next().unwrap();
        assert_eq!(v, b"hello".to_vec());
        assert_eq!(k, fc_artifact::component_id(b"hello"));
    }

    #[test]
    fn missing_issuer_field_projects_to_framing() {
        // serde surfaces the missing field; we want that path to
        // route through IssueError::Framing rather than panic.
        let json = "{}";
        let err = serde_json::from_str::<JsonManifest>(json).unwrap_err();
        // Just confirm the JSON parse fails — the run path already
        // wraps this into IssueError::Framing (see load_manifest).
        assert!(err.to_string().to_lowercase().contains("issuer"));
    }

    #[test]
    fn read_signer_material_prefers_inline_hex() {
        // A 64-char inline hex value does not exist as a file on
        // disk, so the reader hex-decodes it inline.
        let hex = "aa".repeat(32);
        let raw = read_signer_material(&hex).expect("inline hex");
        assert_eq!(raw, vec![0xaa; 32]);
    }

    #[test]
    fn read_signer_material_falls_back_to_file() {
        // A path that is not entirely hex-chars falls through to the
        // filesystem read. Missing files surface as `Io`.
        let missing = "./this-file-really-should-not-exist-42.der";
        let err = read_signer_material(missing).unwrap_err();
        assert!(matches!(err, SignerLoadError::Io { .. }), "got {err:?}");
    }
}
