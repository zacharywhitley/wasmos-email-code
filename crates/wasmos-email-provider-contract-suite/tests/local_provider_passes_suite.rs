//! Drives the contract suite against `LocalProvider`. I-02 witness
//! for the local-only adapter; remote adapters plug in identically.

use wasmos_email_provider_contract_suite::{run_all, SeedData};
use wasmos_email_provider_local::LocalProvider;

#[tokio::test]
async fn local_provider_satisfies_contract() {
    let seed = SeedData::small();
    let provider = LocalProvider::new();
    provider.seed(seed.mailbox.clone(), seed.messages.clone());

    let report = run_all(&provider, &seed).await;
    assert!(
        report.ok(),
        "contract failures: {:?}",
        report.failed
    );
    // Make sure we actually ran every check.
    assert!(
        report.passed.len() >= 6,
        "expected ≥6 passed checks, got: {:?}",
        report.passed
    );
}

#[tokio::test]
async fn applied_mutation_is_recorded_by_local_provider() {
    use wasmos_email_provider_trait::{Provider, ProviderMutation};
    use wasmos_email_types::{AccountId, MessageId};

    let provider = LocalProvider::new();
    let account = AccountId::from("acc-1");
    provider
        .apply_mutation(
            &account,
            &ProviderMutation::Move {
                id: MessageId::from("m-1"),
                to: wasmos_email_types::MailboxId::from("Trash"),
            },
        )
        .await
        .unwrap();
    assert_eq!(provider.applied_mutations().len(), 1);
}
