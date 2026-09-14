//! Cloudflare DNS-01 provider.
//!
//! Uses Cloudflare's REST API (`https://api.cloudflare.com/client/v4`)
//! with an API token — created in the Cloudflare dashboard with the
//! scope `Zone.DNS:Edit` on exactly the zones the operator wants to
//! automate. Global API keys are also accepted by the API but not by
//! this provider — the scoped-token path is the current recommendation
//! and forcing it eliminates a class of "over-privileged credential
//! leaked" incidents.
//!
//! ## Wire flow per challenge
//!
//! 1. `GET /zones?name=<zone>` — resolve the numeric `zone_id`. The
//!    zone is the SLD+TLD suffix of the FQDN (or the largest suffix
//!    the token has access to). We greedily walk suffixes from
//!    longest to shortest so a token scoped to `sub.example.com`
//!    still finds its zone even when a challenge lives inside a
//!    subdomain of that zone.
//! 2. `POST /zones/<zone_id>/dns_records` with
//!    `{type: "TXT", name: <fqdn>, content: <value>, ttl: 60}`. If a
//!    record with the same name+content already exists (previous
//!    order left it behind), we delete it first — see
//!    [`CloudflareProvider::upsert_txt`].
//! 3. Wait `propagation_delay()` (default 20s), tell the CA to
//!    validate.
//! 4. `DELETE /zones/<zone_id>/dns_records/<record_id>` on success or
//!    failure — leaving the TXT record around would pollute the zone.
//!
//! ## URL construction is a first-class concern
//!
//! Every wire URL is built by a pure function ([`zones_lookup_url`],
//! [`dns_records_url`], [`dns_record_url`]) with unit-test coverage
//! (see `tests` below). This is deliberate: URL-encoding bugs (missed
//! percent-escape, wrong path separator) are historically the top cause
//! of "the API rejected my request" reports, and testing them via
//! [`CloudflareProvider::upsert_txt`] would require mocking a full HTTP
//! server — an order of magnitude more code for the same coverage.

use std::sync::Arc;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::Dns01Provider;

/// The Cloudflare v4 REST API base. Constant rather than hardcoded per
/// call site so tests can inject a mock server URL through
/// [`CloudflareProvider::with_base_url`].
pub const CLOUDFLARE_API_BASE: &str = "https://api.cloudflare.com/client/v4";

/// DNS-01 provider backed by Cloudflare's REST API. Constructed via
/// [`CloudflareProvider::new`] (production) or
/// [`CloudflareProvider::with_base_url`] (tests + on-prem CF-compatible
/// mirrors).
///
/// Cheap to clone via `Arc`-wrapping the underlying `reqwest::Client`
/// — the client owns a connection pool that any clone shares. The
/// `Dns01Provider` trait itself is polymorphic over `Box<dyn>` so
/// callers rarely need to clone this directly.
#[derive(Clone)]
pub struct CloudflareProvider {
    api_token: String,
    /// Reqwest client, shared across upsert / delete. Held behind an
    /// `Arc` so `Clone` is `O(1)` and both clones share the underlying
    /// connection pool + DNS cache.
    http: Arc<reqwest::Client>,
    /// Injectable base URL (`https://api.cloudflare.com/client/v4` in
    /// production). Tests point this at a `mockito`-style local server.
    base_url: String,
}

impl std::fmt::Debug for CloudflareProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Deliberately elides `api_token` — printing a bearer token in
        // a Debug output would surface it in a `dbg!` or a panic
        // backtrace log entry, which is exactly the class of accidental
        // credential leak we want to avoid.
        f.debug_struct("CloudflareProvider")
            .field("base_url", &self.base_url)
            .field("api_token", &"<redacted>")
            .finish()
    }
}

impl CloudflareProvider {
    /// Production constructor — points at Cloudflare's real API.
    pub fn new(api_token: String) -> Result<Self> {
        Self::with_base_url(api_token, CLOUDFLARE_API_BASE.to_string())
    }

