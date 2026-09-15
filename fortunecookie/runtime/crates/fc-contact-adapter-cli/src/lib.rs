//! FC-0030 CLI ContactEndpoint adapter — the simplest reference
//! transport, plus a real Unix-socket + desktop-notification path a
//! production `fc` daemon uses.
//!
//! Normative references:
//!
//! * FC-0030 §7.1 — `fc-contact-adapter-cli`. A production CLI
//!   dispatcher writes to a control socket + emits a desktop
//!   notification. The in-memory sink variant proves the
//!   delivery/response split under test; the [`CliTransport::Local`]
//!   variant is the real thing.
//! * FC-0030 §8.1 — notification payload constraints. The
//!   [`CliDelivery`] record intentionally does NOT carry a response
//!   capability, the full [`Challenge::prompt`] is dropped, and
//!   nothing here signs or authorizes anything on its own. The
//!   sanitisation posture is identical to the Slack / WasmOS / Email
//!   / WebPush adapters.
//! * FC-0030 §2.1 — delivery is not authorization. This adapter's
//!   `Ok(DeliveryReceipt)` means "the sanitized notification landed
//!   in the sink" or "the bytes made it onto the operator's control
//!   socket / an external notify command reported success", nothing
//!   more.
//!
//! # Transport variants
//!
//! [`CliTransport::Sink`] captures every delivered projection in a
//! shared [`Arc<Mutex<Vec<CliDelivery>>>`]. Used by unit tests and by
//! the FC-0030 end-to-end acceptance flow.
//!
//! [`CliTransport::Local`] talks to the operator's local workstation
//! over two channels:
//!
//! 1. **Unix domain socket** — writes a single JSON line carrying the
//!    sanitized [`CliDelivery`] projection to a caller-supplied
//!    socket path. The `fc` CLI daemon is expected to be running with
//!    `--listen`, reading one line per delivery. A missing socket
//!    reads as [`DeliveryError::Unreachable`] (the daemon isn't up).
//! 2. **Desktop notification** (best-effort) — spawns a
//!    caller-supplied external command (e.g. `notify-send`,
//!    `terminal-notifier`, a wrapper script) with two argv values
//!    appended: the action-class label and a fixed static message.
//!    argv is world-readable through `ps` on most Unix hosts, so the
//!    challenge prompt / any capability material MUST NOT appear
//!    there. A non-zero exit is logged, not fatal — a missing notify
//!    daemon must not cascade into a delivery failure. If BOTH
//!    channels fail, THEN the whole delivery is reported as
//!    [`DeliveryError::Unreachable`].
//!
//! On non-Unix hosts the [`CliTransport::Local`] variant is still
//! constructible (so operator code compiles) but delivery reports
//! [`DeliveryError::Unreachable`] with a clear "unix sockets not
//! available on this platform" detail; Unix-socket tests are gated
//! with `#[cfg(unix)]`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use fc_authz_request::RequestId;
use fc_human_contact::{
    Challenge, ChallengeId, ContactEndpoint, DeliveryError, DeliveryFuture, DeliveryReceipt,
};

/// A single sanitized delivery projection captured by
/// [`CliContactEndpoint`].
///
/// Fields are the strict FC-0030 §8.1 permitted set — challenge id,
/// enclosing request id, action class, delivery timestamp, and the
/// endpoint's own label. A test asserting the adapter did not leak
/// secrets can pattern-match this struct exhaustively; adding a new
/// field is a deliberate design decision reviewers will notice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliDelivery {
    /// Which challenge this delivery points at. Used by the human's
    /// CLI to open the FortuneCookie UI at the right
    /// `human-response.get-challenge(id)`.
    pub challenge_id: ChallengeId,
    /// Enclosing durable authorization request id. Rendered as
    /// "Request FC-913" in the human-visible message.
    pub request_id: RequestId,
    /// Short action-class label. Rendered as the top line.
    pub action_class: String,
    /// Endpoint label ("workstation-cli", "MBP", ...). UI hint.
    pub label: String,
    /// POSIX epoch seconds this delivery was captured. Delivery
    /// receipt echoes the same value.
    pub delivered_at: i64,
}

