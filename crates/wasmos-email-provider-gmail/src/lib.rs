//! # Gmail REST provider adapter (E7-S1)
//!
//! Wraps `users.messages.list`, `users.messages.get`,
//! `users.messages.modify`, and `users.messages.send` behind the
//! shared Provider trait. Uses `wasmos-email-http`'s
//! `AuthorizedHttpsClient` for OAuth2 token attachment + refresh.
//!
//! Push notification via `users.watch` + Pub/Sub topic is deferred
//! to v0.2 per `docs/limitations.md` (I-06).

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

pub mod pubsub;
pub use pubsub::{
    dispatch_webhook, parse_push_envelope, PushNotification, PushParseError, PushSink,
    RecordingSink,
};

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderMap, Method};

use wasmos_email_http::AuthorizedHttpsClient;
use wasmos_email_provider_trait::{
    DiscoveredMailbox, FetchPlan, FetchResult, FetchedMessage, Provider, ProviderChange,
    ProviderError, ProviderMutation, SyncCursor,
};
use wasmos_email_types::{
    AccountId, EmailError, ErrorCode, MailboxId, MessageId, ProviderMessageId, RfcMessageId,
};

/// Gmail provider adapter.
pub struct GmailProvider {
    client: Arc<AuthorizedHttpsClient>,
    base: String,
}

impl GmailProvider {
    /// Construct over an authorized HTTPS client. `base` is the
    /// Gmail API root (`https://gmail.googleapis.com` in
    /// production; a local http:// URL in tests).
    pub fn new(client: Arc<AuthorizedHttpsClient>, base: impl Into<String>) -> Self {
        Self {
            client,
            base: base.into(),
        }
    }

    fn uri(&self, path: &str) -> http::Uri {
        format!("{}{}", self.base, path).parse().unwrap()
    }
}

#[derive(serde::Deserialize)]
struct GmailListResponse {
    #[serde(default)]
    messages: Vec<GmailListEntry>,
    #[serde(rename = "nextPageToken")]
    #[serde(default)]
    next_page_token: Option<String>,
}

#[derive(serde::Deserialize, Clone)]
struct GmailListEntry {
    id: String,
}

#[derive(serde::Deserialize)]
struct GmailMessage {
    id: String,
    #[serde(rename = "internalDate", default)]
    internal_date: Option<String>,
    #[serde(rename = "sizeEstimate", default)]
    size_estimate: Option<u64>,
    #[serde(default)]
    payload: Option<GmailPayload>,
}

#[derive(serde::Deserialize)]
struct GmailPayload {
    #[serde(default)]
    headers: Vec<GmailHeader>,
}

#[derive(serde::Deserialize)]
struct GmailHeader {
    name: String,
    value: String,
}

#[derive(serde::Deserialize)]
struct GmailLabel {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    label_type: String,
}

#[derive(serde::Deserialize)]
struct GmailLabelsResponse {
    #[serde(default)]
    labels: Vec<GmailLabel>,
}

fn http_err(e: wasmos_email_http::HttpError) -> ProviderError {
    ProviderError::Email(e.into_email_error())
}

#[async_trait]
impl Provider for GmailProvider {
    fn kind(&self) -> &str {
        "gmail"
    }

    async fn discover_mailboxes(
        &self,
        _account: &AccountId,
    ) -> Result<Vec<DiscoveredMailbox>, ProviderError> {
        let resp = self
            .client
            .send(
                Method::GET,
                self.uri("/gmail/v1/users/me/labels"),
                HeaderMap::new(),
                Bytes::new(),
            )
            .await
            .map_err(http_err)?;
        let parsed: GmailLabelsResponse = serde_json::from_slice(&resp.body).map_err(|e| {
            ProviderError::Email(EmailError::sanitized(
                ErrorCode::ProviderError,
                format!("gmail labels: {}", e),
            ))
        })?;
        Ok(parsed
            .labels
            .into_iter()
            .map(|l| DiscoveredMailbox {
                id: MailboxId::from(l.id),
                name: l.name,
                role: match l.label_type.as_str() {
                    "system" => "inbox".to_owned(),
                    _ => "custom".to_owned(),
                },
            })
            .collect())
    }

