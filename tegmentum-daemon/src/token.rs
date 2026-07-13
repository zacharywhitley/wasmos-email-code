//! HMAC-SHA256 stateless tokens.
//!
//! Wire form of a token is a single line: `<base64url(claims)>.
//! <base64url(mac)>`. The `mac` is HMAC-SHA256 over the raw claims
//! bytes with the daemon's secret. The claims themselves are encoded
//! with the same tegmentum-rpc-codec primitives the RPC uses, so a
//! reader that has the codec has no additional format to learn.
//!
//! Statelessness lets the daemon boot without a token registry file.
//! Revocation still needs a small `jti` denylist (`RevocationList`
//! below, persisted to `$XDG_STATE_HOME/tegmentum/revoked.jti`) —
//! `verify` consults it inline so a revoked jti fails with
//! `TokenError::Revoked` before the daemon ever trusts the claims.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tegmentum_rpc_codec::{CodecError, Reader, Writer};

type HmacSha256 = Hmac<Sha256>;

/// Errors from token sign / verify. Distinct from `CodecError` (which
/// is codec-layer) so callers can respond appropriately: an invalid
/// signature means "reject the client," a decode error is a bug.
#[derive(Debug)]
pub enum TokenError {
    /// Token isn't the expected `claims.mac` shape.
    Malformed,
    /// Base64 payload didn't decode.
    Base64,
    /// Codec couldn't decode the claims after base64.
    Codec(CodecError),
    /// The MAC doesn't match — token was tampered with or issued
    /// under a different key.
    BadMac,
    /// Token's `exp` claim has passed.
    Expired,
    /// Token's `jti` is on the daemon's revocation denylist.
    Revoked,
    /// Secret file couldn't be read / created.
    Io(std::io::Error),
    /// Secret file has the wrong length.
    BadSecretLength,
    /// Revocation-list entry (hex-encoded jti) failed to parse.
    BadRevocationEntry(String),
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TokenError::Malformed => write!(f, "token not in `claims.mac` form"),
            TokenError::Base64 => write!(f, "base64 decode failed"),
            TokenError::Codec(e) => write!(f, "claims codec: {e}"),
            TokenError::BadMac => write!(f, "signature mismatch"),
            TokenError::Expired => write!(f, "token expired"),
            TokenError::Revoked => write!(f, "token revoked"),
            TokenError::Io(e) => write!(f, "secret io: {e}"),
            TokenError::BadSecretLength => write!(f, "secret file must be 32 bytes"),
            TokenError::BadRevocationEntry(line) => {
                write!(f, "malformed revocation entry: {line:?}")
            }
        }
    }
}

impl std::error::Error for TokenError {}

impl From<std::io::Error> for TokenError {
    fn from(e: std::io::Error) -> TokenError {
        TokenError::Io(e)
    }
}

impl From<CodecError> for TokenError {
    fn from(e: CodecError) -> TokenError {
        TokenError::Codec(e)
    }
}

/// Signed-token claims. Every field is verified before being trusted;
/// callers should not read `.session` or `.scopes` on a token they
/// haven't run through `verify`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claims {
    /// Session name. Multiple tokens can share a session; the daemon
    /// keys resources by this string, not by token identity.
    pub session: String,
    /// Bag of scope strings. `admin` unlocks cross-session methods
    /// (0x80+ tags). Others are advisory — the daemon rejects any
    /// method whose required scope isn't present.
    pub scopes: Vec<String>,
    /// Unix seconds when the token stops being valid. `verify` checks
    /// this against the caller-supplied `now`.
    pub exp: u64,
    /// Opaque 16-byte id — the revocation denylist keys off this. A
    /// fresh `jti` per token means revoking one issuance doesn't
    /// affect any other, even for the same session.
    pub jti: [u8; 16],
}

fn write_claims(w: &mut Writer, c: &Claims) {
    w.string(&c.session);
    w.list(&c.scopes, |w, s| w.string(s));
    w.u64(c.exp);
    for b in &c.jti {
        w.u8(*b);
    }
}

fn read_claims(r: &mut Reader<'_>) -> Result<Claims, CodecError> {
    let session = r.string()?;
    let scopes = r.list(|r| r.string())?;
    let exp = r.u64()?;
    let mut jti = [0u8; 16];
    for b in &mut jti {
        *b = r.u8()?;
    }
    Ok(Claims { session, scopes, exp, jti })
}

/// A `Claims` bundle plus its wire-form MAC. Kept together so verify
/// callers see exactly what was on the wire.
#[derive(Debug)]
pub struct VerifiedToken {
    /// The decoded claims. Only touch these AFTER verify succeeded.
    pub claims: Claims,
}

