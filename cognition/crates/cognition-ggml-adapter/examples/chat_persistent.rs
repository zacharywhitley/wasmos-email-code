//! Phase 1.6 KV-persistence demo: chat.rs + FsPrefixCache.
//!
//! Runs one generate() call and persists the post-decode KV
//! state into an on-disk cache. On a second invocation with the
//! same prompt, warm-loads that snapshot instead of prefilling
//! from scratch — proves the wall-clock prefill savings the
//! machinery buys.
//!
//! Requires `--features llama-cpp`.
//!
//! # Usage
//!
//! ```bash
//! # First run — cold, populates cache.
//! cargo run --release -p cognition-ggml-adapter \
//!   --features llama-cpp --example chat_persistent -- \
//!   --model /path/to/model.gguf \
//!   --prompt "The capital of France is" \
//!   --cache /tmp/kv-cache \
//!   --max 32
//!
//! # Second run — same prompt, warm-load from cache.
//! # Reports "cache: HIT" and skips the prefill decode round.
//! ```
//!
//! Flags mirror `chat.rs` plus `--cache <dir>` (required).
//!
//! # What this proves
//!
//! * `Session::snapshot` bytes survive a process restart via
//!   `FsPrefixCache::open` re-reading the directory.
//! * `session_cache::generate_with_warm` +
//!   `session_cache::drain_and_persist` compose the whole
//!   warm→generate→persist flow into two calls.
//! * Cache key derivation from prompt+model+engine axes matches
//!   the §37 identity contract — a prompt change or model swap
//!   yields a fresh cache miss.

#![cfg(feature = "llama-cpp")]

use std::fs;
use std::process::ExitCode;
use std::time::Instant;

use cognition_ggml_adapter::{GgmlEngine, LlamaCppBackend};
use cognition_language::{ChatMlTemplate, ChatTemplate, PlainTemplate};
use cognition_llm::{
    engine::LlmEngine,
    kv_key::KvKey,
    prefix_cache::{FsPrefixCache, PrefixCache},
    session_cache,
    FinishReason, GenerationEvent, GenerationOptions, LoadOptions, Message, Role,
    SessionOptions,
};
use sha2::{Digest as _, Sha256};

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
    let args = Args::parse(std::env::args().skip(1))?;
    let artifact = fs::read(&args.model).map_err(|e| format!("read {}: {e}", args.model))?;
    let model_digest = hex_sha256(&artifact);

    let backend = LlamaCppBackend::new().map_err(|e| format!("init backend: {e}"))?;
    let engine = GgmlEngine::new(backend);
    let info = engine.inspect();
    eprintln!(
        "engine: {} v{} ({} bytes; sha256={:.16}…)",
        info.id,
        info.version,
        artifact.len(),
        model_digest,
    );

    let model = engine
        .load(&artifact, &LoadOptions::default())
        .map_err(|e| format!("load model: {e}"))?;
    let mut session = model
        .create_session(&SessionOptions::default())
        .map_err(|e| format!("open session: {e}"))?;

    // Render the prompt through the chat template — the tokens
    // the engine actually sees are identical across runs, which
    // is what the cache key needs to hash over.
    let mut messages: Vec<Message> = Vec::new();
    if let Some(sys) = &args.system {
        messages.push(Message::text(Role::System, sys.clone()));
    }
    messages.push(Message::text(Role::User, args.prompt.clone()));
    let rendered_prompt = match args.template.as_str() {
        "chatml" => ChatMlTemplate::new()
            .render(&messages, true)
            .map_err(|e| format!("chatml render: {e}"))?,
        "plain" => PlainTemplate::new()
            .render(&messages, true)
            .map_err(|e| format!("plain render: {e}"))?,
        "raw" => args.prompt.clone(),
        other => return Err(format!("unknown --template value: {other}")),
    };
    let engine_messages = vec![Message::text(Role::User, rendered_prompt.clone())];

    let mut opts = GenerationOptions {
        max_output_tokens: Some(args.max),
        ..GenerationOptions::default()
    };
    if let Some(t) = args.temperature { opts.temperature = Some(t); }
    if let Some(s) = args.seed { opts.seed = Some(s); }

    // ── Cache key ────────────────────────────────────────────
    // §37: model digest + tokenizer digest + engine ver +
    // precision + token sequence + relevant options. We fake the
    // "token sequence" as a single-element vector holding the
    // rendered-prompt hash — a stable identifier for the prompt
    // that hashes into a distinct KvKey per prompt without
    // requiring the caller to run tokenize themselves. Real
    // callers should feed actual token ids for prefix-hit reuse.
    let prompt_hash = hex_sha256(rendered_prompt.as_bytes());
    let prompt_id = u32::from_str_radix(&prompt_hash[..8], 16)
        .map_err(|e| format!("prompt id parse: {e}"))?;
    let key = KvKey {
        model_digest: format!("sha256:{model_digest}"),
        tokenizer_digest: format!("sha256:{model_digest}-tok"),
        engine_semver: format!("{}/{}", info.id, info.version),
        precision: "fp16".into(),
        token_sequence: vec![prompt_id],
        model_options: Vec::new(),
    };

    let cache = FsPrefixCache::open(&args.cache, 16)
        .map_err(|e| format!("open cache {}: {e}", args.cache))?;

    eprintln!(
        "template: {} | cache: {} entries under {}",
        args.template,
        cache.len(),
        args.cache,
    );

    // Warm + generate.
    print!("{}", rendered_prompt);
    let t_warm = Instant::now();
    let (warmed, mut generation) = session_cache::generate_with_warm(
        session.as_mut(),
        &cache,
        &key,
        &engine_messages,
        &opts,
    ).map_err(|e| format!("warm+generate: {e}"))?;
    let warm_ms = t_warm.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "\n--- cache: {} ({:.1} ms to warm+start)",
        if warmed { "HIT" } else { "MISS" },
        warm_ms,
    );

    // Drain the stream, printing pieces as they arrive.
    let t_decode = Instant::now();
    let mut piece_buffer: Vec<u8> = Vec::new();
    let mut finish = FinishReason::Length;
    loop {
        match generation.next().map_err(|e| format!("stream: {e}"))? {
            Some(GenerationEvent::Token(t)) => {
                piece_buffer.extend_from_slice(&t.piece);
                flush_valid_utf8(&mut piece_buffer);
            }
            Some(GenerationEvent::Text(t)) => print!("{}", t.text),
            Some(GenerationEvent::Usage(u)) => {
                if !piece_buffer.is_empty() {
                    print!("{}", String::from_utf8_lossy(&piece_buffer));
                    piece_buffer.clear();
                }
                eprintln!(
                    "\n--- usage: {} input, {} output tokens",
                    u.input_tokens, u.output_tokens,
                );
            }
            Some(GenerationEvent::Finish(r)) => finish = r,
            Some(_) => {}
            None => break,
        }
    }
    let decode_ms = t_decode.elapsed().as_secs_f64() * 1000.0;
    eprintln!("--- decode: {:.1} ms; finish: {}", decode_ms, format_finish(finish));

    // Persist iff finish is persistable.
    if session_cache::is_persistable_finish(finish) {
        let t_persist = Instant::now();
        session_cache::persist_to_cache(session.as_ref(), &cache, key)
            .map_err(|e| format!("persist: {e}"))?;
        eprintln!(
            "--- persisted post-decode KV to cache ({:.1} ms)",
            t_persist.elapsed().as_secs_f64() * 1000.0,
        );
    } else {
        eprintln!("--- skipped persist (non-persistable finish)");
    }
    Ok(())
}

