//! `LoginConfig`, `LoginOutcome`, and `StoreKey` derivation.
//!
//! `LoginConfig` is the public configuration surface callers hand
//! to both `login()` and `ensure_valid_token()`. `derive_store_key`
//! implements the convention used across both calls so a login +
//! later `ensure_valid_token` with the same config see the same
//! stored credential.
//!
//! The derivation uses only issuer + client_id + sorted scopes
//! (not audience or any flow ephemera). Issuer and client_id
//! together identify the "which IdP am I logged into as which
//! client" account; scopes narrow the credential record because
//! two differently-scoped tokens for the same client are not
//! interchangeable from the AS's perspective.
//!
//! `StoreKey` MUST remain opaque to storage layers. The derivation
//! is a convention above `CredentialStore`, not a part of its
//! contract.

use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use wasmos_oidc::Issuer;
use wasmos_tokens::{AccessToken, StoreKey};

/// Public configuration for a login flow (and the subsequent
/// `ensure_valid_token` calls).
///
/// Deliberately small — anything required for the flow lives here;
/// anything optional lives on [`crate::LoginFlow`].
#[derive(Debug, Clone)]
pub struct LoginConfig {
    /// OIDC issuer URL — discovery is fetched from
    /// `{issuer}/.well-known/openid-configuration`.
    pub issuer: Issuer,

    /// Public OAuth client identifier (confidential clients are
    /// out of scope — a CLI is a public client per RFC 8252).
    pub client_id: String,

    /// Scopes to request.
    pub scopes: Vec<String>,

    /// Audience the returned access token should carry. Resource
    /// Servers (e.g. Cobalt) reject tokens lacking the expected
    /// audience.
    pub audience: Option<String>,

    /// Preferred loopback redirect port. 0 = ephemeral
    /// (recommended; RFC 8252 §7.3 permits dynamic loopback). A
    /// non-zero value requires the AS's registered redirect URI
    /// to use the same port.
    pub redirect_port: u16,

    /// Hard timeout for the whole browser → user consent →
    /// callback dance.
    pub timeout: Duration,
}

/// Successful outcome of a login dance.
///
/// `token` is the freshly-minted [`AccessToken`]. `store_key` is
/// what the caller hands back to `ensure_valid_token` later.
///
/// [`unverified_id_token_claims`] is DELIBERATELY NAMED
/// "unverified" — the field carries the JWT payload decoded
/// WITHOUT signature verification. See the field's own docs for
/// the trust-boundary contract.
///
/// [`unverified_id_token_claims`]: LoginOutcome::unverified_id_token_claims
#[derive(Debug)]
pub struct LoginOutcome {
    /// The minted access token.
    pub token: AccessToken,

    /// JWT payload decoded WITHOUT signature verification.
    ///
    /// **TRUST BOUNDARY (sealed Campaign IX invariant)**: these
    /// claims are UNVERIFIED by this crate. They are suitable
    /// ONLY as display / convenience metadata (e.g. "logged in
    /// as alice@example") in the CLI itself. NO authorization
    /// decision — Cobalt-side, caller-side, or anywhere else —
    /// may depend on these values.
    ///
    /// Signature verification is a Resource Server concern:
    ///
    /// ```text
    /// CLI:    OAuth flow → receives token → stores/presents token
    /// Server: Bearer token → signature verification → iss / aud / time
    ///                      → trusted Principal
    /// ```
    ///
    /// The field is named `unverified_` so misuse requires
    /// typing the word every time.
    pub unverified_id_token_claims: serde_json::Value,

    /// Opaque key for subsequent `ensure_valid_token` calls.
    pub store_key: StoreKey,
}

/// Derive the convention [`StoreKey`] used across `login` /
/// `ensure_valid_token` calls on the same `LoginConfig`.
///
/// Deliberately a free function — the storage layer never learns
/// about this derivation (per the sealed invariant: `StoreKey`
/// stays opaque to backends; the caller owns namespacing).
///
/// ## Assumption worth tracking (per Campaign IX review)
///
/// Current derivation uses `issuer + client_id + sorted scopes`
/// and **deliberately omits `audience`** and the loopback
/// redirect port. The audience omission is correct TODAY because
/// the WasmOS IAM substrate we integrate against treats
/// (issuer, client, scopes) as the credential-identity key —
/// different audiences come from the SAME credential at request
/// time.
///
/// Falsifier (watch for this in Slice 2+): if a provider we
/// integrate with can legitimately mint different credentials
/// for different audiences under otherwise identical (issuer,
/// client, scopes), those credentials WILL collide under this
/// key. The fix is additive — fold audience into the key — but
/// requires a well-defined migration since the key is also the
/// keychain-entry identifier. Flag this and change deliberately,
/// not speculatively.
pub fn derive_store_key(cfg: &LoginConfig) -> StoreKey {
    // Sort scopes to make the key invariant to call-site ordering.
    let mut scopes = cfg.scopes.clone();
    scopes.sort();

    // Compose a stable string from (issuer, client_id, scopes).
    // Base64-url the whole thing so the on-wire key is short, safe
    // in any secret-store identifier field, and still deterministic.
    let payload = format!(
        "wasmos-cli-login\x1f{}\x1f{}\x1f{}",
        cfg.issuer.as_url(),
        cfg.client_id,
        scopes.join(" "),
    );

    StoreKey::new(URL_SAFE_NO_PAD.encode(payload.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(scopes: &[&str]) -> LoginConfig {
        LoginConfig {
            issuer: Issuer::parse("https://idp.example").unwrap(),
            client_id: "cli".into(),
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
            audience: None,
            redirect_port: 0,
            timeout: Duration::from_secs(30),
        }
    }

    #[test]
    fn store_key_invariant_to_scope_order() {
        let a = derive_store_key(&cfg(&["openid", "profile", "email"]));
        let b = derive_store_key(&cfg(&["email", "openid", "profile"]));
        assert_eq!(a, b, "scope order must not change the key");
    }

    #[test]
    fn store_key_changes_with_client_id() {
        let a = derive_store_key(&cfg(&["openid"]));
        let mut c2 = cfg(&["openid"]);
        c2.client_id = "other-cli".into();
        let b = derive_store_key(&c2);
        assert_ne!(a, b, "different client_id → different key");
    }

    #[test]
    fn store_key_changes_with_issuer() {
        let a = derive_store_key(&cfg(&["openid"]));
        let mut c2 = cfg(&["openid"]);
        c2.issuer = Issuer::parse("https://other-idp.example").unwrap();
        let b = derive_store_key(&c2);
        assert_ne!(a, b, "different issuer → different key");
    }

    #[test]
    fn store_key_ignores_audience_and_port() {
        let a = derive_store_key(&cfg(&["openid"]));
        let mut c2 = cfg(&["openid"]);
        c2.audience = Some("https://api.example".into());
        c2.redirect_port = 12345;
        let b = derive_store_key(&c2);
        assert_eq!(a, b, "audience + port are flow-time concerns, not identity");
    }
}
