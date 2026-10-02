//! `ensure_valid_token` — owns the whole refresh lifecycle.
//!
//! Caller contract:
//!
//! ```text
//! load credential
//!     ↓
//! access token still valid? ──→ return
//!     ↓ no
//! refresh token exists?
//!     ↓ yes
//! refresh at token endpoint
//!     ├── success → merge rotation → persist atomically → return
//!     └── terminal auth failure → ReLoginRequired
//! ```
//!
//! Rotation correctness (sealed design invariant):
//!
//! - If the AS returned a NEW refresh_token, the new one REPLACES
//!   the old.
//! - If the refresh response legitimately omitted a new refresh
//!   token, we RETAIN the previous one. The AS's protocol
//!   semantics permit this (RFC 6749 §6: the AS "MAY issue" a
//!   new refresh token; absence means keep using the old).
//! - The replacement credential is `store.put`-written AFTER the
//!   refresh succeeded. The old credential record is never
//!   deleted — it is overwritten by `put`'s upsert semantics,
//!   which is the atomic replacement the caller sees.

use std::sync::Arc;

use wasmos_tokens::{AccessToken, Clock, CredentialStore, PersistedCredential, SecretString, SystemClock};

use crate::config::{derive_store_key, LoginConfig};
use crate::error::LoginError;
use crate::flow::refresh_at_endpoint;

/// Return a valid [`AccessToken`] for the account identified by
/// `cfg`, refreshing transparently if the stored access token is
/// expired. See module docs for the exact lifecycle.
pub async fn ensure_valid_token(
    cfg: LoginConfig,
    store: Arc<dyn CredentialStore>,
) -> Result<AccessToken, LoginError> {
    ensure_valid_token_with(cfg, store, Arc::new(SystemClock), /*skew_seconds=*/ 30).await
}

/// Clock-injectable variant used by the integration tests.
///
/// Exposed via `wasmos_cli_login::__for_tests::*` only. Marked
/// `#[doc(hidden)]` + reached through the sentinel module name
/// so no production consumer accidentally depends on it.
#[doc(hidden)]
pub async fn ensure_valid_token_with(
    cfg: LoginConfig,
    store: Arc<dyn CredentialStore>,
    clock: Arc<dyn Clock>,
    skew_seconds: u64,
) -> Result<AccessToken, LoginError> {
    ensure_valid_token_inner(cfg, store, clock, skew_seconds, None).await
}

/// Test-only entrypoint that lets the caller supply an explicit
/// token endpoint, skipping OIDC discovery. Used by Campaign IX
/// Slice 1 commit 4's acceptance tests whose mock AS lives on
/// `http://127.0.0.1:<ephemeral>` and therefore cannot be
/// discovered through the real `Issuer::parse(https)` path.
#[doc(hidden)]
pub async fn ensure_valid_token_with_endpoint(
    cfg: LoginConfig,
    store: Arc<dyn CredentialStore>,
    clock: Arc<dyn Clock>,
    skew_seconds: u64,
    token_endpoint: url::Url,
) -> Result<AccessToken, LoginError> {
    ensure_valid_token_inner(cfg, store, clock, skew_seconds, Some(token_endpoint)).await
}

async fn ensure_valid_token_inner(
    cfg: LoginConfig,
    store: Arc<dyn CredentialStore>,
    clock: Arc<dyn Clock>,
    skew_seconds: u64,
    token_endpoint_override: Option<url::Url>,
) -> Result<AccessToken, LoginError> {
    let key = derive_store_key(&cfg);
    let persisted = store
        .get(&key)
        .await?
        .ok_or_else(|| {
            LoginError::ReLoginRequired(format!(
                "no stored credential for client {}@{}",
                cfg.client_id,
                cfg.issuer.as_url()
            ))
        })?;

    let now = clock.now();
    if persisted.expires_at > now.saturating_add(skew_seconds) {
        // Access token still valid — return without touching the
        // network OR the store.
        return Ok(persisted_to_token(&cfg, &persisted));
    }

    // Need refresh. Must have a refresh_token.
    let refresh = persisted
        .refresh_token
        .as_ref()
        .ok_or_else(|| LoginError::ReLoginRequired("no refresh_token available".into()))?;

    // Discover the token endpoint. We only need `token_endpoint`
    // from the discovery document; a future optimisation could
    // cache it in `PersistedCredential`, but the generic/opaque
    // credential shape (§D3) deliberately does not persist it.
    let token_endpoint = match token_endpoint_override {
        Some(url) => url,
        None => {
            let http = wasmos_oidc::ReqwestHttpClient::default();
            let doc = wasmos_oidc::discover(&cfg.issuer, &http)
                .await
                .map_err(|e| LoginError::Discovery(e.to_string()))?;
            doc.token_endpoint
        }
    };

    let (new_token, new_claims) = refresh_at_endpoint(
        &token_endpoint,
        &cfg.client_id,
        refresh.as_str(),
        &persisted.scopes,
        cfg.audience.as_deref(),
        clock.as_ref(),
    )
    .await?;

    // Rotation merge: preserve existing refresh_token when the AS
    // did not issue a new one.
    let merged_refresh: Option<SecretString> = new_token
        .refresh_token
        .clone()
        .or_else(|| persisted.refresh_token.clone());

    let merged_claims = if new_claims.is_null() {
        persisted.id_token_claims.clone()
    } else {
        new_claims
    };

    let replacement = PersistedCredential {
        issuer: persisted.issuer.clone(),
        client_id: persisted.client_id.clone(),
        scopes: new_token.scopes.clone(),
        access_token: new_token.value.clone(),
        token_type: persisted.token_type.clone(),
        expires_at: new_token.expires_at.unwrap_or(0),
        refresh_token: merged_refresh.clone(),
        id_token_claims: merged_claims,
    };

    store.put(&key, &replacement).await?;

    // Build and return the user-visible AccessToken — includes the
    // merged refresh_token so the caller sees the full lifecycle
    // state consistently with what we just persisted.
    Ok(AccessToken {
        value: new_token.value,
        expires_at: new_token.expires_at,
        scopes: new_token.scopes,
        audience: cfg.audience.clone(),
        subject: new_token.subject,
        issuer: new_token.issuer,
        refresh_token: merged_refresh,
    })
}