fn hex_sha256(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let digest = h.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn flush_valid_utf8(buf: &mut Vec<u8>) {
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

// ── argv parser ──────────────────────────────────────────────

struct Args {
    model: String,
    prompt: String,
    cache: String,
    system: Option<String>,
    template: String,
    max: u32,
    temperature: Option<f32>,
    seed: Option<u64>,
}

impl Args {
    fn parse(mut it: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut model = None::<String>;
        let mut prompt = None::<String>;
        let mut cache = None::<String>;
        let mut system: Option<String> = None;
        let mut template = "chatml".to_string();
        let mut max: u32 = 64;
        let mut temperature: Option<f32> = None;
        let mut seed: Option<u64> = None;
        while let Some(a) = it.next() {
            match a.as_str() {
                "--model" => model = Some(next(&mut it, "--model")?),
                "--prompt" => prompt = Some(next(&mut it, "--prompt")?),
                "--cache" => cache = Some(next(&mut it, "--cache")?),
                "--system" => system = Some(next(&mut it, "--system")?),
                "--template" => template = next(&mut it, "--template")?,
                "--max" => max = next(&mut it, "--max")?.parse().map_err(|e| format!("--max: {e}"))?,
                "--temp" => temperature = Some(next(&mut it, "--temp")?.parse().map_err(|e| format!("--temp: {e}"))?),
                "--seed" => seed = Some(next(&mut it, "--seed")?.parse().map_err(|e| format!("--seed: {e}"))?),
                "-h" | "--help" => { print_help(); std::process::exit(0); }
                other => return Err(format!("unknown flag: {other}")),
            }
        }
        Ok(Self {
            model: model.ok_or("--model is required")?,
            prompt: prompt.ok_or("--prompt is required")?,
            cache: cache.ok_or("--cache is required")?,
            system, template, max, temperature, seed,
        })
    }
}

fn next<I: Iterator<Item = String>>(it: &mut I, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("{flag} requires a value"))
}

fn print_help() {
    println!("chat_persistent — Phase 1.6 KV-persistence demo");
    println!();
    println!("Flags:");
    println!("  --model PATH   (required) path to a GGUF file");
    println!("  --prompt STR   (required) user message text");
    println!("  --cache DIR    (required) FsPrefixCache root");
    println!("  --system STR   (optional) system prompt");
    println!("  --template ID  chatml | plain | raw (default chatml)");
    println!("  --max N        max output tokens (default 64)");
    println!("  --temp F       sampling temperature (default: greedy)");
    println!("  --seed N       sampler seed");
}
