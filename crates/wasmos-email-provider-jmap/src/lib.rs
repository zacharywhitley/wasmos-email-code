//! # JMAP provider adapter (E7-S2)
//!
//! Minimal, ~400 LOC hand-rolled JMAP client — the one `jmap-client`
//! cannot provide because it commits to `reqwest`'s native connector
//! (R0-17). Implements the `Provider` trait against the JMAP
//! Session + Email/query + Email/get methods. Push notification
//! and `Email/set` land with v0.2.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

pub mod push;
pub use push::{parse_sse, run_push_loop, stream_push, SseEvent};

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
    AccountId, EmailError, ErrorCode, MailboxId, MessageId, ProviderMessageId,
};

/// JMAP adapter.
pub struct JmapProvider {
    client: Arc<AuthorizedHttpsClient>,
    api_root: String,
    account_id: String,
}

impl JmapProvider {
    /// Construct over an authorized client. `api_root` is the
    /// JMAP `/jmap` API endpoint (not the Session root);
    /// `account_id` is the JMAP account id.
    pub fn new(
        client: Arc<AuthorizedHttpsClient>,
        api_root: impl Into<String>,
        account_id: impl Into<String>,
    ) -> Self {
        Self {
            client,
            api_root: api_root.into(),
            account_id: account_id.into(),
        }
    }
}

fn http_err(e: wasmos_email_http::HttpError) -> ProviderError {
    ProviderError::Email(e.into_email_error())
}

#[derive(serde::Deserialize)]
struct MethodResponse(String, serde_json::Value, String);

#[derive(serde::Deserialize)]
struct JmapResponse {
    #[serde(rename = "methodResponses", default)]
    method_responses: Vec<MethodResponse>,
}

fn invocation(method: &str, args: serde_json::Value, call_id: &str) -> serde_json::Value {
    serde_json::json!([method, args, call_id])
}

async fn post(
    client: &AuthorizedHttpsClient,
    api_root: &str,
    payload: serde_json::Value,
) -> Result<JmapResponse, ProviderError> {
    let bytes = Bytes::from(serde_json::to_vec(&payload).unwrap());
    let mut h = HeaderMap::new();
    h.insert("content-type", "application/json".parse().unwrap());
    let resp = client
        .send(
            Method::POST,
            api_root.parse().unwrap(),
            h,
            bytes,
        )
        .await
        .map_err(http_err)?;
    serde_json::from_slice::<JmapResponse>(&resp.body).map_err(|e| {
        ProviderError::Email(EmailError::sanitized(
            ErrorCode::ProviderError,
            format!("jmap decode: {}", e),
        ))
    })
}

#[async_trait]
impl Provider for JmapProvider {
    fn kind(&self) -> &str {
        "jmap"
    }

    async fn discover_mailboxes(
        &self,
        _account: &AccountId,
    ) -> Result<Vec<DiscoveredMailbox>, ProviderError> {
        let payload = serde_json::json!({
            "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
            "methodCalls": [invocation(
                "Mailbox/get",
                serde_json::json!({
                    "accountId": self.account_id,
                    "ids": null,
                }),
                "c1",
            )],
        });
        let r = post(&self.client, &self.api_root, payload).await?;
        let MethodResponse(_, args, _) = r
            .method_responses
            .into_iter()
            .next()
            .ok_or_else(|| {
                ProviderError::Email(EmailError::sanitized(
                    ErrorCode::ProviderError,
                    "jmap: no methodResponse",
                ))
            })?;
        let list = args
            .get("list")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(list
            .into_iter()
            .map(|entry| {
                let id = entry
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned();
                let name = entry
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned();
                let role = entry
                    .get("role")
                    .and_then(|v| v.as_str())
                    .unwrap_or("custom")
                    .to_owned();
                DiscoveredMailbox {
                    id: MailboxId::from(id),
                    name,
                    role,
                }
            })
            .collect())
    }