/// Sign a `Claims` bundle with a 32-byte secret. Returns the printable
/// `claims_b64.mac_b64` token string.
pub fn sign(claims: &Claims, secret: &[u8; 32]) -> String {
    let mut w = Writer::new();
    write_claims(&mut w, claims);
    let claims_bytes = w.into_bytes();

    let mut mac = HmacSha256::new_from_slice(secret).expect("hmac key length");
    mac.update(&claims_bytes);
    let tag = mac.finalize().into_bytes();

    let claims_b64 = B64.encode(&claims_bytes);
    let mac_b64 = B64.encode(tag);
    format!("{claims_b64}.{mac_b64}")
}

/// Verify a printable token. Checks the MAC in constant time to avoid
/// leaking bit positions of the secret via timing, and consults
/// `revocation` for a jti-denylist hit. Optional `now` enables offline
/// tests; production callers should pass the real wall time.
///
/// Verification order — expiry before revocation — is deliberate:
/// stale-token telemetry is more useful than "we revoked something
/// that had already expired" telemetry.
pub fn verify(
    token: &str,
    secret: &[u8; 32],
    now_unix_secs: u64,
    revocation: &RevocationList,
) -> Result<VerifiedToken, TokenError> {
    let (claims_b64, mac_b64) = token.split_once('.').ok_or(TokenError::Malformed)?;

    let claims_bytes = B64.decode(claims_b64).map_err(|_| TokenError::Base64)?;
    let provided_mac = B64.decode(mac_b64).map_err(|_| TokenError::Base64)?;

    let mut mac = HmacSha256::new_from_slice(secret).expect("hmac key length");
    mac.update(&claims_bytes);
    // `verify_slice` is constant-time under the hood (subtle-backed).
    mac.verify_slice(&provided_mac).map_err(|_| TokenError::BadMac)?;

    let mut r = Reader::new(&claims_bytes);
    let claims = read_claims(&mut r)?;
    if !r.is_at_end() {
        // Trailing bytes = malformed. Refuse rather than truncating.
        return Err(TokenError::Codec(CodecError::LengthOverflow));
    }
    if claims.exp <= now_unix_secs {
        return Err(TokenError::Expired);
    }
    if revocation.is_revoked(&claims.jti) {
        return Err(TokenError::Revoked);
    }
    Ok(VerifiedToken { claims })
}

/// Decode a token's claims **without** verifying the signature. Used
/// by `tegmentumctl whoami` — the client typically has no access to
/// the daemon's secret file, so the best it can do is display what the
/// token *claims* about itself. Never trust the returned claims for an
/// authorization decision.
pub fn decode_claims_unverified(token: &str) -> Result<Claims, TokenError> {
    let (claims_b64, _mac_b64) = token.split_once('.').ok_or(TokenError::Malformed)?;
    let claims_bytes = B64.decode(claims_b64).map_err(|_| TokenError::Base64)?;
    let mut r = Reader::new(&claims_bytes);
    let claims = read_claims(&mut r)?;
    if !r.is_at_end() {
        return Err(TokenError::Codec(CodecError::LengthOverflow));
    }
    Ok(claims)
}

/// Read (or on first run, generate) the 32-byte daemon secret. The
/// file is chmod 0600 on create; callers should refuse if the mode
/// widens later (not enforced here — surfaced by
/// `read_or_create_secret` returning the existing bytes without
/// checking, on the theory that a user who chmodded their own key is
/// telling the daemon they know what they're doing).
pub fn read_or_create_secret(path: &std::path::Path) -> Result<[u8; 32], TokenError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::read(path) {
        Ok(bytes) => {
            if bytes.len() != 32 {
                return Err(TokenError::BadSecretLength);
            }
            let mut out = [0u8; 32];
            out.copy_from_slice(&bytes);
            Ok(out)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut buf = [0u8; 32];
            getrandom::getrandom(&mut buf).map_err(|_| {
                TokenError::Io(std::io::Error::other("getrandom failed"))
            })?;
            write_secret_file(path, &buf)?;
            Ok(buf)
        }
        Err(e) => Err(TokenError::Io(e)),
    }
}

#[cfg(unix)]
fn write_secret_file(path: &std::path::Path, bytes: &[u8; 32]) -> Result<(), TokenError> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    Ok(())
}

