//! FC-0030 SMTP email ContactEndpoint adapter.
//!
//! Normative references:
//!
//! * FC-0030 §7.1 — `fc-contact-adapter-email`. Rendering + template
//!   selection is a separate concern; this crate does the minimum
//!   plain-text rendering that satisfies §8.1 and hands the message
//!   to the caller-selected [`EmailTransport`].
//!   [`EmailTransport::Sink`] captures the rendered [`EmailMessage`]
//!   for tests; [`EmailTransport::Smtp`] hands the same sanitized
//!   [`lettre::Message`] to `lettre::AsyncSmtpTransport` on the
//!   configured SMTP relay (rustls-tls / ring — no OpenSSL).
//! * FC-0030 §8.1 — the subject line MUST NOT reveal the challenge
//!   body, MUST NOT carry a bearer token, and MUST NOT contain a
//!   URL whose contents constitute authorization when clicked. The
//!   rendered subject/body here follows those rules.
//! * FC-0030 §2.1 — `Ok(DeliveryReceipt)` here means "the email was
//!   handed to the SMTP transport" — not that the human read it or
//!   responded.
//!
//! # Transport variants
//!
//! [`EmailTransport::Sink`] captures every rendered [`EmailMessage`]
//! in an [`Arc<Mutex<Vec<EmailMessage>>>`] — used by unit tests and
//! local demos that don't want to dial an SMTP relay.
//!
//! [`EmailTransport::Smtp`] owns a pre-built
//! [`lettre::AsyncSmtpTransport`] (submission port 587 STARTTLS or
//! implicit-TLS port 465), the operator's `From` mailbox, and
//! optional credentials. `deliver` renders a sanitized
//! [`lettre::Message`] and calls
//! [`lettre::AsyncTransport::send`] to hand it to the relay.
//!
//! # Testing without dialing SMTP
//!
//! No lettre-compatible mock SMTP server ships with the workspace
//! (lettre's `AsyncStubTransport` accepts a `Message` but bypasses
//! the SMTP-config path, so it does not exercise the same code the
//! `Smtp` variant runs). Instead, the tests split into two shapes:
//!
//! 1. **Message-building** (`smtp_message_build_sanitized_envelope_and_body`)
//!    — calls the same `render_message` used inside the `Smtp`
//!    arm's `deliver`, asserts the [`lettre::Message`] carries the
//!    sanitized §8.1 subject + body and the caller-configured
//!    `From`/`To` envelope. This is the message the SMTP transport
//!    would send if the socket succeeded.
//! 2. **Unreachable** (`smtp_variant_unreachable_host_surfaces_as_unreachable`)
//!    — points a real `EmailTransport::Smtp` at `127.0.0.1:1`
//!    and asserts a socket error surfaces as
//!    [`DeliveryError::Unreachable`].
//!
//! Neither test dials a real SMTP server; the wire-body sanitization
//! guarantee is enforced by construction (the rendered
//! [`lettre::Message`] is the only thing `send` could serialize).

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

/// Which TLS layer the SMTP relay expects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmtpTls {
    /// Implicit TLS — RFC 8314 "submissions" port (465 by default).
    Implicit,
    /// STARTTLS on the submission port (587 by default). Starts
    /// plaintext, then upgrades before any credentials or message
    /// data crosses the wire; lettre aborts if the upgrade fails,
    /// so a downgrade attack is not possible.
    StartTls,
}

/// Where an [`EmailContactEndpoint`] sends its payload.
#[derive(Clone)]
pub enum EmailTransport {
    /// In-memory sink — captures every message for test inspection.
    Sink(Arc<Mutex<Vec<EmailMessage>>>),
    /// Real SMTP submission via `lettre::AsyncSmtpTransport`.
    ///
    /// The transport is built once (per instance) with the chosen
    /// TLS mode + credentials + `From` mailbox and reused for every
    /// `deliver` — the lettre `pool` feature keeps the connection
    /// warm between sends. The bearer credentials stay inside the
    /// transport; the captured [`EmailMessage`] observers see never
    /// carries them.
    Smtp {
        /// Pre-built lettre async transport, wrapped in an `Arc`
        /// because `EmailTransport` derives `Clone` and the underlying
        /// pool state is only useful when shared.
        transport: Arc<lettre::AsyncSmtpTransport<lettre::Tokio1Executor>>,
        /// The operator's `From` mailbox, as an already-validated
        /// `lettre::message::Mailbox`. Held outside the transport so
        /// each `deliver` doesn't re-parse it.
        from: lettre::message::Mailbox,
    },
}

