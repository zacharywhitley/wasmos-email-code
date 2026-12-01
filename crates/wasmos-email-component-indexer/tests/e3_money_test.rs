//! §29.4 E3 money test — the reference guest component runs end-
//! to-end: subscribes, observes events, emits index records, and
//! cannot step outside its grant.

use std::sync::Arc;

use tempfile::TempDir;
use wasmos_email_component_indexer::EmailIndexer;
use wasmos_email_service::{
    Authority, AuthoritySet, EmailService, EventStream, Grant, MailboxFilter,
};
use wasmos_email_store::Store;
use wasmos_email_sync::{EventPayload, InMemoryOutbox, LeaseGeneration, OutboxPublisher};
use wasmos_email_types::{AccountId, MailboxId, MessageId};

async fn setup() -> (TempDir, EmailService, Arc<InMemoryOutbox>, EventStream, AccountId) {
    let td = TempDir::new().unwrap();
    let store = Store::open(td.path().join("db"), td.path().join("blobs")).unwrap();
    let outbox = Arc::new(InMemoryOutbox::new());
    let svc = EmailService::new(store, outbox.clone());
    let stream = EventStream::new();
    let account = AccountId::from("test");
    let admin = Grant {
        account: account.clone(),
        authorities: AuthoritySet::empty()
            .with(Authority::Admin)
            .with(Authority::Mutate)
            .with(Authority::Purge)
            .with(Authority::Read),
        mailboxes: MailboxFilter::All,
    };
    svc.register_account(&admin, &account, "A", "local").await.unwrap();
    for i in 0..3 {
        outbox
            .publish(
                &account,
                LeaseGeneration::INITIAL,
                EventPayload::MessageIngested {
                    id: MessageId::from(format!("m-{}", i)),
                    mailbox: MailboxId::from("INBOX"),
                },
            )
            .await
            .unwrap();
    }
    (td, svc, outbox, stream, account)
}

#[tokio::test]
async fn guest_indexes_every_event_with_read_only_grant() {
    let (_td, svc, outbox, stream, account) = setup().await;
    let read_only = Grant {
        account: account.clone(),
        authorities: AuthoritySet::just(Authority::Read),
        mailboxes: MailboxFilter::Only(vec![MailboxId::from("INBOX")]),
    };
    let indexer = EmailIndexer::new(&svc, &stream, read_only, account.clone(), "test-indexer")
        .expect("subscribe");
    let snapshot = outbox.snapshot(&account).await;
    let entries = indexer.index(&snapshot);
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().all(|e| e.kind == "ingested"));
    // All message ids are LOCAL ids; nothing provider-specific.
    assert!(entries.iter().all(|e| e.message_id.starts_with("m-")));
}

#[tokio::test]
async fn guest_cannot_access_mailboxes_outside_grant() {
    let (_td, svc, _outbox, stream, account) = setup().await;
    let inbox_only = Grant {
        account: account.clone(),
        authorities: AuthoritySet::just(Authority::Read),
        mailboxes: MailboxFilter::Only(vec![MailboxId::from("INBOX")]),
    };
    let indexer =
        EmailIndexer::new(&svc, &stream, inbox_only, account.clone(), "test-indexer-2").unwrap();
    // Visible-mailbox filter only exposes INBOX.
    let visible = indexer.visible_mailboxes(&[
        MailboxId::from("INBOX"),
        MailboxId::from("Sent"),
        MailboxId::from("Trash"),
    ]);
    assert_eq!(visible, vec![MailboxId::from("INBOX")]);
    // Searching Sent is rejected at the service boundary.
    let err = indexer
        .search(&MailboxId::from("Sent"), "anything")
        .unwrap_err();
    match err {
        wasmos_email_service::ServiceError::Grant(
            wasmos_email_service::GrantError::MailboxOutOfScope,
        ) => {}
        other => panic!("expected MailboxOutOfScope, got {:?}", other),
    }
}

#[tokio::test]
async fn guest_without_read_authority_cannot_subscribe() {
    let (_td, svc, _outbox, stream, account) = setup().await;
    let not_read = Grant {
        account: account.clone(),
        authorities: AuthoritySet::just(Authority::Mutate),
        mailboxes: MailboxFilter::All,
    };
    let err = match EmailIndexer::new(&svc, &stream, not_read, account.clone(), "nope") {
        Ok(_) => panic!("subscribe should have failed"),
        Err(e) => e,
    };
    match err {
        wasmos_email_service::GrantError::NotAuthorized { needed } => {
            assert_eq!(needed, Authority::Read);
        }
        other => panic!("expected NotAuthorized, got {:?}", other),
    }
}

#[tokio::test]
async fn ack_cursor_persists_across_rebind() {
    let (_td, svc, outbox, stream, account) = setup().await;
    let grant = Grant {
        account: account.clone(),
        authorities: AuthoritySet::just(Authority::Read),
        mailboxes: MailboxFilter::All,
    };
    {
        let idx = EmailIndexer::new(&svc, &stream, grant.clone(), account.clone(), "worker")
            .unwrap();
        let snap = outbox.snapshot(&account).await;
        let entries = idx.index(&snap);
        assert_eq!(entries.len(), 3);
    }
    // Rebind + drain again — no replay.
    let idx2 =
        EmailIndexer::new(&svc, &stream, grant, account.clone(), "worker").unwrap();
    let snap = outbox.snapshot(&account).await;
    let entries = idx2.index(&snap);
    assert_eq!(entries.len(), 0, "cursor should be past all events");
}
