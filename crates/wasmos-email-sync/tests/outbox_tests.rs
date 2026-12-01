//! Outbox integration tests: ordering, fan-out, lease fencing, acks.

use std::sync::Arc;

use wasmos_email_sync::{
    Ack, EventId, EventPayload, EventSeq, InMemoryOutbox, LeaseGeneration, OutboxError,
    OutboxPublisher,
};
use wasmos_email_types::{AccountId, MailboxId, MessageId};

fn aid(n: u64) -> AccountId {
    AccountId::from(format!("acc-{}", n))
}

fn mid(n: u64) -> MessageId {
    MessageId::from(format!("msg-{}", n))
}

fn mbid(n: u64) -> MailboxId {
    MailboxId::from(format!("mbx-{}", n))
}

#[tokio::test]
async fn publish_then_subscribe_replays_backlog() {
    let ob = InMemoryOutbox::new();
    let account = aid(1);
    ob.register_account(&account, LeaseGeneration::INITIAL).await;
    let gen = LeaseGeneration::INITIAL;
    for i in 0..3 {
        ob.publish(
            &account,
            gen,
            EventPayload::MessageIngested {
                id: mid(i),
                mailbox: mbid(1),
            },
        )
        .await
        .unwrap();
    }
    let mut sub = ob.subscribe(&account, "consumer-a").await.unwrap();
    for i in 0..3 {
        let event = sub.next().await.expect("got backlog event");
        assert_eq!(event.id.seq, EventSeq(i));
    }
}

#[tokio::test]
async fn fan_out_to_multiple_subscribers() {
    let ob = Arc::new(InMemoryOutbox::new());
    let account = aid(2);
    ob.register_account(&account, LeaseGeneration::INITIAL).await;
    let mut sub_a = ob.subscribe(&account, "a").await.unwrap();
    let mut sub_b = ob.subscribe(&account, "b").await.unwrap();

    let ob2 = ob.clone();
    let account2 = account.clone();
    tokio::spawn(async move {
        for i in 0..5 {
            ob2.publish(
                &account2,
                LeaseGeneration::INITIAL,
                EventPayload::FlagChanged { id: mid(i) },
            )
            .await
            .unwrap();
        }
    });

    let mut got_a = Vec::new();
    for _ in 0..5 {
        got_a.push(sub_a.next().await.unwrap().id.seq.0);
    }
    let mut got_b = Vec::new();
    for _ in 0..5 {
        got_b.push(sub_b.next().await.unwrap().id.seq.0);
    }
    assert_eq!(got_a, vec![0, 1, 2, 3, 4]);
    assert_eq!(got_b, vec![0, 1, 2, 3, 4]);
}

#[tokio::test]
async fn stale_generation_rejected() {
    let ob = InMemoryOutbox::new();
    let account = aid(3);
    ob.register_account(&account, LeaseGeneration(1)).await;
    let prev = ob
        .install_lease(&account, LeaseGeneration(5))
        .await
        .unwrap();
    assert_eq!(prev, LeaseGeneration(1));

    // Writer still on the stale generation 1.
    let err = ob
        .publish(
            &account,
            LeaseGeneration(1),
            EventPayload::Deleted { id: mid(0) },
        )
        .await
        .unwrap_err();
    match err {
        OutboxError::LeaseLost { writer, current } => {
            assert_eq!(writer, LeaseGeneration(1));
            assert_eq!(current, LeaseGeneration(5));
        }
        other => panic!("expected LeaseLost, got {:?}", other),
    }

    // Fresh writer at the current generation commits fine.
    ob.publish(
        &account,
        LeaseGeneration(5),
        EventPayload::Deleted { id: mid(0) },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn ack_advances_cursor_across_reconnects() {
    let ob = InMemoryOutbox::new();
    let account = aid(4);
    ob.register_account(&account, LeaseGeneration::INITIAL).await;
    for i in 0..4 {
        ob.publish(
            &account,
            LeaseGeneration::INITIAL,
            EventPayload::MessageIngested {
                id: mid(i),
                mailbox: mbid(1),
            },
        )
        .await
        .unwrap();
    }

    // First subscriber reads 2, acks the second.
    let mut sub = ob.subscribe(&account, "worker").await.unwrap();
    let e0 = sub.next().await.unwrap();
    let e1 = sub.next().await.unwrap();
    assert_eq!(e0.id.seq.0, 0);
    assert_eq!(e1.id.seq.0, 1);
    ob.ack(&Ack {
        event: e1.id.clone(),
        subscriber: "worker".into(),
    })
    .await
    .unwrap();
    drop(sub);

    // Reconnect with the same id — backlog starts at seq 2.
    let mut sub2 = ob.subscribe(&account, "worker").await.unwrap();
    let e2 = sub2.next().await.unwrap();
    assert_eq!(e2.id.seq.0, 2);
}

#[tokio::test]
async fn snapshot_returns_everything_in_order() {
    let ob = InMemoryOutbox::new();
    let account = aid(5);
    ob.register_account(&account, LeaseGeneration::INITIAL).await;
    for i in 0..3 {
        ob.publish(
            &account,
            LeaseGeneration::INITIAL,
            EventPayload::FlagChanged { id: mid(i) },
        )
        .await
        .unwrap();
    }
    let snap = ob.snapshot(&account).await;
    assert_eq!(snap.len(), 3);
    for (i, e) in snap.iter().enumerate() {
        assert_eq!(
            e.id,
            EventId {
                account: account.clone(),
                seq: EventSeq(i as u64),
            }
        );
    }
}