impl EmailTransport {
    /// Convenience constructor for `EmailTransport::Smtp` that
    /// builds an `AsyncSmtpTransport` on the caller's behalf.
    ///
    /// * `relay` — SMTP host (e.g. `smtp.example.com`).
    /// * `tls` — [`SmtpTls::Implicit`] (submissions port 465) or
    ///   [`SmtpTls::StartTls`] (submission port 587).
    /// * `port` — optional port override. `None` uses lettre's
    ///   default for the chosen TLS mode.
    /// * `credentials` — optional `(username, password)` pair for
    ///   AUTH PLAIN / LOGIN.
    /// * `from` — the `From` mailbox in `"Name <addr@host>"` or
    ///   `"addr@host"` form.
    pub fn smtp(
        relay: impl Into<String>,
        tls: SmtpTls,
        port: Option<u16>,
        credentials: Option<(String, String)>,
        from: impl AsRef<str>,
    ) -> Result<Self, EmailTransportBuildError> {
        let relay = relay.into();
        let mut builder = match tls {
            SmtpTls::Implicit => lettre::AsyncSmtpTransport::<
                lettre::Tokio1Executor,
            >::relay(&relay)
            .map_err(|e| EmailTransportBuildError::Config(e.to_string()))?,
            SmtpTls::StartTls => lettre::AsyncSmtpTransport::<
                lettre::Tokio1Executor,
            >::starttls_relay(&relay)
            .map_err(|e| EmailTransportBuildError::Config(e.to_string()))?,
        };
        if let Some(p) = port {
            builder = builder.port(p);
        }
        if let Some((u, p)) = credentials {
            builder = builder.credentials(
                lettre::transport::smtp::authentication::Credentials::new(u, p),
            );
        }
        let transport = builder.build();
        let from = from
            .as_ref()
            .parse::<lettre::message::Mailbox>()
            .map_err(|e| EmailTransportBuildError::From(e.to_string()))?;
        Ok(Self::Smtp {
            transport: Arc::new(transport),
            from,
        })
    }
}

