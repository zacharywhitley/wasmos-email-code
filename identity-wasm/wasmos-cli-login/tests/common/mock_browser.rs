//! Mock browser — fed to `LoginFlow::browser(..)`.
//!
//! On `open(url)` the mock parses the authorization URL, extracts
//! `redirect_uri` + `state` + `code_challenge` + `scope`, informs
//! the mock AS what code↔challenge pair to expect, and (depending
//! on `Behavior`) issues the GET to the loopback redirect that
//! completes the dance.

use std::sync::Arc;

use url::Url;
use wasmos_cli_login::{BrowserError, BrowserLauncher};

use super::mock_as::{IssuedCode, MockAs};

/// How the mock browser should respond to the authorization
/// request. Each adversarial variant maps 1:1 to a sealed D8
/// test case.
#[derive(Debug, Clone, Copy)]
pub enum Behavior {
    /// Normal successful flow — code + state echoed back.
    Happy,
    /// Returns a code but with a WRONG state value (exercises
    /// `LoginError::StateMismatch`).
    WrongState,
    /// Returns `error=access_denied` (exercises
    /// `LoginError::AsError`).
    AccessDenied,
    /// Returns neither `code` nor `error` (exercises
    /// `LoginError::MalformedCallback`).
    MissingBoth,
    /// Does not hit the loopback at all (exercises
    /// `LoginError::Timeout`).
    NeverCallback,
    /// Normal flow but the mock browser REUSES a fixed code
    /// value plus informs the AS of a mismatched challenge, so
    /// the token endpoint rejects PKCE (exercises the
    /// token-endpoint PKCE-mismatch adversarial case).
    PkceMismatchAtTokenEndpoint,
}

/// The mock browser.
///
/// Holds a shared [`MockAs`] handle so `open` can register the
/// expected (code, challenge, scope) tuple before firing the
/// loopback callback.
pub struct MockBrowser {
    mock: MockAs,
    behavior: Behavior,
}

impl MockBrowser {
    pub fn new(mock: MockAs, behavior: Behavior) -> Arc<Self> {
        Arc::new(Self { mock, behavior })
    }
}

impl BrowserLauncher for MockBrowser {
    fn open(&self, url: &str) -> Result<(), BrowserError> {
        // Parse the authorization URL and lift out the four
        // query params we care about.
        let auth = Url::parse(url)
            .map_err(|e| BrowserError(format!("parse auth url: {e}")))?;
        let mut redirect: Option<String> = None;
        let mut state: Option<String> = None;
        let mut code_challenge: Option<String> = None;
        let mut scope: Option<String> = None;
        for (k, v) in auth.query_pairs() {
            match k.as_ref() {
                "redirect_uri" => redirect = Some(v.into_owned()),
                "state" => state = Some(v.into_owned()),
                "code_challenge" => code_challenge = Some(v.into_owned()),
                "scope" => scope = Some(v.into_owned()),
                _ => {}
            }
        }
        let redirect = redirect.ok_or_else(|| BrowserError("missing redirect_uri".into()))?;
        let state = state.ok_or_else(|| BrowserError("missing state".into()))?;
        let challenge = code_challenge.ok_or_else(|| BrowserError("missing code_challenge".into()))?;
        let scopes = scope
            .map(|s| s.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default();

        let behavior = self.behavior;
        let mock = self.mock.clone();

        // Fire the loopback hit from an async task so `open()`
        // returns promptly (the real browser is fire-and-forget).
        tokio::spawn(async move {
            match behavior {
                Behavior::Happy | Behavior::PkceMismatchAtTokenEndpoint => {
                    let effective_challenge = if matches!(behavior, Behavior::PkceMismatchAtTokenEndpoint) {
                        // Register a BOGUS challenge so the AS
                        // rejects the eventual token request.
                        "BOGUS-CHALLENGE".to_string()
                    } else {
                        challenge
                    };
                    mock.register_code(
                        "test-code",
                        IssuedCode {
                            code_challenge: effective_challenge,
                            scope: scopes,
                            audience: None,
                        },
                    );
                    let url = format!("{redirect}?code=test-code&state={state}");
                    let _ = reqwest::Client::new().get(&url).send().await;
                }
                Behavior::WrongState => {
                    mock.register_code(
                        "test-code",
                        IssuedCode {
                            code_challenge: challenge,
                            scope: scopes,
                            audience: None,
                        },
                    );
                    let url = format!("{redirect}?code=test-code&state=WRONG");
                    let _ = reqwest::Client::new().get(&url).send().await;
                }
                Behavior::AccessDenied => {
                    let url = format!("{redirect}?error=access_denied&state={state}");
                    let _ = reqwest::Client::new().get(&url).send().await;
                }
                Behavior::MissingBoth => {
                    let url = format!("{redirect}?state={state}");
                    let _ = reqwest::Client::new().get(&url).send().await;
                }
                Behavior::NeverCallback => {
                    // deliberately silent
                }
            }
        });

        Ok(())
    }
}
