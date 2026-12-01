//! Integration tests for `AuthorizedHttpsClient`.
//!
//! Spins up an in-process hyper server on 127.0.0.1 and drives the
//! client against it. The client's connector accepts both http and
//! https; we use plain http to keep the test fixtures narrow.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderMap, Method, StatusCode, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use wasmos_email_http::{AuthorizedHttpsClient, HttpError, StaticToken};
use wasmos_email_types::ErrorCode;

fn read_bearer(req: &hyper::Request<Incoming>) -> Option<String> {
    req.headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::to_owned)
}

async fn body_of(req: hyper::Request<Incoming>) -> Vec<u8> {
    req.into_body()
        .collect()
        .await
        .map(|c| c.to_bytes().to_vec())
        .unwrap_or_default()
}

struct Fixture {
    addr: SocketAddr,
    _stop: oneshot::Sender<()>,
}

async fn spawn_server<F, Fut>(handler: F) -> Fixture
where
    F: Fn(hyper::Request<Incoming>) -> Fut + Send + Sync + 'static + Clone,
    Fut: std::future::Future<Output = hyper::Response<Full<Bytes>>> + Send + 'static,
{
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
                    let handler = handler.clone();
                    tokio::spawn(async move {
                        let svc = service_fn(move |req| {
                            let h = handler.clone();
                            async move {
                                let resp = h(req).await;
                                Ok::<_, Infallible>(resp)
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
    Fixture { addr, _stop: tx }
}

fn uri(fx: &Fixture, path: &str) -> Uri {
    format!("http://127.0.0.1:{}{}", fx.addr.port(), path)
        .parse()
        .unwrap()
}

#[tokio::test]
async fn attaches_bearer_token() {
    let seen = Arc::new(tokio::sync::Mutex::new(None::<String>));
    let seen_cl = seen.clone();
    let fx = spawn_server(move |req| {
        let seen = seen_cl.clone();
        let token = read_bearer(&req);
        async move {
            *seen.lock().await = token;
            hyper::Response::builder()
                .status(200)
                .body(Full::new(Bytes::from_static(b"ok")))
                .unwrap()
        }
    })
    .await;

    let token = Arc::new(StaticToken::new("tokA"));
    let client = AuthorizedHttpsClient::new(token.clone()).unwrap();
    let resp = client
        .send(Method::GET, uri(&fx, "/"), HeaderMap::new(), Bytes::new())
        .await
        .expect("ok");
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), b"ok");
    assert_eq!(seen.lock().await.as_deref(), Some("tokA"));
    assert_eq!(token.refresh_count(), 0, "no refresh needed on 200");
}

#[tokio::test]
async fn refresh_on_401_retries_once() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c = counter.clone();
    let fx = spawn_server(move |req| {
        let n = c.fetch_add(1, Ordering::SeqCst);
        let bearer = read_bearer(&req).unwrap_or_default();
        async move {
            if n == 0 {
                hyper::Response::builder()
                    .status(401)
                    .body(Full::new(Bytes::from_static(b"stale")))
                    .unwrap()
            } else if bearer == "tokB" {
                hyper::Response::builder()
                    .status(200)
                    .body(Full::new(Bytes::from_static(b"good")))
                    .unwrap()
            } else {
                hyper::Response::builder()
                    .status(401)
                    .body(Full::new(Bytes::from_static(b"still stale")))
                    .unwrap()
            }
        }
    })
    .await;

    let token = Arc::new(StaticToken::new("tokA"));
    token.preload_refresh("tokB").await;
    let client = AuthorizedHttpsClient::new(token.clone()).unwrap();
    let resp = client
        .send(Method::GET, uri(&fx, "/"), HeaderMap::new(), Bytes::new())
        .await
        .expect("retry succeeds");
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), b"good");
    assert_eq!(token.refresh_count(), 1, "exactly one refresh");
    assert_eq!(counter.load(Ordering::SeqCst), 2, "server saw two requests");
}

#[tokio::test]
async fn double_401_surfaces_unauthenticated() {
    let fx = spawn_server(move |_req| async move {
        hyper::Response::builder()
            .status(401)
            .body(Full::new(Bytes::from_static(b"nope")))
            .unwrap()
    })
    .await;

    let token = Arc::new(StaticToken::new("tokA"));
    let client = AuthorizedHttpsClient::new(token.clone()).unwrap();
    let err = client
        .send(Method::GET, uri(&fx, "/"), HeaderMap::new(), Bytes::new())
        .await
        .unwrap_err();
    assert!(matches!(err, HttpError::Unauthenticated));
    assert_eq!(token.refresh_count(), 1, "refresh was tried once");
}

#[tokio::test]
async fn rate_limited_populates_retry_after_ms() {
    let fx = spawn_server(move |_req| async move {
        hyper::Response::builder()
            .status(429)
            .header("retry-after", "30")
            .body(Full::new(Bytes::from_static(b"slow down")))
            .unwrap()
    })
    .await;

    let token = Arc::new(StaticToken::new("tokA"));
    let client = AuthorizedHttpsClient::new(token.clone()).unwrap();
    let err = client
        .send(Method::GET, uri(&fx, "/"), HeaderMap::new(), Bytes::new())
        .await
        .unwrap_err();
    match err {
        HttpError::RateLimited { retry_after_ms } => {
            assert_eq!(retry_after_ms, Some(30_000));
        }
        other => panic!("expected RateLimited, got {:?}", other),
    }
}

#[tokio::test]
async fn rate_limited_bridges_to_email_error_with_retry_after() {
    let fx = spawn_server(move |_req| async move {
        hyper::Response::builder()
            .status(429)
            .header("retry-after", "5")
            .body(Full::new(Bytes::from_static(b"wait")))
            .unwrap()
    })
    .await;

    let token = Arc::new(StaticToken::new("tokA"));
    let client = AuthorizedHttpsClient::new(token.clone()).unwrap();
    let err = client
        .send(Method::GET, uri(&fx, "/"), HeaderMap::new(), Bytes::new())
        .await
        .unwrap_err();
    let e = err.into_email_error();
    assert_eq!(e.code, ErrorCode::RateLimited);
    assert_eq!(e.retry_after_ms, Some(5_000));
    assert!(e.retryable);
    assert!(!e.message.contains("tokA"), "token must not leak");
}

#[tokio::test]
async fn post_body_round_trips() {
    let fx = spawn_server(move |req| async move {
        let body = body_of(req).await;
        hyper::Response::builder()
            .status(200)
            .body(Full::new(Bytes::from(body)))
            .unwrap()
    })
    .await;

    let token = Arc::new(StaticToken::new("tokA"));
    let client = AuthorizedHttpsClient::new(token).unwrap();
    let payload = Bytes::from_static(b"the request body");
    let resp = client
        .send(
            Method::POST,
            uri(&fx, "/echo"),
            HeaderMap::new(),
            payload.clone(),
        )
        .await
        .unwrap();
    assert_eq!(resp.body, payload);
}
