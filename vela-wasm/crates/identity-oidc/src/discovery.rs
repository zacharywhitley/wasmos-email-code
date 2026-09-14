//! OIDC discovery — fetch + cache `.well-known/openid-configuration`.
//!
//! Per OIDC Discovery §4, an OP publishes its metadata at
//! `<issuer>/.well-known/openid-configuration`. We only care about the
//! fields Vela's authorization-code + PKCE flow actually uses:
//! `authorization_endpoint`, `token_endpoint`, `jwks_uri`,
//! `id_token_signing_alg_values_supported`, and (optionally)
//! `end_session_endpoint` for RP-initiated logout.
//!
//! The metadata is intentionally deserialized permissively — extra
//! fields the OP publishes but we don't use are ignored, and only the
//! four required-in-practice fields are enforced. If an OP is missing
//! one of those, discovery fails at load time (not at the callback,
//! where the error would be much less debuggable).

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::cache::TtlCache;
use crate::error::{OidcError, OidcErrorKind};

/// The subset of OIDC discovery metadata Vela's flow consumes.
///
/// The struct is `#[serde(deny_unknown_fields = false)]`-shaped by
/// default (serde ignores unknown fields silently) so a well-formed
/// OP document from Google / Auth0 / any conforming issuer round-trips
/// even as those OPs add new fields over time.
#[derive(Debug, Clone, Deserialize)]
pub struct DiscoveryDocument {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,

    /// The `alg` values the OP will sign id_tokens with. Empty is
    /// treated as "the OP didn't publish this field" — Vela validates
    /// the id_token's actual `alg` against its own supported set
    /// regardless.
    #[serde(default)]
    pub id_token_signing_alg_values_supported: Vec<String>,

    /// Optional — some OPs publish an `end_session_endpoint` for
    /// RP-initiated logout. Only used when [`crate::OidcConfig::rp_initiated_logout`]
    /// is `true`.
    #[serde(default)]
    pub end_session_endpoint: Option<String>,

    /// PKCE code challenge methods the OP supports. If the OP publishes
    /// this and doesn't include `"S256"`, discovery still succeeds but
    /// the authorize handler logs a warning — every real OP supports
    /// S256 in 2026.
    #[serde(default)]
    pub code_challenge_methods_supported: Vec<String>,
}

/// Async fetcher for discovery documents. Caches by issuer URL with
/// the caller-configured TTL.
#[derive(Debug)]
pub struct DiscoveryFetcher {
    http: reqwest::Client,
    cache: TtlCache<String, DiscoveryDocument>,
}

impl DiscoveryFetcher {
    #[must_use]
    pub fn new(http: reqwest::Client) -> Self {
        Self { http, cache: TtlCache::default() }
    }

    /// Fetch discovery for `issuer_url`, honoring the cache. On cache
    /// miss, fetches `<issuer>/.well-known/openid-configuration` and
    /// stores the result with `ttl`.
    pub async fn fetch(
        &self,
        issuer_url: &str,
        ttl_secs: u64,
    ) -> Result<Arc<DiscoveryDocument>, OidcError> {
        if let Some(hit) = self.cache.get(&issuer_url.to_string()).await {
            return Ok(hit);
        }

        let url = discovery_url(issuer_url);
        let resp = self.http.get(&url).send().await.map_err(|e| {
            OidcError::new(
                OidcErrorKind::Discovery,
                format!("discovery GET {url} failed: {e}"),
            )
        })?;
        if !resp.status().is_success() {
            return Err(OidcError::new(
                OidcErrorKind::Discovery,
                format!("discovery GET {url} returned {}", resp.status()),
            ));
        }
        let doc: DiscoveryDocument = resp.json().await.map_err(|e| {
            OidcError::new(
                OidcErrorKind::Discovery,
                format!("discovery response was not valid JSON: {e}"),
            )
        })?;

        // OIDC Discovery §4.3: the `issuer` in the document MUST match
        // the issuer URL used to fetch it. Enforce it — a mismatch is
        // an OP-side misconfiguration or an active MITM.
        if trim_trailing_slash(&doc.issuer) != trim_trailing_slash(issuer_url) {
            return Err(OidcError::new(
                OidcErrorKind::Discovery,
                format!(
                    "discovery document issuer {:?} does not match configured issuer {:?}",
                    doc.issuer, issuer_url
                ),
            ));
        }

        let ttl = if ttl_secs == 0 {
            Duration::from_millis(1)
        } else {
            Duration::from_secs(ttl_secs)
        };
        Ok(self.cache.insert(issuer_url.to_string(), doc, ttl).await)
    }
}

/// Build the canonical discovery URL for `issuer_url`. Handles the
/// trailing-slash edge case OIDC Discovery §4.1 spells out.
#[must_use]
pub fn discovery_url(issuer_url: &str) -> String {
    let base = trim_trailing_slash(issuer_url);
    format!("{base}/.well-known/openid-configuration")
}

fn trim_trailing_slash(s: &str) -> &str {
    s.strip_suffix('/').unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_url_handles_trailing_slash() {
        assert_eq!(
            discovery_url("https://accounts.google.com"),
            "https://accounts.google.com/.well-known/openid-configuration"
        );
        assert_eq!(
            discovery_url("https://accounts.google.com/"),
            "https://accounts.google.com/.well-known/openid-configuration"
        );
    }
}
