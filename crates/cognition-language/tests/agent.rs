//! `AgentLoop` behavior — driven by closure `step` fns so
//! tests don't need a real Session mock.

use std::cell::RefCell;

use cognition_language::{
    AgentError, AgentEvent, AgentLoop, ClosureHandler, ToolError, ToolErrorMode, ToolRegistry,
};
use cognition_llm::{
    Content, FinishReason, GenerationEvent, Message, Role, TextEvent, ToolCallEvent, UsageEvent,
};

fn user(text: &str) -> Vec<Message> {
    vec![Message::text(Role::User, text)]
}

fn text_ev(s: &str) -> GenerationEvent {
    GenerationEvent::Text(TextEvent { text: s.into() })
}

fn call_ev(name: &str, args: &[u8]) -> GenerationEvent {
    GenerationEvent::ToolCall(ToolCallEvent {
        id: format!("call-{name}"),
        name: name.into(),
        arguments: args.to_vec(),
        arguments_media_type: "application/json".into(),
    })
}

fn empty_registry() -> ToolRegistry {
    ToolRegistry::new()
}

// ── Basic single-turn (no tool calls) ─────────────────────

#[test]
fn single_turn_no_tools_returns_immediately() {
    let registry = empty_registry();
    let agent = AgentLoop::new(&registry);
    let transcript = agent
        .run::<_, String>(user("hi"), |_msgs| {
            Ok(vec![
                text_ev("hello there"),
                GenerationEvent::Usage(UsageEvent { input_tokens: 1, output_tokens: 2 }),
                GenerationEvent::Finish(FinishReason::Stop),
            ])
        })
        .unwrap();
    assert_eq!(transcript.turns, 1);
    assert_eq!(transcript.text, "hello there");
    assert_eq!(transcript.finish_reason, FinishReason::Stop);
    // Assistant reply persisted.
    assert!(transcript
        .messages
        .iter()
        .any(|m| m.role == Role::Assistant));
}

// ── Two-turn (tool call → result → final response) ────────

#[test]
fn tool_call_then_final_response() {
    let mut registry = ToolRegistry::new();
    registry.register(
        "add",
        Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"{\"sum\":7}".to_vec()))),
    );
    let agent = AgentLoop::new(&registry);

    // Track how many times step ran to differentiate the two
    // turns' responses.
    let call_count = RefCell::new(0);

    let transcript = agent
        .run::<_, String>(user("what is 3+4?"), |msgs| {
            let mut n = call_count.borrow_mut();
            *n += 1;
            match *n {
                1 => {
                    // First turn: model calls the add tool.
                    Ok(vec![
                        call_ev("add", b"{\"a\":3,\"b\":4}"),
                        GenerationEvent::Finish(FinishReason::ToolCall),
                    ])
                }
                2 => {
                    // Second turn: the enriched messages should
                    // include a Tool-role ToolResult message.
                    let has_result = msgs.iter().any(|m| {
                        m.role == Role::Tool
                            && m.content.iter().any(|c| matches!(c, Content::ToolResult(_)))
                    });
                    assert!(has_result, "second-turn messages must include tool result");
                    Ok(vec![
                        text_ev("The answer is 7."),
                        GenerationEvent::Finish(FinishReason::Stop),
                    ])
                }
                _ => panic!("expected exactly 2 turns"),
            }
        })
        .unwrap();

    assert_eq!(transcript.turns, 2);
    assert_eq!(transcript.text, "The answer is 7.");
    assert_eq!(transcript.finish_reason, FinishReason::Stop);
    // Message sequence: user → tool-result → assistant.
    assert_eq!(
        transcript
            .messages
            .iter()
            .map(|m| m.role)
            .collect::<Vec<_>>(),
        vec![Role::User, Role::Tool, Role::Assistant]
    );
}

// ── Multi-tool one turn ───────────────────────────────────

