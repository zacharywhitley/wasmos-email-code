//! End-to-end example — `cognition::generate()` driving
//! `cognition_llm::MockEngine`.
//!
//! Demonstrates the SQL-like verb surface end-to-end without
//! needing any real model bytes.  Run:
//!
//!     cargo run --example generate_mock -p cognition

use cognition::generate;
use cognition_llm::{Cognition, MockEngine, Registry, StaticResolver};
use std::sync::Arc;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Build a Cognition runtime backed by MockEngine + a
    // resolver that always returns the same non-empty bytes so
    // the mock engine loads cleanly.
    let runtime = Arc::new(Cognition::from_registry(Registry::new(
        Arc::new(MockEngine::new()),
        Arc::new(StaticResolver::new(b"MOCK_BYTES".to_vec())),
    )));

    // Open a session.  The SQL-like intent shows up here:
    // the caller states the model, the system prompt, and the
    // max_tokens — the verb hides the load / session-open /
    // event-drain machinery.
    let mut chat = generate()
        .runtime(runtime)
        .model("tg:model/mock/echo@sha256:0")
        .system("You are a helpful assistant.")
        .max_tokens(4)
        .session()
        .await?;

    // Turn 1.
    let r1 = chat.user("one two three four").await?;
    println!("assistant #1: {r1}");

    // Turn 2 — the session accumulates the prior turn's context
    // automatically.
    let r2 = chat.user("five six seven eight").await?;
    println!("assistant #2: {r2}");

    Ok(())
}
