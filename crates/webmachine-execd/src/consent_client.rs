//! HTTP `UserConsentClient` — execd → controld transport for the
//! WebAuthn `UserConsent` broker mode.
//!
//! Complements the in-process `ConsentRegistry` sitting inside controld:
//! this module POSTs to `/v1/consent/request`, controld routes the request
//! to the admitting principal's live browser session over the WebSocket
//! bridge, and the browser's assertion flows back as the response body.
//!
//! Lives in `webmachine-execd` rather than `webmachine-webauthn` to keep
//! the webauthn crate transport-free — a browser-hosted execd that speaks
//! HTTP over wasip3 (not `reqwest`) would provide its own impl of
//! `UserConsentClient` without pulling reqwest into the shared crate.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};

use webmachine_webauthn::broker::{AssertRequest, DelegatedAssertion};
use webmachine_webauthn::user_consent::{UserConsentClient, UserConsentError};

/// HTTP-backed UserConsent client.
pub struct HttpUserConsentClient {
    client: Client,
    endpoint: String,
    host_id: String,
    auth_token: String,
}

impl HttpUserConsentClient {
    /// Build a new client.
    ///
    /// `controld_endpoint` may end in a `/`; it is stripped so the fully
    /// qualified URL is `{endpoint}/v1/consent/request` without a double
    /// slash. `timeout` should exceed the consent ceremony deadline
    /// (`consent_timeout_secs` on the controld config, default 60 s) so the
    /// reqwest side does not time out first — the server-side timeout maps
    /// cleanly to `UserConsentError::Timeout` while a reqwest timeout is
    /// less distinguishable to the guest.
    pub fn new(
        controld_endpoint: String,
        host_id: String,
        execd_auth_token: String,
        timeout: Duration,
    ) -> Result<Self, String> {
        let endpoint = controld_endpoint.trim_end_matches('/').to_string();
        let client = Client::builder()
            .timeout(timeout)
            .user_agent("webmachine-execd")
            .build()
            .map_err(|e| format!("build reqwest client: {}", e))?;
        Ok(Self {
            client,
            endpoint,
            host_id,
            auth_token: execd_auth_token,
        })
    }
}

/// Body sent to controld. Field names/order must match
/// `webmachine_controld::consent_http::ConsentRequestBody`.
#[derive(Serialize)]
struct RequestBody<'a> {
    session_id: &'a str,
    machine_id: &'a str,
    relying_party: &'a str,
    allowed_origins: &'a [String],
    challenge: &'a str,
    origin: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    purpose: Option<&'a str>,
}

/// Error body shape emitted by controld. `kind` is kebab-case.
#[derive(Deserialize)]
struct ErrBody {
    kind: String,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
}

#[async_trait]
impl UserConsentClient for HttpUserConsentClient {
    async fn request(
        &self,
        req: &AssertRequest,
        allowed_origins: &[String],
    ) -> Result<DelegatedAssertion, UserConsentError> {
        let url = format!("{}/v1/consent/request", self.endpoint);
        let body = RequestBody {
            session_id: &req.session_id,
            machine_id: &req.machine_id,
            relying_party: &req.relying_party,
            allowed_origins,
            challenge: &req.challenge,
            origin: &req.origin,
            purpose: req.purpose.as_deref(),
        };

        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.auth_token)
            .header("x-execd-host-id", &self.host_id)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    UserConsentError::Timeout
                } else {
                    UserConsentError::Transport { detail: e.to_string() }
                }
            })?;

        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| UserConsentError::Transport {
            detail: format!("read body: {}", e),
        })?;

        if status.is_success() {
            return serde_json::from_slice::<DelegatedAssertion>(&bytes).map_err(|e| {
                UserConsentError::Transport {
                    detail: format!("decode assertion: {}", e),
                }
            });
        }

        // Error path — prefer the structured body when it parses; otherwise
        // fall back to a status-code mapping. The status-only fallback
        // deliberately does NOT map generic 401/403 to UserDeclined — a
        // proxy or gateway returning 403 for its own reasons must surface as
        // Transport so we don't erroneously convey user intent.
        Err(match serde_json::from_slice::<ErrBody>(&bytes).ok() {
            Some(b) => match b.kind.as_str() {
                "no_live_browser" => UserConsentError::NoLiveBrowser,
                "user_declined" => UserConsentError::UserDeclined,
                "timeout" => UserConsentError::Timeout,
                "session_revoked" => UserConsentError::SessionRevoked {
                    session_id: b.session_id.unwrap_or_default(),
                },
                "broker_error" => UserConsentError::Transport {
                    detail: b.detail.unwrap_or_else(|| format!("http {}", status)),
                },
                other => UserConsentError::Transport {
                    detail: format!(
                        "http {} unknown kind '{}': {}",
                        status,
                        other,
                        b.detail.unwrap_or_default()
                    ),
                },
            },
            None => map_status_only(status),
        })
    }
}

