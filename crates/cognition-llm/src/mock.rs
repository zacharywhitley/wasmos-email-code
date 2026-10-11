//! `MockEngine` — the reference engine for the Phase 0
//! conformance suite. Deterministic, in-process, no weights.
//!
//! Behavior contract (frozen for conformance tests):
//! - `inspect()` reports id `"cognition.mock"`, version `"0.1.0"`,
//!   format `"application/vnd.mock"`, streaming + cancellation
//!   features.
//! - `supports(model, req)`:
//!     · Any model → `Supported { score: 50, device: cpu }` for
//!       chat / text-generation.
//!     · Any other task → `Unsupported([UnsupportedTask])`.
//! - `load(bytes, opts)`:
//!     · Empty bytes → `Err(InvalidInput)`.
//!     · Otherwise → `MockEngineModel` regardless of contents.
//! - `Session::generate(messages, opts)`:
//!     · Grabs the last `Content::Text` in the last message with
//!       `Role::User`. If none → `Err(InvalidInput)`.
//!     · Splits it on whitespace; emits one `Text` event per
//!       word (up to `max_output_tokens` if set).
//!     · Then `Usage`, then `Finish(Stop)`.
//! - `Generation::cancel()` — flips a flag; next `next()` call
//!   returns `Finish(Cancelled)` and further calls return
//!   `Ok(None)`.
//! - `Session::stats()` — reports cumulative token counts across
//!   generate() calls; `reset()` zeroes them.

use std::sync::{Arc, Mutex};

use crate::engine::{EngineModel, Generation, LlmEngine, Session};
use crate::error::{EngineError, GenerationError};
use crate::tokenizer::Tokenizer;
use crate::types::{
    Content, DeviceKind, EngineFeature, EngineInfo, ExecutionRequirements, FinishReason,
    GenerationEvent, GenerationOptions, LoadOptions, MemoryInfo, Message, ModelRef, Role,
    SessionOptions, SessionStats, SupportDetail, SupportReason, SupportResult, Task, TextEvent,
    TokenizerRef, UsageEvent,
};

pub const MOCK_ENGINE_ID: &str = "cognition.mock";
pub const MOCK_ENGINE_VERSION: &str = "0.1.0";
pub const MOCK_ARTIFACT_MEDIA_TYPE: &str = "application/vnd.mock";
pub const MOCK_TOKENIZER_TRI: &str = "tg:tokenizer/cognition/mock@0.1.0";

/// The mock engine — always available; no state of its own.
#[derive(Debug, Default, Clone)]
pub struct MockEngine;

impl MockEngine {
    pub fn new() -> Self {
        Self
    }
}

impl LlmEngine for MockEngine {
    fn inspect(&self) -> EngineInfo {
        EngineInfo {
            id: MOCK_ENGINE_ID.into(),
            version: MOCK_ENGINE_VERSION.into(),
            formats: vec![MOCK_ARTIFACT_MEDIA_TYPE.into()],
            architectures: vec!["mock".into()],
            devices: vec![DeviceKind::Cpu],
            features: vec![EngineFeature::Streaming, EngineFeature::Cancellation],
        }
    }

    fn supports(&self, _model: &ModelRef, requirements: &ExecutionRequirements) -> SupportResult {
        // Mock only claims chat / text-generation; keeps
        // conformance-test scope tight.
        match requirements.task {
            Task::Chat | Task::TextGeneration => SupportResult::Supported(SupportDetail {
                score: 50,
                device: DeviceKind::Cpu,
                estimated_memory: Some(1024 * 1024), // 1 MiB nominal
                features: vec![EngineFeature::Streaming, EngineFeature::Cancellation],
            }),
            _ => SupportResult::Unsupported(vec![SupportReason::UnsupportedTask]),
        }
    }

    fn load(
        &self,
        artifact: &[u8],
        _options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        if artifact.is_empty() {
            return Err(EngineError::InvalidInput(
                "mock engine rejects empty artifacts".into(),
            ));
        }
        Ok(Box::new(MockEngineModel {
            artifact_len: artifact.len() as u64,
        }))
    }
}

/// The loaded mock model — carries the byte-length of the source
/// artifact so `memory_usage` returns a plausible non-zero figure.
#[derive(Debug)]
pub struct MockEngineModel {
    artifact_len: u64,
}

impl EngineModel for MockEngineModel {
    fn create_session(&self, _options: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        Ok(Box::new(MockSession::default()))
    }

    fn memory_usage(&self) -> MemoryInfo {
        MemoryInfo {
            weights: Some(self.artifact_len),
            tokenizer: Some(0),
            ..MemoryInfo::default()
        }
    }

