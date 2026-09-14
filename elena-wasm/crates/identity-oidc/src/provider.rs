//! [`OidcProvider`] + [`OidcProviderRegistry`] — the per-OP handle the
//! callback and authorize routes drive.
//!
//! One [`OidcProvider`] per configured OP; the [`OidcProviderRegistry`]
//! maps a URL-safe short name (`google`, `auth0`, ...) to its provider.
//! Callers install the whole registry via [`install_oidc`], which
//! mounts the two routes and returns the wired axum [`Router`].

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;

use wasmos_auth::session::SessionLayer;

use crate::config::{OidcConfig, OidcProviderName};
use crate::discovery::DiscoveryFetcher;
use crate::error::{OidcError, OidcErrorKind};
use crate::jwks::JwksFetcher;
use crate::routes::{oidc_router, OidcRouteState};
use crate::state_store::{MemoryStateStore, StateStore};

/// One configured OP + its cached discovery + JWKS fetchers.
///
/// Constructed lazily — the first authorize call for a provider drives
/// the discovery fetch; subsequent calls hit the cache. This keeps
/// `install_oidc` free of network I/O so a server that boots with a
/// misconfigured downstream doesn't panic on startup.
pub struct OidcProvider {
    pub name: OidcProviderName,
    pub config: OidcConfig,
    pub discovery: Arc<DiscoveryFetcher>,
    pub jwks: Arc<JwksFetcher>,
    pub http: reqwest::Client,
}

impl std::fmt::Debug for OidcProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcProvider")
            .field("name", &self.name.as_str())
            .field("issuer", &self.config.issuer_url)
            .field("client_id", &self.config.client_id)
            // client_secret elided.
            .finish()
    }
}

/// Map of provider short name → provider handle. Used to dispatch on
/// the `{provider_name}` path segment in the two routes.
#[derive(Debug, Default)]
pub struct OidcProviderRegistry {
    inner: HashMap<OidcProviderName, Arc<OidcProvider>>,
}

impl OidcProviderRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a provider. Panics on duplicate name — the routes
    /// dispatch on the name and a duplicate would be silently
    /// unreachable, so failing fast is the safer default.
    pub fn register(&mut self, provider: OidcProvider) -> &mut Self {
        let name = provider.name.clone();
        assert!(
            !self.inner.contains_key(&name),
            "OIDC provider named {:?} is already registered",
            name.as_str(),
        );
        self.inner.insert(name, Arc::new(provider));
        self
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<OidcProvider>> {
        self.inner.get(&OidcProviderName::new(name.to_string())).cloned()
    }

    #[must_use]
    pub fn get_or_unknown(&self, name: &str) -> Result<Arc<OidcProvider>, OidcError> {
        self.get(name).ok_or_else(|| {
            OidcError::new(
                OidcErrorKind::UnknownProvider,
                format!("no OIDC provider registered under {name:?}"),
            )
        })
    }

    /// Number of registered providers. Convenience for tests.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

/// Handle returned by [`install_oidc`]. Callers can hold onto this if
/// they want to drive a provider directly (e.g. for a health check
/// that force-fetches discovery on boot).
pub struct InstalledOidc {
    pub registry: Arc<OidcProviderRegistry>,
    pub session_layer: SessionLayer,
    pub state_store: Arc<dyn StateStore>,
}

/// Mount the `/identity/oidc/{provider_name}/{authorize,callback}` +
/// `/identity/oidc/logout` routes on `router`.
///
/// Wire the session layer separately per the usual axum idiom —
/// `install_oidc` does NOT wrap the router in the session middleware
/// because a real server usually already installed session-mw for all
/// routes. Callers that haven't installed it yet call
/// `router.layer(from_fn_with_state(session_layer.clone(), session_mw))`
/// themselves.
///
/// # Example
///
/// ```ignore
/// use std::sync::Arc;
/// use axum::Router;
/// use identity_oidc::{install_oidc, OidcConfig, OidcProvider, OidcProviderRegistry, DiscoveryFetcher, JwksFetcher};
/// use wasmos_auth::session::{SessionLayer, SigningKey};
///
/// let http = reqwest::Client::builder().build().unwrap();
/// let discovery = std::sync::Arc::new(DiscoveryFetcher::new(http.clone()));
/// let jwks = std::sync::Arc::new(JwksFetcher::new(http.clone()));
/// let mut registry = OidcProviderRegistry::new();
/// registry.register(OidcProvider {
///     name: "google".into(),
///     config: OidcConfig::new("https://accounts.google.com", "<cid>", "https://app/callback"),
///     discovery: discovery.clone(),
///     jwks: jwks.clone(),
///     http: http.clone(),
/// });
/// let session_layer = SessionLayer::new(SigningKey::generate());
/// let router = install_oidc(Router::new(), registry, session_layer);
/// ```
pub fn install_oidc(
    router: Router,
    registry: OidcProviderRegistry,
    session_layer: SessionLayer,
) -> Router {
    install_oidc_with_state_store(
        router,
        registry,
        session_layer,
        Arc::new(MemoryStateStore::new()),
    )
}

/// Variant of [`install_oidc`] that accepts a caller-supplied
/// [`StateStore`] impl. A production deployment behind a load balancer
/// passes a Redis-backed store so the callback and the authorize
/// requests can land on different pods.
pub fn install_oidc_with_state_store(
    router: Router,
    registry: OidcProviderRegistry,
    session_layer: SessionLayer,
    state_store: Arc<dyn StateStore>,
) -> Router {
    let registry = Arc::new(registry);
    let state = OidcRouteState {
        registry: registry.clone(),
        session_layer: session_layer.clone(),
        state_store: state_store.clone(),
    };
    let installed = InstalledOidc {
        registry,
        session_layer,
        state_store,
    };
    // We return the InstalledOidc via an extension for anyone
    // downstream who wants to introspect (e.g. render "sign in with
    // {provider}" links). Not required — the router works without it.
    router
        .nest("/identity/oidc", oidc_router(state.clone()))
        .layer(axum::Extension(Arc::new(installed)))
}
