//! `cognition-chat` — barebones interactive chat CLI built on
//! `cognition::generate()`.  Reference D.2 downstream — the
//! minimal shape LLM Runtime consumers migrate to.
//!
//! Runs against `cognition_llm::MockEngine` today so it works
//! without any real model weights.  A real deployment plugs
//! its own `LlmEngine` implementation into
//! `Cognition::from_registry` — the CLI code above the runtime
//! seam doesn't change.
//!
//! Run:
//!
//!     cargo run -p cognition-chat-cli
//!
//! Type prompts.  Empty line or Ctrl-D exits.

use cognition::generate;
use cognition_llm::{Cognition, MockEngine, Registry, StaticResolver};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = Arc::new(Cognition::from_registry(Registry::new(
        Arc::new(MockEngine::new()),
        Arc::new(StaticResolver::new(b"MOCK_BYTES".to_vec())),
    )));

    // Open a chat session up front — one session for the CLI's
    // whole lifetime.  Turn history accumulates across
    // `.user()` calls.
    let mut chat = generate()
        .runtime(runtime)
        .model("tg:model/mock/chat@sha256:0")
        .system("You are a helpful assistant.")
        .max_tokens(64)
        .session()
        .await?;

    let mut stdout = tokio::io::stdout();
    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut buf = String::new();

    stdout.write_all(b"cognition-chat (Ctrl-D to exit)\n").await?;
    loop {
        stdout.write_all(b"> ").await?;
        stdout.flush().await?;
        buf.clear();
        let n = stdin.read_line(&mut buf).await?;
        if n == 0 {
            stdout.write_all(b"\n").await?;
            break;
        }
        let prompt = buf.trim();
        if prompt.is_empty() {
            continue;
        }
        match chat.user(prompt).await {
            Ok(reply) => {
                stdout.write_all(reply.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
            }
            Err(e) => {
                let msg = format!("[error: {e}]\n");
                stdout.write_all(msg.as_bytes()).await?;
            }
        }
    }
    Ok(())
}
