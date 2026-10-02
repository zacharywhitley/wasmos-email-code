//! Error type for the login + ensure-valid-token flows.
//!
//! `LoginError` deliberately keeps categories narrow and
//! consumer-actionable. Three of the variants carry structured
//! context callers specifically need to react to:
//!
//! - `BrowserLaunchFailed { url }` — the system browser could not
//!   be opened; the authorization URL is included so the CLI can
//!   fall back to telling the user *"open this URL manually"*
//!   (sealed design §D6).
//! - `StateMismatch` — adversarial-callback evidence; the caller
//!   should surface this distinctly from ordinary transport errors.
//!   (There is intentionally no `ReplayRejected` variant: the
//!   loopback listener is destroyed on first success, so a replayed
//!   browser hit lands on a closed socket, which is an OS-level
//!   connection-refused — never a reachable application state.)
//! - `ReLoginRequired(reason)` — refresh produced a terminal
//!   authentication rejection; the caller MUST re-run `login()`.
//!   This is NOT a transport failure.

use std::time::Duration;

use thiserror::Error;
use wasmos_tokens::{StoreError, TokenError};

/// All failure modes surfaced by `login(..)` and
/// `ensure_valid_token(..)`.
///
/// See module docs for the three variants callers specifically
/// program against.
#[derive(Debug, Error)]
pub enum LoginError {
    /// Transport-layer HTTP failure (DNS, TLS, network, etc.).
    #[error("http: {0}")]
    Http(String),

    /// OIDC discovery failed — the discovery document could not
    /// be fetched, parsed, or did not round-trip the issuer.
    #[error("discovery: {0}")]
    Discovery(String),

    /// Could not bind a loopback listener on the requested port.
    #[error("listener bind: {0}")]
    Bind(String),

    /// System browser could not be launched. The CLI should
    /// surface `url` to the user so they can open it manually —
    /// the loopback listener remains active until the hard
    /// `timeout` elapses.
    #[error("couldn't open browser (open this URL manually: {url})")]
    BrowserLaunchFailed {
        /// The authorization URL the browser would have been asked
        /// to open.
        url: String,
    },

    /// Hard timeout reached before the authorization-code
    /// callback arrived.
    #[error("timeout after {0:?}")]
    Timeout(Duration),

    /// Authorization callback carried a `state` that did not
    /// match the one issued when the dance started. Possible CSRF
    /// attempt; the flow was aborted without exchanging the code.
    #[error("state mismatch")]
    StateMismatch,

    /// Authorization server returned an explicit `error=` on the
    /// redirect (e.g. `access_denied`).
    #[error("authorization server error: {0}")]
    AsError(String),

    /// Underlying token-endpoint error (invalid grant, PKCE
    /// mismatch rejection, etc.).
    #[error("token: {0}")]
    Token(#[from] TokenError),

    /// Credential-store backend failure.
    #[error("store: {0}")]
    Store(#[from] StoreError),

    /// A refresh attempt failed terminally and no bootstrap path
    /// is available — the caller MUST re-run `login()`.
    #[error("re-login required: {0}")]
    ReLoginRequired(String),

    /// Catch-all for callback-shape violations that are not
    /// state mismatch or replay (e.g. missing both `code` and
    /// `error`, oversized header, malformed percent-encoding).
    #[error("malformed callback: {0}")]
    MalformedCallback(String),
}
