//! Agent-session workload — the "your agent survived the redeploy" story.
//!
//! # What this models
//!
//! An [`AgentSession`] carries the state a long-running AI-agent loop
//! accumulates over its lifetime:
//!
//! * A stable session id + system prompt (never changes after
//!   construction).
//! * The full conversation history — user turns, assistant turns, and
//!   the tool-call references each assistant turn issued.
//! * The set of *pending* tool calls — the ones the agent issued but
//!   whose outcomes haven't yet been folded back into the conversation.
//!   Each pending call carries a [`PendingToolStatus`] that survives
//!   freeze/restore.
//!
//! The pending-tool status is the interesting bit and the reason this
//! workload exists as a separate example crate. The `Indeterminate`
//! variant models the specific real-world condition an agent hits when
//! it goes down between "I called `search_web(...)`" and "I received
//! the tool's response":
//!
//! * The source instance might have received the response and been about
//!   to fold it into the conversation.
//! * The source might have died before the response ever arrived.
//! * The tool itself might have completed the side effect (booked the
//!   flight, sent the email, wrote to the DB) or aborted mid-flight.
//!
//! When the destination hydrates from the envelope, it sees the pending
//! call sitting at `Indeterminate` and gets to *decide*: retry, discard,
//! or surface to the caller. Silently double-firing the side effect —
//! the failure mode most agent frameworks fall into on restart — is
//! ruled out by construction.
//!
//! # What this crate is NOT
//!
//! * A model wrapper. There is no `openai` / `anthropic` / `ollama`
//!   coupling — the workload is data-only and works with any client
//!   that respects the same shape.
//! * A tool-execution runtime. `mark_tool_completed` /
//!   `mark_tool_indeterminate` are called BY whatever host is driving
//!   the tool calls, not by this crate.
//! * A resource-profile implementer. Tools survive in the LOGICAL state
//!   (as data), not as a live `ResourceProfile` handle. That would be
//!   a natural v2 — attach a real `ResourceProfile` per tool with
//!   `Disposition::Reconnect | Recreate | Reject` semantics — but the
//!   logical-only shape covers the "pause and continue elsewhere" story
//!   the substrate is built around.
//!
//! # Usage
//!
//! ```
//! use wasm_continuity_example_agent_session::{
//!     AgentSession, MessageRole, PendingToolStatus,
//! };
//! use wasm_continuity::{Generation, WorkloadId};
//! use wasm_continuity_fencing::FenceGuard;
//!
//! let mut session = AgentSession::new(
//!     "session-alpha".into(),
//!     "You are a helpful assistant.".into(),
//! );
//! let fence = FenceGuard::new(WorkloadId::new(), Generation::zero());
//!
//! session.add_user_message(&fence, "book me a flight to LAX".into()).unwrap();
//! session.add_assistant_message(
//!     &fence,
//!     "Sure — searching for flights.".into(),
//!     vec![
//!         ("call-1".into(), "search_flights".into(), r#"{"to":"LAX"}"#.into()),
//!     ],
//! ).unwrap();
//!
//! // 1 seed system prompt + 1 user turn + 1 assistant turn = 3
//! assert_eq!(session.messages().len(), 3);
//! assert_eq!(session.pending_tools().len(), 1);
//! assert!(matches!(
//!     session.pending_tools()[0].status,
//!     PendingToolStatus::Issued
//! ));
//!
//! // Simulate: the source dies mid-tool-call. When the destination
//! // hydrates, it flips the pending call to Indeterminate.
//! session.mark_tool_indeterminate(&fence, "call-1", "source dropped".into()).unwrap();
//! assert!(matches!(
//!     session.pending_tools()[0].status,
//!     PendingToolStatus::Indeterminate { .. }
//! ));
//! ```

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

pub use wasm_continuity_fencing::MutationError;

/// One participant role in a conversation turn.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum MessageRole {
    /// The system prompt / initial instruction.
    System,
    /// A user turn.
    User,
    /// An assistant turn. May carry references to tool calls the
    /// assistant issued in this turn.
    Assistant,
    /// The response fold-back of a tool call — the `content` is what the
    /// tool returned, keyed to the original call by `tool_call_id`.
    Tool,
}

