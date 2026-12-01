//! JMAP push via SSE. Covers parsing + end-to-end against an
//! in-process SSE server.

use std::convert::Infallible;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

use wasmos_email_http::{AuthorizedHttpsClient, StaticToken};
use wasmos_email_provider_jmap::{parse_sse, stream_push, SseEvent};

#[test]
fn parse_sse_splits_events() {
    let input = "event: state\ndata: {\"accountId\":\"acc\"}\nid: 7\n\n\
                 event: state\ndata: {\"accountId\":\"acc2\"}\nid: 8\n\n";
    let events = parse_sse(input);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].event.as_deref(), Some("state"));
    assert_eq!(events[0].id.as_deref(), Some("7"));
    assert!(events[0].data.contains("acc"));
}

#[test]
fn parse_sse_joins_continuation_data_lines() {
    let input = "data: first\ndata: second\n\n";
    let events = parse_sse(input);
    assert_eq!(events, vec![SseEvent {
        event: None,
        id: None,
        data: "first\nsecond".into(),
    }]);
}

#[test]
fn parse_sse_ignores_comment_lines() {
    let input = ": heartbeat\ndata: ok\n\n";
    let events = parse_sse(input);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "ok");
}

async fn spawn_sse_server(body: String) -> (std::net::SocketAddr, oneshot::Sender<()>) {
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
                    let body = body.clone();
                    tokio::spawn(async move {
                        let svc = service_fn(move |_req: hyper::Request<Incoming>| {
                            let body = body.clone();
                            async move {
                                Ok::<_, Infallible>(
                                    hyper::Response::builder()
                                        .status(200)
                                        .header("content-type", "text/event-stream")
                                        .body(Full::new(Bytes::from(body)))
                                        .unwrap(),
                                )
                            }
                        });
                        let _ = hyper::server::conn::http1::Builder::new()
                            .serve_connection(io, svc)
                            .await;
                    });
                }
            }
        }
    });
    (addr, tx)
}

#[tokio::test]
async fn stream_push_translates_state_events_to_provider_changes() {
    let (addr, _stop) = spawn_sse_server(
        "event: state\ndata: {}\nid: m-1\n\n\
         event: state\ndata: {}\nid: m-2\n\n"
            .into(),
    )
    .await;
    let client = Arc::new(
        AuthorizedHttpsClient::new(Arc::new(StaticToken::new("tok"))).unwrap(),
    );
    let (tx, mut rx) = mpsc::channel(10);
    let url = format!("http://127.0.0.1:{}/sse", addr.port());
    stream_push(client, &url, tx).await.unwrap();
    let mut received = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        received.push(msg);
    }
    assert_eq!(received.len(), 2);
}
