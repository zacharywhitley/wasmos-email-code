//! The parsed SP + IdP provider handle.
//!
//! [`SamlProvider`] wraps the caller's [`crate::config::SamlConfig`],
//! materialises a `saml_rs::Saml<Sp>` (SP config + credentials) plus a
//! parsed `saml_rs::IdpDescriptor` once at boot, and exposes them to
//! the routes so a per-request round-trip never re-parses the IdP
//! metadata XML.
//!
//! Cheap-to-clone via `Arc`; the routes take a `SharedSamlProvider` so
//! several ACS mount-points can share one provider.

use std::sync::Arc;

use saml_rs::{
    AcsEndpoint, Credentials, EntityId, IdpDescriptor, MetadataTrustPolicy, Saml, SloEndpoint, Sp,
    SpConfig, SpValidationPolicy,
};

use saml_rs::CertificatePem;
use saml_rs::PrivateKeyPem;

use crate::config::SamlConfig;
use crate::error::SamlAdapterError;
use crate::jwt_bridge::JwtBridge;

/// A parsed provider — cheap to clone (all interior state is
/// `Arc`-shared).
#[derive(Clone)]
pub struct SamlProvider {
    /// Short caller-chosen tag the routes install under
    /// (`/identity/saml/{name}/…`). Cached here so error messages can
    /// name the provider without an extra lookup.
    pub name: Arc<str>,
    /// The full config. Kept so the routes can inspect
    /// `sp_acs_url`, entity ids, and the signature-enforcement flags
    /// without threading them through separately.
    pub config: SamlConfig,
    /// The typed SAML SP facade. Owns the SP config, credentials, and
    /// validation policy. `pub` so downstream integration tests (and
    /// callers building custom routes on top of the shared provider)
    /// can drive `start_sso` / `finish_sso` directly.
    pub sp: Arc<Saml<Sp>>,
    /// The parsed IdP metadata. Owns the IdP entity id + signing cert
    /// used to verify inbound assertions. `pub` for the same reason as
    /// [`Self::sp`].
    pub idp: Arc<IdpDescriptor>,
    /// JWT bridge cached alongside — same lifetime as the provider.
    pub bridge: JwtBridge,
}

/// Alias for the shared handle passed into `axum::Router` state.
pub type SharedSamlProvider = Arc<SamlProvider>;

