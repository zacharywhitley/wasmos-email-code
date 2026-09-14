//! Provider configuration.
//!
//! [`SamlConfig`] holds everything a caller needs to stand up the SP
//! side of an enterprise SSO integration: SP entity id, ACS URL, the
//! IdP metadata (XML text or a URL — we do not fetch here; the caller
//! resolves the URL and hands XML in), SP signing key + certificate,
//! `NameIdFormat` the SP requests, and the signature enforcement /
//! clock-skew knobs.
//!
//! # Defaults locked to the PR-6 brief
//!
//! - `require_signed_response  = true`
//! - `require_signed_assertion = true`
//! - `clock_skew               = 60s`
//! - `name_id_format           = NameIdFormatSpec::EmailAddress`
//!
//! `require_signed_*` overrides live behind [`SamlConfig::insecure_disable_signature_checks`]
//! which is `#[cfg(test)]`-only — production code cannot compile against
//! it. Same rule the OIDC PR follows for its "skip issuer check" test
//! helper.

use std::sync::Arc;
use std::time::Duration;

use saml_rs::NameIdFormat as RsNameIdFormat;

/// PEM-encoded SP private signing key. Newtype so callers cannot
/// accidentally pass a cert where a key is expected. `Debug` is
/// intentionally redacted — this material MUST NOT land in logs.
#[derive(Clone, PartialEq, Eq)]
pub struct PrivateKey(pub Arc<str>);

impl PrivateKey {
    #[must_use]
    pub fn new(pem: impl Into<Arc<str>>) -> Self {
        Self(pem.into())
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PrivateKey(<redacted>)")
    }
}

/// PEM-encoded SP signing certificate. Public material — safe to
/// serialize into SP metadata. Debug prints length only so mixed
/// key/cert configs don't accidentally leak certificates alongside
/// redacted keys.
#[derive(Clone, PartialEq, Eq)]
pub struct Certificate(pub Arc<str>);

impl Certificate {
    #[must_use]
    pub fn new(pem: impl Into<Arc<str>>) -> Self {
        Self(pem.into())
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Certificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Certificate")
            .field("pem_len", &self.0.len())
            .finish()
    }
}

/// Vela-side spelling of `saml_rs::NameIdFormat`. Re-exposed so callers
/// don't need to import `saml_rs` directly and so we can constrain the
/// Phase-1 launch set without leaking the full 9-variant surface. See
/// PLAN.md §14.4.B for the launch set.
///
/// The three formats below cover:
/// - **`EmailAddress`** — what every major IdP (Okta, Azure AD, PingID,
///   Google) defaults to for interactive users.
/// - **`Persistent`** — opaque per-SP-per-user identifier; the
///   privacy-preserving choice when the SP should not learn the user's
///   real email.
/// - **`Unspecified`** — for IdPs that emit whatever they emit and
///   expect the SP to accept it.
///
/// `Transient`, `Kerberos`, `WindowsDomainQualifiedName`,
/// `X509SubjectName`, and `Custom(...)` are deliberately deferred to a
/// follow-up — each carries its own audit / lifecycle considerations
/// (transient especially — a fresh id every session breaks account
/// linking) and shipping them without a matching e2e test story would
/// mislead callers about the launch-tested surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameIdFormatSpec {
    EmailAddress,
    Persistent,
    Unspecified,
}

impl NameIdFormatSpec {
    #[must_use]
    pub(crate) fn as_saml_rs(&self) -> RsNameIdFormat {
        match self {
            Self::EmailAddress => RsNameIdFormat::EmailAddress,
            Self::Persistent => RsNameIdFormat::Persistent,
            Self::Unspecified => RsNameIdFormat::Unspecified,
        }
    }
}

