//! FortuneCookie CLI daemon — the last-mile piece that closes the
//! FC-0030 human-response loop.
//!
//! Normative references:
//!
//! * FC-0030 §2.1 — delivery is NOT authorization. The daemon reads a
//!   sanitized [`CliDelivery`] line from the socket the CLI adapter's
//!   `CliTransport::Local` transport writes; only when the human
//!   picks `allow` or `deny` does the daemon actually mutate request
//!   state via the shared [`HumanResponseService`] or manager handle.
//!   Closing the socket without picking either leaves the request
//!   Waiting — the durable queue (§2.3) remains the fallback.
//! * FC-0030 §7.1 — CLI adapter shape. The daemon consumes the
//!   sanitized [`CliDelivery`] JSON projection the adapter writes —
//!   `challenge_id`, `request_id`, `action_class`, `label`,
//!   `delivered_at`. Nothing more. No prompt, no capability, no
//!   token. The rendered UI shows the request id and the action-class
//!   label only.
//! * FC-0030 §8.1 — sanitization. The daemon MUST render only what
//!   `CliDelivery` carries: showing anything else would require the
//!   adapter to send it, which §8.1 refuses. The two-line rendering
//!   below matches the spec's guidance and is regression-tested.
//! * FC-0030 §8.3 — auth boundary. The `caller` name the daemon
//!   passes to [`HumanResponseService::respond`] identifies the human
//!   who picked the decision. In an out-of-tree deployment this would
//!   come from an authenticated transport (SSH, an unlock-agent, a
//!   local socket peer's UID); for the MVP the caller name is
//!   configured statically at daemon construction. The response
//!   service enforces eligibility against the registry.
//!
//! # Shape
//!
//! The daemon is intentionally split so tests can drive the loop
//! without a real terminal:
//!
//! * [`CliDaemon`] holds the collaborators — the shared
//!   [`HumanResponseService`] (for allow), a manager handle (for
//!   deny), a caller-name identity, and a clock. Cloneable — every
//!   field is behind `Arc`.
//! * [`CliDaemon::serve_once`] runs one full "accept → read → prompt →
//!   respond" cycle against a caller-supplied
//!   [`tokio::net::UnixListener`] and a caller-supplied user-input
//!   channel (`AsyncRead + AsyncWrite`). The `fc-listen` binary passes
//!   real stdin/stdout; integration tests pass in-memory
//!   [`tokio::io::duplex`] halves so no tty is required.
//!
//! # Deny path — design tension
//!
//! Allow is a plain [`HumanResponseService::respond`] with
//! `SatisfiedValue::Boolean(true)`. The manager's reevaluation moves
//! the request to `Allowed` because every requirement is now
//! satisfied.
//!
//! Deny does NOT map onto `submit_fact(Boolean(false))` — the manager
//! treats a submitted value as "requirement satisfied", regardless of
//! its boolean payload, and would then transition the request to
//! `Allowed` because all requirements are marked satisfied. That is
//! semantically wrong.
//!
//! The FC-0030 §4.2 `human-response` WIT surface does not (yet)
//! expose a distinct "human refused" verb, so the daemon reaches
//! through the manager handle it also holds and drives the store's
//! `set_state(request_id, Denied, Some(Denied(_)))` transition
//! directly. That is the intended MVP shape until §4.2 grows an
//! explicit deny verb — see the module-level doc on
//! `fc-human-response` for the trajectory.

use std::path::Path;
use std::sync::Arc;

use fc_authz_request::{
    AuthorizationOutcome, Denial, RequestState, SatisfiedValue,
};
use fc_authz_manager::AuthorizationRequestManager;
use fc_contact_adapter_cli::CliDelivery;
use fc_human_contact::{Response, ResponseField};
use fc_human_response::{HumanResponseService, ResponseResult};

use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

/// What the human picked at the prompt.
///
/// * [`Decision::Allow`] — the human accepted; the daemon submits
///   [`SatisfiedValue::Boolean(true)`] through
///   [`HumanResponseService::respond`], which drives the manager
///   toward `Allowed`.
/// * [`Decision::Deny`] — the human refused; the daemon drives the
///   manager's store to `RequestState::Denied` directly (see module
///   doc on the deny path).
/// * [`Decision::Skip`] — the human wants to leave the challenge
///   Waiting; the daemon exits the cycle without responding, and the
///   caller may loop to accept the next delivery.
/// * [`Decision::Quit`] — the human wants the daemon to shut down;
///   the daemon exits without responding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    Skip,
    Quit,
}

/// Errors surfaced by [`CliDaemon::serve_once`].
#[derive(Debug, Error)]
pub enum DaemonError {
    /// Socket I/O failure — accept, read, or a malformed line.
    #[error("cli daemon i/o: {0}")]
    Io(String),
    /// The line off the socket did not decode as a [`CliDelivery`].
    #[error("cli daemon delivery decode: {0}")]
    DecodeDelivery(String),
    /// User-input channel failure — read of the keystroke line.
    #[error("cli daemon input: {0}")]
    Input(String),
    /// The shared [`HumanResponseService`] refused the response.
    #[error("cli daemon respond: {0}")]
    Respond(String),
    /// The manager's store refused the deny transition.
    #[error("cli daemon deny: {0}")]
    Deny(String),
}

