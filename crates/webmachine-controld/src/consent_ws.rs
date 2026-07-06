//! UserConsent WebSocket bridge (server side).
//!
//! Task #22: the server-side of the WebAuthn `UserConsent` broker mode.
//! When a guest calls `webauthn-broker.assert()` and its manifest grant
//! specifies `mode = user-consent`, the host adapter dispatches into
//! [`ConsentRegistry::request_user_consent`]. That function:
//!
//! 1. Mints a fresh `req_id`.
//! 2. Registers a `PendingChallenge` with a `oneshot::Sender` that the
//!    (async) browser reply will fill.
//! 3. Snapshots the live browser tabs for the caller's `SessionId` and
//!    fans out a `ConsentPrompt` frame on each tab's mpsc queue.
//! 4. Awaits `tokio::time::timeout(deadline, oneshot_rx)`.
//! 5. On elapse: broadcasts `ConsentCancelled { reason:"timeout" }` to
//!    every tab and returns `WebauthnError::Timeout`.
//!
//! The browser side of the bridge is a JS module on the consent page.
//! Message shapes here MUST match the `web/consent/` design brief exactly.
//!
//! Scope note: this task deliberately does NOT wire the registry into any
//! guest-facing broker impl on execd. That is a follow-up (the WIT
//! `assert()` fn needs to become async first). The registry is
//! stand-alone and directly callable from anywhere in-process; hooking it
//! up on execd is a two-line change to `webauthn_broker.rs` later.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, Mutex};

use webmachine_types::principal::SessionId;

use crate::auth::now_ms;
use crate::ControlState;

/// Subprotocol string advertised by the client and echoed back on accept.
pub const CONSENT_SUBPROTOCOL: &str = "webmachine.consent.v1";

/// Subprotocol prefix carrying the bearer token (WebSocket clients cannot
/// set `Authorization: Bearer`, so we tunnel it in `Sec-WebSocket-Protocol`).
pub const BEARER_SUBPROTOCOL_PREFIX: &str = "bearer.";

/// Server-driven heartbeat cadence (seconds). Independent of the ceremony
/// timeout — this is transport-level liveness.
pub const HEARTBEAT_SECS: u64 = 25;

/// Cap on concurrent pending consent prompts per session (soft rate-limit
/// against a hostile guest spamming prompts).
pub const MAX_PENDING_PER_SESSION: usize = 8;

/// WebSocket close codes surfaced in the design.
#[allow(dead_code)]
pub const WS_CLOSE_MALFORMED: u16 = 4400;
pub const WS_CLOSE_SESSION_REVOKED: u16 = 4401;

/// Correlator between one in-flight guest `assert()` call and the browser
/// response. UUID v4, minted at prompt dispatch.
pub type ConsentReqId = String;

/// Opaque per-connection tab id. UUID v4, minted at WS accept.
pub type TabId = String;

// -------------------------------------------------------------------------
// Error surface
// -------------------------------------------------------------------------

/// Errors surfaced across the consent boundary. Mirrors the
/// `crate::host_service::wit_boundary::WebauthnError` shape the future
/// v86-component patch will use; kept controld-local for this task so we
/// don't cross-touch the guest crate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WebauthnError {
    /// Generic dispatch failure. Includes "no browser attached", mpsc
    /// send failures, serde errors, etc. `detail` is a human string.
    BrokerError { detail: String },
    /// Browser sent a `ConsentReject` — user tapped Deny, or the
    /// authenticator ceremony errored. The specific reason is captured in
    /// the audit log but not surfaced to the guest.
    UserDeclined,
    /// The `deadline_ms` on the prompt elapsed with no response.
    Timeout,
    /// The session was revoked mid-ceremony (`AuthState.revoke`).
    SessionRevoked { session_id: String },
}

impl std::fmt::Display for WebauthnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BrokerError { detail } => write!(f, "broker error: {}", detail),
            Self::UserDeclined => write!(f, "user declined"),
            Self::Timeout => write!(f, "timeout"),
            Self::SessionRevoked { session_id } => {
                write!(f, "session revoked: {}", session_id)
            }
        }
    }
}

impl std::error::Error for WebauthnError {}

// -------------------------------------------------------------------------
// Wire messages (browser <-> controld)
// -------------------------------------------------------------------------