/// Provider configuration. One instance per configured IdP.
///
/// `provider_name` is the URL-slot key the routes install under —
/// `/identity/saml/{provider_name}/...`. It's a short caller-chosen
/// tag (e.g. `"okta"`, `"azure-corp"`), NOT the IdP entity id.
#[derive(Debug, Clone)]
pub struct SamlConfig {
    /// SP entity id — the URI the IdP has registered for this SP.
    /// Typically the SP metadata URL.
    pub entity_id: Arc<str>,
    /// Fully-qualified ACS URL. Must match the URL the IdP will POST
    /// to; `saml-rs` enforces `Recipient == this` on the returned
    /// assertion.
    pub sp_acs_url: Arc<str>,
    /// The IdP metadata XML. Callers that need to fetch from a URL do
    /// so themselves and pass the resulting XML in — we do not drive
    /// I/O from config parsing.
    pub idp_metadata_xml: Arc<str>,
    /// SP private key used to sign outbound AuthnRequests + advertised
    /// in SP metadata's `KeyDescriptor`. PEM-encoded.
    pub sp_signing_key: PrivateKey,
    /// SP certificate matching [`Self::sp_signing_key`]. Advertised in
    /// SP metadata; the IdP validates our AuthnRequest signature with
    /// it.
    pub sp_signing_cert: Certificate,
    /// The `NameIDFormat` the SP requests. See [`NameIdFormatSpec`].
    pub name_id_format: NameIdFormatSpec,
    /// Reject a SAML Response whose `Response` element is not signed.
    /// Defaults `true`; overriding requires the test-only helper.
    pub require_signed_response: bool,
    /// Reject a SAML Response whose inner `Assertion` is not signed.
    /// Defaults `true`; overriding requires the test-only helper.
    pub require_signed_assertion: bool,
    /// Tolerance applied to `NotBefore` / `NotOnOrAfter` on the
    /// returned assertion. Defaults `60s` — matches the OIDC provider's
    /// `iat`/`exp` skew for consistency.
    pub clock_skew: Duration,
    /// Key the [`crate::jwt_bridge::JwtBridge`] uses to mint the
    /// internal session token after successful SSO. See
    /// [`crate::jwt_bridge`] for the wire shape.
    pub jwt_bridge_key: crate::jwt_bridge::JwtBridgeKey,
    /// Optional pre-mint session TTL. `None` = the SSO session's own
    /// `NotOnOrAfter - now`. The jwt-bridge token's `exp` is the
    /// minimum of `NotOnOrAfter` and `now + jwt_session_ttl`.
    pub jwt_session_ttl: Option<Duration>,
    /// Fully-qualified SP-side Single Logout endpoint. `None` = SLO
    /// disabled — the router installs no `/slo` route and the SP
    /// metadata advertises no `SingleLogoutService`. `Some(url)` opts
    /// the SP into IdP-initiated SLO (D-015 shipped-note 2026-08-08).
    /// The URL must match what's registered with the IdP so the IdP's
    /// `LogoutRequest.Destination` matches on receive.
    pub sp_slo_url: Option<Arc<str>>,
}

impl SamlConfig {
    /// Build a config with the secure defaults locked. Callers set
    /// `entity_id`, `sp_acs_url`, `idp_metadata_xml`,
    /// `sp_signing_{key,cert}`, and `jwt_bridge_key`; the rest picks up
    /// the safe defaults.
    #[must_use]
    pub fn new(
        entity_id: impl Into<Arc<str>>,
        sp_acs_url: impl Into<Arc<str>>,
        idp_metadata_xml: impl Into<Arc<str>>,
        sp_signing_key: PrivateKey,
        sp_signing_cert: Certificate,
        jwt_bridge_key: crate::jwt_bridge::JwtBridgeKey,
    ) -> Self {
        Self {
            entity_id: entity_id.into(),
            sp_acs_url: sp_acs_url.into(),
            idp_metadata_xml: idp_metadata_xml.into(),
            sp_signing_key,
            sp_signing_cert,
            name_id_format: NameIdFormatSpec::EmailAddress,
            require_signed_response: true,
            require_signed_assertion: true,
            clock_skew: Duration::from_secs(60),
            jwt_bridge_key,
            jwt_session_ttl: None,
            sp_slo_url: None,
        }
    }