#[cfg(not(unix))]
fn write_secret_file(path: &std::path::Path, bytes: &[u8; 32]) -> Result<(), TokenError> {
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Generate a fresh 16-byte jti. Uses `getrandom` for entropy; if
/// that fails (rare on any modern OS), reports it as an IO error.
pub fn fresh_jti() -> Result<[u8; 16], TokenError> {
    let mut out = [0u8; 16];
    getrandom::getrandom(&mut out)
        .map_err(|_| TokenError::Io(std::io::Error::other("getrandom failed")))?;
    Ok(out)
}

/// Persisted jti denylist. The on-disk file is one hex-encoded 16-byte
/// jti per line — a shape that's greppable and trivially appended to
/// (`OpenOptions::append(true)` gives atomic single-line writes on
/// every POSIX filesystem we care about). A missing file is treated as
/// an empty denylist so a fresh daemon boots without extra ceremony.
///
/// The set is cached in memory to keep `is_revoked` O(1); mutations
/// (`revoke`) write-through to the file so a crash after `Ok(true)`
/// still preserves the ban.
pub struct RevocationList {
    /// Backing file. `None` = purely in-memory (tests, or callers who
    /// don't want durability). When `Some`, `revoke` appends to it.
    path: Option<PathBuf>,
    revoked: Mutex<HashSet<[u8; 16]>>,
}

impl std::fmt::Debug for RevocationList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RevocationList")
            .field("path", &self.path)
            .field("size", &self.revoked.lock().map(|s| s.len()).unwrap_or(0))
            .finish()
    }
}

impl RevocationList {
    /// An in-memory list with no backing file. Used by tests that don't
    /// care about persistence.
    pub fn empty() -> RevocationList {
        RevocationList {
            path: None,
            revoked: Mutex::new(HashSet::new()),
        }
    }

    /// Load from `path`. A missing file yields an empty list bound to
    /// that path so the first `revoke` creates it.
    pub fn load(path: PathBuf) -> Result<RevocationList, TokenError> {
        let mut set = HashSet::new();
        match std::fs::read_to_string(&path) {
            Ok(content) => {
                for line in content.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let jti = parse_jti_hex(trimmed)
                        .ok_or_else(|| TokenError::BadRevocationEntry(trimmed.to_string()))?;
                    set.insert(jti);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(TokenError::Io(e)),
        }
        Ok(RevocationList {
            path: Some(path),
            revoked: Mutex::new(set),
        })
    }

    /// Path of the backing file, if any. Used by tests to reload from
    /// the same location.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// True if `jti` has been revoked. Consulted by `verify` on every
    /// authenticate.
    pub fn is_revoked(&self, jti: &[u8; 16]) -> bool {
        self.revoked
            .lock()
            .expect("revocation list poisoned")
            .contains(jti)
    }

    /// Add `jti` to the denylist. Returns `Ok(true)` if it was newly
    /// added, `Ok(false)` if it was already present (idempotent
    /// no-op — matching the CLI contract of "duplicate revocation is
    /// harmless"). On the `true` path, appends one hex line to the
    /// backing file (creating it if missing) before returning; a crash
    /// between the memory update and the flush is unlikely but would
    /// only cost us the ban of a not-yet-persisted jti — the caller
    /// can re-revoke.
    pub fn revoke(&self, jti: [u8; 16]) -> Result<bool, TokenError> {
        let mut set = self.revoked.lock().expect("revocation list poisoned");
        if !set.insert(jti) {
            return Ok(false);
        }
        // Drop the memory lock before touching disk to keep the critical
        // section short — we've already recorded the ban.
        drop(set);
        if let Some(path) = self.path.as_deref() {
            append_jti_line(path, &jti)?;
        }
        Ok(true)
    }
}

fn append_jti_line(path: &Path, jti: &[u8; 16]) -> Result<(), TokenError> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    let mut line = String::with_capacity(33);
    for b in jti {
        // Manual hex-encode: no `hex` crate dep needed for 16 bytes.
        line.push_str(&format!("{b:02x}"));
    }
    line.push('\n');
    f.write_all(line.as_bytes())?;
    Ok(())
}