/// Server-to-browser message. `type` is the discriminant.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// First frame after upgrade. Confirms accept, tells the client the
    /// heartbeat cadence, and replays any pending prompts still awaiting
    /// a browser response for this session (soft reconnect).
    Hello {
        tab_id: TabId,
        session_id_short: String,
        server_time_ms: u64,
        heartbeat_secs: u64,
        pending: Vec<ServerMessage>,
    },
    /// The main event — please sign this challenge.
    ConsentPrompt {
        req_id: ConsentReqId,
        machine_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        purpose: Option<String>,
        relying_party: String,
        allowed_origins: Vec<String>,
        challenge: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_credentials: Option<Vec<AllowCredential>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_verification: Option<String>,
        issued_at_ms: u64,
        deadline_ms: u64,
    },
    /// Dispose of `req_id` — timeout, revoke, or another tab won the race.
    ConsentCancelled {
        req_id: ConsentReqId,
        reason: String,
    },
    /// Reply to a client Ping.
    Pong { server_time_ms: u64 },
    /// The session backing this socket was revoked. Client should
    /// disconnect and route the user to the login page.
    SessionRevoked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllowCredential {
    pub id: String,
    #[serde(rename = "type")]
    pub cred_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transports: Option<Vec<String>>,
}

/// Browser-to-server message.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    ConsentApprove {
        req_id: ConsentReqId,
        credential_id: String,
        signature: String,
        client_data_json: String,
        authenticator_data: String,
        #[serde(default)]
        authenticator_attachment: Option<String>,
    },
    ConsentReject {
        req_id: ConsentReqId,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        detail: Option<String>,
    },
    Ping {
        #[serde(default)]
        #[allow(dead_code)]
        client_time_ms: u64,
    },
}

// -------------------------------------------------------------------------
// Delegated assertion (browser response payload)
// -------------------------------------------------------------------------

/// The successful outcome of a UserConsent ceremony. Fields are base64url-
/// encoded per WebAuthn convention. Mirrors what the guest-facing
/// `DelegatedAssertion` will look like in the follow-up WIT patch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DelegatedAssertion {
    pub credential_id: String,
    pub signature: String,
    pub client_data_json: String,
    pub authenticator_data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authenticator_attachment: Option<String>,
    pub issued_at_ms: u64,
}

// -------------------------------------------------------------------------
// Registry state
// -------------------------------------------------------------------------

/// One live browser socket for a session.
#[derive(Clone)]
pub struct BrowserTab {
    pub tab_id: TabId,
    pub session_id: SessionId,
    pub tx: mpsc::UnboundedSender<ServerMessage>,
    pub connected_at_ms: u64,
}

/// Outstanding `assert()` call awaiting a browser response.
#[allow(dead_code)]
pub struct PendingChallenge {
    pub session_id: SessionId,
    pub machine_id: String,
    pub reply: oneshot::Sender<Result<DelegatedAssertion, WebauthnError>>,
    /// The original `ConsentPrompt` message; kept so a reconnecting tab can
    /// be re-driven with the same request.
    pub prompt: ServerMessage,
    pub deadline_ms: u64,
    pub issued_at_ms: u64,
}

/// The consent registry — session→tabs, req_id→pending.
pub struct ConsentRegistry {
    tabs: Mutex<HashMap<SessionId, Vec<BrowserTab>>>,
    pending: Mutex<HashMap<ConsentReqId, PendingChallenge>>,
    pub default_timeout_secs: u64,
    pub max_pending_per_session: usize,
}

impl ConsentRegistry {
    pub fn new(default_timeout_secs: u64) -> Arc<Self> {
        Arc::new(Self {
            tabs: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            default_timeout_secs: if default_timeout_secs == 0 { 60 } else { default_timeout_secs },
            max_pending_per_session: MAX_PENDING_PER_SESSION,
        })
    }

    /// Snapshot counts for the diagnostic `/v1/consent/status` endpoint.
    pub async fn status_for(&self, session_id: &SessionId) -> (usize, usize) {
        let live_tabs = self
            .tabs
            .lock()
            .await
            .get(session_id)
            .map(|v| v.len())
            .unwrap_or(0);
        let pending = self
            .pending
            .lock()
            .await
            .values()
            .filter(|p| p.session_id == *session_id)
            .count();
        (live_tabs, pending)
    }

    /// Register a freshly-upgraded browser tab. Re-dispatches every pending
    /// prompt still owed to this session so a reconnecting tab picks up
    /// where the dropped one left off.
    pub async fn attach(&self, tab: BrowserTab) -> Vec<ServerMessage> {
        let pending_snapshot: Vec<ServerMessage> = {
            let pending = self.pending.lock().await;
            pending
                .values()
                .filter(|p| p.session_id == tab.session_id)
                .map(|p| p.prompt.clone())
                .collect()
        };
        self.tabs
            .lock()
            .await
            .entry(tab.session_id.clone())
            .or_default()
            .push(tab);
        pending_snapshot
    }

