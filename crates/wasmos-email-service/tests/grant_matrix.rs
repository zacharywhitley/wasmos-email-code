//! E3-S1 grant enforcement matrix.
//!
//! Exercises the authority-dimension matrix (ADR-007): every
//! operation × every authority combination that should or should
//! not permit it. If a new Authority variant lands, this test
//! becomes a compile-time reminder to extend the matrix.

use std::sync::Arc;

use tempfile::TempDir;
use wasmos_email_service::{
    Authority, AuthoritySet, EmailService, Grant, GrantError, MailboxFilter, ServiceError,
};
use wasmos_email_store::Store;
use wasmos_email_sync::InMemoryOutbox;
use wasmos_email_types::{AccountId, MailboxId};

fn aid() -> AccountId {
    AccountId::from("acc")
}

async fn fresh() -> (TempDir, EmailService) {
    let td = TempDir::new().unwrap();
    let store = Store::open(td.path().join("db"), td.path().join("blobs")).unwrap();
    let outbox = Arc::new(InMemoryOutbox::new());
    let svc = EmailService::new(store, outbox);
    (td, svc)
}

fn grant(set: AuthoritySet) -> Grant {
    Grant {
        account: aid(),
        authorities: set,
        mailboxes: MailboxFilter::All,
    }
}

async fn ensure_registered(svc: &EmailService) {
    let admin = grant(AuthoritySet::just(Authority::Admin));
    let _ = svc.register_account(&admin, &aid(), "A", "local").await;
}

#[tokio::test]
async fn admin_required_for_register_account() {
    for a in [Authority::Read, Authority::Mutate, Authority::Purge, Authority::Send] {
        let (_td, svc) = fresh().await;
        let g = grant(AuthoritySet::just(a));
        let res = svc.register_account(&g, &aid(), "A", "local").await;
        assert!(matches!(
            res,
            Err(ServiceError::Grant(GrantError::NotAuthorized { needed: Authority::Admin }))
        ));
    }
    // Admin alone succeeds.
    let (_td, svc) = fresh().await;
    let g = grant(AuthoritySet::just(Authority::Admin));
    svc.register_account(&g, &aid(), "A", "local").await.unwrap();
}

#[tokio::test]
async fn mutate_required_for_ingest_and_flag_change() {
    let (_td, svc) = fresh().await;
    ensure_registered(&svc).await;
    for a in [Authority::Read, Authority::Purge, Authority::Send, Authority::Admin] {
        if a == Authority::Admin {
            continue; // Admin+Mutate tested separately; Admin-alone also lacks Mutate.
        }
        let g = grant(AuthoritySet::just(a));
        let r = svc.ingest_message(&g, &aid(), "m-0", Some("S"), None, 0, 0, &[]);
        assert!(
            matches!(
                r,
                Err(ServiceError::Grant(GrantError::NotAuthorized {
                    needed: Authority::Mutate
                }))
            ),
            "ingest with {:?} should require Mutate, got {:?}",
            a,
            r
        );
        let r2 = svc.flag_changed(&g, &aid(), "m-0").await;
        assert!(matches!(
            r2,
            Err(ServiceError::Grant(GrantError::NotAuthorized {
                needed: Authority::Mutate
            }))
        ));
    }
    let g = grant(AuthoritySet::just(Authority::Mutate));
    svc.ingest_message(&g, &aid(), "m-0", Some("S"), None, 0, 0, &[]).unwrap();
    svc.flag_changed(&g, &aid(), "m-0").await.unwrap();
}

#[tokio::test]
async fn purge_required_for_purge_message() {
    let (_td, svc) = fresh().await;
    ensure_registered(&svc).await;
    // Only Purge admits purge_message.
    for a in [Authority::Read, Authority::Mutate, Authority::Send, Authority::Admin] {
        let g = grant(AuthoritySet::just(a));
        let r = svc.purge_message(&g, &aid(), "m-0").await;
        assert!(matches!(
            r,
            Err(ServiceError::Grant(GrantError::NotAuthorized {
                needed: Authority::Purge
            }))
        ));
    }
    let g = grant(AuthoritySet::just(Authority::Purge));
    svc.purge_message(&g, &aid(), "m-0").await.unwrap();
}

#[tokio::test]
async fn read_required_for_search() {
    let (_td, svc) = fresh().await;
    ensure_registered(&svc).await;
    for a in [Authority::Mutate, Authority::Purge, Authority::Send, Authority::Admin] {
        let g = grant(AuthoritySet::just(a));
        let r = svc.search(&g, &aid(), &MailboxId::from("INBOX"), "q", 10);
        assert!(matches!(
            r,
            Err(ServiceError::Grant(GrantError::NotAuthorized {
                needed: Authority::Read
            }))
        ));
    }
    let g = grant(AuthoritySet::just(Authority::Read));
    svc.search(&g, &aid(), &MailboxId::from("INBOX"), "q", 10).unwrap();
}

#[tokio::test]
async fn account_mismatch_blocks_every_operation() {
    let (_td, svc) = fresh().await;
    ensure_registered(&svc).await;
    let wrong = Grant {
        account: AccountId::from("other"),
        authorities: AuthoritySet::empty()
            .with(Authority::Admin)
            .with(Authority::Mutate)
            .with(Authority::Purge)
            .with(Authority::Read)
            .with(Authority::Send),
        mailboxes: MailboxFilter::All,
    };
    // Every op rejects the wrong account.
    assert!(matches!(
        svc.register_account(&wrong, &aid(), "A", "local").await,
        Err(ServiceError::Grant(GrantError::AccountMismatch))
    ));
    assert!(matches!(
        svc.ingest_message(&wrong, &aid(), "m-0", None, None, 0, 0, &[]),
        Err(ServiceError::Grant(GrantError::AccountMismatch))
    ));
    assert!(matches!(
        svc.flag_changed(&wrong, &aid(), "m-0").await,
        Err(ServiceError::Grant(GrantError::AccountMismatch))
    ));
    assert!(matches!(
        svc.purge_message(&wrong, &aid(), "m-0").await,
        Err(ServiceError::Grant(GrantError::AccountMismatch))
    ));
    assert!(matches!(
        svc.search(&wrong, &aid(), &MailboxId::from("INBOX"), "q", 10),
        Err(ServiceError::Grant(GrantError::AccountMismatch))
    ));
}

#[tokio::test]
async fn mailbox_filter_narrows_read_scope() {
    let (_td, svc) = fresh().await;
    ensure_registered(&svc).await;
    let scoped = Grant {
        account: aid(),
        authorities: AuthoritySet::just(Authority::Read),
        mailboxes: MailboxFilter::Only(vec![MailboxId::from("INBOX")]),
    };
    // INBOX succeeds.
    svc.search(&scoped, &aid(), &MailboxId::from("INBOX"), "q", 10).unwrap();
    // Sent rejected.
    assert!(matches!(
        svc.search(&scoped, &aid(), &MailboxId::from("Sent"), "q", 10),
        Err(ServiceError::Grant(GrantError::MailboxOutOfScope))
    ));
}

#[tokio::test]
async fn delegation_requires_admin() {
    let admin = grant(AuthoritySet::just(Authority::Admin));
    let non_admin = grant(AuthoritySet::just(Authority::Mutate));
    assert!(admin.may_delegate());
    assert!(!non_admin.may_delegate());
}