#[test]
fn multiple_tool_calls_same_turn_all_dispatched() {
    let mut registry = ToolRegistry::new();
    registry.register(
        "a",
        Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"result-a".to_vec()))),
    );
    registry.register(
        "b",
        Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"result-b".to_vec()))),
    );
    let agent = AgentLoop::new(&registry);
    let call_count = RefCell::new(0);

    let transcript = agent
        .run::<_, String>(user("do both"), |msgs| {
            let mut n = call_count.borrow_mut();
            *n += 1;
            match *n {
                1 => Ok(vec![
                    call_ev("a", b""),
                    call_ev("b", b""),
                    GenerationEvent::Finish(FinishReason::ToolCall),
                ]),
                2 => {
                    // Both tool results present in message list.
                    let tool_msgs = msgs.iter().filter(|m| m.role == Role::Tool).count();
                    assert_eq!(tool_msgs, 2, "expected both tool results injected");
                    Ok(vec![
                        text_ev("done"),
                        GenerationEvent::Finish(FinishReason::Stop),
                    ])
                }
                _ => panic!("unexpected 3rd turn"),
            }
        })
        .unwrap();
    assert_eq!(transcript.turns, 2);
    assert_eq!(transcript.text, "done");
}

// ── Max-turns cap ─────────────────────────────────────────

#[test]
fn max_turns_exceeded_when_model_keeps_calling_tools() {
    let mut registry = ToolRegistry::new();
    registry.register(
        "loop-forever",
        Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"ok".to_vec()))),
    );
    let agent = AgentLoop::new(&registry).with_max_turns(3);
    let err = agent
        .run::<_, String>(user("go"), |_msgs| {
            Ok(vec![
                call_ev("loop-forever", b""),
                GenerationEvent::Finish(FinishReason::ToolCall),
            ])
        })
        .unwrap_err();
    match err {
        AgentError::MaxTurnsExceeded { limit } => assert_eq!(limit, 3),
        other => panic!("expected MaxTurnsExceeded, got {other:?}"),
    }
}

// ── Error propagation ────────────────────────────────────

#[test]
fn tool_error_stops_the_loop_fail_fast() {
    let mut registry = ToolRegistry::new();
    registry.register(
        "broken",
        Box::new(ClosureHandler::new(|_: &[u8]| {
            Err(ToolError::ExecutionFailed {
                name: "broken".into(),
                message: "intentional".into(),
            })
        })),
    );
    let agent = AgentLoop::new(&registry);
    let err = agent
        .run::<_, String>(user("call broken"), |_msgs| {
            Ok(vec![call_ev("broken", b""), GenerationEvent::Finish(FinishReason::ToolCall)])
        })
        .unwrap_err();
    match err {
        AgentError::Tool(ToolError::ExecutionFailed { name, .. }) => {
            assert_eq!(name, "broken");
        }
        other => panic!("expected AgentError::Tool(ExecutionFailed), got {other:?}"),
    }
}

#[test]
fn step_error_surfaces_as_step_variant() {
    let registry = empty_registry();
    let agent = AgentLoop::new(&registry);
    let err = agent
        .run::<_, String>(user("hi"), |_msgs| Err("step blew up".to_string()))
        .unwrap_err();
    match err {
        AgentError::Step(msg) => assert_eq!(msg, "step blew up"),
        other => panic!("expected AgentError::Step, got {other:?}"),
    }
}

// ── Token-event handling ──────────────────────────────────

// ── Partial-tolerance mode ────────────────────────────────

#[test]
fn continue_mode_encodes_tool_error_and_folds_back() {
    // A "broken" tool always errors. In Continue mode the loop
    // should carry on — the ToolResult carries the error as a
    // JSON payload so the model can decide how to react.
    let mut registry = ToolRegistry::new();
    registry.register(
        "broken",
        Box::new(ClosureHandler::new(|_: &[u8]| {
            Err(ToolError::ExecutionFailed {
                name: "broken".into(),
                message: "network down".into(),
            })
        })),
    );
    let agent = AgentLoop::new(&registry).with_tool_error_mode(ToolErrorMode::Continue);
    let call_count = RefCell::new(0);

    let transcript = agent
        .run::<_, String>(user("try"), |msgs| {
            let mut n = call_count.borrow_mut();
            *n += 1;
            match *n {
                1 => Ok(vec![
                    call_ev("broken", b"{}"),
                    GenerationEvent::Finish(FinishReason::ToolCall),
                ]),
                2 => {
                    // The tool result message should carry a
                    // JSON error payload — the model can react
                    // to it and terminate.
                    let last = msgs.last().expect("second turn has a tool result");
                    let payload = last
                        .content
                        .iter()
                        .find_map(|c| match c {
                            cognition_llm::Content::ToolResult(r) => Some(&r.payload),
                            _ => None,
                        })
                        .expect("last message must be tool result");
                    let s = std::str::from_utf8(payload).unwrap();
                    assert!(s.contains("\"error\""), "payload must carry error: {s}");
                    assert!(s.contains("network down"), "payload keeps err message: {s}");
                    Ok(vec![
                        text_ev("I couldn't reach the tool."),
                        GenerationEvent::Finish(FinishReason::Stop),
                    ])
                }
                _ => panic!("unexpected 3rd turn"),
            }
        })
        .unwrap();
    assert_eq!(transcript.turns, 2);
    assert!(transcript.text.contains("couldn't reach"));
}