/// Backwards-compatible alias for [`CliDelivery`]. Historically the
/// sanitized projection was called `CliNotification`; the new
/// `CliDelivery` name matches the naming pattern the sibling
/// adapters use (`SlackMessage`, `WasmosPush`, `WebPushDelivery`,
/// `EmailMessage`). External callers that still spell it
/// `CliNotification` keep working.
pub type CliNotification = CliDelivery;

/// Where a [`CliContactEndpoint`] sends its payload.
///
/// `Sink` is the in-memory transport used by unit tests. `Local` is
/// the real transport a production `fc` daemon consumes.
#[derive(Clone)]
pub enum CliTransport {
    /// In-memory sink — captures every delivery for test inspection.
    Sink(Arc<Mutex<Vec<CliDelivery>>>),
    /// Real local transport: writes a JSON line to a caller-supplied
    /// Unix domain socket + fires an optional external notification
    /// command.
    Local {
        /// Filesystem path of the control socket the `fc` daemon is
        /// listening on. A missing / unbindable socket reads as
        /// [`DeliveryError::Unreachable`].
        socket_path: PathBuf,
        /// Caller-supplied external notification command. First
        /// element is the program name; the remaining elements are
        /// operator-controlled leading args (e.g.
        /// `["notify-send", "FortuneCookie"]`). This adapter appends
        /// TWO argv values automatically: the action-class label and
        /// a fixed static message. Nothing else — argv is
        /// world-readable via `ps`, so the challenge prompt and any
        /// capability material MUST NOT be added here.
        notify_command: Option<Vec<String>>,
    },
}

impl CliTransport {
    /// Factory: build a [`CliTransport::Local`] with no notification
    /// command — control socket only.
    pub fn local(socket_path: impl Into<PathBuf>) -> Self {
        Self::Local {
            socket_path: socket_path.into(),
            notify_command: None,
        }
    }

    /// Factory: build a [`CliTransport::Local`] with a notification
    /// command. Example: `["notify-send", "FortuneCookie"]`.
    pub fn local_with_notify(
        socket_path: impl Into<PathBuf>,
        notify_command: Vec<String>,
    ) -> Self {
        Self::Local {
            socket_path: socket_path.into(),
            notify_command: Some(notify_command),
        }
    }
}

/// FC-0030 §7.1 CLI adapter.
///
/// Holds a [`CliTransport`] variant. Delivery timestamps are
/// injectable so acceptance tests get deterministic bytes; defaults
/// to a static value (`0`) in [`CliContactEndpoint::new`].
pub struct CliContactEndpoint {
    /// Where the sanitized delivery goes.
    transport: CliTransport,
    /// Endpoint's human-facing label ("workstation-cli").
    endpoint_label: String,
    /// Delivery-timestamp source.
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl CliContactEndpoint {
    /// Build an adapter wired to a [`CliTransport::Sink`]. Kept as
    /// the historical entry point so the FC-0030 acceptance test in
    /// `fc-resolver-human` and any other in-tree callers keep
    /// compiling untouched.
    pub fn new(
        sink: Arc<Mutex<Vec<CliDelivery>>>,
        endpoint_label: impl Into<String>,
    ) -> Self {
        Self::with_transport(CliTransport::Sink(sink), endpoint_label)
    }

    /// Same as [`Self::new`] but with a caller-supplied clock.
    pub fn with_clock(
        sink: Arc<Mutex<Vec<CliDelivery>>>,
        endpoint_label: impl Into<String>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self::with_transport_and_clock(CliTransport::Sink(sink), endpoint_label, now)
    }

    /// Build an adapter around any [`CliTransport`] variant. Uses a
    /// static clock (`0`).
    pub fn with_transport(
        transport: CliTransport,
        endpoint_label: impl Into<String>,
    ) -> Self {
        Self {
            transport,
            endpoint_label: endpoint_label.into(),
            now: Arc::new(|| 0),
        }
    }

    /// Build an adapter around any [`CliTransport`] variant, with a
    /// caller-supplied clock.
    pub fn with_transport_and_clock(
        transport: CliTransport,
        endpoint_label: impl Into<String>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            transport,
            endpoint_label: endpoint_label.into(),
            now,
        }
    }
}

impl ContactEndpoint for CliContactEndpoint {
    fn transport_id(&self) -> &str {
        "cli"
    }

    fn label(&self) -> &str {
        &self.endpoint_label
    }