/// The last-mile CLI daemon. Holds the collaborators
/// [`serve_once`](Self::serve_once) drives.
///
/// Cloneable — every collaborator is behind an `Arc`.
#[derive(Clone)]
pub struct CliDaemon {
    /// Shared response endpoint — the daemon calls `respond` on this
    /// when the human picks `allow`.
    response_service: HumanResponseService,
    /// Underlying request manager — the daemon reaches into
    /// [`AuthorizationRequestManager::store`] to drive the
    /// `Waiting → Denied` transition on `deny`. Also used for a
    /// pre-flight snapshot look-up so the rendered prompt can carry
    /// the current state (a challenge for an already-terminal request
    /// still prompts, but the daemon reports and skips submission).
    manager: Arc<AuthorizationRequestManager>,
    /// Authenticated caller name the daemon passes to
    /// [`HumanResponseService::respond`]. In an out-of-tree deployment
    /// this would come from the local socket peer's identity; for MVP
    /// it is set at construction.
    caller: String,
    /// POSIX-epoch clock the daemon stamps on the deny transition.
    /// Injectable for tests; defaults to a static value if omitted.
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl CliDaemon {
    /// Build a daemon with the caller-supplied collaborators.
    pub fn new(
        response_service: HumanResponseService,
        manager: Arc<AuthorizationRequestManager>,
        caller: impl Into<String>,
    ) -> Self {
        Self {
            response_service,
            manager,
            caller: caller.into(),
            now: Arc::new(|| 0),
        }
    }

    /// Override the daemon's clock. Tests inject a deterministic
    /// counter so the audit event on `Denied` stamps a predictable
    /// value.
    pub fn with_clock(mut self, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.now = now;
        self
    }

    /// Run one accept → read → prompt → respond cycle.
    ///
    /// * `listener` — already-bound
    ///   [`UnixListener`]. Caller binds
    ///   [`bind_socket`] (or their own listener) and passes it here so
    ///   there is no bind-vs-connect race with a caller that dispatches
    ///   a delivery concurrently.
    /// * `input` — reads the user's keystroke line (`a`/`d`/`s`/`q`
    ///   followed by newline). The `fc-listen` binary passes
    ///   [`tokio::io::stdin`]; the integration tests pass an in-memory
    ///   [`tokio::io::duplex`] half.
    /// * `output` — the daemon writes the two-line prompt here. Tests
    ///   inspect the written bytes to assert the FC-0030 §8.1
    ///   rendering constraint.
    ///
    /// Returns [`Some(Decision)`] on `a`/`d`/`s`/`q` (with any
    /// requested state mutation already applied), and [`None`] only
    /// when the incoming socket closed before delivering a full line
    /// (a rare protocol error the caller may ignore or log).
    pub async fn serve_once<R, W>(
        &self,
        listener: &UnixListener,
        mut input: R,
        mut output: W,
    ) -> Result<Option<Decision>, DaemonError>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let (stream, _addr) = listener
            .accept()
            .await
            .map_err(|e| DaemonError::Io(format!("accept: {e}")))?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| DaemonError::Io(format!("read_line: {e}")))?;
        if n == 0 {
            // Peer closed without writing anything — the delivery
            // never landed. The request stays Waiting (§2.1).
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\n', '\r']);
        let delivery: CliDelivery = serde_json::from_str(trimmed)
            .map_err(|e| DaemonError::DecodeDelivery(format!("{e}: {trimmed:?}")))?;

        // Render the sanitized two-line prompt. FC-0030 §8.1 —
        // nothing here reads from the challenge prompt body, because
        // the adapter never sends it. Only `CliDelivery` fields.
        //
        // First line: "Authorization request FC-<request-id>
        //              [<action-class>]"
        //   — `action_class` is a class name (not the prompt) and
        //     already comes off the sanitized projection.
        // Second line: the four-key menu.
        let prompt = format!(
            "Authorization request FC-{}  [{}]\n[a]llow  [d]eny  [s]kip  [q]uit\n> ",
            delivery.request_id, delivery.action_class,
        );
        output
            .write_all(prompt.as_bytes())
            .await
            .map_err(|e| DaemonError::Io(format!("write prompt: {e}")))?;
        output
            .flush()
            .await
            .map_err(|e| DaemonError::Io(format!("flush prompt: {e}")))?;

        // Read a single keystroke. `crossterm`'s raw mode is the
        // production shape (a real terminal); for MVP simplicity +
        // testability the daemon reads the first non-whitespace byte
        // off the input stream. A newline-terminated `a`/`d`/`s`/`q`
        // works for stdin without raw-mode setup, matches how
        // `read_line` behaves on a piped stdin, and lets the tests
        // feed input through a plain [`tokio::io::duplex`] pipe.
        let key = read_first_key(&mut input)
            .await
            .map_err(|e| DaemonError::Input(e))?;

        let decision = match key {
            b'a' | b'A' => Decision::Allow,
            b'd' | b'D' => Decision::Deny,
            b's' | b'S' => Decision::Skip,
            b'q' | b'Q' => Decision::Quit,
            other => {
                // Unrecognised keystroke — treat as skip. The request
                // stays Waiting; the operator can respond via another
                // channel (the durable queue, §2.3).
                let msg = format!(
                    "unrecognised keystroke {:?} — treating as skip\n",
                    other as char
                );
                let _ = output.write_all(msg.as_bytes()).await;
                let _ = output.flush().await;
                return Ok(Some(Decision::Skip));
            }
        };

        match decision {
            Decision::Allow => {
                self.dispatch_allow(&delivery).await?;
            }
            Decision::Deny => {
                self.dispatch_deny(&delivery).await?;
            }
            Decision::Skip | Decision::Quit => {
                // §2.1: no submission — request stays Waiting.
            }
        }

        Ok(Some(decision))
    }