/// One turn in the conversation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Whose turn this is.
    pub role: MessageRole,
    /// The turn's text.
    pub content: String,
    /// Tool calls issued in this turn (only meaningful for
    /// [`MessageRole::Assistant`]). Each entry names a `call_id` that
    /// matches the corresponding [`PendingTool::call_id`] until the
    /// tool completes and its result is folded back in via a
    /// [`MessageRole::Tool`] message.
    pub tool_calls: Vec<ToolCallRef>,
    /// For [`MessageRole::Tool`] messages: the id of the call this
    /// message is the response for. `None` for non-tool messages.
    pub tool_call_id: Option<String>,
}

/// A pointer to a tool call issued in an assistant turn.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRef {
    /// Stable id used to correlate the call with its response.
    pub call_id: String,
    /// Name of the tool the assistant invoked (e.g. `search_web`).
    pub tool_name: String,
}

/// An in-flight tool call whose outcome hasn't been folded back into
/// the conversation yet.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PendingTool {
    /// Correlates with the [`ToolCallRef`] on the assistant turn that
    /// issued this call, and with the response message that eventually
    /// closes it out.
    pub call_id: String,
    /// Name of the tool being called.
    pub tool_name: String,
    /// The arguments the assistant passed to the tool, as an opaque
    /// JSON-shaped string. Not parsed here — the tool executor owns
    /// the schema.
    pub arguments: String,
    /// Current status of the call. See [`PendingToolStatus`] for the
    /// meaning of each variant, especially [`PendingToolStatus::Indeterminate`].
    pub status: PendingToolStatus,
}

/// Status of an in-flight tool call at freeze time.
///
/// The distinction between [`Completed`](Self::Completed) and
/// [`Indeterminate`](Self::Indeterminate) is the whole reason this
/// workload has an example crate of its own — it's the discipline
/// that keeps a restored agent from silently double-firing side
/// effects.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum PendingToolStatus {
    /// The agent has issued the call but not received (or not yet
    /// processed) any response.
    Issued,
    /// The tool completed with the given result (JSON-shaped string).
    /// A follow-up call to `add_assistant_message` (or a "tool"
    /// message via `fold_tool_result`) usually clears the pending
    /// entry.
    Completed {
        /// The tool's response body. Opaque JSON-shaped string; the
        /// caller decides how to fold it into the conversation.
        result: String,
    },
    /// The agent doesn't know whether the tool completed. This
    /// typically happens when the source instance dies between "I
    /// dispatched the call" and "I received the response" — the tool
    /// itself may or may not have completed its side effect. The
    /// destination that hydrates from an envelope with pending
    /// `Indeterminate` calls MUST decide what to do (retry, discard,
    /// surface to caller) rather than silently retrying.
    Indeterminate {
        /// Human-readable reason the outcome is unknown. Not
        /// programmatically consumed — surfaced for logging and
        /// operator escalation.
        reason: String,
    },
    /// The tool call failed. Distinguished from `Indeterminate` in
    /// that the caller has actively decided this call will not
    /// contribute to the conversation. Kept in the pending list until
    /// explicitly cleared so the agent's next turn can reason about
    /// the failure.
    Failed {
        /// Error surface (opaque string — the tool executor's
        /// vocabulary, not the substrate's).
        error: String,
    },
}

impl PendingToolStatus {
    /// True iff this call's outcome is genuinely unknown at freeze
    /// time. The variant destinations need to reason about explicitly.
    #[must_use]
    pub fn is_indeterminate(&self) -> bool {
        matches!(self, Self::Indeterminate { .. })
    }
}

