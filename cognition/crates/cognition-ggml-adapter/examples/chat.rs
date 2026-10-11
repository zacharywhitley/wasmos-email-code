//! Phase 1 CPU MVP proof: runnable chat demo.
//!
//! Loads a GGUF model, runs one generate() call with the given
//! prompt, and streams the token pieces to stdout as UTF-8.
//! No clap dep — plain argv parsing keeps the example
//! self-contained.
//!
//! Requires `--features llama-cpp` to compile (the NoopBackend
//! path doesn't produce real tokens).
//!
//! # Usage
//!
//! ```bash
//! cargo run --release -p cognition-ggml-adapter \
//!   --features llama-cpp --example chat -- \
//!   --model /path/to/model.gguf \
//!   --prompt "The capital of France is" \
//!   --max 64
//! ```
//!
//! Flags:
//! - `--model PATH`   (required) path to a GGUF file
//! - `--prompt STR`   (required) the user's message text
//! - `--system STR`   (optional) system prompt prepended before the user
//! - `--template ID`  (optional) `auto` | `chatml` | `plain` | `raw`
//!                    (default `auto`). `auto` runs the §17 precedence
//!                    chain — GGUF-embedded template beats engine
//!                    fallback (ChatML).  When the GGUF ships a Jinja
//!                    template, rendering delegates to llama.cpp's
//!                    built-in engine via
//!                    `EngineModel::apply_chat_template`.  `raw`
//!                    skips template application entirely — pre-Phase 4
//!                    behavior.
//! - `--max N`        (optional, default 64) max output tokens
//! - `--temp F`       (optional) temperature; if set, uses distribution
//!                    sampling. Unset → greedy (default).
//! - `--seed N`       (optional) sampler seed (only meaningful when
//!                    a sampling knob is set)
//!
//! Under `--features llama-cpp` this is the acceptance artifact
//! for §58 Phase 1 CPU: given a real GGUF, we produce real tokens
//! through the LlmEngine SPI.

#![cfg(feature = "llama-cpp")]

use std::fs;
use std::process::ExitCode;

use cognition_ggml_adapter::{GgmlEngine, LlamaCppBackend};
use cognition_language::select_and_render_chat_template;
use cognition_llm::{
    engine::LlmEngine, FinishReason, GenerationEvent, GenerationOptions, LoadOptions, Message,
    Role, SessionOptions,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Args = Args::parse(std::env::args().skip(1))?;
    let artifact = fs::read(&args.model).map_err(|e| format!("read {}: {e}", args.model))?;

    let backend = LlamaCppBackend::new().map_err(|e| format!("init backend: {e}"))?;
    let engine = GgmlEngine::new(backend);
    let info = engine.inspect();
    eprintln!(
        "engine: {} v{} ({} bytes → device: {:?})",
        info.id,
        info.version,
        artifact.len(),
        info.devices
    );

    let model = engine
        .load(&artifact, &LoadOptions::default())
        .map_err(|e| format!("load model: {e}"))?;
    let mut session = model
        .create_session(&SessionOptions::default())
        .map_err(|e| format!("open session: {e}"))?;

    // Build the message list — optional system prompt then user.
    let mut messages: Vec<Message> = Vec::new();
    if let Some(sys) = &args.system {
        messages.push(Message::text(Role::System, sys.clone()));
    }
    messages.push(Message::text(Role::User, args.prompt.clone()));

    // Apply the chat template to render the flat prompt string.
    // Delegates the §17 precedence chain + blessed-name /
    // raw-Jinja rendering to `select_and_render_chat_template`
    // (the shared cognition-language helper).  The one
    // engine-specific piece — the Jinja delegate — is wired
    // through the closure below to the ggml adapter's
    // `apply_chat_template` method (which wraps llama.cpp's
    // built-in `llama_chat_apply_template`).
    let artifact_jinja = model.chat_template_jinja().map(str::to_string);
    if let Some(ref j) = artifact_jinja {
        let head: String = j.chars().take(80).collect();
        eprintln!(
            "template: auto candidate → artifact-metadata ({} chars; head: {:?})",
            j.len(),
            head,
        );
    }
    let selected = select_and_render_chat_template(
        &args.template,
        &messages,
        &args.prompt,
        artifact_jinja.as_deref(),
        |jinja, msgs, add_generation_prompt| {
            model
                .apply_chat_template(jinja, msgs, add_generation_prompt)
                .map_err(|e| format!("apply_chat_template: {e}"))
        },
    )?;
    let rendered_prompt = selected.rendered;
    eprintln!("template: {}", selected.label);

    let mut opts = GenerationOptions {
        max_output_tokens: Some(args.max),
        ..GenerationOptions::default()
    };
    if let Some(t) = args.temperature {
        opts.temperature = Some(t);
    }
    if let Some(s) = args.seed {
        opts.seed = Some(s);
    }

    // The engine sees a single user message carrying the fully
    // templated prompt. It doesn't reapply the template — that's
    // this crate's (application layer's) job per §60 AD-8.
    let engine_messages = vec![Message::text(Role::User, rendered_prompt.clone())];

    // Echo the rendered prompt to stdout so the reader sees what
    // fed in before the generated continuation.  Downstream
    // bench harnesses that only want the generated tokens pass
    // `--no-echo-prompt`.
    if !args.no_echo_prompt {
        print!("{}", rendered_prompt);
    }
    // Accumulate raw piece bytes across tokens so mid-UTF-8 pieces
    // (BPE cutting a multi-byte codepoint) print cleanly once the
    // completing bytes arrive. Flush every time we drain a valid
    // UTF-8 prefix so the output feels streaming.
    let mut piece_buffer: Vec<u8> = Vec::new();

    let mut generation = session
        .generate(&engine_messages, &opts)
        .map_err(|e| format!("start generate: {e}"))?;

    loop {
        match generation.next().map_err(|e| format!("stream error: {e}"))? {
            Some(GenerationEvent::Token(t)) => {
                piece_buffer.extend_from_slice(&t.piece);
                flush_valid_utf8(&mut piece_buffer);
            }
            Some(GenerationEvent::Text(t)) => {
                // A future backend might emit Text directly;
                // handle it symmetrically.
                print!("{}", t.text);
            }
            Some(GenerationEvent::Usage(u)) => {
                // Anything left in the buffer at this point
                // is either an unfinishable partial (rare)
                // or held over from a mid-UTF-8 tail.
                if !piece_buffer.is_empty() {
                    print!("{}", String::from_utf8_lossy(&piece_buffer));
                    piece_buffer.clear();
                }
                eprintln!(
                    "\n--- usage: {} input, {} output tokens",
                    u.input_tokens, u.output_tokens
                );
            }
            Some(GenerationEvent::Finish(r)) => {
                eprintln!("--- finish: {}", format_finish(r));
            }
            Some(GenerationEvent::ToolCall(_)) => {
                eprintln!("[tool-call event — ignored by chat demo]");
            }
            Some(GenerationEvent::ToolCallDelta(_)) => {
                // Partial-tool-call streaming event — ignored by
                // the demo the same way as the complete tool-call
                // event above.
            }
            None => break,
        }
    }
    Ok(())
}