    /// Remove a browser tab (its socket dropped). Leaves pending prompts
    /// alone — another tab may still respond, or a reconnect within the
    /// ceremony timeout will re-drive them.
    pub async fn detach(&self, session_id: &SessionId, tab_id: &TabId) {
        let mut tabs = self.tabs.lock().await;
        if let Some(list) = tabs.get_mut(session_id) {
            list.retain(|t| t.tab_id != *tab_id);
            if list.is_empty() {
                tabs.remove(session_id);
            }
        }
    }

    /// Guest-facing broker entry point. Registers a pending challenge,
    /// dispatches it to every live tab, and awaits the first response
    /// under a `default_timeout_secs` deadline.
    pub async fn request_user_consent(
        &self,
        session_id: SessionId,
        machine_id: String,
        relying_party: String,
        allowed_origins: Vec<String>,
        challenge_b64: String,
        purpose: Option<String>,
        allow_credentials: Option<Vec<AllowCredential>>,
        user_verification: Option<String>,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        // Reject early if the session has no live browser — no point in
        // registering a pending entry that can't be delivered.
        let now = now_ms();
        let deadline_ms = now + self.default_timeout_secs * 1000;
        let req_id = uuid::Uuid::new_v4().to_string();

        let prompt = ServerMessage::ConsentPrompt {
            req_id: req_id.clone(),
            machine_id: machine_id.clone(),
            purpose,
            relying_party,
            allowed_origins,
            challenge: challenge_b64,
            allow_credentials,
            user_verification,
            issued_at_ms: now,
            deadline_ms,
        };

        // Snapshot the tabs before touching pending; if empty, fail fast.
        let tab_txs: Vec<mpsc::UnboundedSender<ServerMessage>> = {
            let tabs = self.tabs.lock().await;
            match tabs.get(&session_id) {
                Some(v) if !v.is_empty() => v.iter().map(|t| t.tx.clone()).collect(),
                _ => {
                    return Err(WebauthnError::BrokerError {
                        detail: "no browser attached to this session".into(),
                    });
                }
            }
        };

        // Soft rate-limit: cap concurrent pending prompts per session.
        {
            let pending = self.pending.lock().await;
            let outstanding = pending
                .values()
                .filter(|p| p.session_id == session_id)
                .count();
            if outstanding >= self.max_pending_per_session {
                return Err(WebauthnError::BrokerError {
                    detail: format!(
                        "too many pending consent prompts for this session ({})",
                        outstanding
                    ),
                });
            }
        }

        let (reply_tx, reply_rx) = oneshot::channel::<Result<DelegatedAssertion, WebauthnError>>();
        {
            let mut pending = self.pending.lock().await;
            pending.insert(
                req_id.clone(),
                PendingChallenge {
                    session_id: session_id.clone(),
                    machine_id,
                    reply: reply_tx,
                    prompt: prompt.clone(),
                    deadline_ms,
                    issued_at_ms: now,
                },
            );
        }

        // Fan the prompt out. mpsc::UnboundedSender::send failure just
        // means that tab dropped between snapshot and send; we log and
        // continue — another tab may still deliver.
        let mut delivered = 0usize;
        for tx in &tab_txs {
            if tx.send(prompt.clone()).is_ok() {
                delivered += 1;
            } else {
                tracing::warn!(req_id = %req_id, "consent: tab dropped mid-dispatch");
            }
        }
        if delivered == 0 {
            // Every tab we snapshotted has since dropped — drop the pending
            // entry, surface as broker error.
            self.pending.lock().await.remove(&req_id);
            return Err(WebauthnError::BrokerError {
                detail: "all browser tabs dropped before the prompt could be delivered".into(),
            });
        }

        // Wait for the first tab to answer.
        match tokio::time::timeout(
            Duration::from_secs(self.default_timeout_secs),
            reply_rx,
        )
        .await
        {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_recv_err)) => {
                // Sender dropped without sending — treated as broker error.
                self.pending.lock().await.remove(&req_id);
                Err(WebauthnError::BrokerError {
                    detail: "consent reply channel dropped".into(),
                })
            }
            Err(_elapsed) => {
                // Timeout: yank the pending entry so a late browser reply
                // is discarded, then fan a `consent_cancelled` frame out to
                // every live tab so the UI dismisses.
                let removed = self.pending.lock().await.remove(&req_id).is_some();
                if removed {
                    let tabs = self.tabs.lock().await;
                    if let Some(list) = tabs.get(&session_id) {
                        let msg = ServerMessage::ConsentCancelled {
                            req_id: req_id.clone(),
                            reason: "timeout".into(),
                        };
                        for tab in list {
                            let _ = tab.tx.send(msg.clone());
                        }
                    }
                }
                Err(WebauthnError::Timeout)
            }
        }
    }

    /// Called by the WS reader on `ConsentApprove` / `ConsentReject`. First
    /// browser wins because we `remove()` — a second tab's response finds
    /// nothing and is dropped with a warn log.
    pub async fn resolve(
        &self,
        req_id: &ConsentReqId,
        outcome: Result<DelegatedAssertion, WebauthnError>,
    ) {
        let entry = self.pending.lock().await.remove(req_id);
        match entry {
            Some(pending) => {
                if pending.reply.send(outcome).is_err() {
                    tracing::warn!(req_id = %req_id, "consent: reply receiver dropped");
                }
            }
            None => {
                tracing::warn!(req_id = %req_id, "consent: response for unknown req_id (late/duplicate)");
            }
        }
    }

    /// Handle `AuthState.revoke()` firing for `session_id`. Broadcast a
    /// `SessionRevoked` frame to every live tab of that session, drop the
    /// mpsc senders so writer tasks exit, and drain any pending challenges
    /// with `WebauthnError::SessionRevoked`.
    pub async fn on_session_revoked(&self, session_id: &SessionId) {
        // Drop tabs first so the outgoing SessionRevoked has a receiver to
        // reach. Clone the tab list to send after we release the tabs lock.
        let doomed_tabs: Vec<BrowserTab> = {
            let mut tabs = self.tabs.lock().await;
            tabs.remove(session_id).unwrap_or_default()
        };
        for tab in &doomed_tabs {
            let _ = tab.tx.send(ServerMessage::SessionRevoked);
        }

        // Drain matching pending entries.
        let mut pending = self.pending.lock().await;
        let matching: Vec<ConsentReqId> = pending
            .iter()
            .filter(|(_, v)| v.session_id == *session_id)
            .map(|(k, _)| k.clone())
            .collect();
        for req_id in matching {
            if let Some(p) = pending.remove(&req_id) {
                let _ = p.reply.send(Err(WebauthnError::SessionRevoked {
                    session_id: session_id.as_str().to_string(),
                }));
            }
        }
    }

    #[cfg(test)]
    pub async fn tab_count(&self, session_id: &SessionId) -> usize {
        self.tabs.lock().await.get(session_id).map(|v| v.len()).unwrap_or(0)
    }

    #[cfg(test)]
    pub async fn pending_count(&self) -> usize {
        self.pending.lock().await.len()
    }
}