    async fn fetch_window(
        &self,
        _account: &AccountId,
        mailbox: &MailboxId,
        plan: &FetchPlan,
    ) -> Result<FetchResult, ProviderError> {
        let token = plan
            .cursor
            .as_ref()
            .and_then(|c| std::str::from_utf8(&c.token).ok())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let path = match &token {
            Some(t) => format!(
                "/gmail/v1/users/me/messages?labelIds={}&maxResults={}&pageToken={}",
                mailbox.as_str(),
                plan.max_messages,
                t
            ),
            None => format!(
                "/gmail/v1/users/me/messages?labelIds={}&maxResults={}",
                mailbox.as_str(),
                plan.max_messages
            ),
        };
        let resp = self
            .client
            .send(Method::GET, self.uri(&path), HeaderMap::new(), Bytes::new())
            .await
            .map_err(http_err)?;
        let parsed: GmailListResponse = serde_json::from_slice(&resp.body).map_err(|e| {
            ProviderError::Email(EmailError::sanitized(
                ErrorCode::ProviderError,
                format!("gmail list: {}", e),
            ))
        })?;
        let mut messages = Vec::with_capacity(parsed.messages.len());
        for entry in &parsed.messages {
            let got = self
                .client
                .send(
                    Method::GET,
                    self.uri(&format!(
                        "/gmail/v1/users/me/messages/{}?format=metadata&metadataHeaders=Subject&metadataHeaders=Message-ID",
                        entry.id
                    )),
                    HeaderMap::new(),
                    Bytes::new(),
                )
                .await
                .map_err(http_err)?;
            let msg: GmailMessage = serde_json::from_slice(&got.body).map_err(|e| {
                ProviderError::Email(EmailError::sanitized(
                    ErrorCode::ProviderError,
                    format!("gmail get: {}", e),
                ))
            })?;
            let subject = msg
                .payload
                .as_ref()
                .and_then(|p| p.headers.iter().find(|h| h.name.eq_ignore_ascii_case("subject")))
                .map(|h| h.value.clone());
            let rfc_mid = msg
                .payload
                .as_ref()
                .and_then(|p| p.headers.iter().find(|h| h.name.eq_ignore_ascii_case("message-id")))
                .map(|h| RfcMessageId::from(h.value.trim_matches(|c| c == '<' || c == '>')));
            let received_at_ms = msg
                .internal_date
                .as_deref()
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            messages.push(FetchedMessage {
                id: MessageId::from(msg.id.clone()),
                provider_id: ProviderMessageId::from(msg.id),
                rfc_message_id: rfc_mid,
                subject,
                received_at_ms,
                size_bytes: msg.size_estimate.unwrap_or(0),
                mailbox: mailbox.clone(),
            });
        }
        let has_more = parsed.next_page_token.is_some();
        let next_token = parsed.next_page_token.unwrap_or_default();
        Ok(FetchResult {
            messages,
            next_cursor: SyncCursor {
                token: next_token.into_bytes(),
            },
            has_more,
        })
    }