/// Print the longest valid-UTF-8 prefix of `buf` to stdout and
/// leave any incomplete trailing byte sequence in `buf` for the
/// next chunk to complete. Preserves emoji / multi-byte chars
/// across BPE token boundaries.
fn flush_valid_utf8(buf: &mut Vec<u8>) {
    // Walk backwards up to 4 bytes (max UTF-8 codepoint length)
    // to find the longest complete prefix.
    for tail in 0..=buf.len().min(4) {
        let split = buf.len() - tail;
        if let Ok(s) = std::str::from_utf8(&buf[..split]) {
            print!("{s}");
            use std::io::Write;
            let _ = std::io::stdout().flush();
            let carried = buf[split..].to_vec();
            buf.clear();
            buf.extend_from_slice(&carried);
            return;
        }
    }
    // Whole buffer is a partial multi-byte tail; hold and wait.
}

fn format_finish(r: FinishReason) -> &'static str {
    match r {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length (hit max_output_tokens)",
        FinishReason::ToolCall => "tool-call",
        FinishReason::ContentFilter => "content-filter",
        FinishReason::Cancelled => "cancelled",
        FinishReason::Error => "error",
    }
}

// ── Trivial argv parser ──────────────────────────────────────

struct Args {
    model: String,
    prompt: String,
    system: Option<String>,
    template: String,
    max: u32,
    temperature: Option<f32>,
    seed: Option<u64>,
    /// Suppress the rendered-prompt echo on stdout so downstream
    /// bench captures the model's generated tokens only.  The
    /// engine + template banner still prints on stderr.
    no_echo_prompt: bool,
}

impl Args {
    fn parse(mut it: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut model = None::<String>;
        let mut prompt = None::<String>;
        let mut system: Option<String> = None;
        let mut template = "auto".to_string();
        let mut max: u32 = 64;
        let mut temperature: Option<f32> = None;
        let mut seed: Option<u64> = None;
        let mut no_echo_prompt = false;

        while let Some(a) = it.next() {
            match a.as_str() {
                "--model" => model = Some(next(&mut it, "--model")?),
                "--prompt" => prompt = Some(next(&mut it, "--prompt")?),
                "--system" => system = Some(next(&mut it, "--system")?),
                "--template" => template = next(&mut it, "--template")?,
                "--max" => {
                    max = next(&mut it, "--max")?
                        .parse()
                        .map_err(|e| format!("--max: {e}"))?
                }
                "--temp" => {
                    temperature = Some(
                        next(&mut it, "--temp")?
                            .parse()
                            .map_err(|e| format!("--temp: {e}"))?,
                    )
                }
                "--seed" => {
                    seed = Some(
                        next(&mut it, "--seed")?
                            .parse()
                            .map_err(|e| format!("--seed: {e}"))?,
                    )
                }
                "--no-echo-prompt" => no_echo_prompt = true,
                "-h" | "--help" => {
                    print_help();
                    std::process::exit(0);
                }
                other => return Err(format!("unknown flag: {other}")),
            }
        }
        Ok(Self {
            model: model.ok_or("--model is required")?,
            prompt: prompt.ok_or("--prompt is required")?,
            system,
            template,
            max,
            temperature,
            seed,
            no_echo_prompt,
        })
    }
}

fn next(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("{flag} expects a value"))
}

fn print_help() {
    eprintln!(
        "cognition-ggml chat demo\n\n\
         USAGE:\n\
           chat --model PATH --prompt STR [--system STR] [--template ID]\n\
                [--max N] [--temp F] [--seed N]\n\n\
         FLAGS:\n\
           --model PATH   (required) GGUF file to load\n\
           --prompt STR   (required) user's message text\n\
           --system STR   optional system prompt prepended to messages\n\
           --template ID  auto | chatml | plain | raw (default auto)\n\
           --max N        max output tokens (default 64)\n\
           --temp F       temperature; unset = greedy\n\
           --seed N       sampler seed (only when --temp is set)\n\
           --no-echo-prompt   don't echo the rendered prompt on stdout\n\
                              (bench harnesses want generated tokens only)\n\
           -h --help      show this help\n"
    );
}