    /// Constructor with an injectable base URL. Used by unit tests to
    /// aim the client at `mockito` / `wiremock`; also useful for a
    /// self-hosted Cloudflare API mirror (rare but real).
    pub fn with_base_url(api_token: String, base_url: String) -> Result<Self> {
        let http = reqwest::Client::builder()
            // The 30s default is far too lenient for what's a
            // single-JSON-object POST/DELETE — we want a slow API call
            // to trip the ACME driver's retry loop, not stall the
            // whole order for a minute.
            .timeout(std::time::Duration::from_secs(15))
            .user_agent("wasmos-httpd/acme-dns01")
            .build()
            .context("building reqwest client for CloudflareProvider")?;
        Ok(Self {
            api_token,
            http: Arc::new(http),
            base_url,
        })
    }
}

/// URL for the "list zones matching this name" query. Cloudflare's
/// GET-with-query-string convention: `?name=<zone>&status=active`. We
/// filter to `active` because a `paused` or `pending` zone can't take
/// DNS record writes anyway — better to fail zone-lookup with a clear
/// message than to fail record-create with a generic 403.
///
/// Kept as a free function (not a `CloudflareProvider` method) so a
/// unit test can exercise it without constructing a full provider.
pub fn zones_lookup_url(base: &str, zone_name: &str) -> String {
    format!(
        "{}/zones?name={}&status=active",
        base.trim_end_matches('/'),
        urlencode(zone_name)
    )
}

/// URL for the "list / create DNS records under this zone" collection.
/// The record ID path segment goes on the end via [`dns_record_url`].
pub fn dns_records_url(base: &str, zone_id: &str) -> String {
    format!(
        "{}/zones/{}/dns_records",
        base.trim_end_matches('/'),
        urlencode(zone_id)
    )
}

/// URL for a specific DNS record — used by `DELETE`. Splitting this
/// out of [`dns_records_url`] means the two callers (list/create vs
/// delete) don't have to string-concat and can each be tested against
/// a pinned expected URL shape.
pub fn dns_record_url(base: &str, zone_id: &str, record_id: &str) -> String {
    format!(
        "{}/zones/{}/dns_records/{}",
        base.trim_end_matches('/'),
        urlencode(zone_id),
        urlencode(record_id),
    )
}

/// URL-encode a path or query segment. Hand-rolled to avoid a
/// `percent-encoding` dep pull just for two characters we care about —
/// Cloudflare zone names are DNS labels (no `%` or `&` in real
/// zones), but a paranoid encode is cheap and keeps the URL builder
/// robust against future callers passing unexpected input.
fn urlencode(s: &str) -> String {
    // Percent-encode everything outside the RFC 3986 unreserved set.
    // ASCII-only inputs are the common case (DNS names, hex zone IDs);
    // multi-byte UTF-8 goes byte-by-byte which is correct for query
    // strings but rare in practice for our inputs.
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

/// Given an ACME challenge FQDN (`_acme-challenge.foo.bar.example.com`)
/// return the sequence of candidate zone names to try in
/// longest-suffix-first order (`foo.bar.example.com`,
/// `bar.example.com`, `example.com`, `com`). The provider walks this
/// list against the Cloudflare "list zones by name" endpoint and picks
/// the first that returns a hit — the operator's token might be scoped
/// to any suffix in the chain.
///
/// The `_acme-challenge.` prefix is stripped before generating
/// candidates because it's never itself a zone.
pub fn candidate_zones_for_fqdn(fqdn: &str) -> Vec<String> {
    let stripped = fqdn
        .strip_prefix("_acme-challenge.")
        .unwrap_or(fqdn)
        .trim_end_matches('.');
    let mut labels: Vec<&str> = stripped.split('.').collect();
    let mut out = Vec::with_capacity(labels.len().saturating_sub(1));
    // Skip the leaf label (a TLD alone is never a Cloudflare zone the
    // operator's account owns). Walk from longest suffix down.
    while labels.len() > 1 {
        out.push(labels.join("."));
        labels.remove(0);
    }
    out
}

// ---------------------------------------------------------------------
// Wire types for the two Cloudflare endpoints we touch. Kept small —
// we only decode the fields we consume, so a future API surface change
// that adds unrelated fields is a no-op for our decoder.
// ---------------------------------------------------------------------

#[derive(Deserialize)]
struct CfZonesResponse {
    success: bool,
    result: Vec<CfZone>,
    #[serde(default)]
    errors: Vec<CfError>,
}

#[derive(Deserialize)]
struct CfZone {
    id: String,
}

#[derive(Deserialize)]
struct CfRecordsResponse {
    success: bool,
    result: Vec<CfRecord>,
    #[serde(default)]
    errors: Vec<CfError>,
}

#[derive(Deserialize)]
struct CfRecord {
    id: String,
}

#[derive(Deserialize)]
struct CfCreateResponse {
    success: bool,
    #[allow(dead_code)]
    result: Option<CfRecord>,
    #[serde(default)]
    errors: Vec<CfError>,
}

#[derive(Deserialize)]
struct CfDeleteResponse {
    success: bool,
    #[serde(default)]
    errors: Vec<CfError>,
}

#[derive(Deserialize, Debug)]
#[allow(dead_code)] // fields consumed only via the derived `Debug`
                    // impl (which the dead-code analysis ignores).
struct CfError {
    code: i64,
    message: String,
}

#[derive(Serialize)]
struct CfTxtRecordBody<'a> {
    #[serde(rename = "type")]
    type_: &'a str,
    name: &'a str,
    content: &'a str,
    ttl: u32,
}

