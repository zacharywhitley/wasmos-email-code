//! Reference configuration for the two OPs `identity-oidc` is
//! reference-tested against: Google + Auth0. The values below are
//! documentation-in-code; a real deployment reads `client_id` /
//! `client_secret` from env / KMS rather than pasting them in.
//!
//! Compile-check via:
//! ```sh
//! cargo check --example reference-configs -p identity-oidc
//! ```
//!
//! Not a runnable server — the four `OidcConfig` values below build in
//! isolation so this file exercises the config API surface without
//! reaching out to a real OP. See `tests/end_to_end.rs` for the flow
//! itself against a wiremock-mounted OP.

use identity_oidc::{OidcConfig, OidcProviderName};

fn main() {
    let google = google_workspace_config();
    let google_hd = google_hosted_domain_config();
    let auth0 = auth0_tenant_config();
    let auth0_no_secret = auth0_public_client_config();

    // Confirm each config produces a sensible provider name; a real
    // application would `install_oidc(router, registry, session_layer)`
    // with one or more of these registered.
    let _names: Vec<OidcProviderName> = vec![
        "google".into(),
        "google-workspace".into(),
        "auth0".into(),
        "auth0-public".into(),
    ];

    println!("google issuer   = {}", google.issuer_url);
    println!("google-hd hd    = {:?}", google_hd.hd);
    println!("auth0 issuer    = {}", auth0.issuer_url);
    println!("auth0 public?   = {}", auth0_no_secret.client_secret.is_none());
}

/// The public Google identity OP. `issuer_url` is what the Discovery
/// document publishes as `"iss"`; do not use `"https://www.googleapis.com/oauth2/v3/certs"`
/// here (that's the JWKS URL, not the issuer).
fn google_workspace_config() -> OidcConfig {
    OidcConfig::new(
        "https://accounts.google.com",
        env_or_placeholder("GOOGLE_CLIENT_ID", "<google-client-id>"),
        "https://app.example.com/identity/oidc/google/callback",
    )
    .with_client_secret(env_or_placeholder("GOOGLE_CLIENT_SECRET", "<google-client-secret>"))
    .with_scopes(["openid", "profile", "email"])
}

/// Google-Workspace-restricted variant: `hd=<domain>` scopes the
/// consent screen to a single Workspace domain (rejects personal
/// gmail.com accounts).
fn google_hosted_domain_config() -> OidcConfig {
    let mut cfg = google_workspace_config();
    cfg.hd = Some("example.com".into());
    cfg
}

/// Auth0 tenant. The `issuer_url` is `https://<tenant>.<region>.auth0.com`
/// (or your custom domain). Auth0 uses RS256 for id_token signing by
/// default — verify at the tenant Advanced Settings → OAuth panel.
fn auth0_tenant_config() -> OidcConfig {
    OidcConfig::new(
        env_or_placeholder("AUTH0_ISSUER", "https://your-tenant.us.auth0.com"),
        env_or_placeholder("AUTH0_CLIENT_ID", "<auth0-client-id>"),
        "https://app.example.com/identity/oidc/auth0/callback",
    )
    .with_client_secret(env_or_placeholder("AUTH0_CLIENT_SECRET", "<auth0-client-secret>"))
    .with_scopes(["openid", "profile", "email"])
}

/// Auth0 registered as an SPA (public client) — no client secret,
/// PKCE alone binds the exchange.
fn auth0_public_client_config() -> OidcConfig {
    OidcConfig::new(
        env_or_placeholder("AUTH0_ISSUER", "https://your-tenant.us.auth0.com"),
        env_or_placeholder("AUTH0_SPA_CLIENT_ID", "<auth0-spa-client-id>"),
        "https://app.example.com/identity/oidc/auth0-public/callback",
    )
    .with_scopes(["openid", "profile", "email"])
}

fn env_or_placeholder(var: &str, placeholder: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| placeholder.into())
}
