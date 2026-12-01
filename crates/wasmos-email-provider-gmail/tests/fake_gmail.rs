//! Integration test for `GmailProvider` driving against an
//! in-process hyper server that mimics the Gmail REST shape.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use wasmos_email_http::{AuthorizedHttpsClient, StaticToken};
use wasmos_email_provider_gmail::GmailProvider;
use wasmos_email_provider_trait::{FetchPlan, Provider, ProviderMutation};
use wasmos_email_types::{AccountId, MailboxId, MessageId};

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
    let path = req.uri().path().to_owned();
    if path.contains("/labels") {
        let body = serde_json::json!({
            "labels": [
                {"id": "INBOX", "name": "INBOX", "type": "system"},
                {"id": "SENT", "name": "Sent", "type": "system"},
            ]
        });
        return Ok(hyper::Response::builder()
            .status(200)
            .body(Full::new(Bytes::from(serde_json::to_vec(&body).unwrap())))
            .unwrap());
    }
    if path.ends_with("/messages") || path.contains("/messages?") {
        let body = serde_json::json!({
            "messages": [
                {"id": "msg-1"}, {"id": "msg-2"}
            ],
        });
        return Ok(hyper::Response::builder()
            .status(200)
            .body(Full::new(Bytes::from(serde_json::to_vec(&body).unwrap())))
            .unwrap());
    }
    if path.contains("/messages/msg-") && !path.contains("/modify") && !path.contains("/trash") {
        let id = path.rsplit('/').find(|s| s.starts_with("msg-")).unwrap_or("msg-x");
        let body = serde_json::json!({
            "id": id,
            "internalDate": "1700000000000",
            "sizeEstimate": 1024,
            "payload": {
                "headers": [
                    {"name": "Subject", "value": format!("subject of {}", id)},
                    {"name": "Message-ID", "value": format!("<{}@gmail>", id)}
                ]
            }
        });
        return Ok(hyper::Response::builder()
            .status(200)
            .body(Full::new(Bytes::from(serde_json::to_vec(&body).unwrap())))
            .unwrap());
    }
    if path.contains("/modify") || path.contains("/trash") {
        return Ok(hyper::Response::builder()
            .status(200)
            .body(Full::new(Bytes::from_static(b"{}")))
            .unwrap());
    }
    if path.ends_with("/messages/send") {
        let body = serde_json::json!({ "id": "sent-id-1", "threadId": "t-1" });
        return Ok(hyper::Response::builder()
            .status(200)
            .body(Full::new(Bytes::from(serde_json::to_vec(&body).unwrap())))
            .unwrap());
    }
    if path.contains("/history") {
        let body = serde_json::json!({
            "history": [
                {
                    "id": "2",
                    "messagesAdded": [ { "message": { "id": "new-1" } } ],
                    "messagesDeleted": [ { "message": { "id": "gone-1" } } ]
                }
            ]
        });
        return Ok(hyper::Response::builder()
            .status(200)
            .body(Full::new(Bytes::from(serde_json::to_vec(&body).unwrap())))
            .unwrap());
    }
    Ok(hyper::Response::builder()
        .status(404)
        .body(Full::new(Bytes::from_static(b"not found")))
        .unwrap())
}

fn base_uri(fx: &Fixture) -> String {
    format!("http://127.0.0.1:{}", fx.addr.port())
}

#[tokio::test]
async fn discovers_labels_and_fetches_window() {
    let fx = spawn().await;
    let token = Arc::new(StaticToken::new("tok"));
    let client = Arc::new(AuthorizedHttpsClient::new(token).unwrap());
    let provider = GmailProvider::new(client, base_uri(&fx));
    let account = AccountId::from("u");

    let mbs = provider.discover_mailboxes(&account).await.unwrap();
    assert_eq!(mbs.len(), 2);
    assert_eq!(mbs[0].id, MailboxId::from("INBOX"));

    let plan = FetchPlan {
        cursor: None,
        max_messages: 10,
    };
    let result = provider
        .fetch_window(&account, &MailboxId::from("INBOX"), &plan)
        .await
        .unwrap();
    assert_eq!(result.messages.len(), 2);
    assert_eq!(result.messages[0].id, MessageId::from("msg-1"));
    assert_eq!(result.messages[0].size_bytes, 1024);
}

#[tokio::test]
async fn send_message_hits_send_endpoint() {
    let fx = spawn().await;
    let token = Arc::new(StaticToken::new("tok"));
    let client = Arc::new(AuthorizedHttpsClient::new(token).unwrap());
    let provider = GmailProvider::new(client, base_uri(&fx));
    let account = AccountId::from("u");
    let id = provider
        .send_message(&account, b"From: me\r\nTo: them\r\n\r\nhello\r\n")
        .await
        .expect("send");
    assert_eq!(id, "sent-id-1");
}

#[tokio::test]
async fn watch_changes_parses_history_response() {
    use wasmos_email_provider_trait::SyncCursor;
    let fx = spawn().await;
    let token = Arc::new(StaticToken::new("tok"));
    let client = Arc::new(AuthorizedHttpsClient::new(token).unwrap());
    let provider = GmailProvider::new(client, base_uri(&fx));
    let account = AccountId::from("u");
    let cursor = SyncCursor {
        token: b"1".to_vec(),
    };
    let changes = provider.watch_changes(&account, &cursor).await.unwrap();
    assert_eq!(changes.len(), 2);
}

#[tokio::test]
async fn apply_mutation_hits_modify_endpoint() {
    let fx = spawn().await;
    let token = Arc::new(StaticToken::new("tok"));
    let client = Arc::new(AuthorizedHttpsClient::new(token).unwrap());
    let provider = GmailProvider::new(client, base_uri(&fx));
    let account = AccountId::from("u");
    provider
        .apply_mutation(
            &account,
            &ProviderMutation::Move {
                id: MessageId::from("msg-1"),
                to: MailboxId::from("SENT"),
            },
        )
        .await
        .unwrap();
}
