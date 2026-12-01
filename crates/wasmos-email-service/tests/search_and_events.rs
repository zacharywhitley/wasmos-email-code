//! E5 tests: structured + FTS search surface + durable event replay.

use std::sync::Arc;

use tempfile::TempDir;
use wasmos_email_service::{
    Authority, AuthoritySet, EmailService, EventStream, EventSubscriber, Grant, MailboxFilter,
    SearchQuery,
};
use wasmos_email_store::Store;
use wasmos_email_sync::{EventPayload, InMemoryOutbox, LeaseGeneration, OutboxPublisher};
use wasmos_email_types::{AccountId, MailboxId, MessageId};

fn aid(n: u64) -> AccountId {
    AccountId::from(format!("acc-{}", n))
}
fn mbid(s: &str) -> MailboxId {
    MailboxId::from(s)
}

async fn fresh() -> (TempDir, EmailService, Arc<InMemoryOutbox>) {
    let td = TempDir::new().unwrap();
    let store = Store::open(td.path().join("db"), td.path().join("blobs")).unwrap();
    let outbox = Arc::new(InMemoryOutbox::new());
    let svc = EmailService::new(store, outbox.clone());
    (td, svc, outbox)
}

#[tokio::test]
async fn search_query_builder_shapes_a_reasonable_struct() {
    let q = SearchQuery::new()
        .fts("invoice")
        .from("alice@example.com")
        .in_mailbox(mbid("INBOX"))
        .has_attachment()
        .after_ms(1_700_000_000_000)
        .limit(25);
    assert_eq!(q.fts.as_deref(), Some("invoice"));
    assert_eq!(q.from.as_deref(), Some("alice@example.com"));
    assert_eq!(q.in_mailbox.unwrap(), mbid("INBOX"));
    assert!(q.has_attachment);
    assert_eq!(q.after_ms, Some(1_700_000_000_000));
    assert_eq!(q.limit, 25);
}

#[tokio::test]
async fn event_stream_replays_from_genesis() {
    let (_td, svc, outbox) = fresh().await;
    let a = aid(1);
    let admin = Grant {
        account: a.clone(),
        authorities: AuthoritySet::empty().with(Authority::Admin).with(Authority::Mutate),
        mailboxes: MailboxFilter::All,
    };
    svc.register_account(&admin, &a, "A", "local").await.unwrap();

    for i in 0..4 {
        outbox
            .publish(
                &a,
                LeaseGeneration::INITIAL,
                EventPayload::FlagChanged {
                    id: MessageId::from(format!("m-{}", i)),
                },
            )
            .await
            .unwrap();
    }

    let stream = EventStream::new();
    let sub = EventSubscriber {
        id: "worker".into(),
        needs: Authority::Read,
    };
    let reader_grant = Grant {
        account: a.clone(),
        authorities: AuthoritySet::just(Authority::Read),
        mailboxes: MailboxFilter::All,
    };
    let _cursor = stream.subscribe(&reader_grant, &sub, &a).unwrap();
    let snapshot = outbox.snapshot(&a).await;
    let replay: Vec<_> = stream.replay(&sub, &a, &snapshot).iter().map(|e| e.id.seq.0).collect();
    assert_eq!(replay, vec![0, 1, 2, 3]);
}

#[tokio::test]
async fn ack_advances_cursor_and_truncates_replay() {
    let (_td, svc, outbox) = fresh().await;
    let a = aid(2);
    let admin = Grant {
        account: a.clone(),
        authorities: AuthoritySet::empty().with(Authority::Admin).with(Authority::Mutate),
        mailboxes: MailboxFilter::All,
    };
    svc.register_account(&admin, &a, "A", "local").await.unwrap();

    for i in 0..4 {
        outbox
            .publish(
                &a,
                LeaseGeneration::INITIAL,
                EventPayload::FlagChanged {
                    id: MessageId::from(format!("m-{}", i)),
                },
            )
            .await
            .unwrap();
    }

    let stream = EventStream::new();
    let sub = EventSubscriber {
        id: "w".into(),
        needs: Authority::Read,
    };
    let reader = Grant {
        account: a.clone(),
        authorities: AuthoritySet::just(Authority::Read),
        mailboxes: MailboxFilter::All,
    };
    stream.subscribe(&reader, &sub, &a).unwrap();
    let snapshot = outbox.snapshot(&a).await;
    stream.ack(&sub, &snapshot[1].id).unwrap();
    let replay: Vec<_> = stream.replay(&sub, &a, &snapshot).iter().map(|e| e.id.seq.0).collect();
    assert_eq!(replay, vec![2, 3]);
}

#[tokio::test]
async fn subscribe_without_read_authority_rejected() {
    let (_td, svc, _outbox) = fresh().await;
    let a = aid(3);
    let admin = Grant {
        account: a.clone(),
        authorities: AuthoritySet::just(Authority::Admin),
        mailboxes: MailboxFilter::All,
    };
    svc.register_account(&admin, &a, "A", "local").await.unwrap();

    let stream = EventStream::new();
    let sub = EventSubscriber {
        id: "spy".into(),
        needs: Authority::Read,
    };
    let no_read = Grant {
        account: a.clone(),
        authorities: AuthoritySet::just(Authority::Mutate),
        mailboxes: MailboxFilter::All,
    };
    let err = stream.subscribe(&no_read, &sub, &a).unwrap_err();
    match err {
        wasmos_email_service::GrantError::NotAuthorized { needed } => {
            assert_eq!(needed, Authority::Read);
        }
        other => panic!("expected NotAuthorized, got {:?}", other),
    }
}
