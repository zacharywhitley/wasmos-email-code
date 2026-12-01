//! Gmail Pub/Sub push webhook handler.
//!
//! When Google Pub/Sub delivers a push notification for a
//! `users.watch` subscription, it POSTs a JSON envelope to the
//! webhook endpoint the operator configured. The envelope wraps a
//! base64-encoded message payload that carries
//! `{ emailAddress, historyId }`. The caller feeds the raw POST
//! body into [`parse_push_envelope`]; the adapter returns a
//! [`PushNotification`] that the sync engine uses to kick off a
//! history-list reconcile at that historyId.

use serde::Deserialize;

/// Decoded push notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushNotification {
    /// The mailbox address the notification is for.
    pub email_address: String,
    /// Gmail's historyId cookie. The adapter's `watch_changes`
    /// starts reconciliation at this value.
    pub history_id: String,
}

/// Why the push envelope could not be parsed.
#[derive(Debug, thiserror::Error)]
pub enum PushParseError {
    /// JSON decode failure.
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// Base64 decode failure on the inner data field.
    #[error("base64: {0}")]
    Base64(String),
    /// Envelope shape didn't match the Pub/Sub schema.
    #[error("missing field: {0}")]
    MissingField(&'static str),
}

#[derive(Deserialize)]
struct Envelope {
    message: Option<Message>,
    #[allow(dead_code)]
    subscription: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    #[allow(dead_code)]
    #[serde(default)]
    message_id: Option<String>,
    #[serde(default)]
    data: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    attributes: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Inner {
    #[serde(rename = "emailAddress")]
    email_address: String,
    #[serde(rename = "historyId")]
    history_id: serde_json::Value,
}

/// Sink the Pub/Sub webhook feeds. Implementations usually hand
/// the notification to the sync engine's history-list fetch.
#[async_trait::async_trait]
pub trait PushSink: Send + Sync {
    /// Handle one push notification.
    async fn handle(&self, notification: PushNotification);
}

/// In-memory `PushSink` that records every notification received.
/// Used by the webhook integration test.
#[derive(Default)]
pub struct RecordingSink {
    /// Collected notifications in receipt order.
    pub notifications: tokio::sync::Mutex<Vec<PushNotification>>,
}

#[async_trait::async_trait]
impl PushSink for RecordingSink {
    async fn handle(&self, notification: PushNotification) {
        self.notifications.lock().await.push(notification);
    }
}

/// Dispatch one webhook POST: parse the envelope + forward to
/// `sink`. Returns a 2xx on success, 4xx on malformed envelope.
pub async fn dispatch_webhook(
    body: &[u8],
    sink: &dyn PushSink,
) -> http::StatusCode {
    match parse_push_envelope(body) {
        Ok(n) => {
            sink.handle(n).await;
            http::StatusCode::NO_CONTENT
        }
        Err(_) => http::StatusCode::BAD_REQUEST,
    }
}

/// Parse the raw POST body Pub/Sub sends.
pub fn parse_push_envelope(body: &[u8]) -> Result<PushNotification, PushParseError> {
    use base64::Engine as _;
    let env: Envelope = serde_json::from_slice(body)?;
    let msg = env.message.ok_or(PushParseError::MissingField("message"))?;
    let data_b64 = msg.data.ok_or(PushParseError::MissingField("data"))?;
    let data = base64::engine::general_purpose::STANDARD
        .decode(data_b64.as_bytes())
        .or_else(|_| {
            base64::engine::general_purpose::URL_SAFE
                .decode(data_b64.as_bytes())
        })
        .map_err(|e| PushParseError::Base64(e.to_string()))?;
    let inner: Inner = serde_json::from_slice(&data)?;
    let history_id = match inner.history_id {
        serde_json::Value::String(s) => s,
        serde_json::Value::Number(n) => n.to_string(),
        _ => return Err(PushParseError::MissingField("historyId")),
    };
    Ok(PushNotification {
        email_address: inner.email_address,
        history_id,
    })
}
