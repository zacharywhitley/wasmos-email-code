//! HMAC-SHA256 stateless tokens.
//!
//! Wire form of a token is a single line: `<base64url(claims)>.
//! <base64url(mac)>`. The `mac` is HMAC-SHA256 over the raw claims
//! bytes with the daemon's secret. The claims themselves are encoded
//! with the same tegmentum-rpc-codec primitives the RPC uses, so a
//! reader that has the codec has no additional format to learn.
//!
//! Statelessness lets the daemon boot without a token registry file.
//! Revocation still needs a small `jti` denylist (in-daemon state,
//! persisted separately), but that lives in `session.rs`, not here —
//! the token module only handles sign / verify.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use hmac::{Hmac, Mac};
use sha2::Sha256;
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
    /// Secret file couldn't be read / created.
    Io(std::io::Error),
    /// Secret file has the wrong length.
    BadSecretLength,
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TokenError::Malformed => write!(f, "token not in `claims.mac` form"),
            TokenError::Base64 => write!(f, "base64 decode failed"),
            TokenError::Codec(e) => write!(f, "claims codec: {e}"),
            TokenError::BadMac => write!(f, "signature mismatch"),
            TokenError::Expired => write!(f, "token expired"),
            TokenError::Io(e) => write!(f, "secret io: {e}"),
            TokenError::BadSecretLength => write!(f, "secret file must be 32 bytes"),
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
/// leaking bit positions of the secret via timing. Optional `now`
/// enables offline tests; production callers should pass the real
/// wall time.
pub fn verify(token: &str, secret: &[u8; 32], now_unix_secs: u64) -> Result<VerifiedToken, TokenError> {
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
    Ok(VerifiedToken { claims })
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
        let v = verify(&token, &secret, 1_500_000_000).unwrap();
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
            verify(&good, &[2u8; 32], 0).unwrap_err(),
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
            verify(&token, &[3u8; 32], 200).unwrap_err(),
            TokenError::Expired,
        ));
    }

    #[test]
    fn malformed_rejected() {
        assert!(matches!(
            verify("no-dot-in-here", &[0u8; 32], 0).unwrap_err(),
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
            verify(&tampered, &[9u8; 32], 0).unwrap_err(),
            TokenError::BadMac | TokenError::Base64 | TokenError::Codec(_),
        ));
    }
}
