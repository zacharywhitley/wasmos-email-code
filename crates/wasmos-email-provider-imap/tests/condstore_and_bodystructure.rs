//! CONDSTORE + BODYSTRUCTURE parser tests.

use std::net::SocketAddr;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use wasmos_email_provider_imap::{BodyStructure, ImapConfig, ImapProvider};
use wasmos_email_provider_trait::{FetchPlan, Provider};
use wasmos_email_types::{AccountId, MailboxId};

async fn spawn_condstore_server() -> (SocketAddr, oneshot::Sender<()>) {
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
            let _ = writer.write_all(b"* 2 EXISTS\r\n").await;
            let _ = writer
                .write_all(
                    b"* OK [UIDVALIDITY 1] uv\r\n* OK [HIGHESTMODSEQ 42] hm\r\n",
                )
                .await;
            let _ = writer
                .write_all(format!("{} OK SELECT\r\n", tag).as_bytes())
                .await;
        } else if rest.starts_with("UID FETCH") {
            let _ = writer
                .write_all(b"* 1 FETCH (UID 1 RFC822.SIZE 100 INTERNALDATE \"01-Dec-2026 10:00:00 +0000\" ENVELOPE (\"\" \"subject one\" NIL NIL NIL NIL NIL NIL NIL))\r\n")
                .await;
            let _ = writer
                .write_all(format!("{} OK UID FETCH\r\n", tag).as_bytes())
                .await;
        } else {
            let _ = writer.write_all(format!("{} OK\r\n", tag).as_bytes()).await;
        }
        let _ = writer.flush().await;
    }
}

#[tokio::test]
async fn select_captures_highest_modseq() {
    let (addr, _stop) = spawn_condstore_server().await;
    let provider = ImapProvider::new(ImapConfig {
        host: "127.0.0.1".into(),
        port: addr.port(),
        user: "u".into(),
        pass: "p".into(),
    });
    let account = AccountId::from("acc");
    let mailbox = MailboxId::from("INBOX");
    let plan = FetchPlan {
        cursor: None,
        max_messages: 10,
    };
    let _ = provider.fetch_window(&account, &mailbox, &plan).await.unwrap();
    assert_eq!(provider.highest_modseq_for(&mailbox), Some(42));
}

#[test]
fn bodystructure_multipart_parses_with_attachment_leaf() {
    // Representative multipart/mixed response:
    //   (("text" "plain" ("CHARSET" "UTF-8") NIL NIL "7BIT" 123 2 NIL NIL NIL NIL)
    //    ("application" "pdf" ("NAME" "x.pdf") NIL NIL "BASE64" 5120 NIL ("attachment" ("filename" "x.pdf")) NIL NIL)
    //    "mixed")
    let line = r#"* 1 FETCH (BODYSTRUCTURE (("text" "plain" ("CHARSET" "UTF-8") NIL NIL "7BIT" 123 2 NIL NIL NIL NIL) ("application" "pdf" ("NAME" "x.pdf") NIL NIL "BASE64" 5120 NIL ("attachment" ("filename" "x.pdf")) NIL NIL) "mixed"))"#;
    let bs = ImapProvider::parse_bodystructure(line).expect("parse");
    match &bs {
        BodyStructure::Multipart { subtype, parts } => {
            assert_eq!(subtype, "mixed");
            assert_eq!(parts.len(), 2);
        }
        other => panic!("expected multipart, got {:?}", other),
    }
    let attachments = bs.attachments();
    assert_eq!(attachments.len(), 1);
    match attachments[0] {
        BodyStructure::Single {
            media_type,
            subtype,
            disposition,
            filename,
            size_bytes,
        } => {
            assert_eq!(media_type, "application");
            assert_eq!(subtype, "pdf");
            assert_eq!(disposition.as_deref(), Some("attachment"));
            assert_eq!(filename.as_deref(), Some("x.pdf"));
            assert_eq!(*size_bytes, 5120);
        }
        other => panic!("expected single, got {:?}", other),
    }
}

#[test]
fn bodystructure_singlepart_plaintext() {
    let line = r#"* 1 FETCH (BODYSTRUCTURE ("text" "plain" ("CHARSET" "UTF-8") NIL NIL "7BIT" 456 8))"#;
    let bs = ImapProvider::parse_bodystructure(line).expect("parse");
    match bs {
        BodyStructure::Single {
            media_type,
            subtype,
            size_bytes,
            disposition,
            filename,
        } => {
            assert_eq!(media_type, "text");
            assert_eq!(subtype, "plain");
            assert_eq!(size_bytes, 456);
            assert!(disposition.is_none());
            assert!(filename.is_none());
        }
        other => panic!("expected single, got {:?}", other),
    }
}