/// A chat / agent session that survives pause / kill / migration.
///
/// This is the workload type the substrate treats as opaque; the whole
/// [`AgentSession`] is snapshotted into a
/// [`LogicalState`](wasm_continuity::LogicalState) via the
/// `#[continuity_workload]` macro. See the crate-level docs for the
/// design rationale + the pending-tool status vocabulary.
///
/// # Mutations
///
/// All mutating methods are gated on a [`FenceGuard`] the caller
/// supplies. If the fence is not [`Active`](wasm_continuity_fencing::FenceState::Active)
/// (i.e. the substrate is mid-freeze), the mutation is refused with a
/// [`MutationError`]. `dirty` is not applicable to this workload — every
/// mutation is a real conversation step, not a UI edit; the substrate's
/// per-envelope integrity + generation is the audit trail.
#[wasm_continuity_macros::continuity_workload(
    encoding = json,
    effects = none,
    identity = "agent-session",
)]
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct AgentSession {
    /// Client-supplied session id. Stable across the whole
    /// conversation; used for correlation in audit logs.
    pub session_id: String,
    /// The system prompt in force for this session. Set at
    /// construction; never mutated afterward — a change would
    /// invalidate the conversation semantics.
    pub system_prompt: String,
    /// The full conversation history, in strict order. Every turn
    /// (system / user / assistant / tool) appears here.
    pub messages: Vec<Message>,
    /// In-flight tool calls whose outcomes haven't been folded back
    /// into the conversation yet. See [`PendingToolStatus`] for the
    /// vocabulary — in particular
    /// [`PendingToolStatus::Indeterminate`], which is the point of
    /// this workload existing.
    pub pending_tools: Vec<PendingTool>,
    /// Marks the session as "in the middle of a mutation the substrate
    /// hasn't sealed yet." Mirrors the form-recovery `dirty` field so
    /// the macro's dirty auto-flip applies uniformly. Always cleared
    /// by [`mark_persisted`](Self::mark_persisted) after a checkpoint.
    pub dirty: bool,
}

// -----------------------------------------------------------------------
// Constructors + reads (not mutation-gated)
// -----------------------------------------------------------------------

impl AgentSession {
    /// Construct a fresh session with the given id + system prompt.
    /// The `messages` list is seeded with a single
    /// [`MessageRole::System`] turn containing the prompt so downstream
    /// code doesn't have to special-case the first turn.
    #[must_use]
    pub fn new(session_id: String, system_prompt: String) -> Self {
        let messages = vec![Message {
            role: MessageRole::System,
            content: system_prompt.clone(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }];
        Self {
            session_id,
            system_prompt,
            messages,
            pending_tools: Vec::new(),
            dirty: false,
        }
    }

    /// Read-only view of the conversation history.
    #[must_use]
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Read-only view of the pending tool calls.
    #[must_use]
    pub fn pending_tools(&self) -> &[PendingTool] {
        &self.pending_tools
    }

    /// True iff any pending tool is at
    /// [`PendingToolStatus::Indeterminate`]. Callers hydrating from
    /// an envelope should check this and route to their
    /// escalation / retry / drop policy before invoking any more
    /// tools.
    #[must_use]
    pub fn has_indeterminate_tools(&self) -> bool {
        self.pending_tools
            .iter()
            .any(|t| t.status.is_indeterminate())
    }

    /// Number of turns of each role. Useful for surfacing stats to
    /// operators.
    #[must_use]
    pub fn turn_counts(&self) -> TurnCounts {
        let mut counts = TurnCounts::default();
        for m in &self.messages {
            match m.role {
                MessageRole::System => counts.system += 1,
                MessageRole::User => counts.user += 1,
                MessageRole::Assistant => counts.assistant += 1,
                MessageRole::Tool => counts.tool += 1,
            }
        }
        counts
    }
}

/// Per-role turn counts. See [`AgentSession::turn_counts`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TurnCounts {
    /// Number of `System` turns (usually just the initial prompt).
    pub system: usize,
    /// Number of `User` turns.
    pub user: usize,
    /// Number of `Assistant` turns.
    pub assistant: usize,
    /// Number of `Tool` (result fold-back) turns.
    pub tool: usize,
}

// -----------------------------------------------------------------------
// Mutations (fence-gated via #[continuity_mutation])
// -----------------------------------------------------------------------

impl AgentSession {
    /// Append a user turn to the conversation.
    #[wasm_continuity_macros::continuity_mutation]
    pub fn add_user_message(&mut self, content: String) {
        self.messages.push(Message {
            role: MessageRole::User,
            content,
            tool_calls: Vec::new(),
            tool_call_id: None,
        });
    }

