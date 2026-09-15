//! FC-0030 Slack Web API ContactEndpoint adapter.
//!
//! Normative references:
//!
//! * FC-0030 §7.1 — `fc-contact-adapter-slack`. Rendering is done
//!   as Slack Block Kit (section + actions blocks) so the same
//!   `SlackMessage` shape flows into either the in-memory sink used
//!   by tests or the real Slack `chat.postMessage` transport.
//! * FC-0030 §8.1 — the rendered section MUST NOT reveal the
//!   challenge body, MUST NOT carry a bearer token in the payload
//!   the human sees, and MUST NOT include a URL whose contents
//!   constitute authorization when clicked. The `[Review]` action's
//!   `url` is a caller-supplied placeholder pointing at the human's
//!   FortuneCookie client home; clicking it MUST open a page that
//!   then authenticates before offering any authorization surface
//!   (§2.1).
//! * FC-0030 §2.1 — `Ok(DeliveryReceipt)` means "Slack accepted the
//!   message for delivery". It never means the human has responded.
//!
//! # Transport variants
//!
//! [`SlackTransport::Sink`] captures every message in an
//! [`Arc<Mutex<Vec<SlackMessage>>>`] — used by unit tests and by
//! local demos that don't want to hit real Slack.
//!
//! [`SlackTransport::Api`] POSTs to Slack `chat.postMessage` via
//! [`reqwest::Client`]. The client and bot token stay inside the
//! variant; the rendered [`SlackMessage`] captured for downstream
//! observers still contains no bearer token.
//!
//! The trait method [`ContactEndpoint::deliver`] returns a plain
//! `Pin<Box<dyn Future>>` — the caller picks the runtime. Tests
//! that drive `SlackTransport::Api` use `#[tokio::test]`; the sink
//! path is runtime-agnostic and works under any executor.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use fc_human_contact::{
    Challenge, ContactEndpoint, DeliveryError, DeliveryFuture, DeliveryReceipt,
};

/// A single Block Kit block. Real Slack Block Kit has many block
/// types with rich schemas; the MVP represents the two we render
/// (`section` and `actions`) with the minimum a downstream
/// serializer needs to produce a valid `blocks` payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackBlock {
    /// Block Kit type identifier (`"section"`, `"actions"`).
    #[serde(rename = "type")]
    pub block_type: String,
    /// Rendered text (section body, or button label for actions).
    pub text: String,
}

/// A single sanitized Slack message captured by
/// [`SlackContactEndpoint`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackMessage {
    /// Channel id or DM identifier.
    pub channel: String,
    /// Ordered Block Kit blocks.
    pub blocks: Vec<SlackBlock>,
    /// Delivery timestamp (POSIX epoch seconds).
    pub delivered_at: i64,
}

/// Where a [`SlackContactEndpoint`] sends its payload.
#[derive(Clone)]
pub enum SlackTransport {
    /// In-memory sink — captures every message for test inspection.
    Sink(Arc<Mutex<Vec<SlackMessage>>>),
    /// Real Slack Web API transport. `base_url` is the endpoint the
    /// adapter POSTs to (production: `https://slack.com/api`; tests
    /// override to a wiremock server URL). `token` is a Slack bot
    /// token (`xoxb-…`); it is sent as `Authorization: Bearer …` and
    /// never appears in the [`SlackMessage`] captured for observers.
    Api {
        /// Reused HTTP client. Sharing avoids the per-call TLS
        /// handshake cost — Slack rate-limiting notwithstanding.
        client: reqwest::Client,
        /// Base URL, no trailing slash (e.g. `https://slack.com/api`).
        base_url: String,
        /// Slack bot token. Kept in the variant, never surfaced.
        token: String,
    },
}

impl SlackTransport {
    /// Convenience constructor for the real Slack Web API with a
    /// fresh [`reqwest::Client`]. Use this when you don't already
    /// have a client to share.
    pub fn slack_api(token: impl Into<String>) -> Self {
        Self::Api {
            client: reqwest::Client::new(),
            base_url: "https://slack.com/api".into(),
            token: token.into(),
        }
    }
}

/// FC-0030 §7.1 Slack adapter.
pub struct SlackContactEndpoint {
    channel_or_dm: String,
    transport: SlackTransport,
    label: String,
    /// The `[Review]` action-block URL. Placeholder in the MVP;
    /// production deployments set this to the operator's
    /// FortuneCookie client home.
    review_url: String,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl SlackContactEndpoint {
    /// Build an adapter for `channel_or_dm`. `review_url` is
    /// rendered as the `[Review]` action button target.
    pub fn new(
        channel_or_dm: impl Into<String>,
        transport: SlackTransport,
        label: impl Into<String>,
        review_url: impl Into<String>,
    ) -> Self {
        Self {
            channel_or_dm: channel_or_dm.into(),
            transport,
            label: label.into(),
            review_url: review_url.into(),
            now: Arc::new(|| 0),
        }
    }

    /// Same as [`Self::new`] with an injectable clock.
    pub fn with_clock(
        channel_or_dm: impl Into<String>,
        transport: SlackTransport,
        label: impl Into<String>,
        review_url: impl Into<String>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            channel_or_dm: channel_or_dm.into(),
            transport,
            label: label.into(),
            review_url: review_url.into(),
            now,
        }
    }
}

