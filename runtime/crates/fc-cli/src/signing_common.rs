//! Shared signer-loading logic for `fc issue` and `fc delegate`.
//!
//! Both subcommands accept `--signer <hex-or-file>` plus an
//! `--algorithm <alg>` selector, and both dispatch to the same
//! algorithm-specific loader that produces a
//! [`Box<dyn fc_issuer::Signer>`] ready for handoff to
//! [`fc_issuer::issue`] or [`fc_issuer::issue_delegate`].
//!
//! Extracting the loader here keeps the two CLI modules structurally
//! identical: the `--signer` / `--algorithm` handling that landed with
//! wave 10 (`fc issue`) is the same code path wave 11's `fc delegate`
//! exercises, so an operator learning one subcommand's key-material
//! shape learns both.
//!
//! ## Algorithms
//!
//! | `SignerAlgorithm` | Backend                                      | `--signer` accepts                             |
//! |-------------------|----------------------------------------------|------------------------------------------------|
//! | `Eddsa`           | [`fc_signer_software::Ed25519Signer`]        | 32-byte Ed25519 seed (RFC 8032 §5.1.5).        |
//! | `Es256`           | [`fc_signer_software::Es256Signer`]          | PKCS#8 DER P-256 private key, or 32-byte scalar. |
//! | `Es384`           | [`fc_signer_software::Es384Signer`]          | PKCS#8 DER P-384 private key, or 48-byte scalar. |
//! | `Ps256`           | [`fc_signer_software::RsaPssSigner`]         | PKCS#8 DER RSA private key ≥ 3072 bits.        |
//!
//! Each algorithm accepts material in three shapes, disambiguated
//! deterministically by [`read_signer_material`]:
//!
//! 1. **Inline hex on the command line** — the `--signer` argument is
//!    non-empty, even-length, all ASCII hex, AND does not resolve to a
//!    file on disk.
//! 2. **A path to a hex-encoded file** — the file's UTF-8 contents are
//!    trimmed and decoded as hex if the result is even-length ASCII
//!    hex.
//! 3. **A path to a raw-bytes file** — the file's bytes are handed
//!    directly to the per-algorithm parser. Used for the raw Ed25519
//!    seed and raw ECDSA scalar forms.

use std::io::Read;
use std::path::Path;

use fc_issuer::Signer;
use fc_manifest::Principal;
use fc_signer_software::{Ed25519Signer, Es256Signer, Es384Signer, RsaPssSigner};
use thiserror::Error;

use crate::SignerAlgorithm;

/// Upper bound on the number of bytes the CLI will accept from stdin
/// when `--manifest -` is used.
///
/// A manifest is small — every field is either a short string, a
/// tagged JSON value, or a component list bounded by the producer's
/// own graph. 8 MiB is comfortably above every realistic real-world
/// manifest (the largest fixture in the repo weighs in below 64 KiB)
/// while still small enough that a runaway `terraform show -json |
/// fc issue --manifest -` pipeline hits a friendly Framing error
/// rather than exhausting the CLI's address space.
pub(crate) const STDIN_MANIFEST_CAP: usize = 8 * 1024 * 1024;

/// Sentinel value the CLI recognises on `--manifest` to mean "read the
/// JSON payload from stdin". Kept as a bare hyphen — the standard
/// UNIX convention — so `terraform show -json … | fc issue --manifest -`
/// reads naturally at the shell.
pub(crate) const STDIN_SENTINEL: &str = "-";

