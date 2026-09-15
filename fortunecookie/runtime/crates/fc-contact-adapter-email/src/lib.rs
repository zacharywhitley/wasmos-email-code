//! FC-0030 SMTP email ContactEndpoint adapter.
//!
//! Normative references:
//!
//! * FC-0030 §7.1 — `fc-contact-adapter-email`. Rendering + template
//!   selection is a separate concern; this crate does the minimum
//!   plain-text rendering that satisfies §8.1 and hands the message
//!   to the caller-selected [`EmailTransport`].
//! * FC-0030 §8.1 — the subject line MUST NOT reveal the challenge
//!   body, MUST NOT carry a bearer token, and MUST NOT contain a
//!   URL whose contents constitute authorization when clicked. The
//!   rendered subject/body here follows those rules.
//! * FC-0030 §2.1 — `Ok(DeliveryReceipt)` here means "the email was
//!   handed to the SMTP transport" — not that the human read it or
//!   responded.
//!
//! # SMTP transport deferred
//!
//! A production adapter replaces [`EmailTransport::Sink`] with
//! [`EmailTransport::Smtp`] backed by `lettre`. That drags OpenSSL
//! or rustls in, so the MVP keeps the sink-only shape and documents
//! the delivered [`EmailMessage`] wire type so a follow-up can wrap
//! `lettre::AsyncSmtpTransport` without changing the trait boundary.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use fc_human_contact::{
    Challenge, ContactEndpoint, DeliveryError, DeliveryFuture, DeliveryReceipt,
};

/// A single rendered email captured by [`EmailContactEndpoint`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailMessage {
    /// Recipient mailbox.
    pub to: String,
    /// Subject line — always `[FortuneCookie] authorization request <req-id>`.
    pub subject: String,
    /// Plain-text body. Renders the sanitized §8.1 fields plus a
    /// `[Review]` line pointing at the operator's FortuneCookie
    /// client.
    pub body: String,
    /// Delivery timestamp (POSIX epoch seconds).
    pub delivered_at: i64,
}

/// Where an [`EmailContactEndpoint`] sends its payload.
#[derive(Clone)]
pub enum EmailTransport {
    /// In-memory sink — captures every message for test inspection.
    Sink(Arc<Mutex<Vec<EmailMessage>>>),
    /// Marker for a real SMTP submission. Carries the SMTP relay
    /// host + port a production adapter would dial. Attempting to
    /// deliver via this variant returns [`DeliveryError::Unreachable`]
    /// in the MVP.
    Smtp {
        /// SMTP relay host (e.g. `smtp.example.com`).
        host: String,
        /// SMTP relay port (25, 465, 587).
        port: u16,
    },
}

/// FC-0030 §7.1 email adapter.
pub struct EmailContactEndpoint {
    mailbox: String,
    transport: EmailTransport,
    label: String,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl EmailContactEndpoint {
    /// Build an adapter for `mailbox`. Uses a static clock (0).
    pub fn new(
        mailbox: impl Into<String>,
        transport: EmailTransport,
        label: impl Into<String>,
    ) -> Self {
        Self {
            mailbox: mailbox.into(),
            transport,
            label: label.into(),
            now: Arc::new(|| 0),
        }
    }

    /// Same as [`Self::new`] with an injectable clock.
    pub fn with_clock(
        mailbox: impl Into<String>,
        transport: EmailTransport,
        label: impl Into<String>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            mailbox: mailbox.into(),
            transport,
            label: label.into(),
            now,
        }
    }
}

/// Render the sanitized §8.1 body for `challenge`. Kept as a
/// standalone fn so a review can grep the exact string a recipient
/// will see; also makes the body diffable without spinning the
/// transport.
fn render_body(challenge: &Challenge) -> String {
    // Deliberately does NOT include `challenge.prompt` — §8.1 says
    // the notification MUST NOT carry the full challenge body. A
    // production template may render `prompt` when the operator
    // opts in per challenge-class; the MVP default is to drop it.
    format!(
        "Authorization requested\n\
         \n\
         Request: {req}\n\
         Action:  {act}\n\
         \n\
         [Review] Open your FortuneCookie client to review request {req}.\n",
        req = challenge.request_id,
        act = challenge.action_class,
    )
}