    fn deliver<'a>(&'a self, challenge: &'a Challenge) -> DeliveryFuture<'a> {
        let transport = self.transport.clone();
        let now = Arc::clone(&self.now);
        let endpoint_label = self.endpoint_label.clone();
        let challenge = challenge.clone();
        Box::pin(async move {
            let delivered_at = (now)();
            // §4.1: refuse challenges whose expiry has already passed
            // so a human is not spammed with an already-timed-out
            // prompt. `Malformed` — the caller made an
            // already-invalid request; no retry escalation.
            if challenge.expires_at > 0 && delivered_at > challenge.expires_at {
                return Err(DeliveryError::Malformed(format!(
                    "challenge {} expired at {} (now {})",
                    challenge.id, challenge.expires_at, delivered_at
                )));
            }
            let delivery = CliDelivery {
                challenge_id: challenge.id.clone(),
                request_id: challenge.request_id.clone(),
                action_class: challenge.action_class.clone(),
                label: endpoint_label,
                delivered_at,
            };
            let delivery_id = format!("cli-{}-{}", challenge.id, delivered_at);
            match transport {
                CliTransport::Sink(sink) => {
                    sink.lock()
                        .expect("CliContactEndpoint sink mutex poisoned")
                        .push(delivery);
                    Ok(DeliveryReceipt {
                        delivery_id,
                        delivered_at,
                    })
                }
                CliTransport::Local {
                    socket_path,
                    notify_command,
                } => local_deliver(socket_path, notify_command, delivery, delivery_id).await,
            }
        })
    }
}

/// Fixed human-facing prompt argv value. Intentionally hard-coded so
/// the challenge prompt / any capability material cannot leak into
/// argv (which is world-readable via `ps` on most Unix hosts).
const NOTIFY_STATIC_MESSAGE: &str = "Authorization request pending — check `fc pending`";

#[cfg(unix)]
async fn local_deliver(
    socket_path: PathBuf,
    notify_command: Option<Vec<String>>,
    delivery: CliDelivery,
    delivery_id: String,
) -> Result<DeliveryReceipt, DeliveryError> {
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixStream;

    let delivered_at = delivery.delivered_at;
    let action_class = delivery.action_class.clone();

    // Serialise the sanitized projection to a single JSON line. The
    // trailing '\n' lets the daemon `read_line` its inbound queue.
    let mut line = serde_json::to_vec(&delivery)
        .map_err(|e| DeliveryError::Malformed(format!("cli delivery encode: {e}")))?;
    line.push(b'\n');

    // Try the control-socket write first. Any I/O failure (missing
    // socket, permission denied, daemon crashed mid-write) is a
    // recoverable channel failure — the notification fallback below
    // may still succeed.
    let socket_result: Result<(), String> = async {
        let mut stream = UnixStream::connect(&socket_path)
            .await
            .map_err(|e| format!("connect {}: {e}", socket_path.display()))?;
        stream
            .write_all(&line)
            .await
            .map_err(|e| format!("write {}: {e}", socket_path.display()))?;
        stream
            .shutdown()
            .await
            .map_err(|e| format!("shutdown {}: {e}", socket_path.display()))?;
        Ok::<(), String>(())
    }
    .await;

    // Best-effort notification fallback. `None` skips this channel
    // entirely; a nonzero exit is logged but never fatal on its own.
    let notify_result: Option<Result<(), String>> = match notify_command {
        None => None,
        Some(cmd) => Some(fire_notify(cmd, &action_class).await),
    };

    if let Err(ref e) = socket_result {
        tracing::warn!(target: "fc_contact_adapter_cli", "cli socket write failed: {e}");
    }
    if let Some(Err(ref e)) = notify_result {
        tracing::warn!(target: "fc_contact_adapter_cli", "cli notify command failed: {e}");
    }

    match (socket_result, notify_result) {
        // Socket landed — the daemon has the message; notify was
        // best-effort and its outcome does not gate the receipt.
        (Ok(()), _) => Ok(DeliveryReceipt {
            delivery_id,
            delivered_at,
        }),
        // Socket failed, but the notify command reported success —
        // the operator was reached through the alternate channel.
        (Err(_), Some(Ok(()))) => Ok(DeliveryReceipt {
            delivery_id,
            delivered_at,
        }),
        // Both channels failed → the delivery is unreachable. Strategy
        // layer may escalate to the next endpoint.
        (Err(sock_err), Some(Err(notify_err))) => Err(DeliveryError::Unreachable(format!(
            "cli socket + notify both failed: socket={sock_err}; notify={notify_err}"
        ))),
        // Socket failed and no notify configured → unreachable.
        (Err(sock_err), None) => Err(DeliveryError::Unreachable(format!(
            "cli socket unreachable: {sock_err}"
        ))),
    }
}