/// Parse a 32-hex-char jti. Returns `None` on any malformed input —
/// wrong length, non-hex chars, etc.
pub fn parse_jti_hex(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = [0u8; 16];
    for i in 0..16 {
        let hi = hex_digit(bytes[2 * i])?;
        let lo = hex_digit(bytes[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

/// Hex-encode a 16-byte jti to 32 lowercase chars.
pub fn jti_to_hex(jti: &[u8; 16]) -> String {
    let mut out = String::with_capacity(32);
    for b in jti {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_verify_roundtrip() {
        let secret = [0x42u8; 32];
        let claims = Claims {
            session: "alice".into(),
            scopes: vec!["runtime".into(), "invoke".into()],
            exp: 2_000_000_000,
            jti: [1; 16],
        };
        let token = sign(&claims, &secret);
        let v = verify(&token, &secret, 1_500_000_000, &RevocationList::empty()).unwrap();
        assert_eq!(v.claims, claims);
    }

    #[test]
    fn wrong_secret_fails() {
        let claims = Claims {
            session: "s".into(),
            scopes: vec![],
            exp: 2_000_000_000,
            jti: [0; 16],
        };
        let good = sign(&claims, &[1u8; 32]);
        assert!(matches!(
            verify(&good, &[2u8; 32], 0, &RevocationList::empty()).unwrap_err(),
            TokenError::BadMac,
        ));
    }

    #[test]
    fn expired_fails() {
        let claims = Claims {
            session: "s".into(),
            scopes: vec![],
            exp: 100,
            jti: [0; 16],
        };
        let token = sign(&claims, &[3u8; 32]);
        assert!(matches!(
            verify(&token, &[3u8; 32], 200, &RevocationList::empty()).unwrap_err(),
            TokenError::Expired,
        ));
    }

    #[test]
    fn malformed_rejected() {
        assert!(matches!(
            verify(
                "no-dot-in-here",
                &[0u8; 32],
                0,
                &RevocationList::empty(),
            )
            .unwrap_err(),
            TokenError::Malformed,
        ));
    }

    #[test]
    fn decode_claims_unverified_reads_without_secret() {
        // Sign under one secret, decode with none — verifies the
        // whoami path doesn't accidentally require the signing key.
        let claims = Claims {
            session: "carol".into(),
            scopes: vec!["admin".into()],
            exp: 4_000_000_000,
            jti: [7; 16],
        };
        let token = sign(&claims, &[0x77u8; 32]);
        let decoded = decode_claims_unverified(&token).unwrap();
        assert_eq!(decoded, claims);
    }

    #[test]
    fn decode_claims_unverified_rejects_malformed() {
        assert!(matches!(
            decode_claims_unverified("no-dot").unwrap_err(),
            TokenError::Malformed,
        ));
    }

    #[test]
    fn tampered_claims_fails() {
        let claims = Claims {
            session: "alice".into(),
            scopes: vec![],
            exp: 2_000_000_000,
            jti: [0; 16],
        };
        let token = sign(&claims, &[9u8; 32]);
        // Flip a character in the claims portion.
        let mut chars: Vec<char> = token.chars().collect();
        chars[0] = if chars[0] == 'A' { 'B' } else { 'A' };
        let tampered: String = chars.into_iter().collect();
        assert!(matches!(
            verify(&tampered, &[9u8; 32], 0, &RevocationList::empty()).unwrap_err(),
            TokenError::BadMac | TokenError::Base64 | TokenError::Codec(_),
        ));
    }

    #[test]
    fn revoked_jti_rejected_after_reload() {
        let secret = [0x77u8; 32];
        let claims = Claims {
            session: "alice".into(),
            scopes: vec![],
            exp: 2_000_000_000,
            jti: [0xAB; 16],
        };
        let token = sign(&claims, &secret);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revoked.jti");

        let rev = RevocationList::load(path.clone()).unwrap();
        // Fresh list: token verifies fine.
        verify(&token, &secret, 1_500_000_000, &rev).expect("pre-revoke ok");

        // Revoke, reload from disk, re-verify — should now be Revoked.
        assert!(rev.revoke([0xAB; 16]).unwrap(), "first revoke returns true");
        let rev2 = RevocationList::load(path).unwrap();
        assert!(matches!(
            verify(&token, &secret, 1_500_000_000, &rev2).unwrap_err(),
            TokenError::Revoked,
        ));
    }

    #[test]
    fn revocation_persists_across_daemon_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revoked.jti");
        {
            let rev = RevocationList::load(path.clone()).unwrap();
            rev.revoke([0x11; 16]).unwrap();
            rev.revoke([0x22; 16]).unwrap();
        }
        // Simulate a daemon restart by loading a fresh instance from
        // the same path. Both jtis should still be denied.
        let rev = RevocationList::load(path).unwrap();
        assert!(rev.is_revoked(&[0x11; 16]));
        assert!(rev.is_revoked(&[0x22; 16]));
        assert!(!rev.is_revoked(&[0x33; 16]));
    }

    #[test]
    fn duplicate_revoke_is_noop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revoked.jti");
        let rev = RevocationList::load(path.clone()).unwrap();
        assert!(rev.revoke([0xCC; 16]).unwrap());
        assert!(
            !rev.revoke([0xCC; 16]).unwrap(),
            "second revoke of same jti returns false"
        );
        // File should have exactly one entry.
        let contents = std::fs::read_to_string(&path).unwrap();
        assert_eq!(contents.lines().count(), 1);
    }

    #[test]
    fn hex_roundtrip() {
        let jti = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD,
            0xEE, 0xFF,
        ];
        let s = jti_to_hex(&jti);
        assert_eq!(s, "00112233445566778899aabbccddeeff");
        assert_eq!(parse_jti_hex(&s), Some(jti));
        // Uppercase input also OK.
        assert_eq!(parse_jti_hex("00112233445566778899AABBCCDDEEFF"), Some(jti));
        // Wrong length rejected.
        assert!(parse_jti_hex("00").is_none());
        // Non-hex chars rejected.
        assert!(parse_jti_hex("zz112233445566778899aabbccddeeff").is_none());
    }
}