    fn tokenizer_ref(&self) -> TokenizerRef {
        TokenizerRef {
            tri: MOCK_TOKENIZER_TRI.into(),
        }
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        None
    }
}

/// The mock session — accumulates stats across `generate()`
/// calls; `reset()` zeroes them.
#[derive(Debug, Default)]
pub struct MockSession {
    stats: SessionStats,
}

impl Session for MockSession {
    fn generate(
        &mut self,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        let prompt = last_user_text(messages).ok_or_else(|| {
            GenerationError::InvalidInput(
                "mock engine needs a Role::User text-content message".into(),
            )
        })?;

        // Tokenize by whitespace split; word count = "input tokens"
        // for this fake tokenizer.
        let input_tokens = prompt.split_whitespace().count() as u64;
        let mut words: Vec<String> = prompt
            .split_whitespace()
            .map(|w| w.to_owned())
            .collect();
        if let Some(cap) = options.max_output_tokens {
            words.truncate(cap as usize);
        }

        // Update session stats up front — matches the spirit of
        // §41 (prefill happens on generate()); we don't
        // artificially time-slice the mock into prefill/decode.
        self.stats.input_tokens = self.stats.input_tokens.saturating_add(input_tokens);
        let output_tokens = words.len() as u64;

        // Build the event queue: text* → usage → finish(stop).
        let mut queue: Vec<GenerationEvent> = Vec::with_capacity(words.len() + 2);
        for w in words {
            queue.push(GenerationEvent::Text(TextEvent { text: w }));
        }
        queue.push(GenerationEvent::Usage(UsageEvent {
            input_tokens,
            output_tokens,
        }));
        queue.push(GenerationEvent::Finish(FinishReason::Stop));

        // Stats bump on generate() completion for output; the
        // conformance harness reads stats() after draining.
        self.stats.output_tokens = self.stats.output_tokens.saturating_add(output_tokens);

        Ok(Box::new(MockGeneration {
            queue: Arc::new(Mutex::new(queue)),
            cursor: 0,
            cancelled: false,
            end_returned: false,
        }))
    }

    fn reset(&mut self) {
        self.stats = SessionStats::default();
    }

    fn stats(&self) -> SessionStats {
        self.stats.clone()
    }
}

/// The generation stream. Holds an event queue + cursor; `cancel`
/// short-circuits the queue to emit `Finish(Cancelled)` once.
#[derive(Debug)]
pub struct MockGeneration {
    queue: Arc<Mutex<Vec<GenerationEvent>>>,
    cursor: usize,
    cancelled: bool,
    end_returned: bool,
}

impl Generation for MockGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        if self.end_returned {
            return Ok(None);
        }
        if self.cancelled {
            self.end_returned = true;
            return Ok(Some(GenerationEvent::Finish(FinishReason::Cancelled)));
        }
        let queue = self.queue.lock().expect("mock generation queue poisoned");
        if self.cursor >= queue.len() {
            self.end_returned = true;
            return Ok(None);
        }
        let event = queue[self.cursor].clone();
        self.cursor += 1;
        // Auto-mark end after emitting a Finish.
        if matches!(event, GenerationEvent::Finish(_)) {
            self.end_returned = true;
        }
        Ok(Some(event))
    }

    fn cancel(&mut self) {
        self.cancelled = true;
    }
}

fn last_user_text(messages: &[Message]) -> Option<String> {
    for msg in messages.iter().rev() {
        if msg.role != Role::User {
            continue;
        }
        for content in msg.content.iter().rev() {
            if let Content::Text(t) = content {
                return Some(t.clone());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_user_text_picks_last_user_text_content() {
        let messages = vec![
            Message::text(Role::System, "sys"),
            Message::text(Role::User, "first"),
            Message::text(Role::Assistant, "reply"),
            Message::text(Role::User, "last"),
        ];
        assert_eq!(last_user_text(&messages).as_deref(), Some("last"));
    }

    #[test]
    fn last_user_text_ignores_non_text_content() {
        // A user message with only non-text content shouldn't
        // count — the mock is text-only.
        let mut msg = Message {
            role: Role::User,
            content: vec![Content::Image(crate::types::MediaRef {
                tri: "tg:image/x/y@sha256:aaa".into(),
                media_type: "image/png".into(),
            })],
        };
        msg.content.push(Content::Text("visible".into()));
        assert_eq!(
            last_user_text(&[msg]).as_deref(),
            Some("visible"),
            "text content should still be picked"
        );
    }
}