impl SamlProvider {
    /// Build the provider — parses IdP metadata, initialises the SP
    /// facade, checks the SP metadata + validation policy round-trips.
    /// Called once at startup per configured IdP.
    ///
    /// Configuration errors surface here (rather than at first request)
    /// so a misconfigured deployment fails fast at boot.
    pub fn new(name: impl Into<Arc<str>>, config: SamlConfig) -> Result<Self, SamlAdapterError> {
        let name: Arc<str> = name.into();

        // ---- SP config ----------------------------------------------
        let sp_entity_id = EntityId::try_new(config.entity_id.as_ref().to_string())
            .map_err(|e| SamlAdapterError::InvalidSpConfig(e.to_string()))?;
        let acs = AcsEndpoint::post(config.sp_acs_url.as_ref().to_string())
            .map_err(|e| SamlAdapterError::InvalidSpConfig(e.to_string()))?;

        let credentials = Credentials {
            signing_key: Some(PrivateKeyPem::new(config.sp_signing_key.as_str().to_string())),
            signing_certificate: Some(CertificatePem::new(
                config.sp_signing_cert.as_str().to_string(),
            )),
            ..Credentials::default()
        };

        // `strict()` here enables signature enforcement on the SP side
        // by default (matches `require_signed_*` = true). If the
        // caller flipped either of those off via the test-only helper,
        // saml-rs's `compatibility()` policy is what allows unsigned
        // responses through.
        let policy = if config.require_signed_response && config.require_signed_assertion {
            SpValidationPolicy::strict()
        } else {
            SpValidationPolicy::compatibility()
        };

        let mut sp_builder = SpConfig::builder(sp_entity_id)
            .acs_endpoint(acs)
            .name_id_format(config.name_id_format.as_saml_rs())
            .credentials(credentials)
            .validation(policy);

        // If the caller opted into SLO (`config.sp_slo_url = Some(_)`),
        // register both the HTTP-POST and HTTP-Redirect bindings against
        // the same URL. saml-rs picks the matching binding at
        // `respond_slo` / `start_slo` time from the caller's
        // `RespondSlo::{post,redirect}` / `StartSlo::{post,redirect}`
        // choice; advertising both keeps the SP metadata compatible
        // with IdPs configured for either binding.
        if let Some(slo_url) = &config.sp_slo_url {
            let post_slo = SloEndpoint::post(slo_url.as_ref().to_string())
                .map_err(|e| SamlAdapterError::InvalidSpConfig(e.to_string()))?;
            let redirect_slo = SloEndpoint::redirect(slo_url.as_ref().to_string())
                .map_err(|e| SamlAdapterError::InvalidSpConfig(e.to_string()))?;
            sp_builder = sp_builder.slo_endpoint(post_slo).slo_endpoint(redirect_slo);
        }

        let sp_config = sp_builder
            .build()
            .map_err(|e| SamlAdapterError::InvalidSpConfig(e.to_string()))?;
        let sp = Saml::sp(sp_config)
            .map_err(|e| SamlAdapterError::InvalidSpConfig(e.to_string()))?;

        // ---- IdP metadata parse ------------------------------------
        // `UnsignedForCompatibility` — we accept metadata that wasn't
        // signed by the IdP's federation authority. Pinning to a
        // caller-supplied signing cert is a follow-up (see the crate-
        // level "Future work" TODO list); most enterprise IdPs
        // (Okta, Azure AD, Ping) publish unsigned metadata at their
        // `/metadata` URL and let the SP trust the transport (HTTPS
        // TLS chain of trust) to bootstrap.
        let idp = IdpDescriptor::from_metadata_xml(
            config.idp_metadata_xml.as_ref(),
            MetadataTrustPolicy::UnsignedForCompatibility,
        )
        .map_err(|e| SamlAdapterError::InvalidIdpMetadata(e.to_string()))?;

        let bridge = JwtBridge::new(config.jwt_bridge_key.clone());

        Ok(Self {
            name,
            config,
            sp: Arc::new(sp),
            idp: Arc::new(idp),
            bridge,
        })
    }

    /// Handle a caller wants for the shared state on the router.
    #[must_use]
    pub fn shared(self) -> SharedSamlProvider {
        Arc::new(self)
    }

    /// Local SP metadata XML — served on `GET /identity/saml/{name}/metadata`
    /// so an IdP admin can register the SP machine-readably.
    #[must_use]
    pub fn sp_metadata_xml(&self) -> &str {
        self.sp.metadata_xml()
    }

    /// The IdP entity id (from the parsed metadata). Used to build the
    /// `PrincipalRecord.issuer` and the JWT bridge's `saml_iss`.
    #[must_use]
    pub fn idp_entity_id(&self) -> &str {
        self.idp.entity_id().as_str()
    }

    /// `true` when this provider has IdP-initiated SLO wired (i.e. the
    /// caller set `config.sp_slo_url`). Used by the router to decide
    /// whether to install the `/slo` route for this provider.
    #[must_use]
    pub fn slo_enabled(&self) -> bool {
        self.config.sp_slo_url.is_some()
    }
}

impl std::fmt::Debug for SamlProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SamlProvider")
            .field("name", &self.name)
            .field("sp_entity_id", &self.config.entity_id)
            .field("sp_acs_url", &self.config.sp_acs_url)
            .field("idp_entity_id", &self.idp_entity_id())
            .field("require_signed_response", &self.config.require_signed_response)
            .field("require_signed_assertion", &self.config.require_signed_assertion)
            .field("clock_skew", &self.config.clock_skew)
            .finish()
    }
}