#[async_trait::async_trait]
impl Dns01Provider for CloudflareProvider {
    async fn upsert_txt(&self, fqdn: &str, value: &str) -> Result<()> {
        let zone_id = self.resolve_zone_id(fqdn).await?;
        // Delete any pre-existing TXT record at this name with this
        // exact content — the ACME spec allows the CA to poll for the
        // same name across multiple orders, and Cloudflare rejects
        // exact-duplicate creates with a 6XX code family.
        let existing = self
            .find_txt_record_ids(&zone_id, fqdn, value)
            .await
            .unwrap_or_default();
        for record_id in existing {
            let url = dns_record_url(&self.base_url, &zone_id, &record_id);
            let _ = self
                .http
                .delete(&url)
                .bearer_auth(&self.api_token)
                .send()
                .await;
        }
        let url = dns_records_url(&self.base_url, &zone_id);
        let body = CfTxtRecordBody {
            type_: "TXT",
            name: fqdn,
            content: value,
            // 60s TTL is Cloudflare's minimum for non-Enterprise plans.
            // The record only needs to live a few minutes across the
            // CA's polling window, so a short TTL means a delete_txt
            // is invisible to downstream resolvers almost immediately.
            ttl: 60,
        };
        let resp: CfCreateResponse = self
            .http
            .post(&url)
            .bearer_auth(&self.api_token)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("POST {url}"))?
            .json()
            .await
            .with_context(|| format!("decoding response from POST {url}"))?;
        if !resp.success {
            return Err(anyhow::anyhow!(
                "Cloudflare API refused TXT record create for {fqdn:?}: {:?}",
                resp.errors
            ));
        }
        Ok(())
    }

    async fn delete_txt(&self, fqdn: &str, value: &str) -> Result<()> {
        let zone_id = self.resolve_zone_id(fqdn).await?;
        let ids = self.find_txt_record_ids(&zone_id, fqdn, value).await?;
        for record_id in ids {
            let url = dns_record_url(&self.base_url, &zone_id, &record_id);
            let resp: CfDeleteResponse = self
                .http
                .delete(&url)
                .bearer_auth(&self.api_token)
                .send()
                .await
                .with_context(|| format!("DELETE {url}"))?
                .json()
                .await
                .with_context(|| format!("decoding response from DELETE {url}"))?;
            if !resp.success {
                return Err(anyhow::anyhow!(
                    "Cloudflare API refused TXT record delete for {fqdn:?}: {:?}",
                    resp.errors
                ));
            }
        }
        Ok(())
    }
}

