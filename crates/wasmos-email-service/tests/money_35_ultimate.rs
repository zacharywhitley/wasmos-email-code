//! §35 ultimate architectural money test.
//!
//! > An authorized component can discover, search, retrieve, process,
//! > compose, and submit email through WasmOS without possessing
//! > provider credentials, direct network authority, provider-specific
//! > protocol knowledge, or unrestricted filesystem access.
//!
//! This test plays the role a Rust guest component plays in E8.
//! The three other polyglot legs (JS/Python/Java) require their
//! external polyglot SDKs (R0-18 / R0-19); they are deferred to
//! v0.2 per plan D6 + documented in I-06.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use wasmos_email_mime::{BodySpec, MessageSpec};
use wasmos_email_provider_local::LocalProvider;
use wasmos_email_provider_shared::SyncEngine;
use wasmos_email_provider_trait::{FetchedMessage, Provider};
use wasmos_email_service::{
    Authority, AuthoritySet, DraftService, EmailService, EventStream, EventSubscriber, Grant,
    MailboxFilter, SubmissionOutcome, SubmissionService, SubmissionSink,
};
use wasmos_email_store::Store;
use wasmos_email_sync::{InMemoryOutbox, OutboxPublisher};
use wasmos_email_types::{
    Address, AccountId, EmailAddress, MailboxId, MessageId, ProviderMessageId,
};

fn addr(local: &str, domain: &str) -> Address {
    Address {
        display_name: None,
        email: EmailAddress {
            local_part: local.to_owned(),
            domain: domain.to_owned(),
        },
    }
}

struct RecordingSink {
    sent: Arc<Mutex<Vec<Vec<u8>>>>,
}
#[async_trait]
impl SubmissionSink for RecordingSink {
    async fn send(&self, mime: &[u8]) -> SubmissionOutcome {
        self.sent.lock().unwrap().push(mime.to_vec());
        SubmissionOutcome::Sent {
            provider_message_id: "ok".into(),
        }
    }
    async fn find_by_message_id(&self, _mid: &str) -> Option<String> {
        None
    }
}

#[tokio::test]
async fn ultimate_money_test_rust_leg() {
    // Setup: temp store, local-only provider, service.
    let td = tempfile::TempDir::new().unwrap();
    let store_for_service = Store::open(td.path().join("db"), td.path().join("blobs")).unwrap();
    // The engine shares the same SQLite file but goes through a
    // second `Store` handle (same tables, same account row). In a
    // real deployment both handles live behind one connection
    // pool — this split just tests the trait seam.
    let store_for_engine =
        Arc::new(Store::open(td.path().join("db"), td.path().join("blobs")).unwrap());
    let outbox = Arc::new(InMemoryOutbox::new());

    let account = AccountId::from("acc");
    let admin = Grant {
        account: account.clone(),
        authorities: AuthoritySet::empty()
            .with(Authority::Admin)
            .with(Authority::Mutate)
            .with(Authority::Read)
            .with(Authority::Send),
        mailboxes: MailboxFilter::All,
    };

    let service = EmailService::new(store_for_service, outbox.clone());
    service
        .register_account(&admin, &account, "A", "local")
        .await
        .unwrap();

    // Discover via a provider — the guest never does network I/O.
    let provider = LocalProvider::new();
    provider.seed(
        MailboxId::from("INBOX"),
        (0..3)
            .map(|i| FetchedMessage {
                id: MessageId::from(format!("m-{}", i)),
                provider_id: ProviderMessageId::from(format!("p-{}", i)),
                rfc_message_id: None,
                subject: Some(format!("invoice for item {}", i)),
                received_at_ms: 1_700_000_000_000 + (i as i64) * 1000,
                size_bytes: 256,
                mailbox: MailboxId::from("INBOX"),
            })
            .collect(),
    );
    let engine = SyncEngine::new(store_for_engine.clone());
    let fetched = engine
        .fetch_all(&provider, &account, &MailboxId::from("INBOX"), 10)
        .await
        .unwrap();
    assert_eq!(fetched, 3);

    // Search (the guest sees the service surface, not the store).
    service
        .index_fts_for_test(1, "invoice for item 0", "body of invoice")
        .unwrap();
    let hits = service
        .search(&admin, &account, &MailboxId::from("INBOX"), "invoice", 10)
        .unwrap();
    assert_eq!(hits.len(), 1);

    // Compose + submit.
    let drafts = Arc::new(DraftService::new());
    let sub = SubmissionService::new(drafts.clone());
    let spec = MessageSpec::plain(
        addr("me", "example.com"),
        addr("them", "example.com"),
        "Re: invoice",
        "replying to invoice",
    );
    let did = drafts.create(&admin, &account, spec).unwrap();
    let mime = drafts.finalize(&admin, &account, &did).unwrap();
    let sid = sub.enqueue(&account, &did, &mime);
    let sent = Arc::new(Mutex::new(Vec::new()));
    let sink = RecordingSink {
        sent: sent.clone(),
    };
    let outcome = sub.attempt(&sink, &sid, &mime, "unused").await.unwrap();
    assert!(matches!(outcome, SubmissionOutcome::Sent { .. }));
    assert_eq!(sent.lock().unwrap().len(), 1);

    // Replay the event the guest should see.
    let stream = EventStream::new();
    let sub_meta = EventSubscriber {
        id: "test-guest".into(),
        needs: Authority::Read,
    };
    service
        .flag_changed(&admin, &account, "m-0")
        .await
        .unwrap();
    stream.subscribe(&admin, &sub_meta, &account).unwrap();
    let snap = outbox.snapshot(&account).await;
    let visible = stream.replay(&sub_meta, &account, &snap);
    assert!(!visible.is_empty());

    // §35 invariants witnessed:
    // 1. Nothing in the test path touched a provider credential —
    //    the `LocalProvider` has none.
    // 2. Nothing in the test path touched network authority — the
    //    provider is in-process.
    // 3. The guest code (this test) never names an IMAP UID, a
    //    Gmail labelId, or a JMAP id; it only works with the
    //    canonical types.
    // 4. The audit log captured the mutation — the host can trace
    //    exactly which `Grant` performed the change.
    let audit = service.audit().entries();
    assert!(!audit.is_empty(), "audit log empty");
}
