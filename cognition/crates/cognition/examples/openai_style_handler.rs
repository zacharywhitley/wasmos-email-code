//! End-to-end example showing the D.2 migration path.
//!
//! Fakes an OpenAI-style `/v1/chat/completions`-shaped handler
//! that pipes a request through `cognition::generate()`
//! instead of touching `cognition-llm` directly.  This is the
//! shape LLM Runtime downstream projects (chat demo,
//! cognition-openai-server) should adopt for D.2:
//!
//!   1. Parse the incoming request into a
//!      `(system, messages, options)` triple.
//!   2. Open a `cognition::ChatSession` via
//!      `generate().runtime(...).model(...).session().await`.
//!   3. Feed each user turn through `.user(...)` and return the
//!      concatenated reply.
//!
//! Run:
//!
//!     cargo run --example openai_style_handler -p cognition

use cognition::{generate, CognitionError};
use cognition_llm::{Cognition, MockEngine, Registry, StaticResolver};
use std::sync::Arc;

/// Wire-shape mirror of the request body a caller would POST
/// to `/v1/chat/completions`.
#[derive(Debug, Clone)]
struct ChatRequest {
    model: String,
    system: Option<String>,
    messages: Vec<ChatMessage>,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
}

#[derive(Debug, Clone)]
struct ChatMessage {
    role: String,
    content: String,
}

/// Response shape.
#[derive(Debug)]
struct ChatResponse {
    model: String,
    reply: String,
}

/// The migration target: an OpenAI-style handler that routes
/// through `cognition::generate()` instead of touching
/// `cognition-llm` directly.
///
/// Downstream consumers replace their bespoke session-management
/// code with this shape.  The verb surface handles all the
/// engine/session plumbing; the handler just cares about
/// request/response mapping.
async fn handle_chat(
    runtime: Arc<Cognition>,
    request: ChatRequest,
) -> Result<ChatResponse, CognitionError> {
    let mut builder = generate().runtime(runtime).model(&request.model);

    if let Some(sys) = request.system.clone() {
        builder = builder.system(sys);
    }
    if let Some(n) = request.max_tokens {
        builder = builder.max_tokens(n);
    }
    if let Some(t) = request.temperature {
        builder = builder.temperature(t);
    }

    let mut session = builder.session().await?;

    // Only the LAST user turn drives generation; earlier turns
    // seed session history.  A real handler that receives a
    // pre-composed multi-turn history from the client would
    // pump every user turn (interleaved with any assistant
    // turns) through the session in order.  For this example
    // we just take the last user message.
    let last_user = request
        .messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .ok_or(CognitionError::MissingField { field: "messages[user]" })?
        .content
        .clone();

    let reply = session.user(last_user).await?;
    Ok(ChatResponse {
        model: request.model,
        reply,
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = Arc::new(Cognition::from_registry(Registry::new(
        Arc::new(MockEngine::new()),
        Arc::new(StaticResolver::new(b"MOCK_BYTES".to_vec())),
    )));

    let request = ChatRequest {
        model: "tg:model/mock/handler@sha256:0".into(),
        system: Some("You are a helpful assistant.".into()),
        messages: vec![
            ChatMessage {
                role: "user".into(),
                content: "what is the capital of France?".into(),
            },
        ],
        max_tokens: Some(4),
        temperature: Some(0.7),
    };

    let response = handle_chat(runtime, request).await?;
    println!("[{}] {}", response.model, response.reply);
    Ok(())
}
