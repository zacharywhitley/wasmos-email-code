//! `AgentLoop` — the orchestration that turns a model's
//! tool-call events into real work.
//!
//! The pattern:
//!
//! ```text
//!   1. step(messages) → events
//!   2. events include ToolCall(A) + ToolCall(B) + Finish(ToolCall)
//!   3. AgentLoop dispatches each tool call via the registry
//!   4. AgentLoop appends the results as ToolResult messages
//!   5. Back to step 1 with the extended conversation
//!   6. Loop terminates when events include Finish(Stop) OR
//!      max_turns reached
//! ```
//!
//! Sits above `Session::generate` per §60 AD-8. Generic over
//! the step function so tests can drive it with a closure and
//! real usage passes a `|msgs| session.generate(msgs).and_then(drain)`
//! callback.

use cognition_llm::{
    Content, FinishReason, GenerationEvent, Message, Role, TextEvent, ToolCallEvent, ToolResult,
};

use crate::tools::{ToolDispatcher, ToolError, ToolRegistry};

/// Encode a per-tool error as a `ToolResult` the loop can fold
/// back into the model's next turn under [`ToolErrorMode::Continue`].
/// Payload is a small JSON object `{"error":"<message>"}` so
/// the model has structured signal without a schema-versioning
/// dance. The tool name matches the call the model made, so
/// the model's reasoning about "did the add tool work?" lines
/// up with what it sees.
fn encode_tool_error(call: &ToolCallEvent, err: ToolError) -> ToolResult {
    let msg = err.to_string();
    // Escape the error message for embedding as a JSON string.
    // Small — no need for a serde detour.
    let mut escaped = String::with_capacity(msg.len() + 2);
    for c in msg.chars() {
        match c {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c if (c as u32) < 0x20 => escaped.push_str(&format!("\\u{:04x}", c as u32)),
            c => escaped.push(c),
        }
    }
    let payload = format!("{{\"error\":\"{escaped}\"}}").into_bytes();
    ToolResult {
        name: call.name.clone(),
        payload,
        payload_media_type: "application/json".into(),
    }
}

/// Observer events emitted during a streaming agent run.
/// Observers see the SAME shape a final [`AgentTranscript`]
/// would carry, in emission order, without waiting for the
/// whole loop to complete.
///
/// Kept as a borrowed enum so observers don't own the memory
/// — a UI writing to stdout doesn't need to keep the events
/// around after handling them.
#[derive(Debug)]
pub enum AgentEvent<'a> {
    /// A single event from the model's current turn — text,
    /// token piece, tool-call intention, usage counters, or
    /// the turn's finish reason.
    Generation(&'a cognition_llm::GenerationEvent),
    /// A tool result the loop just dispatched + injected back
    /// into the conversation. UIs typically show these as
    /// "Tool X returned: ...".
    ToolResult(&'a cognition_llm::ToolResult),
    /// One turn (one `step()` call) has fully completed. Comes
    /// AFTER all Generation events for that turn AND any
    /// dispatched ToolResult events for it.
    TurnComplete { turn: usize, finish: FinishReason },
}

/// Fully-hydrated transcript of a single agent run.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentTranscript {
    /// The full conversation, including any tool result
    /// messages the loop injected. Suitable to persist or to
    /// resume a session from.
    pub messages: Vec<Message>,
    /// Text emitted by the assistant across ALL turns,
    /// concatenated. Convenience for the common "just give me
    /// the final answer" caller.
    pub text: String,
    /// How many step() calls the loop made.
    pub turns: usize,
    /// Terminal finish reason. `Finish(Stop)` means the model
    /// signaled completion; `Finish(ToolCall)` at the tail with
    /// no more turns available means the loop hit max_turns.
    /// Other variants pass through from the last step()'s
    /// event stream.
    pub finish_reason: FinishReason,
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError<E>
where
    E: std::fmt::Debug + std::fmt::Display,
{
    /// The underlying step function errored — usually a
    /// GenerationError from the wrapped Session.
    #[error("step function returned an error: {0}")]
    Step(E),

    /// Tool dispatch failed. Includes the tool name (via the
    /// wrapped ToolError variants) so callers can inspect which
    /// tool broke.
    #[error("tool dispatch failed: {0}")]
    Tool(#[from] ToolError),

    /// The model kept requesting tool calls past the configured
    /// limit without ever emitting `Finish(Stop)`. Guard
    /// against pathological loops.
    #[error("hit max_turns limit ({limit}) without terminating")]
    MaxTurnsExceeded { limit: usize },
}

/// Bind a ToolRegistry + turn budget; run() drives the loop.
///
/// Kept as a struct so downstream policy wrappers (WasmOS
/// capability-scoped variants) subclass by composition.
#[derive(Debug)]
pub struct AgentLoop<'a> {
    registry: &'a ToolRegistry,
    max_turns: usize,
    tool_error_mode: ToolErrorMode,
}

/// Reasonable default cap on agent turns. High enough to
/// support multi-tool workflows (research → summarize → verify)
/// but low enough to protect against runaway loops. Callers
/// tuning for their specific use case override via
/// [`AgentLoop::with_max_turns`].
pub const DEFAULT_MAX_TURNS: usize = 8;

/// How the loop reacts when a tool handler errors mid-turn.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ToolErrorMode {
    /// The first tool error stops the entire loop and surfaces
    /// as [`AgentError::Tool`]. Default — matches the pre-1.1
    /// behavior.
    FailFast,
    /// Per-tool errors become [`ToolResult`] payloads carrying
    /// a JSON error object (`{"error":"..."}`) and feed back
    /// into the next turn so the model can react (retry with
    /// different args, apologize, try a different tool). The
    /// loop only stops when the model does OR when max_turns
    /// hits.
    ///
    /// Use when the tool set is heterogeneous and one flaky
    /// integration shouldn't kill the whole agent run.
    Continue,
}

