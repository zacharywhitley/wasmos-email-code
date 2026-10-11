//! Run the OpenAI-compat HTTP server backed by a wasmos-
//! composed text-generation guest.
//!
//! Wires the composed-guest path end-to-end at runtime — the
//! integration tests already prove the routing is correct; this
//! binary lets a caller (or `curl`) drive it live.
//!
//! Usage:
//!
//!     cargo run -p cognition-openai-server --features composed-guest \\
//!       --bin serve-composed-guest --release -- \\
//!       [--composed-guest <path>] [--bind <addr>]
//!
//! Defaults:
//!
//!     --composed-guest = $COMPOSED_GUEST_WASM, else
//!                        dist/text-generation.via-mock.composed.wasm
//!                        (workspace root relative).
//!     --bind           = 127.0.0.1:8787
//!
//! Requires the `composed-guest` feature (auto-selected when
//! this bin is built via `cargo run --bin serve-composed-guest`
//! since the bin's parent module is only compiled with the
//! feature on).
//!
//! Once running:
//!
//!     curl -s http://127.0.0.1:8787/health
//!     curl -s http://127.0.0.1:8787/v1/models
//!     curl -s http://127.0.0.1:8787/v1/chat/completions \\
//!       -H 'Content-Type: application/json' \\
//!       -d '{"model":"composed","messages":[{"role":"user","content":"hello world foo"}]}'
//!
//! `/v1/models` returns a single entry — id `"composed"`,
//! `owned_by: "cognition-composed"` — so clients that enumerate
//! the endpoint before choosing a model discover the composed
//! guest.  Override the advertised id at construction time via
//! `ComposedGuestChatState::with_model_id` (not exposed on the
//! CLI today; drop into a custom binary if you need something
//! other than the default).
//!
//! With the default mock composed guest, the response echoes
//! each word of the user turn back through the full pipeline
//! (adapter + mock satisfier + wasmos-compose + wasmos-
//! runtime + axum).
//!
//! For a different backend, point --composed-guest at a
//! different composed .wasm — the CLI is
//! satisfier-agnostic.

use std::env;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use cognition_openai_server::{router, ComposedGuestChatState, ServerState};
use text_generation_runner::host::ComposedGuestHost;

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    let args = parse_args()?;

    let composed_wasm = std::fs::read(&args.composed_guest).with_context(|| {
        format!(
            "read composed guest wasm at {}",
            args.composed_guest.display()
        )
    })?;
    eprintln!(
        "composed guest: {} ({} bytes)",
        args.composed_guest.display(),
        composed_wasm.len()
    );

    let host = match &args.model_dir {
        Some(dir) => {
            eprintln!("model dir: {} (preopened at /models/llm)", dir.display());
            ComposedGuestHost::new_with_model_dir(&composed_wasm, dir.clone())?
        }
        None => ComposedGuestHost::new(&composed_wasm)?,
    };
    let chat_state = Arc::new(ComposedGuestChatState::new(host));

    let state = Arc::new(ServerState::new().with_composed_guest(chat_state));
    let app = router(state);

    let listener = tokio::net::TcpListener::bind(&args.bind)
        .await
        .with_context(|| format!("bind {}", args.bind))?;
    let local = listener.local_addr().unwrap_or(([0, 0, 0, 0], 0).into());
    eprintln!("listening on http://{local}");
    eprintln!("try:");
    eprintln!("  curl -s http://{local}/health");
    eprintln!(
        "  curl -s http://{local}/v1/chat/completions \\\n     -H 'Content-Type: application/json' \\\n     -d '{{\"model\":\"composed\",\"messages\":[{{\"role\":\"user\",\"content\":\"hello world foo\"}}]}}'"
    );

    axum::serve(listener, app)
        .await
        .context("axum::serve terminated with error")?;
    Ok(())
}

struct CliArgs {
    composed_guest: PathBuf,
    bind: String,
    model_dir: Option<PathBuf>,
}

fn parse_args() -> Result<CliArgs> {
    let mut args = env::args().skip(1);
    let mut composed_guest: Option<PathBuf> = None;
    let mut bind: Option<String> = None;
    let mut model_dir: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--composed-guest" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--composed-guest requires a path argument"))?;
                composed_guest = Some(PathBuf::from(value));
            }
            "--bind" => {
                bind = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--bind requires an addr argument"))?,
                );
            }
            "--model-dir" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--model-dir requires a path argument"))?;
                model_dir = Some(PathBuf::from(value));
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown arg: {other}")),
        }
    }
    let composed_guest = composed_guest
        .or_else(|| env::var_os("COMPOSED_GUEST_WASM").map(PathBuf::from))
        .unwrap_or_else(default_composed_guest_path);
    let bind = bind.unwrap_or_else(|| "127.0.0.1:8787".into());
    let model_dir =
        model_dir.or_else(|| env::var_os("COMPOSED_GUEST_MODEL_DIR").map(PathBuf::from));
    Ok(CliArgs {
        composed_guest,
        bind,
        model_dir,
    })
}

fn default_composed_guest_path() -> PathBuf {
    // CARGO_MANIFEST_DIR = crates/cognition-openai-server
    // → workspace root is two `pop()`s up.
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    root.pop();
    root.pop();
    root.join("dist")
        .join("text-generation.via-mock.composed.wasm")
}

fn print_help() {
    eprintln!(
        "serve-composed-guest — OpenAI-compat HTTP server backed by a wasmos-composed guest

USAGE:
    serve-composed-guest [--composed-guest <path>] [--bind <addr>]
                         [--model-dir <path>]

OPTIONS:
    --composed-guest <path>   Path to the composed .wasm guest.
                              Defaults to $COMPOSED_GUEST_WASM, or
                              dist/text-generation.via-mock.composed.wasm.
    --bind <addr>             TCP bind address (default 127.0.0.1:8787).
    --model-dir <path>        Directory to preopen at /models/llm on
                              the guest's wasi:filesystem.  Required
                              when hosting the llama-cpp composed guest
                              (which reads the GGUF file from that
                              preopen); ignored otherwise.  Overridable
                              via $COMPOSED_GUEST_MODEL_DIR.
    -h, --help                Show this help.

EXAMPLES:
    # Run with the built-in mock composed guest:
    serve-composed-guest

    # Run with the scripted variant:
    serve-composed-guest \\
      --composed-guest dist/text-generation.via-scripted.composed.wasm

    # Run llama.cpp composed guest against a local GGUF model
    # (requires the openai-server built with `--features
    # composed-guest-llama-runtime` or equivalent so the host
    # side registers the host:llama-runtime linker addition):
    serve-composed-guest \\
      --composed-guest dist/text-generation.via-llama-cpp.composed.wasm \\
      --model-dir      cognition-models/llama-3.2-1b-instruct

    # Bind to all interfaces on a chosen port:
    serve-composed-guest --bind 0.0.0.0:8080"
    );
}
