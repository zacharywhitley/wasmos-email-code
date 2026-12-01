//! Witness A-04: the contract suite that passes against
//! `LocalProvider` also passes against `MockImapProvider`. Same
//! canonical engine, different providers.

use wasmos_email_provider_contract_suite::{run_all, SeedData};
use wasmos_email_provider_mock_imap::MockImapProvider;

#[tokio::test]
async fn mock_imap_satisfies_same_contract_as_local() {
    let seed = SeedData::small();
    let provider = MockImapProvider::new();
    provider.seed(seed.mailbox.clone(), seed.messages.clone());
    let report = run_all(&provider, &seed).await;
    assert!(report.ok(), "contract failures: {:?}", report.failed);
}

#[tokio::test]
async fn uid_validity_change_surfaces_error() {
    use wasmos_email_provider_trait::{FetchPlan, Provider, ProviderError, SyncCursor};
    let provider = MockImapProvider::new();
    let account = wasmos_email_types::AccountId::from("acc");
    let mailbox = wasmos_email_types::MailboxId::from("INBOX");
    let seed = SeedData::small();
    provider.seed(mailbox.clone(), seed.messages.clone());
    // First fetch gets validity=1.
    let plan = FetchPlan {
        cursor: None,
        max_messages: 10,
    };
    let r = provider
        .fetch_window(&account, &mailbox, &plan)
        .await
        .unwrap();
    // Simulate server-side reset.
    provider.bump_uid_validity(&mailbox);
    // Using the stale cursor must surface UidValidityChanged.
    let stale = SyncCursor {
        token: r.next_cursor.token.clone(),
    };
    let err = provider
        .fetch_window(
            &account,
            &mailbox,
            &FetchPlan {
                cursor: Some(stale),
                max_messages: 10,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ProviderError::UidValidityChanged));
}