fn map_status_only(status: StatusCode) -> UserConsentError {
    match status.as_u16() {
        424 => UserConsentError::NoLiveBrowser,
        408 => UserConsentError::Timeout,
        // A bare 403/410 with no parseable body — 403 could equally mean the
        // gateway rejected us, so treat it as Transport. 410 without a body
        // is still session_revoked (with an empty session_id since we don't
        // know which one).
        410 => UserConsentError::SessionRevoked { session_id: String::new() },
        _ => UserConsentError::Transport { detail: format!("http {}", status) },
    }
}

#[cfg(test)]
// Tests are allowed to unwrap / expect / panic — they carry test
// assertions that read cleanly with those constructs.  Production
// paths above stay under the crate-level clippy gate.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    use axum::{
        extract::State,
        http::StatusCode as AxumStatus,
        response::{IntoResponse, Json as AxumJson},
        routing::post,
        Router,
    };
    use serde_json::json;
    use std::sync::Arc;

    fn sample_request(session_id: &str) -> AssertRequest {
        AssertRequest {
            relying_party: "example.com".into(),
            challenge: "Y2hhbGxlbmdlLTMy".into(),
            origin: "https://example.com".into(),
            session_id: session_id.into(),
            machine_id: "m-http-client-test".into(),
            purpose: Some("test".into()),
        }
    }

    /// Spin up an ephemeral axum server that answers `POST
    /// /v1/consent/request` with the caller-provided `handler` closure.
    /// Returns the base URL (`http://127.0.0.1:{port}`); the server task is
    /// aborted when the outer future completes.
    async fn mock_controld<F>(handler: F) -> String
    where
        F: Fn() -> (AxumStatus, AxumJson<serde_json::Value>) + Send + Sync + 'static,
    {
        let handler = Arc::new(handler);
        let app = Router::new()
            .route(
                "/v1/consent/request",
                post(move |State(h): State<Arc<F>>| async move {
                    let (status, body) = h();
                    (status, body).into_response()
                }),
            )
            .with_state(handler);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{}", addr)
    }

    #[test]
    fn endpoint_trailing_slash_stripped() {
        let c = HttpUserConsentClient::new(
            "http://ctrl.example/".into(),
            "h-1".into(),
            "t-1".into(),
            Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(c.endpoint, "http://ctrl.example");
    }

    #[test]
    fn status_only_maps_expected_variants() {
        assert!(matches!(
            map_status_only(StatusCode::FAILED_DEPENDENCY),
            UserConsentError::NoLiveBrowser
        ));
        assert!(matches!(
            map_status_only(StatusCode::REQUEST_TIMEOUT),
            UserConsentError::Timeout
        ));
        assert!(matches!(
            map_status_only(StatusCode::GONE),
            UserConsentError::SessionRevoked { .. }
        ));
        assert!(matches!(
            map_status_only(StatusCode::UNAUTHORIZED),
            UserConsentError::Transport { .. }
        ));
        assert!(matches!(
            map_status_only(StatusCode::FORBIDDEN),
            UserConsentError::Transport { .. }
        ));
    }

    #[tokio::test]
    async fn http_client_happy_path_against_mock_axum() {
        let base = mock_controld(|| {
            (
                AxumStatus::OK,
                AxumJson(json!({
                    "credential_id": "cred-happy",
                    "signature": "sig-happy",
                    "client_data_json": "cdj",
                    "authenticator_data": "ad",
                    "authenticator_attachment": "platform",
                    "issued_at_ms": 42
                })),
            )
        })
        .await;

        let client = HttpUserConsentClient::new(
            base,
            "exec-1".into(),
            "t".into(),
            Duration::from_secs(5),
        )
        .unwrap();

        let out = client
            .request(&sample_request("sess-live"), &["https://example.com".into()])
            .await
            .expect("happy path Ok");
        assert_eq!(out.credential_id, "cred-happy");
        assert_eq!(out.signature, "sig-happy");
        assert_eq!(out.issued_at_ms, 42);
    }

    #[tokio::test]
    async fn http_client_maps_no_live_browser() {
        let base = mock_controld(|| {
            (
                AxumStatus::FAILED_DEPENDENCY,
                AxumJson(json!({"kind": "no_live_browser", "detail": "no browser attached"})),
            )
        })
        .await;

        let client = HttpUserConsentClient::new(
            base,
            "exec-1".into(),
            "t".into(),
            Duration::from_secs(5),
        )
        .unwrap();
        let err = client
            .request(&sample_request("sess-live"), &["https://example.com".into()])
            .await
            .unwrap_err();
        assert!(matches!(err, UserConsentError::NoLiveBrowser), "got {:?}", err);
    }

    #[tokio::test]
    async fn http_client_maps_user_declined() {
        let base = mock_controld(|| {
            (
                AxumStatus::FORBIDDEN,
                AxumJson(json!({"kind": "user_declined"})),
            )
        })
        .await;
        let client = HttpUserConsentClient::new(
            base,
            "exec-1".into(),
            "t".into(),
            Duration::from_secs(5),
        )
        .unwrap();
        let err = client
            .request(&sample_request("sess-live"), &[])
            .await
            .unwrap_err();
        assert!(matches!(err, UserConsentError::UserDeclined), "got {:?}", err);
    }

    #[tokio::test]
    async fn http_client_maps_timeout_from_status() {
        let base = mock_controld(|| {
            (
                AxumStatus::REQUEST_TIMEOUT,
                AxumJson(json!({"kind": "timeout"})),
            )
        })
        .await;
        let client = HttpUserConsentClient::new(
            base,
            "exec-1".into(),
            "t".into(),
            Duration::from_secs(5),
        )
        .unwrap();
        let err = client
            .request(&sample_request("sess-live"), &[])
            .await
            .unwrap_err();
        assert!(matches!(err, UserConsentError::Timeout), "got {:?}", err);
    }

    #[tokio::test]
    async fn http_client_maps_session_revoked() {
        let base = mock_controld(|| {
            (
                AxumStatus::GONE,
                AxumJson(json!({"kind": "session_revoked", "session_id": "sess-1"})),
            )
        })
        .await;
        let client = HttpUserConsentClient::new(
            base,
            "exec-1".into(),
            "t".into(),
            Duration::from_secs(5),
        )
        .unwrap();
        let err = client
            .request(&sample_request("sess-1"), &[])
            .await
            .unwrap_err();
        match err {
            UserConsentError::SessionRevoked { session_id } => assert_eq!(session_id, "sess-1"),
            other => panic!("expected SessionRevoked, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn http_client_maps_unauth_as_transport() {
        // 401 with a non-`kind` body — the client MUST NOT confuse this with
        // UserDeclined; a gateway saying "no" is a transport-layer signal.
        let base = mock_controld(|| {
            (
                AxumStatus::UNAUTHORIZED,
                AxumJson(json!({"error": "missing execd token"})),
            )
        })
        .await;
        let client = HttpUserConsentClient::new(
            base,
            "exec-1".into(),
            "t".into(),
            Duration::from_secs(5),
        )
        .unwrap();
        let err = client
            .request(&sample_request("sess-live"), &[])
            .await
            .unwrap_err();
        match err {
            UserConsentError::Transport { detail } => {
                assert!(detail.contains("401"), "expected status in detail, got {:?}", detail);
            }
            other => panic!("expected Transport, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn http_client_transport_error_on_unreachable() {
        // Port 1 on loopback is closed on all sane hosts.
        let client = HttpUserConsentClient::new(
            "http://127.0.0.1:1".into(),
            "exec-1".into(),
            "t".into(),
            Duration::from_millis(500),
        )
        .unwrap();
        let err = client
            .request(&sample_request("sess-live"), &[])
            .await
            .unwrap_err();
        assert!(matches!(err, UserConsentError::Transport { .. }), "got {:?}", err);
    }

    #[tokio::test]
    async fn http_client_reqwest_timeout_maps_to_timeout() {
        // Mock server that sleeps forever — client timeout must fire first.
        let app = Router::new().route(
            "/v1/consent/request",
            post(|| async move {
                tokio::time::sleep(Duration::from_secs(30)).await;
                AxumStatus::OK.into_response()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = HttpUserConsentClient::new(
            format!("http://{}", addr),
            "exec-1".into(),
            "t".into(),
            Duration::from_millis(200),
        )
        .unwrap();
        let err = client
            .request(&sample_request("sess-live"), &[])
            .await
            .unwrap_err();
        assert!(matches!(err, UserConsentError::Timeout), "got {:?}", err);
    }
}
