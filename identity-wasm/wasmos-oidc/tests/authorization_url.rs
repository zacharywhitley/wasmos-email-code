//! Authorization-URL construction + redirect-callback parsing tests.

use std::collections::HashMap;

use url::Url;

use wasmos_oidc::{
    parse_redirect_callback, AuthorizationRequestBuilder, PkceVerifier, RedirectResponseError,
};

fn query_map(url: &Url) -> HashMap<String, String> {
    url.query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

#[test]
fn build_authorization_url_has_required_params() {
    let auth = Url::parse("https://idp.example.test/authorize").unwrap();
    let url = AuthorizationRequestBuilder::new(auth, "cobalt-web")
        .redirect_uri("https://app.example.test/callback")
        .scopes(["openid", "profile"])
        .state("csrf-abc123")
        .build()
        .expect("build");
    let q = query_map(&url);
    assert_eq!(q.get("response_type").map(String::as_str), Some("code"));
    assert_eq!(q.get("client_id").map(String::as_str), Some("cobalt-web"));
    assert_eq!(
        q.get("redirect_uri").map(String::as_str),
        Some("https://app.example.test/callback")
    );
    assert_eq!(q.get("state").map(String::as_str), Some("csrf-abc123"));
    assert_eq!(q.get("scope").map(String::as_str), Some("openid profile"));
}

#[test]
fn build_authorization_url_with_pkce_carries_challenge() {
    let auth = Url::parse("https://idp.example.test/authorize").unwrap();
    let verifier = PkceVerifier::random();
    let challenge = verifier.challenge_s256();
    let expected_challenge = challenge.as_str().to_string();
    let expected_method = challenge.method().to_string();

    let url = AuthorizationRequestBuilder::new(auth, "cobalt-web")
        .pkce(challenge)
        .build()
        .expect("build");
    let q = query_map(&url);
    assert_eq!(
        q.get("code_challenge").map(String::as_str),
        Some(expected_challenge.as_str())
    );
    assert_eq!(
        q.get("code_challenge_method").map(String::as_str),
        Some(expected_method.as_str())
    );
}

#[test]
fn build_authorization_url_scopes_space_joined() {
    let auth = Url::parse("https://idp.example.test/authorize").unwrap();
    let url = AuthorizationRequestBuilder::new(auth, "app")
        .scopes(["openid", "profile", "email", "offline_access"])
        .build()
        .expect("build");
    let q = query_map(&url);
    assert_eq!(
        q.get("scope").map(String::as_str),
        Some("openid profile email offline_access")
    );
}

#[test]
fn build_authorization_url_extra_param_appears() {
    let auth = Url::parse("https://idp.example.test/authorize").unwrap();
    let url = AuthorizationRequestBuilder::new(auth, "app")
        .extra_param("access_type", "offline")
        .extra_param("prompt", "consent")
        .build()
        .expect("build");
    let q = query_map(&url);
    assert_eq!(q.get("access_type").map(String::as_str), Some("offline"));
    assert_eq!(q.get("prompt").map(String::as_str), Some("consent"));
}

#[test]
fn parse_redirect_callback_extracts_code_and_state() {
    let url = Url::parse(
        "https://app.example.test/callback?code=one-shot-authorization-code&state=csrf-abc123",
    )
    .unwrap();
    let cb = parse_redirect_callback(&url).expect("parse ok");
    assert_eq!(cb.code, "one-shot-authorization-code");
    assert_eq!(cb.state.as_deref(), Some("csrf-abc123"));
}

#[test]
fn parse_redirect_callback_returns_error_on_oauth_error() {
    let url = Url::parse(
        "https://app.example.test/callback?error=invalid_request&error_description=Missing%20scope&state=csrf-abc123",
    )
    .unwrap();
    match parse_redirect_callback(&url) {
        Err(RedirectResponseError::OAuthError(e)) => {
            assert_eq!(e.error, "invalid_request");
            assert_eq!(e.error_description.as_deref(), Some("Missing scope"));
            assert_eq!(e.state.as_deref(), Some("csrf-abc123"));
        }
        other => panic!("expected OAuthError, got {other:?}"),
    }
}

#[test]
fn parse_redirect_callback_missing_code_errors() {
    let url = Url::parse("https://app.example.test/callback?something_else=1").unwrap();
    match parse_redirect_callback(&url) {
        Err(RedirectResponseError::MissingCode) => {}
        other => panic!("expected MissingCode, got {other:?}"),
    }
}

#[test]
fn build_rejects_empty_client_id() {
    let auth = Url::parse("https://idp.example.test/authorize").unwrap();
    let result = AuthorizationRequestBuilder::new(auth, "").build();
    assert!(result.is_err(), "empty client_id must reject");
}
