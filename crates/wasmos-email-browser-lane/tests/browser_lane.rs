//! Browser-lane transport tests.

use wasmos_email_browser_lane::{BrowserLaneTransport, DuplexConnection};
use wasmos_transport_trait::{Connection, NetworkError, TransportProvider};

#[test]
fn relay_url_wraps_tcp_scheme() {
    let t = BrowserLaneTransport::new("wss://relay.example.com");
    let got = t.relay_url("tcp://imap.example.com:143").unwrap();
    assert_eq!(
        got,
        "wss://relay.example.com/connect?target=imap.example.com&port=143"
    );
}

#[test]
fn relay_url_wraps_tcp_tls_scheme() {
    let t = BrowserLaneTransport::new("wss://relay.example.com");
    let got = t.relay_url("tcp+tls://imap.example.com:993").unwrap();
    assert!(got.starts_with("wss://relay.example.com/connect-tls"));
    assert!(got.contains("imap.example.com"));
    assert!(got.contains("993"));
}

#[test]
fn relay_url_rejects_unknown_scheme() {
    let t = BrowserLaneTransport::new("wss://r");
    assert!(t.relay_url("https://x:443").is_none());
}

#[tokio::test]
async fn duplex_round_trip() {
    let c = DuplexConnection::new();
    c.push_inbound(b"server-pushed");
    let got = c.recv().await.unwrap();
    assert_eq!(got, b"server-pushed");
    c.send(b"client-sent").await.unwrap();
    assert_eq!(c.drain_outbound(), b"client-sent");
    // Empty recv returns Closed.
    assert!(matches!(c.recv().await, Err(NetworkError::Closed)));
}

#[tokio::test]
async fn provider_dials_with_known_scheme() {
    // With a non-resolvable relay host, `dial` should return
    // `Some(Err(...))` — the provider claims the scheme but
    // surfaces the transport error.
    let t = BrowserLaneTransport::new("wss://no-such-host.invalid");
    let result = t.dial("tcp://imap.example.com:143", "imap").await;
    match result {
        Some(Err(_)) => {} // expected
        Some(Ok(_)) => panic!("unexpected OK dial to invalid relay"),
        None => panic!("provider declined a known scheme"),
    }
}

#[tokio::test]
async fn provider_declines_unknown_scheme() {
    let t = BrowserLaneTransport::new("wss://relay");
    let result = t.dial("https://host:443", "http").await;
    assert!(result.is_none(), "unknown scheme should decline");
}

#[tokio::test(flavor = "multi_thread")]
async fn live_websocket_round_trip_via_in_process_relay() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    // In-process WebSocket relay that echoes every binary frame.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        tokio::select! {
            _ = &mut stop_rx => {}
            accept = listener.accept() => {
                let (socket, _) = accept.unwrap();
                let mut ws = accept_async(socket).await.unwrap();
                while let Some(Ok(msg)) = ws.next().await {
                    match msg {
                        tokio_tungstenite::tungstenite::Message::Binary(b) => {
                            ws.send(tokio_tungstenite::tungstenite::Message::Binary(b)).await.ok();
                        }
                        tokio_tungstenite::tungstenite::Message::Close(_) => break,
                        _ => {}
                    }
                }
            }
        }
    });

    // Connect through the browser lane.
    let base = format!("ws://127.0.0.1:{}", addr.port());
    let transport = wasmos_email_browser_lane::BrowserLaneTransport::new(&base);
    // The lane normally wraps tcp:// into /connect — accept the
    // echo at any path.
    let peer = format!("tcp://irrelevant:143");
    let result = transport.dial(&peer, "imap").await;
    let conn = match result {
        Some(Ok(c)) => c,
        Some(Err(e)) => panic!("dial errored: {}", e),
        None => panic!("dial declined"),
    };
    conn.send(b"hello-ws").await.unwrap();
    let back = conn.recv().await.unwrap();
    assert_eq!(back, b"hello-ws");
    let _ = stop_tx.send(());
}