    /// Opt into IdP-initiated Single Logout by registering the SP-side
    /// SLO endpoint URL. Chaining-style. When set:
    ///
    /// - the SP metadata advertises a `SingleLogoutService` binding at
    ///   this URL (HTTP-POST), so the IdP admin can complete the
    ///   registration machine-readably;
    /// - the router installs `POST /identity/saml/{name}/slo` and
    ///   `GET /identity/saml/{name}/slo` (the two SAML SLO bindings) so
    ///   the IdP can post a signed `LogoutRequest` to tear down the
    ///   local session;
    /// - the same route accepts the `LogoutResponse` an IdP returns to
    ///   a prior SP-initiated `LogoutRequest` (disambiguated by the
    ///   presence of `SAMLResponse` vs `SAMLRequest` on the form).
    ///
    /// See `crates/identity-enterprise-sso/README.md` for the wiring
    /// walkthrough.
    #[must_use]
    pub fn with_slo_url(mut self, url: impl Into<Arc<str>>) -> Self {
        self.sp_slo_url = Some(url.into());
        self
    }

    /// Test-only helper. Turns off both `require_signed_*` flags so a
    /// fixture harness can generate unsigned SAML responses without
    /// standing up a full XML-DSIG signer for negative-path tests. Not
    /// compiled in release builds — production callers cannot even
    /// name this fn.
    #[cfg(test)]
    #[must_use]
    pub fn insecure_disable_signature_checks(mut self) -> Self {
        self.require_signed_response = false;
        self.require_signed_assertion = false;
        self
    }

    /// Set a custom `NameIdFormat`. Chaining-style.
    #[must_use]
    pub fn with_name_id_format(mut self, fmt: NameIdFormatSpec) -> Self {
        self.name_id_format = fmt;
        self
    }

    /// Set a custom clock skew. Chaining-style. Callers wiring against
    /// a strict IdP typically leave this at the default.
    #[must_use]
    pub fn with_clock_skew(mut self, skew: Duration) -> Self {
        self.clock_skew = skew;
        self
    }

    /// Cap the jwt-bridge session TTL. Chaining-style. Useful when the
    /// upstream IdP's `NotOnOrAfter` is generous (hours) but the SP
    /// wants shorter-lived internal tokens.
    #[must_use]
    pub fn with_jwt_session_ttl(mut self, ttl: Duration) -> Self {
        self.jwt_session_ttl = Some(ttl);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jwt_bridge::JwtBridgeKey;

    fn dummy_config() -> SamlConfig {
        SamlConfig::new(
            "https://sp.example.com/metadata",
            "https://sp.example.com/acs",
            "<xml/>",
            PrivateKey::new(""),
            Certificate::new(""),
            JwtBridgeKey::generate(),
        )
    }

    #[test]
    fn defaults_are_safe() {
        let c = dummy_config();
        assert!(c.require_signed_response);
        assert!(c.require_signed_assertion);
        assert_eq!(c.clock_skew, Duration::from_secs(60));
        assert!(matches!(c.name_id_format, NameIdFormatSpec::EmailAddress));
    }

    #[test]
    fn insecure_helper_flips_both_flags() {
        let c = dummy_config().insecure_disable_signature_checks();
        assert!(!c.require_signed_response);
        assert!(!c.require_signed_assertion);
    }

    #[test]
    fn with_name_id_format_chains() {
        let c = dummy_config().with_name_id_format(NameIdFormatSpec::Persistent);
        assert!(matches!(c.name_id_format, NameIdFormatSpec::Persistent));
    }

    #[test]
    fn with_clock_skew_chains() {
        let c = dummy_config().with_clock_skew(Duration::from_secs(120));
        assert_eq!(c.clock_skew, Duration::from_secs(120));
    }

    #[test]
    fn sp_slo_url_defaults_off() {
        let c = dummy_config();
        assert!(c.sp_slo_url.is_none());
    }

    #[test]
    fn with_slo_url_chains_and_stores_url() {
        let c = dummy_config().with_slo_url("https://sp.example.com/slo");
        assert_eq!(
            c.sp_slo_url.as_deref(),
            Some("https://sp.example.com/slo")
        );
    }

    #[test]
    fn private_key_redacts() {
        let k = PrivateKey::new("SECRET-KEY-MATERIAL");
        assert!(!format!("{k:?}").contains("SECRET"));
    }
}
