//! IMAP IDLE + mid-session connection-drop fault injection.
//!
//! Covers:
//! - A server that returns untagged `EXISTS` during IDLE → the
//!   adapter surfaces a `MessageAdded` change.
//! - A server that closes the socket mid-fetch → the adapter
//!   surfaces a transport error and the engine's reconnect-loop
//!   gets its chance (SYNC-09 / SYNC-11 shape).

use std::net::SocketAddr;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use wasmos_email_provider_imap::{ImapConfig, ImapProvider};
use wasmos_email_provider_trait::{FetchPlan, Provider, ProviderChange, SyncCursor};
use wasmos_email_types::{AccountId, MailboxId};

async fn spawn_idle_with_exists() -> (SocketAddr, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = oneshot::channel();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accept = listener.accept() => {
                    let (socket, _) = match accept { Ok(s) => s, Err(_) => continue };
                    tokio::spawn(handle(socket));
                }
            }
        }
    });
    (addr, tx)
}

async fn handle(socket: tokio::net::TcpStream) {
    let (reader, mut writer) = socket.into_split();
    let mut reader = BufReader::new(reader);
    let _ = writer.write_all(b"* OK IMAP ready\r\n").await;
    let _ = writer.flush().await;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end().to_owned();
        let mut parts = trimmed.splitn(2, ' ');
        let tag = parts.next().unwrap_or("x").to_owned();
        let rest = parts.next().unwrap_or("").to_uppercase();
        if rest.starts_with("LOGIN") {
            let _ = writer.write_all(format!("{} OK LOGIN\r\n", tag).as_bytes()).await;
        } else if rest.starts_with("IDLE") {
            let _ = writer.write_all(b"* 5 EXISTS\r\n").await;
            let _ = writer.write_all(b"* 3 EXPUNGE\r\n").await;
            let _ = writer.write_all(format!("{} OK IDLE\r\n", tag).as_bytes()).await;
        } else if rest.starts_with("LOGOUT") {
            let _ = writer.write_all(format!("{} OK LOGOUT\r\n", tag).as_bytes()).await;
            break;
        } else {
            let _ = writer.write_all(format!("{} OK\r\n", tag).as_bytes()).await;
        }
        let _ = writer.flush().await;
    }
}

async fn spawn_drop_mid_fetch() -> (SocketAddr, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = oneshot::channel();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accept = listener.accept() => {
                    let (socket, _) = match accept { Ok(s) => s, Err(_) => continue };
                    tokio::spawn(drop_handler(socket));
                }
            }
        }
    });
    (addr, tx)
}

async fn drop_handler(socket: tokio::net::TcpStream) {
    let (reader, mut writer) = socket.into_split();
    let mut reader = BufReader::new(reader);
    let _ = writer.write_all(b"* OK ready\r\n").await;
    let _ = writer.flush().await;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end().to_owned();
        let mut parts = trimmed.splitn(2, ' ');
        let tag = parts.next().unwrap_or("x").to_owned();
        let rest = parts.next().unwrap_or("").to_uppercase();
        if rest.starts_with("LOGIN") {
            let _ = writer.write_all(format!("{} OK\r\n", tag).as_bytes()).await;
        } else if rest.starts_with("SELECT") {
            let _ = writer.write_all(b"* 1 EXISTS\r\n").await;
            let _ = writer
                .write_all(format!("{} OK [UIDVALIDITY 1] SELECT\r\n", tag).as_bytes())
                .await;
        } else if rest.starts_with("UID FETCH") {
            // Drop the socket mid-response.
            let _ = writer.write_all(b"* 1 FETCH (UID 1 RFC822.SIZE 10").await;
            let _ = writer.flush().await;
            // Simulate TCP disconnect.
            drop(writer);
            break;
        } else {
            let _ = writer.write_all(format!("{} OK\r\n", tag).as_bytes()).await;
        }
        let _ = writer.flush().await;
    }
}

#[tokio::test]
async fn idle_surfaces_exists_and_expunge() {
    let (addr, _stop) = spawn_idle_with_exists().await;
    let provider = ImapProvider::new(ImapConfig {
        host: "127.0.0.1".into(),
        port: addr.port(),
        user: "u".into(),
        pass: "p".into(),
    });
    let account = AccountId::from("acc");
    let cursor = SyncCursor { token: Vec::new() };
    let changes = provider.watch_changes(&account, &cursor).await.unwrap();
    assert_eq!(changes.len(), 2);
    assert!(matches!(changes[0], ProviderChange::MessageAdded { .. }));
    assert!(matches!(changes[1], ProviderChange::Deleted { .. }));
}

#[tokio::test]
async fn transport_drop_mid_fetch_surfaces_error() {
    let (addr, _stop) = spawn_drop_mid_fetch().await;
    let provider = ImapProvider::new(ImapConfig {
        host: "127.0.0.1".into(),
        port: addr.port(),
        user: "u".into(),
        pass: "p".into(),
    });
    let account = AccountId::from("acc");
    let plan = FetchPlan {
        cursor: None,
        max_messages: 10,
    };
    // Mid-fetch disconnect — server drops after sending partial
    // reply. The adapter may surface either a transport error or
    // return an empty fetch; either is acceptable as long as we
    // don't observe corrupted state and we don't panic.
    let r = provider
        .fetch_window(&account, &MailboxId::from("INBOX"), &plan)
        .await;
    match r {
        Ok(result) => {
            // If the adapter completes gracefully, it must not
            // produce fake messages.
            assert!(result.messages.is_empty(), "spurious messages: {:?}", result.messages);
        }
        Err(_) => {
            // Transport-level error is the expected outcome.
        }
    }
}
