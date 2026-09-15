//! FC-0030 Slack Web API ContactEndpoint adapter.
//!
//! Normative references:
//!
//! * FC-0030 §7.1 — `fc-contact-adapter-slack`. Rendering is done
//!   as Slack Block Kit (section + actions blocks) so a real
//!   integration can hand the same [`SlackMessage`] to
//!   `chat.postMessage` verbatim.
//! * FC-0030 §8.1 — the rendered section MUST NOT reveal the
//!   challenge body, MUST NOT carry a bearer token, and MUST NOT
//!   include a URL whose contents constitute authorization when
//!   clicked. The `[Review]` action's `url` is a caller-supplied
//!   placeholder pointing at the human's FortuneCookie client
//!   home; clicking it MUST open a page that then authenticates
//!   before offering any authorization surface (§2.1).
//! * FC-0030 §2.1 — `Ok(DeliveryReceipt)` means "the message was
//!   handed to the Slack transport". It never means the human has
//!   responded.
//!
//! # Slack Web API deferred
//!
//! A production adapter replaces [`SlackTransport::Sink`] with
//! [`SlackTransport::Api`] backed by a Slack Web API client. That
//! pulls `reqwest` + the Slack SDK; the MVP keeps the sink-only
//! shape and documents the delivered [`SlackMessage`] wire type
//! (Block Kit) so a follow-up can wrap `chat.postMessage` without
//! changing the trait boundary.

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
    /// Marker for a real Slack Web API POST. Carries the workspace
    /// base URL (e.g. `https://slack.com/api`) a production adapter
    /// would dial. Attempting to deliver via this variant returns
    /// [`DeliveryError::Unreachable`] in the MVP.
    Api {
        /// Slack Web API base URL.
        workspace_url: String,
    },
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
                SlackTransport::Api { workspace_url } => {
                    Err(DeliveryError::Unreachable(format!(
                        "slack chat.postMessage not wired in this build (base: {workspace_url})"
                    )))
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

    #[test]
    fn api_variant_is_marker_only_in_mvp() {
        let endpoint = SlackContactEndpoint::new(
            "#releases",
            SlackTransport::Api {
                workspace_url: "https://slack.com/api".into(),
            },
            "eng",
            "https://fc.example.com/",
        );
        let err = block_on(endpoint.deliver(&sample_challenge())).unwrap_err();
        assert!(matches!(err, DeliveryError::Unreachable(_)));
    }
}
