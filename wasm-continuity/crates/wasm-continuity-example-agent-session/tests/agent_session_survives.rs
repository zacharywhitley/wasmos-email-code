//! Agent-session survives freeze / restore across a substrate boundary.
//!
//! Uses `wasm-continuity-testkit`'s `migrate_and_restore` (the same
//! author-facing harness `wasm-continuity-example-form-recovery`
//! exercises) so the test focuses on the pending-tool status vocabulary
//! rather than substrate wiring.

use wasm_continuity_example_agent_session::{AgentSession, MessageRole, PendingToolStatus};
use wasm_continuity_testkit::migration::migrate_and_restore;

// ---------------------------------------------------------------
// Round-trip: full conversation + Issued pending tools survive
// ---------------------------------------------------------------

#[test]
fn full_conversation_with_pending_tools_survives_freeze_restore() {
    let initial = AgentSession::new(
        "session-alpha".into(),
        "You are a helpful assistant.".into(),
    );

    let outcome = migrate_and_restore(initial, |session, fence| {
        session
            .add_user_message(fence, "book me a flight to LAX".into())
            .expect("add user turn");
        session
            .add_assistant_message(
                fence,
                "Searching for flights now.".into(),
                vec![(
                    "call-1".into(),
                    "search_flights".into(),
                    r#"{"destination":"LAX"}"#.into(),
                )],
            )
            .expect("add assistant turn");
        session
            .add_user_message(fence, "prefer morning flights".into())
            .expect("add second user turn");
    });

    let restored = outcome.restored;

    // Conversation history survived, ordered.
    let counts = restored.turn_counts();
    assert_eq!(counts.system, 1, "seed system prompt survives");
    assert_eq!(counts.user, 2, "both user turns survive");
    assert_eq!(counts.assistant, 1, "assistant turn survives");
    assert_eq!(counts.tool, 0, "no tool responses folded yet");

    // Session identity + system prompt survive.
    assert_eq!(restored.session_id, "session-alpha");
    assert_eq!(restored.system_prompt, "You are a helpful assistant.");

    // The pending tool call is still Issued — no side-effect status
    // change happened during migration (which is exactly the point:
    // the substrate does not invent tool outcomes).
    assert_eq!(restored.pending_tools().len(), 1);
    let pending = &restored.pending_tools()[0];
    assert_eq!(pending.call_id, "call-1");
    assert_eq!(pending.tool_name, "search_flights");
    assert!(
        matches!(pending.status, PendingToolStatus::Issued),
        "Issued status survives unchanged across the substrate boundary; \
         got {:?}",
        pending.status
    );
    assert!(
        !restored.has_indeterminate_tools(),
        "no Indeterminate calls yet — Issued does not imply uncertainty"
    );

    // Envelope has the expected activated generation. The fence starts
    // at Generation::zero() (per testkit's default construction); the
    // source freezes at generation 0 and the destination activates at
    // source_generation + 1 = 1.
    assert_eq!(outcome.activated_generation.get(), 1);
}

// ---------------------------------------------------------------
// The point-of-existence test: Indeterminate status survives
// ---------------------------------------------------------------

#[test]
fn indeterminate_tool_call_survives_and_is_detectable_on_destination() {
    let initial = AgentSession::new("session-beta".into(), "You help with bookings.".into());

    let outcome = migrate_and_restore(initial, |session, fence| {
        session
            .add_user_message(fence, "send a $200 wire".into())
            .unwrap();
        session
            .add_assistant_message(
                fence,
                "Sending the wire now.".into(),
                vec![(
                    "call-wire".into(),
                    "send_payment".into(),
                    r#"{"amount":200}"#.into(),
                )],
            )
            .unwrap();

        // The source-side agent notices its downstream tool became
        // unreachable BEFORE the freeze. This is the code path that
        // ensures the destination sees an actionable status rather
        // than either silently retrying or silently dropping.
        session
            .mark_tool_indeterminate(
                fence,
                "call-wire",
                "downstream tool disconnected before ack".into(),
            )
            .unwrap();
    });

    let restored = outcome.restored;
    assert!(
        restored.has_indeterminate_tools(),
        "destination MUST see the Indeterminate status so a retry policy \
         can decide instead of silently doubling the side effect"
    );

    let pending = &restored.pending_tools()[0];
    match &pending.status {
        PendingToolStatus::Indeterminate { reason } => {
            assert!(
                reason.contains("disconnected"),
                "reason string survives verbatim so operators can escalate"
            );
        }
        other => panic!("expected Indeterminate after restore, got {other:?}"),
    }
}