/// Render the sanitized Block Kit blocks for `challenge`.
fn render_blocks(challenge: &Challenge, review_url: &str) -> Vec<SlackBlock> {
    // Deliberately omits `challenge.prompt` per §8.1.
    let section = SlackBlock {
        block_type: "section".into(),
        text: format!(
            "*Authorization requested*\n\nRequest: `{}`\nAction: {}",
            challenge.request_id, challenge.action_class
        ),
    };
    let actions = SlackBlock {
        block_type: "actions".into(),
        text: format!("[Review] {review_url}"),
    };
    vec![section, actions]
}

/// Slack `chat.postMessage` response envelope (subset we care about).
#[derive(Debug, Deserialize)]
struct SlackApiResponse {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
}

impl ContactEndpoint for SlackContactEndpoint {
    fn transport_id(&self) -> &str {
        "slack"
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn deliver<'a>(&'a self, challenge: &'a Challenge) -> DeliveryFuture<'a> {
        let transport = self.transport.clone();
        let channel = self.channel_or_dm.clone();
        let review_url = self.review_url.clone();
        let now = Arc::clone(&self.now);
        let challenge = challenge.clone();
        Box::pin(async move {
            let delivered_at = (now)();
            if channel.trim().is_empty() {
                return Err(DeliveryError::Malformed(
                    "slack adapter channel is empty".into(),
                ));
            }
            if challenge.expires_at > 0 && delivered_at > challenge.expires_at {
                return Err(DeliveryError::Rejected(format!(
                    "challenge {} expired at {} (now {})",
                    challenge.id, challenge.expires_at, delivered_at
                )));
            }
            let msg = SlackMessage {
                channel: channel.clone(),
                blocks: render_blocks(&challenge, &review_url),
                delivered_at,
            };
            match transport {
                SlackTransport::Sink(sink) => {
                    sink.lock()
                        .expect("SlackContactEndpoint sink poisoned")
                        .push(msg);
                    Ok(DeliveryReceipt {
                        delivery_id: format!("slack-{}-{}", challenge.id, delivered_at),
                        delivered_at,
                    })
                }
                SlackTransport::Api {
                    client,
                    base_url,
                    token,
                } => {
                    let url = format!("{}/chat.postMessage", base_url.trim_end_matches('/'));
                    // Only channel + blocks travel. No prompt, no
                    // capability, no bearer token in the body.
                    let body = serde_json::json!({
                        "channel": msg.channel,
                        "blocks": msg.blocks,
                    });
                    let resp = client
                        .post(&url)
                        .bearer_auth(&token)
                        .json(&body)
                        .send()
                        .await
                        .map_err(|e| DeliveryError::Unreachable(format!("slack POST: {e}")))?;
                    let status = resp.status();
                    if !status.is_success() {
                        return Err(DeliveryError::Unreachable(format!(
                            "slack chat.postMessage returned HTTP {status}"
                        )));
                    }
                    let parsed: SlackApiResponse = resp
                        .json()
                        .await
                        .map_err(|e| DeliveryError::Rejected(format!("slack response body: {e}")))?;
                    if !parsed.ok {
                        return Err(DeliveryError::Rejected(format!(
                            "slack chat.postMessage error: {}",
                            parsed.error.as_deref().unwrap_or("unknown")
                        )));
                    }
                    Ok(DeliveryReceipt {
                        delivery_id: format!("slack-{}-{}", challenge.id, delivered_at),
                        delivered_at,
                    })
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_authz_request::RequestId;
    use fc_human_contact::ChallengeId;
    use std::future::Future;
    use std::pin::Pin;

    fn block_on<F: Future>(f: F) -> F::Output {
        use std::sync::Arc;
        use std::task::{Context, Poll, Wake, Waker};
        struct Noop;
        impl Wake for Noop {
            fn wake(self: Arc<Self>) {}
        }
        let waker = Waker::from(Arc::new(Noop));
        let mut cx = Context::from_waker(&waker);
        let mut f = Pin::from(Box::new(f));
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    fn sample_challenge() -> Challenge {
        Challenge {
            id: ChallengeId::new("HC-7"),
            request_id: RequestId::new("FC-7"),
            action_class: "deploy.prod".into(),
            prompt: Some("SECRET-PROMPT-DO-NOT-LEAK".into()),
            expires_at: 500,
        }
    }

    #[test]
    fn deliver_renders_block_kit_and_captures_in_sink() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = SlackContactEndpoint::new(
            "#releases",
            SlackTransport::Sink(Arc::clone(&sink)),
            "eng-channel",
            "https://fc.example.com/",
        );
        let receipt = block_on(endpoint.deliver(&sample_challenge())).expect("post ok");
        assert!(receipt.delivery_id.starts_with("slack-HC-7-"));
        let captured = sink.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let m = &captured[0];
        assert_eq!(m.channel, "#releases");
        assert_eq!(m.blocks.len(), 2);
        assert_eq!(m.blocks[0].block_type, "section");
        assert!(m.blocks[0].text.contains("FC-7"));
        assert!(m.blocks[0].text.contains("deploy.prod"));
        assert_eq!(m.blocks[1].block_type, "actions");
        assert!(m.blocks[1].text.contains("[Review]"));
        assert!(m.blocks[1].text.contains("https://fc.example.com/"));
        // §8.1 sanity: prompt body MUST NOT leak.
        let json = serde_json::to_string(m).unwrap();
        assert!(!json.contains("SECRET-PROMPT-DO-NOT-LEAK"));
    }

    #[test]
    fn empty_channel_is_malformed() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = SlackContactEndpoint::new(
            "   ",
            SlackTransport::Sink(sink),
            "eng",
            "https://fc.example.com/",
        );
        let err = block_on(endpoint.deliver(&sample_challenge())).unwrap_err();
        assert!(matches!(err, DeliveryError::Malformed(_)));
    }

    /// Wire-level test for the real Slack transport: intercept the
    /// POST with wiremock and verify (a) endpoint path, (b) bearer
    /// header presence + shape, (c) body carries channel + blocks
    /// only, and CRITICALLY (d) neither the challenge prompt nor
    /// any capability-shaped token leaves the process in the body.
    #[tokio::test]
    async fn api_transport_posts_sanitized_chat_postmessage() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        let server = MockServer::start().await;

        // Capture the raw request body so we can assert on
        // sanitization after the fact — wiremock matchers alone
        // can't easily test "does NOT contain X" over the whole
        // body.
        let bodies: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let bodies_capture = Arc::clone(&bodies);

        Mock::given(method("POST"))
            .and(path("/chat.postMessage"))
            .and(header("authorization", "Bearer xoxb-test-token"))
            .and(header("content-type", "application/json"))
            .respond_with(move |req: &Request| {
                bodies_capture
                    .lock()
                    .expect("bodies mutex")
                    .push(req.body.clone());
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "ok": true, "ts": "1700000000.000100" }))
            })
            .mount(&server)
            .await;

        let transport = SlackTransport::Api {
            client: reqwest::Client::new(),
            base_url: server.uri(),
            token: "xoxb-test-token".into(),
        };
        let endpoint = SlackContactEndpoint::new(
            "#releases",
            transport,
            "eng-channel",
            "https://fc.example.com/",
        );
        let receipt = endpoint
            .deliver(&sample_challenge())
            .await
            .expect("slack chat.postMessage returned ok=true");
        assert!(receipt.delivery_id.starts_with("slack-HC-7-"));

        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1, "exactly one POST to chat.postMessage");
        let body_str =
            std::str::from_utf8(&bodies[0]).expect("slack POST body is valid utf-8 json");
        let body_json: serde_json::Value =
            serde_json::from_str(body_str).expect("slack POST body parses as json");

        // Structural claims.
        assert_eq!(body_json.get("channel"), Some(&serde_json::json!("#releases")));
        let blocks = body_json
            .get("blocks")
            .and_then(|b| b.as_array())
            .expect("blocks array present");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].get("type"), Some(&serde_json::json!("section")));
        assert_eq!(blocks[1].get("type"), Some(&serde_json::json!("actions")));

        // §8.1 sanitization: prompt body MUST NOT leave the process.
        assert!(
            !body_str.contains("SECRET-PROMPT-DO-NOT-LEAK"),
            "challenge prompt leaked into Slack payload"
        );
        // §8.1 sanitization: bearer token MUST NOT appear in the
        // body — it is a request-header credential only.
        assert!(
            !body_str.contains("xoxb-test-token"),
            "bearer token leaked into Slack payload body"
        );
        // §8.1 sanitization: no capability-shaped token in the
        // body (FortuneCookie caps are the FC-XXX-signed form; we
        // never carry FC-issuer-derived capability material into a
        // human-facing message).
        assert!(
            !body_str.contains("cap:"),
            "capability token leaked into Slack payload body"
        );
    }

    /// Real transport surfaces `ok:false` Slack errors as
    /// [`DeliveryError::Rejected`] — the mock returns a canonical
    /// `channel_not_found` and we assert we propagate the message.
    #[tokio::test]
    async fn api_transport_reports_slack_error_as_rejected() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat.postMessage"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "ok": false, "error": "channel_not_found" })),
            )
            .mount(&server)
            .await;

        let transport = SlackTransport::Api {
            client: reqwest::Client::new(),
            base_url: server.uri(),
            token: "xoxb-test-token".into(),
        };
        let endpoint = SlackContactEndpoint::new(
            "#does-not-exist",
            transport,
            "eng",
            "https://fc.example.com/",
        );
        let err = endpoint.deliver(&sample_challenge()).await.unwrap_err();
        match err {
            DeliveryError::Rejected(msg) => {
                assert!(msg.contains("channel_not_found"), "propagates slack error: {msg}");
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    }
}