/// Config-time error building an [`EmailTransport::Smtp`].
#[derive(Debug, thiserror::Error)]
pub enum EmailTransportBuildError {
    /// The SMTP relay + TLS combination could not be initialised
    /// (unknown host, TLS trust-store failure).
    #[error("smtp transport config error: {0}")]
    Config(String),
    /// The `from` mailbox failed to parse.
    #[error("invalid From address: {0}")]
    From(String),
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

fn render_subject(challenge: &Challenge) -> String {
    format!(
        "[FortuneCookie] authorization request {}",
        challenge.request_id
    )
}

/// Build the sanitized `lettre::Message` that the `Smtp` variant
/// hands to `AsyncSmtpTransport::send`. Extracted so a
/// message-building test can assert on envelope + headers + body
/// without opening a socket.
pub fn render_message(
    from: &lettre::message::Mailbox,
    to: &lettre::message::Mailbox,
    challenge: &Challenge,
) -> Result<lettre::Message, DeliveryError> {
    lettre::Message::builder()
        .from(from.clone())
        .to(to.clone())
        .subject(render_subject(challenge))
        .body(render_body(challenge))
        .map_err(|e| DeliveryError::Malformed(format!("email message build: {e}")))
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
            let subject = render_subject(&challenge);
            let body = render_body(&challenge);
            let captured = EmailMessage {
                to: mailbox.clone(),
                subject,
                body,
                delivered_at,
            };
            match transport {
                EmailTransport::Sink(sink) => {
                    sink.lock()
                        .expect("EmailContactEndpoint sink poisoned")
                        .push(captured);
                    Ok(DeliveryReceipt {
                        delivery_id: format!("email-{}-{}", challenge.id, delivered_at),
                        delivered_at,
                    })
                }
                EmailTransport::Smtp { transport, from } => {
                    // Parse the recipient once per deliver. A
                    // malformed mailbox is a caller bug so surface
                    // as Malformed (no retry).
                    let to = mailbox
                        .parse::<lettre::message::Mailbox>()
                        .map_err(|e| {
                            DeliveryError::Malformed(format!(
                                "invalid recipient mailbox {mailbox:?}: {e}"
                            ))
                        })?;
                    let message = render_message(&from, &to, &challenge)?;
                    use lettre::AsyncTransport as _;
                    match transport.send(message).await {
                        Ok(_response) => Ok(DeliveryReceipt {
                            delivery_id: format!(
                                "email-{}-{}",
                                challenge.id, delivered_at
                            ),
                            delivered_at,
                        }),
                        Err(e) => {
                            // Lettre's SMTP `Error` bundles a few
                            // shapes: `permanent`/`transient` server
                            // responses vs. transport/connection
                            // failures. Any 4xx/5xx SMTP response is
                            // an endpoint-level refusal (Rejected);
                            // everything else — connection refused,
                            // timeouts, TLS failures — is a transport
                            // outage (Unreachable) that the delivery
                            // strategy can retry against the next
                            // endpoint.
                            if e.is_permanent() || e.is_transient() {
                                Err(DeliveryError::Rejected(format!(
                                    "smtp relay refused message: {e}"
                                )))
                            } else {
                                Err(DeliveryError::Unreachable(format!(
                                    "smtp relay unreachable: {e}"
                                )))
                            }
                        }
                    }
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

    /// Message-building test: exercise the exact code path the
    /// `Smtp` variant runs through `render_message`, assert on the
    /// serialized RFC 5322 form. No socket is opened.
    #[test]
    fn smtp_message_build_sanitized_envelope_and_body() {
        let from = "FortuneCookie <fortunecookie@example.com>"
            .parse::<lettre::message::Mailbox>()
            .unwrap();
        let to = "zach@example.com"
            .parse::<lettre::message::Mailbox>()
            .unwrap();
        let msg = render_message(&from, &to, &sample_challenge())
            .expect("message builds cleanly");
        let bytes = msg.formatted();
        let raw = std::str::from_utf8(&bytes).expect("lettre emits utf-8 rfc5322");

        // Envelope + subject in the wire message.
        assert!(raw.contains("From: FortuneCookie <fortunecookie@example.com>"));
        assert!(raw.contains("To: zach@example.com"));
        assert!(raw.contains("Subject: [FortuneCookie] authorization request FC-3"));
        // Body carries the sanitized §8.1 fields.
        assert!(raw.contains("release.approve"));
        assert!(raw.contains("[Review]"));

        // §8.1 sanitization: challenge prompt MUST NOT reach the
        // wire message.
        assert!(
            !raw.contains("SECRET-PROMPT-DO-NOT-LEAK"),
            "challenge prompt leaked into SMTP message body"
        );
        // §8.1 sanitization: no capability-shaped token in the body.
        assert!(
            !raw.contains("cap:"),
            "capability token leaked into SMTP message body"
        );
    }

    /// Pointing the `Smtp` variant at a closed port surfaces as
    /// `DeliveryError::Unreachable`, so the delivery strategy
    /// escalates to the next endpoint. Uses `127.0.0.1:1` as a
    /// reliably-refused port on every platform we build on.
    #[tokio::test]
    async fn smtp_variant_unreachable_host_surfaces_as_unreachable() {
        // `builder_dangerous` yields a plaintext SMTP transport
        // (no TLS handshake attempted) so the socket-connection
        // failure is what surfaces — we're testing our error
        // mapping, not the TLS stack.
        let transport = lettre::AsyncSmtpTransport::<lettre::Tokio1Executor>::builder_dangerous(
            "127.0.0.1",
        )
        .port(1)
        .timeout(Some(std::time::Duration::from_millis(500)))
        .build();
        let from = "fortunecookie@example.com"
            .parse::<lettre::message::Mailbox>()
            .unwrap();
        let endpoint = EmailContactEndpoint::new(
            "zach@example.com",
            EmailTransport::Smtp {
                transport: Arc::new(transport),
                from,
            },
            "primary",
        );
        let err = endpoint.deliver(&sample_challenge()).await.unwrap_err();
        match err {
            DeliveryError::Unreachable(msg) => {
                // Message shape: `smtp relay unreachable: …`.
                assert!(
                    msg.contains("unreachable") || msg.contains("connection"),
                    "unexpected Unreachable message: {msg}"
                );
            }
            other => panic!("expected Unreachable, got {other:?}"),
        }
    }

    /// The convenience constructor `EmailTransport::smtp` builds an
    /// SMTP transport for both TLS modes without dialing a socket.
    /// Verifies the operator-facing entry point compiles + returns
    /// a usable variant. Runs under `#[tokio::test]` because
    /// `AsyncSmtpTransportBuilder::build` spawns a pool worker on
    /// the current runtime — the socket is still not dialed.
    #[tokio::test]
    async fn smtp_convenience_constructor_builds_both_tls_modes() {
        let t = EmailTransport::smtp(
            "smtp.example.com",
            SmtpTls::Implicit,
            Some(465),
            Some(("u".into(), "p".into())),
            "fortunecookie@example.com",
        )
        .expect("implicit-tls builder ok");
        assert!(matches!(t, EmailTransport::Smtp { .. }));

        let t = EmailTransport::smtp(
            "smtp.example.com",
            SmtpTls::StartTls,
            None,
            None,
            "FortuneCookie <fortunecookie@example.com>",
        )
        .expect("starttls builder ok");
        assert!(matches!(t, EmailTransport::Smtp { .. }));
    }
}