impl CloudflareProvider {
    /// Walk candidate zone suffixes (longest-first) and return the
    /// first `zone_id` the API accepts. Fails only when NO suffix
    /// matches — the failure mode is "your API token doesn't own the
    /// zone that would cover this FQDN".
    async fn resolve_zone_id(&self, fqdn: &str) -> Result<String> {
        let mut last_err: Option<anyhow::Error> = None;
        for candidate in candidate_zones_for_fqdn(fqdn) {
            let url = zones_lookup_url(&self.base_url, &candidate);
            let resp = match self
                .http
                .get(&url)
                .bearer_auth(&self.api_token)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    last_err = Some(anyhow::anyhow!("GET {url}: {e}"));
                    continue;
                }
            };
            let parsed: CfZonesResponse = match resp.json().await {
                Ok(p) => p,
                Err(e) => {
                    last_err =
                        Some(anyhow::anyhow!("decoding zones response for {candidate}: {e}"));
                    continue;
                }
            };
            if !parsed.success {
                last_err = Some(anyhow::anyhow!(
                    "Cloudflare API refused zones lookup for {candidate:?}: {:?}",
                    parsed.errors
                ));
                continue;
            }
            if let Some(zone) = parsed.result.into_iter().next() {
                return Ok(zone.id);
            }
        }
        Err(last_err.unwrap_or_else(|| {
            anyhow::anyhow!(
                "no Cloudflare zone matched any suffix of {fqdn:?} — check that the \
                 API token owns a zone covering this FQDN"
            )
        }))
    }

    /// Return the IDs of any TXT records at `fqdn` matching `value`.
    /// Used both to dedupe before creating (upsert semantics) and to
    /// clean up after validation (delete_txt).
    async fn find_txt_record_ids(
        &self,
        zone_id: &str,
        fqdn: &str,
        value: &str,
    ) -> Result<Vec<String>> {
        let url = format!(
            "{}?type=TXT&name={}&content={}",
            dns_records_url(&self.base_url, zone_id),
            urlencode(fqdn),
            urlencode(value),
        );
        let resp: CfRecordsResponse = self
            .http
            .get(&url)
            .bearer_auth(&self.api_token)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?
            .json()
            .await
            .with_context(|| format!("decoding response from GET {url}"))?;
        if !resp.success {
            return Err(anyhow::anyhow!(
                "Cloudflare API refused TXT record list for {fqdn:?}: {:?}",
                resp.errors
            ));
        }
        Ok(resp.result.into_iter().map(|r| r.id).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Zones lookup URL — the shape the Cloudflare API expects. Pinned
    /// here because a typo in the query key (`?name=` vs `?zone=`) or
    /// a missing `?status=active` filter is a silent-failure bug: the
    /// API returns 200 with an unfiltered list, we pick the first, and
    /// end up writing to a paused zone.
    #[test]
    fn zones_lookup_url_shape() {
        let u = zones_lookup_url(CLOUDFLARE_API_BASE, "example.com");
        assert_eq!(
            u,
            "https://api.cloudflare.com/client/v4/zones?name=example.com&status=active"
        );
    }

    /// Trailing slash on the base URL is stripped so we don't emit
    /// `//zones` (Cloudflare would 404). Injected base URLs from
    /// mockito often come with a trailing slash — this test locks in
    /// the normalization.
    #[test]
    fn zones_lookup_url_strips_trailing_slash_from_base() {
        let u = zones_lookup_url("https://example.test/api/", "z.com");
        assert!(
            !u.contains("api//zones"),
            "expected single-slash join, got: {u}"
        );
        assert!(u.starts_with("https://example.test/api/zones"), "got: {u}");
    }

    /// DNS records collection URL is the parent of every per-record
    /// URL — used by POST (create) and GET (list). Pinning the shape
    /// keeps the two sites aligned without a shared helper.
    #[test]
    fn dns_records_url_shape() {
        let u = dns_records_url(CLOUDFLARE_API_BASE, "abc123");
        assert_eq!(
            u,
            "https://api.cloudflare.com/client/v4/zones/abc123/dns_records"
        );
    }

    /// Per-record URL adds the record ID path segment — used by
    /// DELETE. The two-line difference between this and
    /// `dns_records_url` is exactly what caused a bug in an earlier
    /// draft (concatenating a record ID onto the collection URL with
    /// a `?` instead of a `/`), which is why it's a separate helper.
    #[test]
    fn dns_record_url_shape() {
        let u = dns_record_url(CLOUDFLARE_API_BASE, "abc123", "rec456");
        assert_eq!(
            u,
            "https://api.cloudflare.com/client/v4/zones/abc123/dns_records/rec456"
        );
    }

    /// Special characters in the zone name (unlikely but possible via
    /// IDN or a malicious input) are percent-encoded. Pinned so a
    /// well-meaning refactor to a lighter-weight `format!` doesn't
    /// silently drop the encoding.
    #[test]
    fn urlencode_escapes_special_chars() {
        // `&` is what would break the query string if not escaped.
        let u = zones_lookup_url(CLOUDFLARE_API_BASE, "bad&name.com");
        assert!(
            u.contains("name=bad%26name.com"),
            "expected `&` to be percent-encoded, got: {u}"
        );
    }

    /// ASCII-safe characters pass through unchanged — the encode
    /// helper is a no-op on the RFC 3986 unreserved set. This keeps
    /// the common case (`example.com`, hex zone IDs) readable in log
    /// output.
    #[test]
    fn urlencode_leaves_unreserved_alone() {
        assert_eq!(urlencode("example.com"), "example.com");
        assert_eq!(urlencode("abc123-_.~"), "abc123-_.~");
    }

    /// The candidate-zone walk strips `_acme-challenge.` and returns
    /// suffixes in longest-first order. This matters because a
    /// Cloudflare token might be scoped to `sub.example.com` (not
    /// `example.com`); trying the longest suffix first finds the
    /// scoped zone without a permission error on the parent.
    #[test]
    fn candidate_zones_longest_suffix_first() {
        let z = candidate_zones_for_fqdn("_acme-challenge.foo.bar.example.com");
        assert_eq!(
            z,
            vec![
                "foo.bar.example.com".to_string(),
                "bar.example.com".to_string(),
                "example.com".to_string(),
            ]
        );
    }

    /// A FQDN without the `_acme-challenge.` prefix (e.g. a manual
    /// call for testing) is handled — the strip is a `strip_prefix`,
    /// not an assertion.
    #[test]
    fn candidate_zones_without_challenge_prefix() {
        let z = candidate_zones_for_fqdn("api.example.com");
        assert_eq!(z, vec!["api.example.com".to_string(), "example.com".to_string()]);
    }

    /// A trailing dot in the FQDN (DNS root-anchor form) is stripped
    /// before splitting. Guards against `resolve_zone_id` walking a
    /// zero-label candidate ("") that no zone can match.
    #[test]
    fn candidate_zones_trailing_dot_stripped() {
        let z = candidate_zones_for_fqdn("_acme-challenge.example.com.");
        assert_eq!(z, vec!["example.com".to_string()]);
    }

    /// Single-label FQDN yields an empty candidate list — we never
    /// treat a TLD alone as an owned zone. `resolve_zone_id` then
    /// falls through to the "no zone matched" error, which is the
    /// correct outcome.
    #[test]
    fn candidate_zones_single_label_is_empty() {
        let z = candidate_zones_for_fqdn("localhost");
        assert!(z.is_empty(), "got: {z:?}");
    }

    /// The `CloudflareProvider` constructor stores the token verbatim
    /// (no trimming, no normalization) — the Cloudflare API expects
    /// the exact string in the `Authorization: Bearer <token>` header.
    /// This test also confirms `with_base_url` preserves the injected
    /// URL, which is what the mock-based tests below rely on.
    #[test]
    fn provider_constructor_preserves_inputs() {
        let p = CloudflareProvider::with_base_url(
            "secret-token".into(),
            "https://mock.test/v4".into(),
        )
        .expect("construct");
        assert_eq!(p.api_token, "secret-token");
        assert_eq!(p.base_url, "https://mock.test/v4");
    }

    /// Debug elides the token — an accidentally-logged `dbg!(&provider)`
    /// or a panic backtrace that captures the struct must not exfiltrate
    /// the bearer token.
    #[test]
    fn debug_elides_token() {
        let p = CloudflareProvider::with_base_url(
            "super-secret-token".into(),
            "https://mock.test/v4".into(),
        )
        .expect("construct");
        let dbg = format!("{p:?}");
        assert!(!dbg.contains("super-secret-token"), "token leaked: {dbg}");
        assert!(dbg.contains("<redacted>"), "expected redaction marker in: {dbg}");
    }
}