    async fn watch_changes(
        &self,
        _account: &AccountId,
        cursor: &SyncCursor,
    ) -> Result<Vec<ProviderChange>, ProviderError> {
        // Short-poll via `users.history.list`. The cursor token is
        // the previous historyId. Full Pub/Sub push wiring lands
        // separately but the polling path exercises the same
        // reconciliation shape.
        let start_history_id = std::str::from_utf8(&cursor.token)
            .ok()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let path = match &start_history_id {
            Some(h) => format!("/gmail/v1/users/me/history?startHistoryId={}", h),
            None => return Ok(Vec::new()),
        };
        let resp = self
            .client
            .send(Method::GET, self.uri(&path), HeaderMap::new(), Bytes::new())
            .await
            .map_err(http_err)?;
        let parsed: serde_json::Value = serde_json::from_slice(&resp.body).unwrap_or_default();
        let mut changes = Vec::new();
        if let Some(arr) = parsed.get("history").and_then(|v| v.as_array()) {
            for entry in arr {
                if let Some(added) =
                    entry.get("messagesAdded").and_then(|v| v.as_array())
                {
                    for m in added {
                        if let Some(id) = m
                            .get("message")
                            .and_then(|m| m.get("id"))
                            .and_then(|v| v.as_str())
                        {
                            changes.push(ProviderChange::MessageAdded {
                                id: MessageId::from(id),
                            });
                        }
                    }
                }
                if let Some(deleted) =
                    entry.get("messagesDeleted").and_then(|v| v.as_array())
                {
                    for m in deleted {
                        if let Some(id) = m
                            .get("message")
                            .and_then(|m| m.get("id"))
                            .and_then(|v| v.as_str())
                        {
                            changes.push(ProviderChange::Deleted {
                                id: MessageId::from(id),
                            });
                        }
                    }
                }
            }
        }
        Ok(changes)
    }

    async fn apply_mutation(
        &self,
        _account: &AccountId,
        mutation: &ProviderMutation,
    ) -> Result<(), ProviderError> {
        let (path, body) = match mutation {
            ProviderMutation::SetFlags { id, flags } => (
                format!("/gmail/v1/users/me/messages/{}/modify", id.as_str()),
                serde_json::json!({
                    "addLabelIds": flags.iter().filter(|f| *f == "\\Seen").map(|_| "UNREAD").collect::<Vec<_>>(),
                    "removeLabelIds": flags.iter().filter(|f| *f == "\\Seen").map(|_| "UNREAD").collect::<Vec<_>>(),
                }),
            ),
            ProviderMutation::Move { id, to } => (
                format!("/gmail/v1/users/me/messages/{}/modify", id.as_str()),
                serde_json::json!({
                    "addLabelIds": [to.as_str()],
                    "removeLabelIds": [],
                }),
            ),
            ProviderMutation::Purge { id } => (
                format!("/gmail/v1/users/me/messages/{}/trash", id.as_str()),
                serde_json::Value::Null,
            ),
        };
        let bytes = if body.is_null() {
            Bytes::new()
        } else {
            Bytes::from(serde_json::to_vec(&body).unwrap())
        };
        let mut headers = HeaderMap::new();
        headers.insert("content-type", "application/json".parse().unwrap());
        self.client
            .send(Method::POST, self.uri(&path), headers, bytes)
            .await
            .map_err(http_err)?;
        Ok(())
    }
}

impl GmailProvider {
    /// Gmail-specific submission via `users.messages.send`. The
    /// caller supplies the already-built RFC 5322 MIME blob; Gmail
    /// returns its own message id on success.
    pub async fn send_message(
        &self,
        _account: &AccountId,
        mime: &[u8],
    ) -> Result<String, ProviderError> {
        use base64::Engine as _;
        let raw = base64::engine::general_purpose::URL_SAFE.encode(mime);
        let body = serde_json::json!({ "raw": raw });
        let bytes = Bytes::from(serde_json::to_vec(&body).unwrap());
        let mut h = HeaderMap::new();
        h.insert("content-type", "application/json".parse().unwrap());
        let resp = self
            .client
            .send(
                Method::POST,
                self.uri("/gmail/v1/users/me/messages/send"),
                h,
                bytes,
            )
            .await
            .map_err(http_err)?;
        let parsed: serde_json::Value =
            serde_json::from_slice(&resp.body).map_err(|e| {
                ProviderError::Email(EmailError::sanitized(
                    ErrorCode::ProviderError,
                    format!("gmail send: {}", e),
                ))
            })?;
        parsed
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .ok_or_else(|| {
                ProviderError::Email(EmailError::sanitized(
                    ErrorCode::ProviderError,
                    "gmail send: no id in response",
                ))
            })
    }
}
