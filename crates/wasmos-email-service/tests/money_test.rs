//! §29.4 money test: an authorized caller exercises discover /
//! search / retrieve / mutate through the service surface, and
//! every authority check is witnessed.
//!
//! This test plays the role an actual wasm guest will play in E8.
//! The Rust-level service surface is identical to what the WIT
//! bindings expose — the wasm wiring is a translation layer that
//! lands with the runtime integration.

use std::sync::Arc;

use tempfile::TempDir;
use wasmos_email_service::{
    Authority, AuthoritySet, EmailService, Grant, GrantError, MailboxFilter, ServiceError,
};
use wasmos_email_store::Store;
use wasmos_email_sync::InMemoryOutbox;
use wasmos_email_types::{AccountId, MailboxId};

fn aid(n: u64) -> AccountId {
    AccountId::from(format!("acc-{}", n))
}

fn mbid(s: &str) -> MailboxId {
    MailboxId::from(s)
}

async fn fresh_service() -> (TempDir, EmailService) {
    let td = TempDir::new().unwrap();
    let store = Store::open(td.path().join("db.sqlite"), td.path().join("blobs")).unwrap();
    let outbox = Arc::new(InMemoryOutbox::new());
    let svc = EmailService::new(store, outbox);
    (td, svc)
}

#[tokio::test]
async fn admin_grant_registers_account() {
    let (_td, svc) = fresh_service().await;
    let a = aid(1);
    let admin = Grant {
        account: a.clone(),
        authorities: AuthoritySet::just(Authority::Admin),
        mailboxes: MailboxFilter::All,
    };
    svc.register_account(&admin, &a, "Alice", "local")
        .await
        .expect("admin can register");

    // Non-admin cannot.
    let reader = Grant {
        account: a.clone(),
        authorities: AuthoritySet::just(Authority::Read),
        mailboxes: MailboxFilter::All,
    };
    let err = svc
        .register_account(&reader, &a, "evil", "local")
        .await
        .unwrap_err();
    match err {
        ServiceError::Grant(GrantError::NotAuthorized { needed }) => {
            assert_eq!(needed, Authority::Admin);
        }
        other => panic!("expected NotAuthorized, got {:?}", other),
    }
}

#[tokio::test]
async fn cross_account_access_denied() {
    let (_td, svc) = fresh_service().await;
    let a = aid(10);
    let b = aid(11);
    let admin = Grant {
        account: a.clone(),
        authorities: AuthoritySet::just(Authority::Admin).with(Authority::Mutate).with(Authority::Read),
        mailboxes: MailboxFilter::All,
    };
    svc.register_account(&admin, &a, "A", "local").await.unwrap();
    // Grant for A cannot touch B.
    let err = svc
        .register_account(&admin, &b, "B", "local")
        .await
        .unwrap_err();
    match err {
        ServiceError::Grant(GrantError::AccountMismatch) => {}
        other => panic!("expected AccountMismatch, got {:?}", other),
    }
}

#[tokio::test]
async fn mutate_does_not_imply_purge() {
    let (_td, svc) = fresh_service().await;
    let a = aid(20);
    let admin = Grant {
        account: a.clone(),
        authorities: AuthoritySet::empty()
            .with(Authority::Admin)
            .with(Authority::Mutate),
        mailboxes: MailboxFilter::All,
    };
    svc.register_account(&admin, &a, "A", "local").await.unwrap();

    // Mutate OK: flag change allowed.
    svc.flag_changed(&admin, &a, "msg-1").await.unwrap();

    // Purge rejected: Authority::Purge not in the set.
    let err = svc.purge_message(&admin, &a, "msg-1").await.unwrap_err();
    match err {
        ServiceError::Grant(GrantError::NotAuthorized { needed }) => {
            assert_eq!(needed, Authority::Purge);
        }
        other => panic!("expected Purge NotAuthorized, got {:?}", other),
    }

    let purger = Grant {
        account: a.clone(),
        authorities: AuthoritySet::just(Authority::Purge),
        mailboxes: MailboxFilter::All,
    };
    svc.purge_message(&purger, &a, "msg-1").await.unwrap();
}

#[tokio::test]
async fn search_respects_mailbox_filter() {
    let (_td, svc) = fresh_service().await;
    let a = aid(30);
    let admin = Grant {
        account: a.clone(),
        authorities: AuthoritySet::empty()
            .with(Authority::Admin)
            .with(Authority::Mutate),
        mailboxes: MailboxFilter::All,
    };
    svc.register_account(&admin, &a, "A", "local").await.unwrap();
    svc.ingest_message(
        &admin,
        &a,
        "m-1",
        Some("Invoice"),
        None,
        0,
        0,
        &[],
    )
    .unwrap();
    svc.index_fts_for_test(1, "Invoice", "please pay invoice").unwrap();

    let inbox_only = Grant {
        account: a.clone(),
        authorities: AuthoritySet::just(Authority::Read),
        mailboxes: MailboxFilter::Only(vec![mbid("INBOX")]),
    };
    // Searching INBOX works.
    let hits = svc.search(&inbox_only, &a, &mbid("INBOX"), "invoice", 10).unwrap();
    assert_eq!(hits.len(), 1);

    // Searching Sent is rejected.
    let err = svc
        .search(&inbox_only, &a, &mbid("Sent"), "invoice", 10)
        .unwrap_err();
    match err {
        ServiceError::Grant(GrantError::MailboxOutOfScope) => {}
        other => panic!("expected MailboxOutOfScope, got {:?}", other),
    }
}

#[tokio::test]
async fn audit_log_captures_mutations() {
    let (_td, svc) = fresh_service().await;
    let a = aid(40);
    let admin = Grant {
        account: a.clone(),
        authorities: AuthoritySet::empty()
            .with(Authority::Admin)
            .with(Authority::Mutate)
            .with(Authority::Purge),
        mailboxes: MailboxFilter::All,
    };
    svc.register_account(&admin, &a, "A", "local").await.unwrap();
    svc.flag_changed(&admin, &a, "m-x").await.unwrap();
    svc.purge_message(&admin, &a, "m-x").await.unwrap();

    let entries = svc.audit().entries();
    assert_eq!(entries.len(), 3);
    assert!(entries
        .iter()
        .any(|e| matches!(&e.kind, wasmos_email_service::AuditKind::FlagChange { .. })));
    assert!(entries
        .iter()
        .any(|e| matches!(&e.kind, wasmos_email_service::AuditKind::DeleteMessage { .. })));
}