#[test]
fn continue_mode_escapes_json_in_error_message() {
    // Error message contains a quote and a backslash — the
    // encoder must escape them so the injected JSON stays
    // valid.
    let mut registry = ToolRegistry::new();
    registry.register(
        "quoter",
        Box::new(ClosureHandler::new(|_: &[u8]| {
            Err(ToolError::InvalidArguments {
                name: "quoter".into(),
                message: r#"missing field "x" (path: a\b)"#.into(),
            })
        })),
    );
    let agent = AgentLoop::new(&registry).with_tool_error_mode(ToolErrorMode::Continue);
    let call_count = RefCell::new(0);

    let _transcript = agent
        .run::<_, String>(user("go"), |msgs| {
            let mut n = call_count.borrow_mut();
            *n += 1;
            match *n {
                1 => Ok(vec![call_ev("quoter", b"{}"), GenerationEvent::Finish(FinishReason::ToolCall)]),
                2 => {
                    // Check the injected JSON round-trips.
                    let last = msgs.last().unwrap();
                    let payload = last
                        .content
                        .iter()
                        .find_map(|c| match c {
                            cognition_llm::Content::ToolResult(r) => Some(&r.payload),
                            _ => None,
                        })
                        .unwrap();
                    let parsed: serde_json::Value =
                        serde_json::from_slice(payload).expect("payload must be valid JSON");
                    assert!(parsed["error"].as_str().unwrap().contains("missing field"));
                    Ok(vec![text_ev("ok"), GenerationEvent::Finish(FinishReason::Stop)])
                }
                _ => panic!("unexpected"),
            }
        })
        .unwrap();
}

#[test]
fn continue_mode_still_terminates_on_max_turns() {
    // Continue mode doesn't excuse pathological loops.
    let mut registry = ToolRegistry::new();
    registry.register(
        "always-fails",
        Box::new(ClosureHandler::new(|_: &[u8]| {
            Err(ToolError::ExecutionFailed {
                name: "always-fails".into(),
                message: "no".into(),
            })
        })),
    );
    let agent = AgentLoop::new(&registry)
        .with_max_turns(3)
        .with_tool_error_mode(ToolErrorMode::Continue);
    let err = agent
        .run::<_, String>(user("go"), |_msgs| {
            // Model always tries the same broken tool.
            Ok(vec![
                call_ev("always-fails", b""),
                GenerationEvent::Finish(FinishReason::ToolCall),
            ])
        })
        .unwrap_err();
    match err {
        AgentError::MaxTurnsExceeded { limit } => assert_eq!(limit, 3),
        other => panic!("expected MaxTurnsExceeded, got {other:?}"),
    }
}

#[test]
fn fail_fast_default_still_stops_on_first_error() {
    // Regression guard: pre-existing FailFast behavior is
    // preserved when no explicit mode is set.
    let mut registry = ToolRegistry::new();
    registry.register(
        "broken",
        Box::new(ClosureHandler::new(|_: &[u8]| {
            Err(ToolError::ExecutionFailed {
                name: "broken".into(),
                message: "boom".into(),
            })
        })),
    );
    let agent = AgentLoop::new(&registry); // no with_tool_error_mode call
    let err = agent
        .run::<_, String>(user("go"), |_msgs| {
            Ok(vec![call_ev("broken", b""), GenerationEvent::Finish(FinishReason::ToolCall)])
        })
        .unwrap_err();
    matches!(err, AgentError::Tool(ToolError::ExecutionFailed { .. }))
        .then_some(())
        .expect("default mode must fail fast");
}

// ── Streaming observer ────────────────────────────────────