impl ContactEndpoint for EmailContactEndpoint {
    fn transport_id(&self) -> &str {
        "email"
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn deliver<'a>(&'a self, challenge: &'a Challenge) -> DeliveryFuture<'a> {
        let transport = self.transport.clone();
        let mailbox = self.mailbox.clone();
        let now = Arc::clone(&self.now);
        let challenge = challenge.clone();
        Box::pin(async move {
            let delivered_at = (now)();
            if mailbox.trim().is_empty() {
                return Err(DeliveryError::Malformed(
                    "email adapter mailbox is empty".into(),
                ));
            }
            if challenge.expires_at > 0 && delivered_at > challenge.expires_at {
                return Err(DeliveryError::Rejected(format!(
                    "challenge {} expired at {} (now {})",
                    challenge.id, challenge.expires_at, delivered_at
                )));
            }
            let subject = format!(
                "[FortuneCookie] authorization request {}",
                challenge.request_id
            );
            let body = render_body(&challenge);
            let msg = EmailMessage {
                to: mailbox.clone(),
                subject,
                body,
                delivered_at,
            };
            match transport {
                EmailTransport::Sink(sink) => {
                    sink.lock()
                        .expect("EmailContactEndpoint sink poisoned")
                        .push(msg);
                    Ok(DeliveryReceipt {
                        delivery_id: format!("email-{}-{}", challenge.id, delivered_at),
                        delivered_at,
                    })
                }
                EmailTransport::Smtp { host, port } => {
                    Err(DeliveryError::Unreachable(format!(
                        "smtp submission not wired in this build (target: {host}:{port})"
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
            id: ChallengeId::new("HC-3"),
            request_id: RequestId::new("FC-3"),
            action_class: "release.approve".into(),
            prompt: Some("SECRET-PROMPT-DO-NOT-LEAK".into()),
            expires_at: 500,
        }
    }

    #[test]
    fn deliver_renders_subject_and_body_and_captures_in_sink() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = EmailContactEndpoint::new(
            "zach@example.com",
            EmailTransport::Sink(Arc::clone(&sink)),
            "primary",
        );
        let receipt = block_on(endpoint.deliver(&sample_challenge())).expect("send ok");
        assert!(receipt.delivery_id.starts_with("email-HC-3-"));
        let captured = sink.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let m = &captured[0];
        assert_eq!(m.to, "zach@example.com");
        assert!(m.subject.starts_with("[FortuneCookie] authorization request"));
        assert!(m.subject.contains("FC-3"));
        assert!(m.body.contains("release.approve"));
        assert!(m.body.contains("[Review]"));
        // §8.1: subject and body MUST NOT reveal challenge body.
        assert!(!m.subject.contains("SECRET-PROMPT-DO-NOT-LEAK"));
        assert!(!m.body.contains("SECRET-PROMPT-DO-NOT-LEAK"));
    }

    #[test]
    fn empty_mailbox_is_malformed() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = EmailContactEndpoint::new(
            "   ",
            EmailTransport::Sink(sink),
            "primary",
        );
        let err = block_on(endpoint.deliver(&sample_challenge())).unwrap_err();
        assert!(matches!(err, DeliveryError::Malformed(_)));
    }

    #[test]
    fn smtp_variant_is_marker_only_in_mvp() {
        let endpoint = EmailContactEndpoint::new(
            "zach@example.com",
            EmailTransport::Smtp {
                host: "smtp.example.com".into(),
                port: 587,
            },
            "primary",
        );
        let err = block_on(endpoint.deliver(&sample_challenge())).unwrap_err();
        match err {
            DeliveryError::Unreachable(msg) => {
                assert!(msg.contains("smtp.example.com:587"));
            }
            other => panic!("expected Unreachable, got {other:?}"),
        }
    }
}
