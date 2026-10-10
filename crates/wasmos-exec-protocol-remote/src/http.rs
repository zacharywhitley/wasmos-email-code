//! K-full-slice-2 — broker-side HTTP transport skeleton.
//!
//! `BrokerClient::new(worker_url, signing_key)` + `submit_job(req)`
//! wraps a `RemoteJobRequest` in a `SignedBrokerEnvelope`
//! (ed25519-signed), POSTs to `<worker_url>/v1/remote/jobs`, and
//! parses the worker's `RemoteTerminalEvent`-shaped reply.
//!
//! Deliberately NOT:
//!
//! - mTLS (follow-on). Uses rustls for the TCP layer only.
//! - Reconnect / backoff / retry. Caller policy.
//! - Streaming terminal events — the worker returns a single terminal
//!   outcome per POST. Streaming adds WebSockets/SSE which the
//!   current scaffold doesn't need to type-check.
//! - Full key management. The signing key is passed by value; a real
//!   deploy pulls it from identity-wasm's attestation-time store.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ed25519_dalek::SigningKey;

use crate::{
    AuthEnvelope, Generation, RemoteJobRequest, RemoteLease, RemoteProtocolError,
    RemoteTerminalEvent,
};

#[derive(Debug, thiserror::Error)]
pub enum HttpTransportError {
    #[error("transport error: {0}")]
    Transport(#[from] reqwest::Error),
    #[error("worker returned {status} for {url}: {body}")]
    Status {
        status: u16,
        url: String,
        body: String,
    },
    #[error("protocol error: {0}")]
    Protocol(#[from] RemoteProtocolError),
    #[error("response body is not valid JSON: {0}")]
    BadResponseJson(String),
}

/// Broker-side HTTP client for a specific remote worker.
pub struct BrokerClient {
    http: reqwest::Client,
    worker_url: String,
    worker_id: String,
    broker_id: String,
    key: Arc<SigningKey>,
}

impl BrokerClient {
    pub fn new(
        worker_url: impl Into<String>,
        worker_id: impl Into<String>,
        broker_id: impl Into<String>,
        key: Arc<SigningKey>,
    ) -> Self {
        Self {
            http: reqwest::Client::new(),
            worker_url: worker_url.into().trim_end_matches('/').to_string(),
            worker_id: worker_id.into(),
            broker_id: broker_id.into(),
            key,
        }
    }

    /// Issue a new `RemoteLease` signed with the broker's key. Called
    /// just before `submit_job`.
    pub fn issue_lease(&self, lease_id: String, ttl: Duration) -> RemoteLease {
        let issued_at_ms = unix_ms();
        let expires_at_ms = issued_at_ms + ttl.as_millis() as u64;
        RemoteLease {
            lease_id,
            worker_id: self.worker_id.clone(),
            generation: Generation::initial(),
            issued_at_ms,
            expires_at_ms,
            broker_signature: String::new(),
        }
        .sign(&self.key)
    }

    /// K-full-slice-3 — stream newline-delimited `RemoteTerminalEvent`
    /// JSON from a worker that chunks its response. Returns a Vec of
    /// events in arrival order; a future `_stream` variant returns a
    /// `futures::Stream` for truly incremental consumption.
    pub async fn submit_job_streaming(
        &self,
        request: RemoteJobRequest,
    ) -> Result<Vec<RemoteTerminalEvent>, HttpTransportError> {
        let env = self.sign_request(request);
        let url = format!("{}/v1/remote/jobs/stream", self.worker_url);
        let resp = self.http.post(&url).json(&env).send().await?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(HttpTransportError::Status {
                status: status.as_u16(),
                url,
                body: body_text,
            });
        }
        let mut out = Vec::new();
        for line in body_text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let ev: RemoteTerminalEvent = serde_json::from_str(line)
                .map_err(|e| HttpTransportError::BadResponseJson(format!("{line}: {e}")))?;
            out.push(ev);
        }
        Ok(out)
    }

    /// Shared signing path for POST payloads.
    fn sign_request(&self, request: RemoteJobRequest) -> AuthEnvelope<RemoteJobRequest> {
        let now = unix_ms();
        AuthEnvelope {
            payload: request,
            issuer: self.broker_id.clone(),
            audience: self.worker_id.clone(),
            signature: String::new(),
            issued_at_ms: now,
            expires_at_ms: now + 30_000,
        }
        .sign(&self.key)
    }