    /// Allow path: build a [`Response`] with `Boolean(true)` and drive
    /// it through the shared [`HumanResponseService`].
    async fn dispatch_allow(&self, delivery: &CliDelivery) -> Result<ResponseResult, DaemonError> {
        let response = Response {
            challenge_id: delivery.challenge_id.clone(),
            // Per-response nonce; opaque bytes. Deterministic in MVP
            // (no CSPRNG dep) — the store's single-shot guard is what
            // actually prevents replays, per FC-0030 §8.5.
            nonce: vec![0xa1, 0x10, 0x00, 0x01],
            values: vec![ResponseField {
                key: delivery.action_class.clone(),
                value: SatisfiedValue::Boolean(true),
            }],
        };
        self.response_service
            .respond(&self.caller, response)
            .map_err(|e| DaemonError::Respond(e.to_string()))
    }

    /// Deny path: transition the request through the store to
    /// `Denied` with a "human-refused" [`Denial`]. See module doc.
    async fn dispatch_deny(&self, delivery: &CliDelivery) -> Result<(), DaemonError> {
        // Idempotency: if the request already transitioned (e.g. the
        // adapter re-delivered, or a policy-driven expiry landed
        // first), do nothing. The store rejects a set_state on an
        // already-terminal request; catching it here avoids surfacing
        // a spurious error to the human.
        let snapshot = self
            .manager
            .get(&delivery.request_id)
            .map_err(|e| DaemonError::Deny(format!("get snapshot: {e}")))?;
        if snapshot.state != RequestState::Waiting {
            return Ok(());
        }

        let denial = Denial {
            code: "fc.authz.human-refused".into(),
            message: format!(
                "human {caller} denied challenge {cid} for request {rid} (action {ac})",
                caller = self.caller,
                cid = delivery.challenge_id,
                rid = delivery.request_id,
                ac = delivery.action_class,
            ),
        };
        let now = (self.now)();
        self.manager
            .store()
            .set_state(
                &delivery.request_id,
                RequestState::Denied,
                Some(AuthorizationOutcome::Denied(denial)),
                now,
            )
            .map_err(|e| DaemonError::Deny(format!("set_state: {e}")))?;
        Ok(())
    }
}

/// Bind a Unix domain socket at `path`. Convenience wrapper — a caller
/// may bind their own listener and pass it to
/// [`CliDaemon::serve_once`]; the two paths are equivalent.
///
/// Unlinks any stale socket file at `path` first — a fresh listener
/// binds cleanly even if a previous daemon exited without cleanup.
#[cfg(unix)]
pub fn bind_socket(path: &Path) -> std::io::Result<UnixListener> {
    if path.exists() {
        // Best-effort: a caller-owned regular file at this path would
        // fail bind with EADDRINUSE anyway; remove() catches the
        // common case of a leftover socket without swallowing an
        // error the operator needs to see.
        let _ = std::fs::remove_file(path);
    }
    UnixListener::bind(path)
}

/// Non-Unix fallback — the daemon refuses to run.
#[cfg(not(unix))]
pub fn bind_socket(_path: &Path) -> std::io::Result<UnixListener> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "fc-cli-daemon requires Unix domain sockets; this platform is not supported",
    ))
}

/// Read the first non-whitespace byte off `input`. Consumes and
/// discards leading whitespace (newlines a caller writes as an input
/// terminator). Returns Err on EOF before any byte.
async fn read_first_key<R>(input: &mut R) -> Result<u8, String>
where
    R: AsyncRead + Unpin,
{
    let mut buf = [0u8; 1];
    loop {
        let n = input
            .read(&mut buf)
            .await
            .map_err(|e| format!("read keystroke: {e}"))?;
        if n == 0 {
            return Err("input closed before keystroke".into());
        }
        let b = buf[0];
        if !b.is_ascii_whitespace() {
            return Ok(b);
        }
    }
}