#[test]
fn observer_receives_generation_events_in_order() {
    let registry = empty_registry();
    let agent = AgentLoop::new(&registry);
    let events_seen = RefCell::new(Vec::<String>::new());
    let _transcript = agent
        .run_with_observer::<_, String, _>(
            user("hi"),
            |_msgs| {
                Ok(vec![
                    text_ev("hello"),
                    text_ev(" world"),
                    GenerationEvent::Finish(FinishReason::Stop),
                ])
            },
            |event| {
                let tag = match event {
                    AgentEvent::Generation(cognition_llm::GenerationEvent::Text(t)) => {
                        format!("text:{}", t.text)
                    }
                    AgentEvent::Generation(cognition_llm::GenerationEvent::Finish(r)) => {
                        format!("finish:{r:?}")
                    }
                    AgentEvent::Generation(_) => "gen:other".into(),
                    AgentEvent::ToolResult(_) => "tool_result".into(),
                    AgentEvent::TurnComplete { turn, finish } => {
                        format!("turn_complete:{turn}:{finish:?}")
                    }
                };
                events_seen.borrow_mut().push(tag);
            },
        )
        .unwrap();
    let seen = events_seen.borrow();
    assert_eq!(
        &seen[..],
        &[
            "text:hello",
            "text: world",
            "finish:Stop",
            "turn_complete:1:Stop",
        ]
    );
}

#[test]
fn observer_receives_tool_result_between_turns() {
    let mut registry = ToolRegistry::new();
    registry.register(
        "echo",
        Box::new(ClosureHandler::new(|a: &[u8]| Ok(a.to_vec()))),
    );
    let agent = AgentLoop::new(&registry);
    let tool_result_seen = RefCell::new(false);
    let call_count = RefCell::new(0);

    let _transcript = agent
        .run_with_observer::<_, String, _>(
            user("call echo"),
            |_msgs| {
                let mut n = call_count.borrow_mut();
                *n += 1;
                match *n {
                    1 => Ok(vec![call_ev("echo", b"hello"), GenerationEvent::Finish(FinishReason::ToolCall)]),
                    2 => Ok(vec![text_ev("done"), GenerationEvent::Finish(FinishReason::Stop)]),
                    _ => panic!("unexpected 3rd turn"),
                }
            },
            |event| {
                if let AgentEvent::ToolResult(tr) = event {
                    assert_eq!(tr.name, "echo");
                    assert_eq!(tr.payload, b"hello");
                    *tool_result_seen.borrow_mut() = true;
                }
            },
        )
        .unwrap();
    assert!(*tool_result_seen.borrow(), "tool_result event must have fired");
}

#[test]
fn observer_sees_turn_complete_after_each_turn() {
    // Multi-turn run: observer's TurnComplete events must
    // increment monotonically.
    let mut registry = ToolRegistry::new();
    registry.register(
        "t",
        Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"ok".to_vec()))),
    );
    let agent = AgentLoop::new(&registry);
    let turns_seen = RefCell::new(Vec::<usize>::new());
    let call_count = RefCell::new(0);

    let _t = agent
        .run_with_observer::<_, String, _>(
            user("start"),
            |_msgs| {
                let mut n = call_count.borrow_mut();
                *n += 1;
                match *n {
                    1 | 2 => Ok(vec![call_ev("t", b""), GenerationEvent::Finish(FinishReason::ToolCall)]),
                    3 => Ok(vec![text_ev("done"), GenerationEvent::Finish(FinishReason::Stop)]),
                    _ => panic!("unexpected 4th turn"),
                }
            },
            |event| {
                if let AgentEvent::TurnComplete { turn, .. } = event {
                    turns_seen.borrow_mut().push(turn);
                }
            },
        )
        .unwrap();
    assert_eq!(*turns_seen.borrow(), vec![1, 2, 3]);
}

#[test]
fn run_delegates_to_observer_variant_with_noop() {
    // Regression guard: run() (no observer) still works the
    // same as before — verified indirectly by re-running one
    // of the pre-existing tests through run_with_observer's
    // no-op default (which is what run() now calls).
    let registry = empty_registry();
    let agent = AgentLoop::new(&registry);
    let transcript = agent
        .run::<_, String>(user("hi"), |_msgs| {
            Ok(vec![text_ev("hello"), GenerationEvent::Finish(FinishReason::Stop)])
        })
        .unwrap();
    assert_eq!(transcript.text, "hello");
}

#[test]
fn token_events_concatenate_as_utf8_text() {
    let registry = empty_registry();
    let agent = AgentLoop::new(&registry);
    let transcript = agent
        .run::<_, String>(user("hi"), |_msgs| {
            Ok(vec![
                GenerationEvent::Token(cognition_llm::TokenEvent {
                    token: 1,
                    piece: b"hel".to_vec(),
                }),
                GenerationEvent::Token(cognition_llm::TokenEvent {
                    token: 2,
                    piece: b"lo".to_vec(),
                }),
                GenerationEvent::Finish(FinishReason::Stop),
            ])
        })
        .unwrap();
    assert_eq!(transcript.text, "hello");
}