    /// Wrap a `RemoteJobRequest` in a signed `AuthEnvelope`, POST to
    /// `<worker_url>/v1/remote/jobs`, parse the terminal reply.
    pub async fn submit_job(
        &self,
        request: RemoteJobRequest,
    ) -> Result<RemoteTerminalEvent, HttpTransportError> {
        let env = self.sign_request(request);
        let url = format!("{}/v1/remote/jobs", self.worker_url);
        let resp = self.http.post(&url).json(&env).send().await?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(HttpTransportError::Status {
                status: status.as_u16(),
                url,
                body: body_text,
            });
        }
        serde_json::from_str::<RemoteTerminalEvent>(&body_text)
            .map_err(|e| HttpTransportError::BadResponseJson(e.to_string()))
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Generation, RemoteJobRequest, RemoteLease, RemoteTerminalEvent};
    use ed25519_dalek::SigningKey;
    use rand_core::OsRng;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    fn mk_key() -> SigningKey {
        SigningKey::generate(&mut OsRng)
    }

    fn mk_lease() -> RemoteLease {
        RemoteLease {
            lease_id: "l-1".into(),
            worker_id: "w-1".into(),
            generation: Generation(1),
            issued_at_ms: 1,
            expires_at_ms: 10_000,
            broker_signature: String::new(),
        }
    }

    fn mk_job_request(lease: RemoteLease) -> RemoteJobRequest {
        RemoteJobRequest {
            lease,
            job_id: "job-abc".into(),
            requirement_bytes: "req-bytes".into(),
            invocation_bytes: "inv-bytes".into(),
        }
    }

    struct Recording {
        bodies: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        reply: ResponseTemplate,
    }

    impl Respond for Recording {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&req.body) {
                self.bodies.lock().unwrap().push(v);
            }
            self.reply.clone()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submit_job_posts_signed_envelope_and_parses_terminal_reply() {
        let server = MockServer::start().await;
        let bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
        Mock::given(method("POST"))
            .and(path("/v1/remote/jobs"))
            .respond_with(Recording {
                bodies: bodies.clone(),
                reply: ResponseTemplate::new(200)
                    .set_body_json(json!({"kind": "Exited", "code": 0})),
            })
            .mount(&server)
            .await;

        let key = Arc::new(mk_key());
        let client = BrokerClient::new(server.uri(), "w-1", "broker-A", key.clone());
        let lease = client.issue_lease("l-1".into(), Duration::from_secs(60));
        lease
            .verify_with_key(&key.verifying_key())
            .expect("lease signature verifies");

        let outcome = client
            .submit_job(mk_job_request(lease))
            .await
            .expect("submit_job ok");
        match outcome {
            RemoteTerminalEvent::Exited { code: Some(0) } => {}
            other => panic!("unexpected terminal: {other:?}"),
        }

        // Captured POST body is a signed envelope — verify it.
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        let body = &bodies[0];
        let env: AuthEnvelope<RemoteJobRequest> =
            serde_json::from_value(body.clone()).expect("envelope json");
        assert_eq!(env.issuer, "broker-A");
        assert_eq!(env.audience, "w-1");
        env.verify_with_key(&key.verifying_key())
            .expect("worker-side signature verify");
        assert_eq!(env.payload.job_id, "job-abc");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submit_job_surfaces_non_2xx_as_status_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/remote/jobs"))
            .respond_with(ResponseTemplate::new(503).set_body_string("worker overloaded"))
            .mount(&server)
            .await;

        let key = Arc::new(mk_key());
        let client = BrokerClient::new(server.uri(), "w-1", "broker-A", key);
        let lease = mk_lease();
        let err = client.submit_job(mk_job_request(lease)).await.unwrap_err();
        match err {
            HttpTransportError::Status { status, body, .. } => {
                assert_eq!(status, 503);
                assert!(body.contains("worker overloaded"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submit_job_rejects_non_json_response() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/remote/jobs"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>not json</html>"))
            .mount(&server)
            .await;

        let key = Arc::new(mk_key());
        let client = BrokerClient::new(server.uri(), "w-1", "broker-A", key);
        let lease = mk_lease();
        let err = client.submit_job(mk_job_request(lease)).await.unwrap_err();
        assert!(matches!(err, HttpTransportError::BadResponseJson(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submit_job_streaming_parses_multiple_newline_delimited_events() {
        let server = MockServer::start().await;
        let body = format!(
            "{}\n{}\n{}\n",
            json!({"kind": "Exited", "code": 0}),
            json!({"kind": "Failed", "reason": "transient"}),
            json!({"kind": "LeaseExpired"}),
        );
        Mock::given(method("POST"))
            .and(path("/v1/remote/jobs/stream"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;

        let key = Arc::new(mk_key());
        let client = BrokerClient::new(server.uri(), "w-1", "broker-A", key);
        let events = client
            .submit_job_streaming(mk_job_request(mk_lease()))
            .await
            .expect("submit_job_streaming ok");
        assert_eq!(events.len(), 3);
        assert!(matches!(events[0], RemoteTerminalEvent::Exited { code: Some(0) }));
        assert!(matches!(events[1], RemoteTerminalEvent::Failed { .. }));
        assert!(matches!(events[2], RemoteTerminalEvent::LeaseExpired));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submit_job_streaming_rejects_invalid_json_line() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/remote/jobs/stream"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not-json\n"))
            .mount(&server)
            .await;

        let key = Arc::new(mk_key());
        let client = BrokerClient::new(server.uri(), "w-1", "broker-A", key);
        let err = client
            .submit_job_streaming(mk_job_request(mk_lease()))
            .await
            .unwrap_err();
        assert!(matches!(err, HttpTransportError::BadResponseJson(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submit_job_streaming_tolerates_blank_lines() {
        let server = MockServer::start().await;
        let body = format!(
            "\n{}\n\n{}\n",
            json!({"kind": "Exited", "code": 7}),
            json!({"kind": "LeaseExpired"}),
        );
        Mock::given(method("POST"))
            .and(path("/v1/remote/jobs/stream"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        let key = Arc::new(mk_key());
        let client = BrokerClient::new(server.uri(), "w-1", "broker-A", key);
        let events = client
            .submit_job_streaming(mk_job_request(mk_lease()))
            .await
            .unwrap();
        assert_eq!(events.len(), 2);
    }

    #[tokio::test]
    async fn issue_lease_sets_expiry_via_ttl() {
        let key = Arc::new(mk_key());
        let client = BrokerClient::new("http://localhost", "w-1", "broker-A", key);
        let lease = client.issue_lease("l-x".into(), Duration::from_secs(30));
        assert!(lease.expires_at_ms > lease.issued_at_ms);
        assert_eq!(
            lease.expires_at_ms - lease.issued_at_ms,
            30_000,
            "ttl should be exactly 30s in ms"
        );
    }
}
