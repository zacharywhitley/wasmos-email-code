//! Drives `ImapProvider` against a minimal in-process IMAP server.
//! Covers LOGIN, LIST, SELECT with UIDVALIDITY, UID FETCH, UID STORE,
//! UID MOVE, EXPUNGE.
//!
//! Live Dovecot interop runs when `DOVECOT_PORT` is set (see
//! `imap_dovecot_smoke` below — skipped otherwise).

use std::net::SocketAddr;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use wasmos_email_provider_imap::{ImapConfig, ImapProvider};
use wasmos_email_provider_trait::{FetchPlan, Provider, ProviderMutation};
use wasmos_email_types::{AccountId, MailboxId, MessageId};

/// Spawn a minimal IMAP server. `uid_validity` is the cookie it
/// returns on SELECT; changing it mid-run simulates a reset.
async fn spawn_imap(uid_validity: u32) -> (SocketAddr, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = oneshot::channel();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accept = listener.accept() => {
                    let (socket, _) = match accept { Ok(s) => s, Err(_) => continue };
                    tokio::spawn(handle_imap(socket, uid_validity));
                }
            }
        }
    });
    (addr, tx)
}

async fn handle_imap(socket: tokio::net::TcpStream, uid_validity: u32) {
    let (reader, mut writer) = socket.into_split();
    let mut reader = BufReader::new(reader);
    // Greeting.
    let _ = writer
        .write_all(b"* OK IMAP4rev1 Service Ready\r\n")
        .await;
    let _ = writer.flush().await;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
        let mut parts = trimmed.splitn(2, ' ');
        let tag = parts.next().unwrap_or("x").to_owned();
        let rest = parts.next().unwrap_or("").to_owned();
        let cmd_upper = rest.split_whitespace().next().unwrap_or("").to_uppercase();
        match cmd_upper.as_str() {
            "LOGIN" => {
                let _ = writer
                    .write_all(format!("{} OK LOGIN completed\r\n", tag).as_bytes())
                    .await;
            }
            "LIST" => {
                let _ = writer
                    .write_all(b"* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n")
                    .await;
                let _ = writer
                    .write_all(b"* LIST (\\HasNoChildren) \"/\" \"Sent\"\r\n")
                    .await;
                let _ = writer
                    .write_all(format!("{} OK LIST completed\r\n", tag).as_bytes())
                    .await;
            }
            "SELECT" => {
                let _ = writer.write_all(b"* 3 EXISTS\r\n").await;
                let _ = writer.write_all(b"* 0 RECENT\r\n").await;
                let _ = writer
                    .write_all(
                        format!(
                            "* OK [UIDVALIDITY {}] Validity\r\n* OK [UIDNEXT 4] Predicted\r\n",
                            uid_validity
                        )
                        .as_bytes(),
                    )
                    .await;
                let _ = writer
                    .write_all(format!("{} OK [READ-WRITE] SELECT completed\r\n", tag).as_bytes())
                    .await;
            }
            "UID" => {
                let upper = rest.to_uppercase();
                if upper.contains("FETCH") {
                    for uid in 1..=3u32 {
                        let line = format!(
                            "* {} FETCH (UID {} RFC822.SIZE {} INTERNALDATE \"01-Dec-2026 10:00:00 +0000\" ENVELOPE (\"01 Dec 2026 10:00:00 +0000\" \"subject {}\" NIL NIL NIL NIL NIL NIL NIL))\r\n",
                            uid, uid, 100 * uid as u64, uid
                        );
                        let _ = writer.write_all(line.as_bytes()).await;
                    }
                    let _ = writer
                        .write_all(format!("{} OK UID FETCH completed\r\n", tag).as_bytes())
                        .await;
                } else if upper.contains("STORE") {
                    let _ = writer
                        .write_all(format!("{} OK UID STORE completed\r\n", tag).as_bytes())
                        .await;
                } else if upper.contains("MOVE") {
                    let _ = writer
                        .write_all(format!("{} OK UID MOVE completed\r\n", tag).as_bytes())
                        .await;
                } else {
                    let _ = writer
                        .write_all(format!("{} BAD unknown UID command\r\n", tag).as_bytes())
                        .await;
                }
            }
            "EXPUNGE" => {
                let _ = writer
                    .write_all(format!("{} OK EXPUNGE completed\r\n", tag).as_bytes())
                    .await;
            }
            "LOGOUT" => {
                let _ = writer.write_all(b"* BYE Logout\r\n").await;
                let _ = writer
                    .write_all(format!("{} OK LOGOUT completed\r\n", tag).as_bytes())
                    .await;
                break;
            }
            _ => {
                let _ = writer
                    .write_all(format!("{} BAD unknown command\r\n", tag).as_bytes())
                    .await;
            }
        }
        let _ = writer.flush().await;
    }
}

#[tokio::test]
async fn imap_discover_and_fetch() {
    let (addr, _stop) = spawn_imap(42).await;
    let provider = ImapProvider::new(ImapConfig {
        host: "127.0.0.1".into(),
        port: addr.port(),
        user: "alice".into(),
        pass: "pw".into(),
    });
    let account = AccountId::from("acc");
    let mbs = provider.discover_mailboxes(&account).await.unwrap();
    assert_eq!(mbs.len(), 2);
    assert!(mbs.iter().any(|m| m.name == "INBOX"));

    let plan = FetchPlan {
        cursor: None,
        max_messages: 10,
    };
    let r = provider
        .fetch_window(&account, &MailboxId::from("INBOX"), &plan)
        .await
        .unwrap();
    assert_eq!(r.messages.len(), 3);
    assert_eq!(r.messages[0].id, MessageId::from("imap-1"));
    assert_eq!(r.messages[0].size_bytes, 100);
}

#[tokio::test]
async fn imap_mutation_round_trip() {
    let (addr, _stop) = spawn_imap(42).await;
    let provider = ImapProvider::new(ImapConfig {
        host: "127.0.0.1".into(),
        port: addr.port(),
        user: "alice".into(),
        pass: "pw".into(),
    });
    let account = AccountId::from("acc");
    provider
        .apply_mutation(
            &account,
            &ProviderMutation::SetFlags {
                id: MessageId::from("imap-1"),
                flags: vec!["\\Seen".into()],
            },
        )
        .await
        .unwrap();
    provider
        .apply_mutation(
            &account,
            &ProviderMutation::Move {
                id: MessageId::from("imap-2"),
                to: MailboxId::from("Sent"),
            },
        )
        .await
        .unwrap();
    provider
        .apply_mutation(
            &account,
            &ProviderMutation::Purge {
                id: MessageId::from("imap-3"),
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn imap_dovecot_smoke() {
    // Only runs when DOVECOT_PORT is set — the live interop test.
    let port = match std::env::var("DOVECOT_PORT") {
        Ok(p) => p.parse::<u16>().unwrap(),
        Err(_) => return, // skipped
    };
    let user = std::env::var("DOVECOT_USER").unwrap_or_else(|_| "test".into());
    let pass = std::env::var("DOVECOT_PASS").unwrap_or_else(|_| "test".into());
    let provider = ImapProvider::new(ImapConfig {
        host: "127.0.0.1".into(),
        port,
        user,
        pass,
    });
    let account = AccountId::from("acc");
    let mbs = provider.discover_mailboxes(&account).await.expect("live LIST");
    assert!(mbs.iter().any(|m| m.name.eq_ignore_ascii_case("INBOX")));
}