// ── Async observer ────────────────────────────────────────
//
// Minimal in-file executor: polls a Future to completion
// under a noop waker. Zero dep, tests-only.

fn block_on<F: core::future::Future>(mut fut: F) -> F::Output {
    use core::task::{Context, Poll};
    let waker = core::task::Waker::noop();
    let mut cx = Context::from_waker(waker);
    // SAFETY: `fut` is a stack-owned Future value we never
    // move again; pinning to the stack is standard for a
    // single-threaded block_on.
    let mut pinned = unsafe { core::pin::Pin::new_unchecked(&mut fut) };
    loop {
        if let Poll::Ready(v) = pinned.as_mut().poll(&mut cx) {
            return v;
        }
        // Our test futures never park — they're all
        // immediate-ready. A busy-loop is fine; a real
        // executor would sleep here.
    }
}

#[test]
fn async_observer_receives_events_in_order() {
    let registry = empty_registry();
    let agent = AgentLoop::new(&registry);
    let events_seen = RefCell::new(Vec::<String>::new());
    let transcript = block_on(agent.run_with_async_observer::<_, _, String, _, _>(
        user("hi"),
        |_msgs| async {
            Ok(vec![
                text_ev("hello"),
                text_ev(" world"),
                GenerationEvent::Finish(FinishReason::Stop),
            ])
        },
        |event| {
            let tag = match event {
                AgentEvent::Generation(cognition_llm::GenerationEvent::Text(t)) => {
                    format!("text:{}", t.text)
                }
                AgentEvent::Generation(cognition_llm::GenerationEvent::Finish(r)) => {
                    format!("finish:{r:?}")
                }
                AgentEvent::Generation(_) => "gen:other".into(),
                AgentEvent::ToolResult(_) => "tool_result".into(),
                AgentEvent::TurnComplete { turn, finish } => {
                    format!("turn_complete:{turn}:{finish:?}")
                }
            };
            events_seen.borrow_mut().push(tag);
            async {}
        },
    ))
    .unwrap();
    assert_eq!(transcript.text, "hello world");
    let seen = events_seen.borrow();
    assert_eq!(
        &seen[..],
        &[
            "text:hello",
            "text: world",
            "finish:Stop",
            "turn_complete:1:Stop",
        ]
    );
}

#[test]
fn async_observer_dispatches_tools_between_turns() {
    let mut registry = ToolRegistry::new();
    registry.register(
        "echo",
        Box::new(ClosureHandler::new(|a: &[u8]| Ok(a.to_vec()))),
    );
    let agent = AgentLoop::new(&registry);
    let tool_result_seen = RefCell::new(false);
    let call_count = RefCell::new(0);

    let transcript = block_on(agent.run_with_async_observer::<_, _, String, _, _>(
        user("call echo"),
        |_msgs| {
            let mut n = call_count.borrow_mut();
            *n += 1;
            let step_result: Result<Vec<GenerationEvent>, String> = match *n {
                1 => Ok(vec![
                    call_ev("echo", b"hello"),
                    GenerationEvent::Finish(FinishReason::ToolCall),
                ]),
                2 => Ok(vec![text_ev("done"), GenerationEvent::Finish(FinishReason::Stop)]),
                _ => panic!("unexpected 3rd turn"),
            };
            async move { step_result }
        },
        |event| {
            if let AgentEvent::ToolResult(tr) = event {
                assert_eq!(tr.name, "echo");
                assert_eq!(tr.payload, b"hello");
                *tool_result_seen.borrow_mut() = true;
            }
            async {}
        },
    ))
    .unwrap();
    assert_eq!(transcript.text, "done");
    assert!(*tool_result_seen.borrow(), "observer must see the ToolResult");
    assert_eq!(transcript.turns, 2);
}

#[test]
fn async_observer_propagates_step_error() {
    let registry = empty_registry();
    let agent = AgentLoop::new(&registry);
    let err = block_on(agent.run_with_async_observer::<_, _, String, _, _>(
        user("hi"),
        |_msgs| async { Err("kaboom".to_string()) },
        |_event| async {},
    ))
    .unwrap_err();
    match err {
        AgentError::Step(msg) => assert_eq!(msg, "kaboom"),
        other => panic!("expected Step error, got {other:?}"),
    }
}
