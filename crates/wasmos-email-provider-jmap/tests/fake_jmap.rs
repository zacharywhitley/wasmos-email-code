//! Integration test for `JmapProvider` driving against an
//! in-process hyper server that mimics the JMAP method-call shape.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use wasmos_email_http::{AuthorizedHttpsClient, StaticToken};
use wasmos_email_provider_jmap::JmapProvider;
use wasmos_email_provider_trait::{FetchPlan, Provider};
use wasmos_email_types::{AccountId, MailboxId};

struct Fixture {
    addr: SocketAddr,
    _stop: oneshot::Sender<()>,
}

async fn spawn() -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = oneshot::channel();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accept = listener.accept() => {
                    let (socket, _) = match accept { Ok(s) => s, Err(_) => continue };
                    let io = TokioIo::new(socket);
                    tokio::spawn(async move {
                        let _ = hyper::server::conn::http1::Builder::new()
                            .serve_connection(io, service_fn(handler))
                            .await;
                    });
                }
            }
        }
    });
    Fixture { addr, _stop: tx }
}

async fn handler(req: hyper::Request<Incoming>) -> Result<hyper::Response<Full<Bytes>>, Infallible> {
    let body = req.into_body().collect().await.unwrap().to_bytes();
    let request: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    let empty = Vec::new();
    let calls = request
        .get("methodCalls")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);
    let mut responses = Vec::new();
    for call in calls {
        let method = call
            .get(0)
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let call_id = call
            .get(2)
            .and_then(|v| v.as_str())
            .unwrap_or("x");
        match method {
            "Mailbox/get" => {
                responses.push(serde_json::json!([
                    "Mailbox/get",
                    {
                        "accountId": "acc",
                        "list": [
                            {"id": "mbox-1", "name": "INBOX", "role": "inbox"},
                            {"id": "mbox-2", "name": "Sent", "role": "sent"}
                        ]
                    },
                    call_id
                ]));
            }
            "Email/query" => {
                responses.push(serde_json::json!([
                    "Email/query",
                    {
                        "accountId": "acc",
                        "ids": ["em-1", "em-2", "em-3"],
                        "position": 0,
                        "total": 3
                    },
                    call_id
                ]));
            }
            "Email/get" => {
                responses.push(serde_json::json!([
                    "Email/get",
                    {
                        "accountId": "acc",
                        "list": [
                            {"id": "em-1", "subject": "one", "size": 100, "messageId": ["m1@jmap"]},
                            {"id": "em-2", "subject": "two", "size": 200, "messageId": ["m2@jmap"]},
                            {"id": "em-3", "subject": "three", "size": 300, "messageId": ["m3@jmap"]}
                        ]
                    },
                    call_id
                ]));
            }
            "Email/set" => {
                responses.push(serde_json::json!([
                    "Email/set",
                    {
                        "accountId": "acc",
                        "updated": { "em-1": null },
                        "destroyed": []
                    },
                    call_id
                ]));
            }
            "EmailSubmission/set" => {
                responses.push(serde_json::json!([
                    "EmailSubmission/set",
                    {
                        "accountId": "acc",
                        "created": {
                            "s1": { "id": "sub-1", "sendAt": "now" }
                        }
                    },
                    call_id
                ]));
            }
            _ => {}
        }
    }
    let body = serde_json::json!({ "methodResponses": responses });
    Ok(hyper::Response::builder()
        .status(200)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(serde_json::to_vec(&body).unwrap())))
        .unwrap())
}

#[tokio::test]
async fn jmap_mailbox_get_round_trips() {
    let fx = spawn().await;
    let token = Arc::new(StaticToken::new("tok"));
    let client = Arc::new(AuthorizedHttpsClient::new(token).unwrap());
    let api_root = format!("http://127.0.0.1:{}/jmap", fx.addr.port());
    let provider = JmapProvider::new(client, api_root, "acc");
    let account = AccountId::from("acc");
    let mbs = provider.discover_mailboxes(&account).await.unwrap();
    assert_eq!(mbs.len(), 2);
    assert!(mbs.iter().any(|m| m.name == "INBOX"));
}

#[tokio::test]
async fn jmap_email_set_applies_mutations() {
    use wasmos_email_provider_trait::ProviderMutation;
    use wasmos_email_types::{MessageId};
    let fx = spawn().await;
    let token = Arc::new(StaticToken::new("tok"));
    let client = Arc::new(AuthorizedHttpsClient::new(token).unwrap());
    let api_root = format!("http://127.0.0.1:{}/jmap", fx.addr.port());
    let provider = JmapProvider::new(client, api_root, "acc");
    let account = AccountId::from("acc");
    provider
        .apply_mutation(
            &account,
            &ProviderMutation::SetFlags {
                id: MessageId::from("em-1"),
                flags: vec!["\\Seen".into()],
            },
        )
        .await
        .unwrap();
    provider
        .apply_mutation(
            &account,
            &ProviderMutation::Move {
                id: MessageId::from("em-1"),
                to: MailboxId::from("mbox-2"),
            },
        )
        .await
        .unwrap();
    provider
        .apply_mutation(
            &account,
            &ProviderMutation::Purge {
                id: MessageId::from("em-1"),
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn jmap_submit_draft_returns_submission_id() {
    let fx = spawn().await;
    let token = Arc::new(StaticToken::new("tok"));
    let client = Arc::new(AuthorizedHttpsClient::new(token).unwrap());
    let api_root = format!("http://127.0.0.1:{}/jmap", fx.addr.port());
    let provider = JmapProvider::new(client, api_root, "acc");
    let account = AccountId::from("acc");
    let sub_id = provider
        .submit_draft(&account, "identity-1", "em-1")
        .await
        .unwrap();
    assert_eq!(sub_id, "sub-1");
}

#[tokio::test]
async fn jmap_email_query_and_get() {
    let fx = spawn().await;
    let token = Arc::new(StaticToken::new("tok"));
    let client = Arc::new(AuthorizedHttpsClient::new(token).unwrap());
    let api_root = format!("http://127.0.0.1:{}/jmap", fx.addr.port());
    let provider = JmapProvider::new(client, api_root, "acc");
    let account = AccountId::from("acc");
    let plan = FetchPlan {
        cursor: None,
        max_messages: 10,
    };
    let r = provider
        .fetch_window(&account, &MailboxId::from("mbox-1"), &plan)
        .await
        .unwrap();
    assert_eq!(r.messages.len(), 3);
    assert_eq!(r.messages[0].subject.as_deref(), Some("one"));
    assert_eq!(r.messages[0].size_bytes, 100);
}
