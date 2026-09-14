//! [`OidcConfig`] — the caller-supplied configuration for one OP.
//!
//! Multiple OPs can be registered via [`crate::OidcProviderRegistry`];
//! each is keyed by a short [`OidcProviderName`] that shows up in the
//! `/identity/oidc/{provider}/…` route paths.

use std::sync::Arc;

/// Default scopes Vela requests when the caller does not override.
/// `openid` is mandatory per the OIDC spec; `profile` and `email` are
/// the near-universal defaults every reference OP (Google, Auth0) both
/// supports and expects.
pub const DEFAULT_SCOPES: &[&str] = &["openid", "profile", "email"];

/// A short, url-safe key for an OP configuration. Shows up in the
/// public route path (`/identity/oidc/{provider}/authorize`) so this is
/// a caller-facing name — pick something stable.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OidcProviderName(pub Arc<str>);

impl OidcProviderName {
    #[must_use]
    pub fn new(name: impl Into<Arc<str>>) -> Self {
        Self(name.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for OidcProviderName {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for OidcProviderName {
    fn from(s: String) -> Self {
        Self::new(s)
    }
}

/// One OpenID Connect provider's configuration.
///
/// Deliberately narrow: the fields here are the OAuth 2.1
/// authorization-code + PKCE + OIDC discovery baseline. Extended
/// features (RP-initiated logout, request-object signing, dynamic
/// client registration) either ship behind opt-in flags or land in a
/// follow-up. See the crate-level docstring for what's out of scope.
#[derive(Debug, Clone)]
pub struct OidcConfig {
    /// The OP's issuer URL. `.well-known/openid-configuration` is
    /// resolved relative to this per OIDC Discovery §4. Example:
    /// `https://accounts.google.com`.
    pub issuer_url: String,

    /// The OP-issued client identifier.
    pub client_id: String,

    /// The OP-issued client secret. `None` for public clients —
    /// per OAuth 2.1 a public client using PKCE does not present a
    /// client secret at the token endpoint. Confidential clients
    /// (server-side apps registered with a secret) pass `Some(_)`.
    pub client_secret: Option<String>,

    /// The redirect URI the OP redirects the browser back to. MUST
    /// exactly match one of the redirect URIs registered with the OP.
    /// This is the callback route in this crate:
    /// `<origin>/identity/oidc/{provider}/callback`.
    pub redirect_uri: String,

    /// Scopes to request. `openid` is added automatically if the
    /// caller doesn't include it (it's mandatory per the OIDC spec).
    /// Default is [`DEFAULT_SCOPES`].
    pub scopes: Vec<String>,

    /// TTL for the discovered OP metadata. OPs are expected to be
    /// stable; a long TTL (default: 1 hour) keeps discovery traffic
    /// low. Set to `0` to disable caching (useful in tests).
    pub metadata_ttl_secs: u64,

    /// Minimum TTL for JWKS caching. Even if the OP's Cache-Control
    /// says shorter, we clamp up to this to avoid hammering the JWKS
    /// endpoint. Default `300s` (5 minutes).
    pub jwks_min_ttl_secs: u64,

    /// Maximum TTL for JWKS caching. Even if the OP's Cache-Control
    /// says longer, we clamp down to this to catch key rotation.
    /// Default `3600s` (1 hour).
    pub jwks_max_ttl_secs: u64,

    /// Enable OIDC RP-initiated logout: on `POST /logout` also
    /// redirect the browser to the OP's `end_session_endpoint`.
    /// Default `false` — most apps want the local session cleared
    /// without bouncing the user through the OP.
    pub rp_initiated_logout: bool,

    /// Allowed clock skew when validating `exp` / `nbf` on id_tokens.
    /// Default `60s`.
    pub clock_skew_secs: u64,

    /// Optional `hd` parameter (Google Workspace hosted-domain hint).
    /// Not part of the OIDC spec proper but a common enough
    /// convenience that it's exposed here.
    pub hd: Option<String>,

    /// Session TTL applied to sessions minted by this provider. Passed
    /// through to [`wasmos_auth::SessionLayer`] when it mints the
    /// session cookie. Default `86_400` (1 day).
    pub session_ttl_secs: u64,
}

impl OidcConfig {
    /// Build a config with the safe defaults.
    #[must_use]
    pub fn new(
        issuer_url: impl Into<String>,
        client_id: impl Into<String>,
        redirect_uri: impl Into<String>,
    ) -> Self {
        Self {
            issuer_url: issuer_url.into(),
            client_id: client_id.into(),
            client_secret: None,
            redirect_uri: redirect_uri.into(),
            scopes: DEFAULT_SCOPES.iter().map(|s| (*s).to_string()).collect(),
            metadata_ttl_secs: 3600,
            jwks_min_ttl_secs: 300,
            jwks_max_ttl_secs: 3600,
            rp_initiated_logout: false,
            clock_skew_secs: 60,
            hd: None,
            session_ttl_secs: 86_400,
        }
    }

    #[must_use]
    pub fn with_client_secret(mut self, secret: impl Into<String>) -> Self {
        self.client_secret = Some(secret.into());
        self
    }

    #[must_use]
    pub fn with_scopes(mut self, scopes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.scopes = scopes.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_rp_initiated_logout(mut self, enabled: bool) -> Self {
        self.rp_initiated_logout = enabled;
        self
    }

    /// The final scope-string sent to the authorize endpoint — with
    /// `openid` auto-prepended if the caller omitted it.
    #[must_use]
    pub fn effective_scopes(&self) -> Vec<String> {
        let mut out = self.scopes.clone();
        if !out.iter().any(|s| s == "openid") {
            out.insert(0, "openid".into());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openid_is_auto_added() {
        let cfg = OidcConfig::new("https://op.example", "cid", "https://app.example/cb")
            .with_scopes(["profile", "email"]);
        let s = cfg.effective_scopes();
        assert_eq!(s[0], "openid");
        assert!(s.iter().any(|x| x == "profile"));
    }

    #[test]
    fn openid_is_not_duplicated() {
        let cfg = OidcConfig::new("https://op.example", "cid", "https://app.example/cb")
            .with_scopes(["openid", "profile"]);
        let s = cfg.effective_scopes();
        assert_eq!(s.iter().filter(|x| x.as_str() == "openid").count(), 1);
    }
}