#[cfg(not(unix))]
async fn local_deliver(
    _socket_path: PathBuf,
    _notify_command: Option<Vec<String>>,
    _delivery: CliDelivery,
    _delivery_id: String,
) -> Result<DeliveryReceipt, DeliveryError> {
    // FC-0030 §7.1 CLI adapter targets Unix operator workstations.
    // On non-Unix hosts (Windows), Unix domain sockets are not
    // portable enough to be worth a bespoke path; the sink variant
    // still works for tests and demos.
    Err(DeliveryError::Unreachable(
        "unix sockets not available on this platform".into(),
    ))
}

#[cfg(unix)]
async fn fire_notify(cmd: Vec<String>, action_class: &str) -> Result<(), String> {
    let Some((program, leading_args)) = cmd.split_first() else {
        return Err("empty notify command".into());
    };
    let mut command = tokio::process::Command::new(program);
    // Operator-controlled leading args first (e.g. the notification
    // title `notify-send` expects). Then the two adapter-controlled
    // args — action class + the fixed static prompt. Nothing more.
    for a in leading_args {
        command.arg(a);
    }
    command.arg(action_class);
    command.arg(NOTIFY_STATIC_MESSAGE);
    // Detach stdio — a missing terminal must not block the delivery
    // future on stdin/stdout write buffers.
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    let status = command
        .status()
        .await
        .map_err(|e| format!("spawn {program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} exit {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicI64, Ordering};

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
            id: ChallengeId::new("HC-1"),
            request_id: RequestId::new("FC-1"),
            action_class: "test.confirm".into(),
            prompt: Some("SECRET-PROMPT-SHOULD-NOT-LEAK".into()),
            expires_at: 100,
        }
    }

    fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let c = Arc::new(AtomicI64::new(10));
        Arc::new(move || c.fetch_add(1, Ordering::SeqCst))
    }

    #[test]
    fn deliver_captures_sanitized_notification() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = CliContactEndpoint::with_clock(
            Arc::clone(&sink),
            "workstation-cli",
            ticking_clock(),
        );
        let receipt = block_on(endpoint.deliver(&sample_challenge())).expect("delivery ok");
        assert!(receipt.delivery_id.starts_with("cli-HC-1-"));
        let captured = sink.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let n = &captured[0];
        assert_eq!(n.challenge_id, ChallengeId::new("HC-1"));
        assert_eq!(n.request_id, RequestId::new("FC-1"));
        assert_eq!(n.action_class, "test.confirm");
        assert_eq!(n.label, "workstation-cli");
    }

    #[test]
    fn notification_does_not_carry_prompt_body_or_secrets() {
        // FC-0030 §8.1 — a notification MUST NOT carry a bearer
        // token, response capability, or the full challenge body.
        // The struct's exhaustive field list (asserted below) makes
        // this an at-review-time check.
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = CliContactEndpoint::new(Arc::clone(&sink), "cli-1");
        block_on(endpoint.deliver(&sample_challenge())).unwrap();
        let captured = sink.lock().unwrap();
        // Serialize the notification and grep for the prompt body —
        // a regression that includes the prompt would fail here.
        let json = serde_json::to_string(&captured[0]).unwrap();
        assert!(
            !json.contains("SECRET-PROMPT-SHOULD-NOT-LEAK"),
            "prompt body leaked into notification: {json}"
        );
        // And nothing that looks like a capability / token.
        assert!(!json.to_lowercase().contains("capability"));
        assert!(!json.to_lowercase().contains("token"));
    }

    #[test]
    fn expired_challenge_is_refused_as_malformed() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(AtomicI64::new(1000));
        let now: Arc<dyn Fn() -> i64 + Send + Sync> =
            Arc::new(move || clock.load(Ordering::SeqCst));
        let endpoint = CliContactEndpoint::with_clock(Arc::clone(&sink), "cli", now);
        let mut expired = sample_challenge();
        expired.expires_at = 100;
        let err = block_on(endpoint.deliver(&expired)).unwrap_err();
        assert!(matches!(err, DeliveryError::Malformed(_)));
        assert_eq!(sink.lock().unwrap().len(), 0);
    }

    // -------------------------------------------------------------
    // `CliTransport::Local` wire-level tests. Unix-only — Windows
    // hosts fall through the `#[cfg(not(unix))]` graceful branch,
    // which is exercised only at compile time.
    // -------------------------------------------------------------

    #[cfg(unix)]
    #[tokio::test]
    async fn local_transport_writes_sanitized_json_to_socket() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::net::UnixListener;

        let dir = tempfile::tempdir().expect("tempdir");
        let socket_path = dir.path().join("fc.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind unix socket");

        // Accept one connection and read one JSON line off it.
        let accept_task = tokio::spawn(async move {
            let (stream, _addr) = listener.accept().await.expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.expect("read line");
            line
        });

        let endpoint = CliContactEndpoint::with_transport_and_clock(
            CliTransport::local(&socket_path),
            "workstation-cli",
            ticking_clock(),
        );
        let receipt = endpoint
            .deliver(&sample_challenge())
            .await
            .expect("local delivery succeeds when the daemon is up");
        assert!(receipt.delivery_id.starts_with("cli-HC-1-"));

        let line = accept_task.await.expect("accept task join");
        assert!(line.ends_with('\n'), "daemon reads a newline-terminated JSON line");
        let json: serde_json::Value =
            serde_json::from_str(line.trim_end()).expect("valid json line");

        // Structural claims — the sanitized §8.1 field set.
        assert_eq!(json["challenge_id"], serde_json::json!("HC-1"));
        assert_eq!(json["request_id"], serde_json::json!("FC-1"));
        assert_eq!(json["action_class"], serde_json::json!("test.confirm"));
        assert_eq!(json["label"], serde_json::json!("workstation-cli"));
        assert!(json.get("delivered_at").is_some());

        // §8.1 sanitisation: no prompt, no capability, no token.
        assert!(
            !line.contains("SECRET-PROMPT-SHOULD-NOT-LEAK"),
            "prompt body leaked onto the control socket: {line}"
        );
        let lower = line.to_lowercase();
        assert!(!lower.contains("capability"));
        assert!(!lower.contains("token"));
        assert!(!lower.contains("bearer"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn local_transport_missing_socket_is_unreachable() {
        // Point at a path that does NOT exist (the daemon is not up).
        // With no notify command configured, this is the pure "both
        // channels are dead" case and MUST surface as Unreachable so
        // the strategy layer can escalate to the next endpoint.
        let dir = tempfile::tempdir().expect("tempdir");
        let socket_path = dir.path().join("no-such-daemon.sock");

        let endpoint = CliContactEndpoint::with_transport_and_clock(
            CliTransport::local(&socket_path),
            "workstation-cli",
            ticking_clock(),
        );
        let err = endpoint
            .deliver(&sample_challenge())
            .await
            .expect_err("missing socket is Unreachable");
        match err {
            DeliveryError::Unreachable(msg) => {
                assert!(
                    msg.contains("connect") || msg.contains("cli socket"),
                    "propagates the socket error detail: {msg}"
                );
            }
            other => panic!("expected Unreachable, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn local_transport_notify_command_failure_does_not_fail_delivery() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::net::UnixListener;

        // Live listener so the control-socket channel succeeds.
        let dir = tempfile::tempdir().expect("tempdir");
        let socket_path = dir.path().join("fc.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind unix socket");
        let accept_task = tokio::spawn(async move {
            let (stream, _addr) = listener.accept().await.expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.expect("read line");
            line
        });

        // `false(1)` exits nonzero. A failing notify command MUST
        // NOT poison the delivery — the socket channel succeeded.
        let endpoint = CliContactEndpoint::with_transport_and_clock(
            CliTransport::local_with_notify(&socket_path, vec!["false".into()]),
            "workstation-cli",
            ticking_clock(),
        );
        let receipt = endpoint
            .deliver(&sample_challenge())
            .await
            .expect("delivery still succeeds when notify exits nonzero");
        assert!(receipt.delivery_id.starts_with("cli-HC-1-"));

        // And the socket really did receive the sanitized line.
        let line = accept_task.await.expect("accept task join");
        assert!(line.contains("\"challenge_id\":\"HC-1\""));
    }
}