    async fn fetch_window(
        &self,
        _account: &AccountId,
        mailbox: &MailboxId,
        plan: &FetchPlan,
    ) -> Result<FetchResult, ProviderError> {
        let position: usize = plan
            .cursor
            .as_ref()
            .and_then(|c| std::str::from_utf8(&c.token).ok())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let payload = serde_json::json!({
            "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
            "methodCalls": [
                invocation(
                    "Email/query",
                    serde_json::json!({
                        "accountId": self.account_id,
                        "filter": { "inMailbox": mailbox.as_str() },
                        "sort": [{ "property": "receivedAt", "isAscending": false }],
                        "limit": plan.max_messages,
                        "position": position,
                    }),
                    "q1",
                ),
                invocation(
                    "Email/get",
                    serde_json::json!({
                        "accountId": self.account_id,
                        "#ids": {
                            "resultOf": "q1",
                            "name": "Email/query",
                            "path": "/ids"
                        },
                        "properties": ["id", "receivedAt", "subject", "size", "messageId"],
                    }),
                    "g1",
                ),
            ],
        });
        let r = post(&self.client, &self.api_root, payload).await?;
        let mut query_response: Option<serde_json::Value> = None;
        let mut get_response: Option<serde_json::Value> = None;
        for MethodResponse(method, args, _) in r.method_responses {
            if method == "Email/query" {
                query_response = Some(args);
            } else if method == "Email/get" {
                get_response = Some(args);
            }
        }
        let query_response = query_response.ok_or_else(|| {
            ProviderError::Email(EmailError::sanitized(
                ErrorCode::ProviderError,
                "jmap: Email/query missing",
            ))
        })?;
        let total = query_response
            .get("total")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        let list = get_response
            .as_ref()
            .and_then(|v| v.get("list"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let messages = list
            .into_iter()
            .map(|entry| {
                let id = entry
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned();
                let subject = entry
                    .get("subject")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let rfc_mid = entry
                    .get("messageId")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(|v| v.as_str())
                    .map(|s| wasmos_email_types::RfcMessageId::from(s.to_owned()));
                let received_at = entry
                    .get("receivedAt")
                    .and_then(|v| v.as_str())
                    .map(|_| 0i64)
                    .unwrap_or(0);
                let size = entry.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                FetchedMessage {
                    id: MessageId::from(id.clone()),
                    provider_id: ProviderMessageId::from(id),
                    rfc_message_id: rfc_mid,
                    subject,
                    received_at_ms: received_at,
                    size_bytes: size,
                    mailbox: mailbox.clone(),
                }
            })
            .collect::<Vec<_>>();
        let next_pos = position + messages.len();
        let has_more = next_pos < total;
        Ok(FetchResult {
            messages,
            next_cursor: SyncCursor {
                token: next_pos.to_string().into_bytes(),
            },
            has_more,
        })
    }

    async fn watch_changes(
        &self,
        _account: &AccountId,
        _cursor: &SyncCursor,
    ) -> Result<Vec<ProviderChange>, ProviderError> {
        Ok(Vec::new())
    }

    async fn apply_mutation(
        &self,
        _account: &AccountId,
        mutation: &ProviderMutation,
    ) -> Result<(), ProviderError> {
        // `Email/set` with `update` map: `{<id>: {<patch>}}` where
        // the patch flips keyword / mailbox membership.
        let (id, patch) = match mutation {
            ProviderMutation::SetFlags { id, flags } => {
                let seen = flags.iter().any(|f| f == "\\Seen");
                let flagged = flags.iter().any(|f| f == "\\Flagged");
                (
                    id.as_str().to_owned(),
                    serde_json::json!({
                        "keywords/$seen": seen,
                        "keywords/$flagged": flagged,
                    }),
                )
            }
            ProviderMutation::Move { id, to } => (
                id.as_str().to_owned(),
                serde_json::json!({
                    "mailboxIds": { to.as_str(): true }
                }),
            ),
            ProviderMutation::Purge { id } => {
                // Destroy path uses the `destroy` map instead.
                let payload = serde_json::json!({
                    "using": ["urn:ietf:params:jmap:mail"],
                    "methodCalls": [invocation(
                        "Email/set",
                        serde_json::json!({
                            "accountId": self.account_id,
                            "destroy": [id.as_str()]
                        }),
                        "d1",
                    )]
                });
                post(&self.client, &self.api_root, payload).await?;
                return Ok(());
            }
        };
        let payload = serde_json::json!({
            "using": ["urn:ietf:params:jmap:mail"],
            "methodCalls": [invocation(
                "Email/set",
                serde_json::json!({
                    "accountId": self.account_id,
                    "update": { id: patch }
                }),
                "u1",
            )]
        });
        post(&self.client, &self.api_root, payload).await?;
        Ok(())
    }
}

impl JmapProvider {
    /// JMAP submission via `EmailSubmission/set`. Takes a client-
    /// created draft email id (produced by a prior `Email/set`
    /// create) and submits it via the identity's outbox. Returns
    /// the provider's submission id.
    pub async fn submit_draft(
        &self,
        _account: &AccountId,
        identity_id: &str,
        draft_email_id: &str,
    ) -> Result<String, ProviderError> {
        let payload = serde_json::json!({
            "using": ["urn:ietf:params:jmap:mail", "urn:ietf:params:jmap:submission"],
            "methodCalls": [invocation(
                "EmailSubmission/set",
                serde_json::json!({
                    "accountId": self.account_id,
                    "create": {
                        "s1": {
                            "identityId": identity_id,
                            "emailId": draft_email_id
                        }
                    }
                }),
                "es1",
            )]
        });
        let r = post(&self.client, &self.api_root, payload).await?;
        let MethodResponse(_, args, _) = r
            .method_responses
            .into_iter()
            .next()
            .ok_or_else(|| {
                ProviderError::Email(EmailError::sanitized(
                    ErrorCode::ProviderError,
                    "jmap EmailSubmission: no response",
                ))
            })?;
        args.get("created")
            .and_then(|v| v.get("s1"))
            .and_then(|v| v.get("id"))
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .ok_or_else(|| {
                ProviderError::Email(EmailError::sanitized(
                    ErrorCode::ProviderError,
                    "jmap EmailSubmission: no id",
                ))
            })
    }
}