// ---------------------------------------------------------------
// Fold-tool-result → Completed status
// ---------------------------------------------------------------

#[test]
fn folding_a_tool_result_updates_pending_status_and_appends_turn() {
    let initial = AgentSession::new("session-gamma".into(), "helper".into());

    let outcome = migrate_and_restore(initial, |session, fence| {
        session
            .add_user_message(fence, "what's the weather".into())
            .unwrap();
        session
            .add_assistant_message(
                fence,
                "Checking now.".into(),
                vec![("call-wx".into(), "get_weather".into(), "{}".into())],
            )
            .unwrap();

        // The tool response comes back before freeze — this is the
        // baseline "everything worked" path.
        session
            .fold_tool_result(fence, "call-wx".into(), r#"{"temp_f":72}"#.into())
            .unwrap();
    });

    let restored = outcome.restored;
    let counts = restored.turn_counts();
    assert_eq!(counts.tool, 1, "tool response is now a conversation turn");
    // The pending entry is still there but flipped to Completed —
    // clear_resolved_pending removes it.
    let pending = &restored.pending_tools()[0];
    assert!(
        matches!(&pending.status, PendingToolStatus::Completed { result } if result.contains("temp_f")),
        "Completed status carries the tool's response verbatim; got {:?}",
        pending.status
    );

    // Verify tool_call_id linkage on the message.
    let tool_msg = restored
        .messages()
        .iter()
        .find(|m| m.role == MessageRole::Tool)
        .expect("tool message must exist");
    assert_eq!(tool_msg.tool_call_id.as_deref(), Some("call-wx"));
}

// ---------------------------------------------------------------
// Clear resolved: Issued + Indeterminate stay; Completed + Failed drop
// ---------------------------------------------------------------

#[test]
fn clear_resolved_pending_drops_completed_and_failed_only() {
    let initial = AgentSession::new("session-delta".into(), "helper".into());
    let outcome = migrate_and_restore(initial, |session, fence| {
        session
            .add_assistant_message(
                fence,
                "spawning tools".into(),
                vec![
                    ("t1".into(), "tool_1".into(), "{}".into()),
                    ("t2".into(), "tool_2".into(), "{}".into()),
                    ("t3".into(), "tool_3".into(), "{}".into()),
                    ("t4".into(), "tool_4".into(), "{}".into()),
                ],
            )
            .unwrap();

        // t1 completes, t2 fails, t3 is indeterminate, t4 stays Issued.
        session
            .fold_tool_result(fence, "t1".into(), r#"{"ok":1}"#.into())
            .unwrap();
        session.mark_tool_failed(fence, "t2", "429".into()).unwrap();
        session
            .mark_tool_indeterminate(fence, "t3", "timeout".into())
            .unwrap();

        session.clear_resolved_pending(fence).unwrap();
    });

    let restored = outcome.restored;
    // Only t3 (Indeterminate) and t4 (Issued) should remain.
    assert_eq!(restored.pending_tools().len(), 2);
    let call_ids: Vec<&str> = restored
        .pending_tools()
        .iter()
        .map(|p| p.call_id.as_str())
        .collect();
    assert!(call_ids.contains(&"t3"));
    assert!(call_ids.contains(&"t4"));
    assert!(!call_ids.contains(&"t1"), "Completed t1 was cleared");
    assert!(!call_ids.contains(&"t2"), "Failed t2 was cleared");
    assert!(
        restored.has_indeterminate_tools(),
        "Indeterminate t3 remains — the whole point of NOT clearing it"
    );
}