// -------------------------------------------------------------------------
// axum handler: GET /v1/consent/ws
// -------------------------------------------------------------------------

/// Extract the `webmachine.consent.v1` subprotocol and the `bearer.<token>`
/// entry from `Sec-WebSocket-Protocol`. Client sends both as a comma-
/// separated list; server picks the first and validates the second.
fn parse_subprotocols(headers: &HeaderMap) -> (bool, Option<String>) {
    let mut has_v1 = false;
    let mut bearer: Option<String> = None;
    for hv in headers.get_all(axum::http::header::SEC_WEBSOCKET_PROTOCOL).iter() {
        let Ok(s) = hv.to_str() else { continue };
        for part in s.split(',') {
            let part = part.trim();
            if part == CONSENT_SUBPROTOCOL {
                has_v1 = true;
            } else if let Some(token) = part.strip_prefix(BEARER_SUBPROTOCOL_PREFIX) {
                if !token.is_empty() {
                    bearer = Some(token.to_string());
                }
            }
        }
    }
    (has_v1, bearer)
}

/// `GET /v1/consent/ws` upgrade handler.
///
/// Auth: `Sec-WebSocket-Protocol: webmachine.consent.v1, bearer.<sessionToken>`.
/// On success the server accepts the `webmachine.consent.v1` subprotocol.
pub async fn consent_ws_upgrade(
    State(state): State<ControlState>,
    ws: WebSocketUpgrade,
    headers: HeaderMap,
) -> Response {
    // Auth. If AuthState is absent (dev mode) we accept every socket under a
    // synthetic session id — same doctrine as the AuthedPrincipal extractor.
    let (has_v1, bearer) = parse_subprotocols(&headers);
    if !has_v1 {
        return (
            StatusCode::BAD_REQUEST,
            "missing 'webmachine.consent.v1' subprotocol",
        )
            .into_response();
    }

    let (session_id, _principal_id) = match state.auth.as_ref() {
        Some(auth) => {
            let Some(token) = bearer else {
                return (
                    StatusCode::UNAUTHORIZED,
                    "missing 'bearer.<token>' subprotocol",
                )
                    .into_response();
            };
            match auth.lookup_session(&token, now_ms()).await {
                Some(p) => (p.session_id.clone(), p.id.as_str().to_string()),
                None => {
                    return (StatusCode::UNAUTHORIZED, "invalid or expired session")
                        .into_response();
                }
            }
        }
        None => (
            SessionId::new(bearer.unwrap_or_else(|| "dev-session".to_string())),
            "dev".to_string(),
        ),
    };

    let consent = state.consent.clone();
    ws.protocols([CONSENT_SUBPROTOCOL])
        .on_upgrade(move |socket| run_socket(socket, consent, session_id))
}