impl Default for ToolErrorMode {
    fn default() -> Self {
        Self::FailFast
    }
}

impl<'a> AgentLoop<'a> {
    pub fn new(registry: &'a ToolRegistry) -> Self {
        Self {
            registry,
            max_turns: DEFAULT_MAX_TURNS,
            tool_error_mode: ToolErrorMode::default(),
        }
    }

    pub fn with_max_turns(mut self, max_turns: usize) -> Self {
        self.max_turns = max_turns;
        self
    }

    /// Choose how tool errors surface. Default is
    /// [`ToolErrorMode::FailFast`] (backward-compatible with
    /// the pre-1.1 loop).
    pub fn with_tool_error_mode(mut self, mode: ToolErrorMode) -> Self {
        self.tool_error_mode = mode;
        self
    }

    /// Run the agentic loop.
    ///
    /// `initial` seeds the conversation (typically system +
    /// user). `step` runs one model turn — takes the current
    /// message list, returns the events the model emitted. In
    /// production this closes over a `Session` + `GenerationOptions`
    /// and does `session.generate(msgs, opts)` then drains the
    /// resulting generation to a `Vec<GenerationEvent>`.
    ///
    /// Fail-fast semantics — the first tool error stops the
    /// loop. A future partial-tolerance mode carries per-tool
    /// errors through as `ToolResult`s whose payload encodes
    /// the failure.
    pub fn run<F, E>(
        &self,
        initial: Vec<Message>,
        step: F,
    ) -> Result<AgentTranscript, AgentError<E>>
    where
        F: FnMut(&[Message]) -> Result<Vec<GenerationEvent>, E>,
        E: std::fmt::Debug + std::fmt::Display,
    {
        // Delegate to the observer variant with a no-op
        // observer — keeps the collect-only call path
        // backward-compatible and identical behavior-wise.
        self.run_with_observer(initial, step, |_event| {})
    }