    /// Append an assistant turn to the conversation, optionally
    /// issuing tool calls at the same time. Each `(call_id, tool_name,
    /// arguments)` triple in `tool_calls` is added to the pending list
    /// with [`PendingToolStatus::Issued`] status.
    #[wasm_continuity_macros::continuity_mutation]
    pub fn add_assistant_message(
        &mut self,
        content: String,
        tool_calls: Vec<(String, String, String)>,
    ) {
        let refs: Vec<ToolCallRef> = tool_calls
            .iter()
            .map(|(call_id, tool_name, _)| ToolCallRef {
                call_id: call_id.clone(),
                tool_name: tool_name.clone(),
            })
            .collect();
        self.messages.push(Message {
            role: MessageRole::Assistant,
            content,
            tool_calls: refs,
            tool_call_id: None,
        });
        for (call_id, tool_name, arguments) in tool_calls {
            self.pending_tools.push(PendingTool {
                call_id,
                tool_name,
                arguments,
                status: PendingToolStatus::Issued,
            });
        }
    }

    /// Fold a tool result back into the conversation. Adds a
    /// [`MessageRole::Tool`] turn AND updates the pending call's
    /// status to `Completed`. Removing the pending entry entirely is
    /// left to a follow-up `clear_completed_pending` — the executor
    /// may want to inspect the completion before dropping it.
    ///
    /// If `call_id` doesn't match any pending call, the message is
    /// still added but no pending status is updated (returns quietly).
    #[wasm_continuity_macros::continuity_mutation]
    pub fn fold_tool_result(&mut self, call_id: String, result: String) {
        self.messages.push(Message {
            role: MessageRole::Tool,
            content: result.clone(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.clone()),
        });
        for pending in &mut self.pending_tools {
            if pending.call_id == call_id {
                pending.status = PendingToolStatus::Completed {
                    result: result.clone(),
                };
                break;
            }
        }
    }

    /// Mark a pending tool call as
    /// [`PendingToolStatus::Indeterminate`]. This is the destination-
    /// side call after a restore reveals in-flight tools whose outcomes
    /// aren't known.
    #[wasm_continuity_macros::continuity_mutation]
    pub fn mark_tool_indeterminate(&mut self, call_id: &str, reason: String) {
        if let Some(pending) = self.pending_tools.iter_mut().find(|p| p.call_id == call_id) {
            pending.status = PendingToolStatus::Indeterminate {
                reason: reason.clone(),
            };
        }
    }

    /// Mark a pending tool call as
    /// [`PendingToolStatus::Failed`] with a caller-supplied error.
    /// Distinguished from `Indeterminate`: `Failed` means "we know it
    /// failed", `Indeterminate` means "we don't know".
    #[wasm_continuity_macros::continuity_mutation]
    pub fn mark_tool_failed(&mut self, call_id: &str, error: String) {
        if let Some(pending) = self.pending_tools.iter_mut().find(|p| p.call_id == call_id) {
            pending.status = PendingToolStatus::Failed {
                error: error.clone(),
            };
        }
    }

    /// Drop every pending tool call whose status is
    /// [`Completed`](PendingToolStatus::Completed),
    /// [`Failed`](PendingToolStatus::Failed), or explicitly resolved
    /// after an `Indeterminate` triage. Keeps `Issued` and
    /// unresolved-`Indeterminate` entries in place.
    #[wasm_continuity_macros::continuity_mutation]
    pub fn clear_resolved_pending(&mut self) {
        self.pending_tools.retain(|p| {
            matches!(
                p.status,
                PendingToolStatus::Issued | PendingToolStatus::Indeterminate { .. }
            )
        });
    }

    /// Clear the dirty flag after the substrate has sealed a
    /// checkpoint envelope. Callers with the macro-injected dirty
    /// auto-flip should invoke this AFTER every checkpoint.
    #[wasm_continuity_macros::continuity_mutation(no_dirty)]
    pub fn mark_persisted(&mut self) {
        self.dirty = false;
    }
}