/// Per-connection reader/writer/heartbeat loop.
pub(crate) async fn run_socket(
    socket: WebSocket,
    consent: Arc<ConsentRegistry>,
    session_id: SessionId,
) {
    let tab_id = uuid::Uuid::new_v4().to_string();
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerMessage>();
    let tab = BrowserTab {
        tab_id: tab_id.clone(),
        session_id: session_id.clone(),
        tx: tx.clone(),
        connected_at_ms: now_ms(),
    };
    let pending_replay = consent.attach(tab).await;

    // Prime the queue with the Hello + pending replay before we split.
    let hello = ServerMessage::Hello {
        tab_id: tab_id.clone(),
        session_id_short: session_id
            .as_str()
            .chars()
            .take(8)
            .collect::<String>(),
        server_time_ms: now_ms(),
        heartbeat_secs: HEARTBEAT_SECS,
        pending: pending_replay,
    };
    let _ = tx.send(hello);

    let (mut ws_tx, mut ws_rx) = socket.split();
    let session_for_reader = session_id.clone();
    let consent_for_reader = consent.clone();
    let tx_for_reader = tx.clone();
    let tab_id_for_reader = tab_id.clone();

    // Reader: parse ClientMessage, drive resolve()/pong.
    let reader = tokio::spawn(async move {
        while let Some(frame) = ws_rx.next().await {
            match frame {
                Ok(Message::Text(txt)) => {
                    match serde_json::from_str::<ClientMessage>(&txt) {
                        Ok(ClientMessage::ConsentApprove {
                            req_id,
                            credential_id,
                            signature,
                            client_data_json,
                            authenticator_data,
                            authenticator_attachment,
                        }) => {
                            let assertion = DelegatedAssertion {
                                credential_id,
                                signature,
                                client_data_json,
                                authenticator_data,
                                authenticator_attachment,
                                issued_at_ms: now_ms(),
                            };
                            consent_for_reader.resolve(&req_id, Ok(assertion)).await;
                        }
                        Ok(ClientMessage::ConsentReject { req_id, reason, detail }) => {
                            tracing::info!(
                                req_id = %req_id,
                                reason = ?reason,
                                detail = ?detail,
                                "consent: browser rejected"
                            );
                            consent_for_reader
                                .resolve(&req_id, Err(WebauthnError::UserDeclined))
                                .await;
                        }
                        Ok(ClientMessage::Ping { client_time_ms: _ }) => {
                            let _ = tx_for_reader.send(ServerMessage::Pong {
                                server_time_ms: now_ms(),
                            });
                        }
                        Err(e) => {
                            tracing::warn!("consent: malformed client frame: {}", e);
                            // Server-driven close on unknown/malformed frames.
                            break;
                        }
                    }
                }
                Ok(Message::Ping(_)) => {
                    // axum answers WS-level pings automatically; nothing to do.
                }
                Ok(Message::Pong(_)) | Ok(Message::Binary(_)) => {
                    // ignore
                }
                Ok(Message::Close(_)) => break,
                Err(e) => {
                    tracing::warn!(session=%session_for_reader.as_str(), tab=%tab_id_for_reader, "consent ws recv err: {}", e);
                    break;
                }
            }
        }
        // Reader done — drop the tx clone; writer sees rx close.
        drop(tx_for_reader);
    });

    // Writer + heartbeat: pump mpsc → WS text frames, driving a ping tick.
    let mut heartbeat =
        tokio::time::interval(Duration::from_secs(HEARTBEAT_SECS));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await; // consume the immediate first tick

    let mut revoked = false;
    loop {
        tokio::select! {
            maybe_msg = rx.recv() => {
                match maybe_msg {
                    Some(msg) => {
                        if matches!(msg, ServerMessage::SessionRevoked) {
                            revoked = true;
                        }
                        match serde_json::to_string(&msg) {
                            Ok(json) => {
                                if ws_tx.send(Message::Text(json.into())).await.is_err() {
                                    break;
                                }
                            }
                            Err(e) => {
                                tracing::error!("consent: serialize server msg failed: {}", e);
                            }
                        }
                        if revoked {
                            // Close with 4401 after telling the client why.
                            let _ = ws_tx
                                .send(Message::Close(Some(CloseFrame {
                                    code: WS_CLOSE_SESSION_REVOKED,
                                    reason: "session revoked".into(),
                                })))
                                .await;
                            break;
                        }
                    }
                    None => break,
                }
            }
            _ = heartbeat.tick() => {
                if ws_tx.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
        }
    }

    reader.abort();
    consent.detach(&session_id, &tab_id).await;
}


// -------------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(s: &str) -> SessionId {
        SessionId::new(s)
    }

    fn dummy_tab(reg: &ConsentRegistry, session: &SessionId) -> (BrowserTab, mpsc::UnboundedReceiver<ServerMessage>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let tab = BrowserTab {
            tab_id: uuid::Uuid::new_v4().to_string(),
            session_id: session.clone(),
            tx,
            connected_at_ms: 0,
        };
        let _ = reg;
        (tab, rx)
    }

    fn dummy_assertion() -> DelegatedAssertion {
        DelegatedAssertion {
            credential_id: "cred-b64".into(),
            signature: "sig-b64".into(),
            client_data_json: "cdj-b64".into(),
            authenticator_data: "ad-b64".into(),
            authenticator_attachment: Some("platform".into()),
            issued_at_ms: 1234,
        }
    }

    #[tokio::test]
    async fn attach_detach_tracks_tab_count() {
        let reg = ConsentRegistry::new(60);
        let s = sid("session-a");
        assert_eq!(reg.tab_count(&s).await, 0);
        let (tab, _rx) = dummy_tab(&reg, &s);
        let tab_id = tab.tab_id.clone();
        let replay = reg.attach(tab).await;
        assert!(replay.is_empty());
        assert_eq!(reg.tab_count(&s).await, 1);
        reg.detach(&s, &tab_id).await;
        assert_eq!(reg.tab_count(&s).await, 0);
    }

    #[tokio::test]
    async fn no_tab_yields_broker_error() {
        let reg = ConsentRegistry::new(60);
        let err = reg
            .request_user_consent(
                sid("nobody"),
                "m-1".into(),
                "example.com".into(),
                vec!["https://example.com".into()],
                "Y2hhbA".into(),
                None,
                None,
                None,
            )
            .await
            .unwrap_err();
        match err {
            WebauthnError::BrokerError { detail } => {
                assert!(detail.contains("no browser"));
            }
            other => panic!("expected BrokerError, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn approve_resolves_pending() {
        let reg = ConsentRegistry::new(60);
        let s = sid("session-approve");
        let (tab, mut rx) = dummy_tab(&reg, &s);
        reg.attach(tab).await;

        let reg2 = reg.clone();
        let s2 = s.clone();
        let handle = tokio::spawn(async move {
            reg2.request_user_consent(
                s2,
                "m-1".into(),
                "example.com".into(),
                vec!["https://example.com".into()],
                "Y2hhbA".into(),
                None,
                None,
                Some("preferred".into()),
            )
            .await
        });

        // Drain the outgoing prompt, extract the req_id.
        let msg = rx.recv().await.expect("prompt not delivered");
        let req_id = match msg {
            ServerMessage::ConsentPrompt { req_id, .. } => req_id,
            other => panic!("expected ConsentPrompt, got {:?}", other),
        };
        assert_eq!(reg.pending_count().await, 1);

        reg.resolve(&req_id, Ok(dummy_assertion())).await;
        let result = handle.await.unwrap().expect("assertion should be Ok");
        assert_eq!(result.credential_id, "cred-b64");
        assert_eq!(reg.pending_count().await, 0);
    }

    #[tokio::test]
    async fn reject_maps_to_user_declined() {
        let reg = ConsentRegistry::new(60);
        let s = sid("session-reject");
        let (tab, mut rx) = dummy_tab(&reg, &s);
        reg.attach(tab).await;

        let reg2 = reg.clone();
        let s2 = s.clone();
        let handle = tokio::spawn(async move {
            reg2.request_user_consent(
                s2,
                "m-1".into(),
                "example.com".into(),
                vec![],
                "Y2hhbA".into(),
                None,
                None,
                None,
            )
            .await
        });

        let req_id = match rx.recv().await.unwrap() {
            ServerMessage::ConsentPrompt { req_id, .. } => req_id,
            other => panic!("expected ConsentPrompt, got {:?}", other),
        };
        reg.resolve(&req_id, Err(WebauthnError::UserDeclined)).await;

        assert_eq!(handle.await.unwrap(), Err(WebauthnError::UserDeclined));
        assert_eq!(reg.pending_count().await, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_fires_cancelled_and_yields_timeout_err() {
        let reg = ConsentRegistry::new(1);
        let s = sid("session-timeout");
        let (tab, mut rx) = dummy_tab(&reg, &s);
        reg.attach(tab).await;

        let reg2 = reg.clone();
        let s2 = s.clone();
        let handle = tokio::spawn(async move {
            reg2.request_user_consent(
                s2,
                "m-1".into(),
                "example.com".into(),
                vec![],
                "Y2hhbA".into(),
                None,
                None,
                None,
            )
            .await
        });

        // The prompt is delivered immediately.
        let _prompt = rx.recv().await.expect("prompt");
        // Advance past the 1s deadline.
        tokio::time::advance(Duration::from_secs(2)).await;
        // Yield so the timeout branch runs.
        tokio::task::yield_now().await;

        let outcome = handle.await.unwrap();
        assert_eq!(outcome, Err(WebauthnError::Timeout));

        // The tab should see a ConsentCancelled fanout.
        let mut saw_cancel = false;
        while let Ok(msg) = tokio::time::timeout(Duration::from_millis(10), rx.recv()).await {
            if let Some(ServerMessage::ConsentCancelled { reason, .. }) = msg {
                assert_eq!(reason, "timeout");
                saw_cancel = true;
                break;
            }
        }
        assert!(saw_cancel, "ConsentCancelled must reach the tab");
        assert_eq!(reg.pending_count().await, 0);
    }

    #[tokio::test]
    async fn session_revoke_drains_pending() {
        let reg = ConsentRegistry::new(60);
        let s = sid("session-revoke");
        let (tab, mut rx) = dummy_tab(&reg, &s);
        reg.attach(tab).await;

        let reg2 = reg.clone();
        let s2 = s.clone();
        let handle = tokio::spawn(async move {
            reg2.request_user_consent(
                s2,
                "m-1".into(),
                "example.com".into(),
                vec![],
                "Y2hhbA".into(),
                None,
                None,
                None,
            )
            .await
        });
        let _ = rx.recv().await.unwrap();
        assert_eq!(reg.pending_count().await, 1);

        reg.on_session_revoked(&s).await;

        // The pending challenge should be drained with SessionRevoked.
        match handle.await.unwrap() {
            Err(WebauthnError::SessionRevoked { session_id }) => {
                assert_eq!(session_id, "session-revoke");
            }
            other => panic!("expected SessionRevoked, got {:?}", other),
        }
        assert_eq!(reg.pending_count().await, 0);
        // The tab is dropped from the registry too.
        assert_eq!(reg.tab_count(&s).await, 0);
    }

    #[tokio::test]
    async fn reconnect_replays_pending_prompts() {
        let reg = ConsentRegistry::new(60);
        let s = sid("session-reconnect");
        let (tab, mut rx) = dummy_tab(&reg, &s);
        let first_tab_id = tab.tab_id.clone();
        reg.attach(tab).await;

        let reg2 = reg.clone();
        let s2 = s.clone();
        let handle = tokio::spawn(async move {
            reg2.request_user_consent(
                s2,
                "m-1".into(),
                "example.com".into(),
                vec![],
                "Y2hhbA".into(),
                None,
                None,
                None,
            )
            .await
        });
        // Drain the prompt on the first tab.
        let first_msg = rx.recv().await.unwrap();
        let req_id = match first_msg {
            ServerMessage::ConsentPrompt { req_id, .. } => req_id,
            other => panic!("{:?}", other),
        };

        // First tab drops; a new tab attaches and should see the pending
        // prompt in the replay list.
        reg.detach(&s, &first_tab_id).await;
        let (new_tab, mut new_rx) = dummy_tab(&reg, &s);
        let replay = reg.attach(new_tab).await;
        assert_eq!(replay.len(), 1);
        match &replay[0] {
            ServerMessage::ConsentPrompt { req_id: r, .. } => assert_eq!(*r, req_id),
            other => panic!("{:?}", other),
        }

        // Resolve on the new tab.
        reg.resolve(&req_id, Ok(dummy_assertion())).await;
        assert!(handle.await.unwrap().is_ok());
        let _ = new_rx.recv();
    }

    #[tokio::test]
    async fn late_response_is_dropped() {
        let reg = ConsentRegistry::new(60);
        // Nothing pending → resolve on unknown id is a no-op that logs.
        reg.resolve(&"nonexistent".to_string(), Ok(dummy_assertion()))
            .await;
        assert_eq!(reg.pending_count().await, 0);
    }

    #[tokio::test]
    async fn rate_limit_caps_pending_per_session() {
        let reg = ConsentRegistry::new(60);
        let s = sid("session-hostile");
        let (tab, mut rx) = dummy_tab(&reg, &s);
        reg.attach(tab).await;

        let mut handles = Vec::new();
        for _ in 0..MAX_PENDING_PER_SESSION {
            let r = reg.clone();
            let s2 = s.clone();
            handles.push(tokio::spawn(async move {
                r.request_user_consent(
                    s2,
                    "m".into(),
                    "rp".into(),
                    vec![],
                    "chal".into(),
                    None,
                    None,
                    None,
                )
                .await
            }));
        }
        // Give the tasks a chance to enqueue.
        for _ in 0..MAX_PENDING_PER_SESSION {
            let _ = rx.recv().await;
        }
        // One more should hit the cap.
        let over_cap = reg
            .request_user_consent(
                s.clone(),
                "m".into(),
                "rp".into(),
                vec![],
                "chal".into(),
                None,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(over_cap, WebauthnError::BrokerError { .. }));

        for h in handles {
            h.abort();
        }
    }

    #[test]
    fn parse_subprotocols_extracts_v1_and_bearer() {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::SEC_WEBSOCKET_PROTOCOL,
            "webmachine.consent.v1, bearer.abc123".parse().unwrap(),
        );
        let (has_v1, bearer) = parse_subprotocols(&headers);
        assert!(has_v1);
        assert_eq!(bearer.as_deref(), Some("abc123"));
    }

    #[test]
    fn parse_subprotocols_missing_v1() {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::SEC_WEBSOCKET_PROTOCOL,
            "bearer.abc".parse().unwrap(),
        );
        let (has_v1, bearer) = parse_subprotocols(&headers);
        assert!(!has_v1);
        assert_eq!(bearer.as_deref(), Some("abc"));
    }

    #[test]
    fn parse_subprotocols_multiple_headers() {
        let mut headers = HeaderMap::new();
        headers.append(
            axum::http::header::SEC_WEBSOCKET_PROTOCOL,
            "webmachine.consent.v1".parse().unwrap(),
        );
        headers.append(
            axum::http::header::SEC_WEBSOCKET_PROTOCOL,
            "bearer.xyz".parse().unwrap(),
        );
        let (has_v1, bearer) = parse_subprotocols(&headers);
        assert!(has_v1);
        assert_eq!(bearer.as_deref(), Some("xyz"));
    }

    #[test]
    fn server_message_serializes_snake_case_tag() {
        let msg = ServerMessage::ConsentCancelled {
            req_id: "abc".into(),
            reason: "timeout".into(),
        };
        let s = serde_json::to_string(&msg).unwrap();
        assert!(s.contains("\"type\":\"consent_cancelled\""));
        assert!(s.contains("\"reason\":\"timeout\""));
    }

    #[test]
    fn client_message_parses_approve() {
        let json = r#"{
            "type":"consent_approve",
            "req_id":"r-1",
            "credential_id":"cid",
            "signature":"sig",
            "client_data_json":"cdj",
            "authenticator_data":"ad",
            "authenticator_attachment":"platform"
        }"#;
        let parsed: ClientMessage = serde_json::from_str(json).unwrap();
        match parsed {
            ClientMessage::ConsentApprove { req_id, credential_id, .. } => {
                assert_eq!(req_id, "r-1");
                assert_eq!(credential_id, "cid");
            }
            other => panic!("{:?}", other),
        }
    }

    #[test]
    fn client_message_parses_reject_no_detail() {
        let json = r#"{"type":"consent_reject","req_id":"r-2","reason":"user_cancelled"}"#;
        let parsed: ClientMessage = serde_json::from_str(json).unwrap();
        match parsed {
            ClientMessage::ConsentReject { req_id, reason, detail } => {
                assert_eq!(req_id, "r-2");
                assert_eq!(reason.as_deref(), Some("user_cancelled"));
                assert!(detail.is_none());
            }
            other => panic!("{:?}", other),
        }
    }
}