    /// Same as [`Self::run`] but calls `observer` with each
    /// [`AgentEvent`] as it happens — text chunks arriving,
    /// tool calls resolving, turns completing. Return value is
    /// identical (`AgentTranscript` accumulates alongside).
    ///
    /// Use case: a UI streams assistant text to stdout as
    /// tokens arrive instead of waiting for the whole loop
    /// to complete. Also useful for progress logging in
    /// multi-turn agentic runs.
    pub fn run_with_observer<F, E, O>(
        &self,
        initial: Vec<Message>,
        mut step: F,
        mut observer: O,
    ) -> Result<AgentTranscript, AgentError<E>>
    where
        F: FnMut(&[Message]) -> Result<Vec<GenerationEvent>, E>,
        E: std::fmt::Debug + std::fmt::Display,
        O: FnMut(AgentEvent<'_>),
    {
        let dispatcher = ToolDispatcher::new(self.registry);
        let mut messages = initial;
        let mut all_text = String::new();
        let mut turns: usize = 0;

        loop {
            if turns >= self.max_turns {
                return Err(AgentError::MaxTurnsExceeded { limit: self.max_turns });
            }
            turns += 1;

            let events = step(&messages).map_err(AgentError::Step)?;

            // Sweep the events: accumulate any text output,
            // note the finish reason, collect tool calls.
            // Fire the observer for EACH event so a UI sees
            // things as they happen.
            let mut turn_text = String::new();
            let mut tool_calls: Vec<ToolCallEvent> = Vec::new();
            let mut tool_call_acc = cognition_llm::ToolCallAccumulator::new();
            let mut finish = FinishReason::Stop;
            for event in &events {
                observer(AgentEvent::Generation(event));
                match event {
                    GenerationEvent::Text(TextEvent { text }) => {
                        turn_text.push_str(text);
                    }
                    GenerationEvent::Token(t) => {
                        // Backend chose Token — best-effort
                        // append as UTF-8, replacing on
                        // boundary breaks (agent loops don't
                        // usually need byte-perfect
                        // reconstruction).
                        turn_text.push_str(&String::from_utf8_lossy(&t.piece));
                    }
                    GenerationEvent::ToolCall(tc) => {
                        tool_calls.push(tc.clone());
                    }
                    GenerationEvent::ToolCallDelta(d) => {
                        // Fold streaming fragments into
                        // completed calls once is_last fires.
                        // Backends that emit fully-formed
                        // ToolCall events skip this path.
                        tool_call_acc.apply(d);
                        tool_calls.extend(tool_call_acc.drain_completed());
                    }
                    GenerationEvent::Usage(_) => {
                        // Not persisted on the transcript for
                        // phase 1; call-site session.stats()
                        // has this data.
                    }
                    GenerationEvent::Finish(reason) => {
                        finish = *reason;
                    }
                }
            }
            // Flush any remaining terminated calls in the
            // accumulator (defensive; a well-behaved engine
            // fires is_last before Finish so this is a no-op).
            tool_calls.extend(tool_call_acc.drain_completed());

            // Persist the assistant's text output as an
            // assistant message so subsequent turns see it.
            if !turn_text.is_empty() {
                messages.push(Message::text(Role::Assistant, turn_text.clone()));
                all_text.push_str(&turn_text);
            }

            // If no tool calls, the loop terminates on this
            // turn regardless of finish reason. The model may
            // signal Finish(Stop) or Finish(Length); either
            // way, the agent's job is done.
            if tool_calls.is_empty() {
                observer(AgentEvent::TurnComplete { turn: turns, finish });
                return Ok(AgentTranscript {
                    messages,
                    text: all_text,
                    turns,
                    finish_reason: finish,
                });
            }

            // Dispatch every tool call this turn, in order,
            // and inject the results as tool-role messages.
            // Behavior on error depends on tool_error_mode.
            for call in &tool_calls {
                let result = match dispatcher.dispatch(call) {
                    Ok(r) => r,
                    Err(tool_err) => match self.tool_error_mode {
                        ToolErrorMode::FailFast => return Err(AgentError::Tool(tool_err)),
                        ToolErrorMode::Continue => encode_tool_error(call, tool_err),
                    },
                };
                observer(AgentEvent::ToolResult(&result));
                messages.push(Message {
                    role: Role::Tool,
                    content: vec![Content::ToolResult(result)],
                });
            }
            observer(AgentEvent::TurnComplete { turn: turns, finish });

            // Next iteration: step() sees the enriched
            // conversation and the model gets to respond to
            // the tool results.
        }
    }

    /// Async variant of [`Self::run_with_observer`]. Both the
    /// `step` closure AND the `observer` closure are awaited
    /// on each event.
    ///
    /// Use case: a UI that streams chunks over a WebSocket
    /// (`observer` awaits the send), or a step function that
    /// hits an async remote endpoint natively without
    /// `block_on`-ing internally.
    ///
    /// Requires no runtime dependency in this crate — the
    /// bounds are on `std::future::Future` alone. The caller
    /// supplies a runtime (`tokio`, `async-std`, whatever) to
    /// drive the returned future.
    ///
    /// Behavior is otherwise identical to
    /// [`Self::run_with_observer`]:
    /// - Same events, same order.
    /// - Same tool-dispatch semantics
    ///   ([`ToolErrorMode`] applies).
    /// - Same [`AgentError`] shape.
    /// - Tool dispatch (via [`ToolDispatcher::dispatch`])
    ///   itself remains sync — the sync ToolHandler surface
    ///   is unchanged. An async tool dispatcher is a
    ///   separate follow-on.
    pub async fn run_with_async_observer<F, Fut, E, O, OFut>(
        &self,
        initial: Vec<Message>,
        mut step: F,
        mut observer: O,
    ) -> Result<AgentTranscript, AgentError<E>>
    where
        F: FnMut(&[Message]) -> Fut,
        Fut: core::future::Future<Output = Result<Vec<GenerationEvent>, E>>,
        E: std::fmt::Debug + std::fmt::Display,
        O: FnMut(AgentEvent<'_>) -> OFut,
        OFut: core::future::Future<Output = ()>,
    {
        let dispatcher = ToolDispatcher::new(self.registry);
        let mut messages = initial;
        let mut all_text = String::new();
        let mut turns: usize = 0;

        loop {
            if turns >= self.max_turns {
                return Err(AgentError::MaxTurnsExceeded { limit: self.max_turns });
            }
            turns += 1;

            let events = step(&messages).await.map_err(AgentError::Step)?;

            let mut turn_text = String::new();
            let mut tool_calls: Vec<ToolCallEvent> = Vec::new();
            let mut tool_call_acc = cognition_llm::ToolCallAccumulator::new();
            let mut finish = FinishReason::Stop;
            for event in &events {
                observer(AgentEvent::Generation(event)).await;
                match event {
                    GenerationEvent::Text(TextEvent { text }) => {
                        turn_text.push_str(text);
                    }
                    GenerationEvent::Token(t) => {
                        turn_text.push_str(&String::from_utf8_lossy(&t.piece));
                    }
                    GenerationEvent::ToolCall(tc) => {
                        tool_calls.push(tc.clone());
                    }
                    GenerationEvent::ToolCallDelta(d) => {
                        tool_call_acc.apply(d);
                        tool_calls.extend(tool_call_acc.drain_completed());
                    }
                    GenerationEvent::Usage(_) => {}
                    GenerationEvent::Finish(reason) => {
                        finish = *reason;
                    }
                }
            }
            tool_calls.extend(tool_call_acc.drain_completed());

            if !turn_text.is_empty() {
                messages.push(Message::text(Role::Assistant, turn_text.clone()));
                all_text.push_str(&turn_text);
            }

            if tool_calls.is_empty() {
                observer(AgentEvent::TurnComplete { turn: turns, finish }).await;
                return Ok(AgentTranscript {
                    messages,
                    text: all_text,
                    turns,
                    finish_reason: finish,
                });
            }

            for call in &tool_calls {
                let result = match dispatcher.dispatch(call) {
                    Ok(r) => r,
                    Err(tool_err) => match self.tool_error_mode {
                        ToolErrorMode::FailFast => return Err(AgentError::Tool(tool_err)),
                        ToolErrorMode::Continue => encode_tool_error(call, tool_err),
                    },
                };
                observer(AgentEvent::ToolResult(&result)).await;
                messages.push(Message {
                    role: Role::Tool,
                    content: vec![Content::ToolResult(result)],
                });
            }
            observer(AgentEvent::TurnComplete { turn: turns, finish }).await;
        }
    }
}