fn persisted_to_token(cfg: &LoginConfig, p: &PersistedCredential) -> AccessToken {
    AccessToken {
        value: p.access_token.clone(),
        expires_at: Some(p.expires_at),
        scopes: p.scopes.clone(),
        audience: cfg.audience.clone(),
        subject: p
            .id_token_claims
            .get("sub")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        issuer: p
            .id_token_claims
            .get("iss")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        refresh_token: p.refresh_token.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;
    use wasmos_oidc::Issuer;
    use wasmos_tokens::{MemoryStore, StoreKey, TokenType};

    fn cfg() -> LoginConfig {
        LoginConfig {
            issuer: Issuer::parse("https://idp.example").unwrap(),
            client_id: "cli".into(),
            scopes: vec!["openid".into()],
            audience: None,
            redirect_port: 0,
            timeout: Duration::from_secs(10),
        }
    }

    fn sample_persisted(expires_at: u64, with_refresh: bool) -> PersistedCredential {
        PersistedCredential {
            issuer: "https://idp.example".into(),
            client_id: "cli".into(),
            scopes: vec!["openid".into()],
            access_token: SecretString::new("acc"),
            token_type: TokenType::AccessToken,
            expires_at,
            refresh_token: if with_refresh {
                Some(SecretString::new("ref"))
            } else {
                None
            },
            id_token_claims: serde_json::json!({"sub":"alice"}),
        }
    }

    struct FixedClock(Mutex<u64>);
    impl FixedClock {
        fn new(t: u64) -> Self { Self(Mutex::new(t)) }
    }
    impl Clock for FixedClock {
        fn now(&self) -> u64 { *self.0.lock().unwrap() }
    }

    #[tokio::test]
    async fn returns_live_token_when_valid() {
        let store = Arc::new(MemoryStore::new());
        let key = derive_store_key(&cfg());
        store
            .put(&key, &sample_persisted(1_000_000, true))
            .await
            .unwrap();

        // now=100 → expires_at=1_000_000 is well past → return cached.
        let clock = Arc::new(FixedClock::new(100));
        let token = ensure_valid_token_with(cfg(), store, clock, 30).await.unwrap();
        assert_eq!(token.value.as_str(), "acc");
    }

    #[tokio::test]
    async fn returns_relogin_required_when_no_credential_at_all() {
        let store = Arc::new(MemoryStore::new());
        let err = ensure_valid_token_with(cfg(), store, Arc::new(FixedClock::new(0)), 30)
            .await
            .unwrap_err();
        assert!(matches!(err, LoginError::ReLoginRequired(_)), "{err:?}");
    }

    #[tokio::test]
    async fn returns_relogin_required_when_expired_and_no_refresh() {
        let store = Arc::new(MemoryStore::new());
        let key = derive_store_key(&cfg());
        store
            .put(&key, &sample_persisted(100, /*with_refresh=*/ false))
            .await
            .unwrap();
        let clock = Arc::new(FixedClock::new(1_000_000));
        let err = ensure_valid_token_with(cfg(), store, clock, 30)
            .await
            .unwrap_err();
        assert!(matches!(err, LoginError::ReLoginRequired(_)), "{err:?}");
    }

    #[test]
    fn persisted_to_token_lifts_sub_and_scopes() {
        let p = sample_persisted(42, true);
        let t = persisted_to_token(&cfg(), &p);
        assert_eq!(t.subject.as_deref(), Some("alice"));
        assert_eq!(t.scopes, vec!["openid"]);
        assert_eq!(t.value.as_str(), "acc");
        assert_eq!(t.refresh_token.as_ref().map(|s| s.as_str()), Some("ref"));
    }

    // Prevent a stray StoreKey import warning when the compiler
    // decides this scope doesn't need it.
    #[allow(dead_code)]
    fn _keep_storekey_in_scope() -> StoreKey { StoreKey::new("x") }
}