/// Read the JSON manifest bytes for `--manifest <path-or-dash>`.
///
/// * `path` equal to `-` reads from stdin until EOF. The whole payload
///   is buffered in memory before parsing (manifests are small; there
///   is no need for incremental JSON parsing) and the buffer is capped
///   at [`STDIN_MANIFEST_CAP`] bytes.
/// * Any other `path` is read straight off disk.
///
/// Errors surface through [`ManifestReadError`], which each subcommand
/// projects onto `ExitCode::Framing` (64) with a diagnostic prefixed by
/// the subcommand name.
pub(crate) fn read_manifest_bytes(path: &Path) -> Result<Vec<u8>, ManifestReadError> {
    if path.as_os_str() == STDIN_SENTINEL {
        return read_stdin_capped(&mut std::io::stdin().lock(), STDIN_MANIFEST_CAP);
    }
    std::fs::read(path).map_err(|source| ManifestReadError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Read at most `cap` bytes from `reader`; if `reader` still has bytes
/// after `cap` have been consumed, surface [`ManifestReadError::TooLarge`]
/// so the operator learns why the pipeline was refused.
///
/// Split out from [`read_manifest_bytes`] so the unit tests can drive
/// the cap logic against an in-memory `Cursor` without touching the
/// process's real stdin.
fn read_stdin_capped<R: Read>(
    reader: &mut R,
    cap: usize,
) -> Result<Vec<u8>, ManifestReadError> {
    // Read cap + 1 bytes so we can distinguish "exactly cap" (accept)
    // from "cap plus at least one more byte" (reject). `Read::take`
    // caps the underlying stream; the extra byte pushes past the cap
    // exactly once so we can bail without buffering the whole tail.
    let extended_cap = (cap as u64).saturating_add(1);
    let mut limited = reader.take(extended_cap);
    let mut buf = Vec::with_capacity(std::cmp::min(cap, 64 * 1024));
    limited
        .read_to_end(&mut buf)
        .map_err(|e| ManifestReadError::Stdin(e.to_string()))?;
    if buf.len() > cap {
        return Err(ManifestReadError::TooLarge { cap });
    }
    if buf.is_empty() {
        return Err(ManifestReadError::EmptyStdin);
    }
    Ok(buf)
}

/// Ed25519 seed length per RFC 8032 §5.1.5 (also the length of a
/// 32-byte SHA-256 digest, which is why it comes up twice below).
pub(crate) const ED25519_SEED_LEN: usize = 32;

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

/// Dispatch to the algorithm-specific loader. The signer is returned
/// as a [`Box<dyn Signer>`] so [`fc_issuer::issue`] and
/// [`fc_issuer::issue_delegate`] can drive it polymorphically.
pub(crate) fn load_signer(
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
pub(crate) fn load_ed25519_seed(
    signer_arg: &str,
) -> Result<[u8; ED25519_SEED_LEN], SignerLoadError> {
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

pub(crate) fn decode_hex_seed(
    text: &str,
) -> Result<[u8; ED25519_SEED_LEN], SignerLoadError> {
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

/// Error surface for [`read_manifest_bytes`]. Kept as an enum so each
/// subcommand's error prefix (`fc issue: …` / `fc delegate: …`) can
/// be spliced in with a single `writeln!`. Every variant maps onto
/// [`crate::ExitCode::Framing`] — either the payload never arrived, or
/// it did but was too large / unreadable — so the diagnostic is the
/// only interesting projection.
#[derive(Debug, Error)]
pub(crate) enum ManifestReadError {
    /// Reading `path` off disk failed. `path` is the operator-supplied
    /// value verbatim so the diagnostic points at exactly what they
    /// typed on the command line.
    #[error("reading manifest {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    /// Reading from stdin returned an I/O error before EOF. Rare in
    /// practice — a closed writer surfaces as EOF, not error — but a
    /// broken pipe on the reader half of the `dup2()`d fd can still
    /// arrive here.
    #[error("reading manifest from stdin: {0}")]
    Stdin(String),
    /// The stdin payload exceeded [`STDIN_MANIFEST_CAP`]. The
    /// diagnostic names the cap so an operator can reshape the
    /// pipeline (or file a bug asking for a higher one) without
    /// spelunking through the source.
    #[error(
        "manifest read from stdin exceeded the {cap} byte cap (a manifest is small; pipe a smaller payload or write it to a file and pass --manifest <path>)"
    )]
    TooLarge {
        /// The cap that was exceeded, in bytes.
        cap: usize,
    },
    /// Stdin closed without producing any bytes. Typically indicates a
    /// broken producer or a command like `: | fc issue --manifest -`
    /// where nothing writes to the pipe; the diagnostic points at the
    /// producer half so the operator knows where to look.
    #[error(
        "manifest read from stdin was empty (--manifest - reads the JSON manifest from stdin; check that the producer of the pipe wrote something)"
    )]
    EmptyStdin,
}

/// Error surface for the per-algorithm signer loaders. Kept separate
/// from each subcommand's local error enum so both `fc issue` and `fc
/// delegate` can print a signer-specific prefix on stderr and route
/// the same failure through [`crate::ExitCode::Config`].
#[derive(Debug, Error)]
pub(crate) enum SignerLoadError {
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

    #[test]
    fn read_stdin_capped_accepts_short_payload() {
        let mut src = std::io::Cursor::new(b"{\"issuer\":\"x\"}");
        let buf = read_stdin_capped(&mut src, 1024).expect("short payload accepted");
        assert_eq!(buf, b"{\"issuer\":\"x\"}");
    }

    #[test]
    fn read_stdin_capped_accepts_exactly_cap() {
        // Boundary: exactly `cap` bytes is accepted; the cap describes
        // the largest payload the CLI *keeps*, not the largest one
        // that fits inclusive of the sentinel byte the reader draws
        // past it.
        let cap = 128;
        let payload = vec![b'a'; cap];
        let mut src = std::io::Cursor::new(payload.clone());
        let buf = read_stdin_capped(&mut src, cap).expect("cap-sized payload accepted");
        assert_eq!(buf, payload);
    }

    #[test]
    fn read_stdin_capped_rejects_over_cap() {
        // One byte past the cap: rejected with a TooLarge error whose
        // display carries the cap so the operator learns the limit.
        let cap = 32;
        let payload = vec![b'b'; cap + 1];
        let mut src = std::io::Cursor::new(payload);
        let err = read_stdin_capped(&mut src, cap).unwrap_err();
        match err {
            ManifestReadError::TooLarge { cap: reported } => {
                assert_eq!(reported, cap);
            }
            other => panic!("expected TooLarge, got {other:?}"),
        }
    }

    #[test]
    fn read_stdin_capped_rejects_empty() {
        let mut src = std::io::Cursor::new(Vec::<u8>::new());
        let err = read_stdin_capped(&mut src, 1024).unwrap_err();
        assert!(matches!(err, ManifestReadError::EmptyStdin), "got {err:?}");
        // Diagnostic should mention `stdin` so the operator learns
        // where the missing payload was supposed to come from.
        let msg = err.to_string();
        assert!(msg.contains("stdin"), "expected stdin in message, got: {msg}");
    }

    #[test]
    fn read_manifest_bytes_reads_from_disk() {
        // A concrete path (not `-`) round-trips through the filesystem
        // branch. Uses the process's temp dir so the test is
        // hermetic on any OS.
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "fc-cli-read-manifest-bytes-{}",
            std::process::id(),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("manifest.json");
        std::fs::write(&file, br#"{"issuer":"x"}"#).unwrap();
        let bytes = read_manifest_bytes(&file).expect("disk read succeeds");
        assert_eq!(bytes, br#"{"issuer":"x"}"#.to_vec());
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn read_manifest_bytes_missing_path_is_io_error() {
        let missing = Path::new("./fc-cli-manifest-that-should-not-exist");
        let err = read_manifest_bytes(missing).unwrap_err();
        assert!(matches!(err, ManifestReadError::Io { .. }), "got {err:?}");
    }
}
