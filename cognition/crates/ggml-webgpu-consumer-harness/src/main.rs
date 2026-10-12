// Roadmap §1 Phase E — native harness for the ggml-webgpu-
// consumer component, revision 4 (ADR-0029 abstraction path).
//
// Migrated from `wasmtime::component::bindgen!` to the
// `wasmos-runtime-api` abstraction surface via
// `wasmos_runtime_select::SelectedSyncRuntime` on 2026-10-11
// as Session 3 (ggml-webgpu-consumer-harness) of the cognition
// ADR-0029 §9 minimum-viable close. The crate's `[dependencies]`
// no longer names raw `wasmtime`; the backend-register host-call
// goes through `#[host_iface(sync)]`; the four-call resource
// chain (`load → engine-model.create-session → session.generate
// → generation.next`) threads `Value::Resource` through
// `instance.call_export`.
//
// The pilot validates:
//   - `SelectedSyncRuntime` + `RuntimeConfig::with_wasm_
//     exceptions(true)` works against a wasi-p2 component.
//   - Val-based `call_export` through a 3-resource chain is
//     tractable (chained Resource threading per
//     `runtime/api/src/value.rs` Phase 5.2).
//   - `WasiEnvironment::with_preopen` covers the staging-dir
//     shape used by the composed guest.

use anyhow::{anyhow, Result};
use std::path::PathBuf;
use std::time::Instant;

use wasmos_runtime_api::{
    config::OptimizationLevel, host_iface, wasi::{Preopen, WasiEnvironment},
    CompileOptions, ComponentSource, ExecutionContext, HostCallContext, HostImports,
    RuntimeConfig, RuntimeResult, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

/// Interface the composed guest imports for the native-side
/// register() stub. Matches the WIT at
/// `cognition/crates/ggml-webgpu-consumer/wit/world.wit`.
const BACKEND_IFACE: &str = "cognition:ggml-webgpu-consumer/backend@0.1.0";

/// The composed guest's typed-export namespaces + method names.
/// Each is the `interface#method` string `call_export` dispatches on.
const EXPORT_LOAD: &str = "tegmentum:cognition-llm-engine/llm-engine@0.1.0#load";
const EXPORT_CREATE_SESSION: &str =
    "tegmentum:cognition-llm-engine/types@0.1.0#[method]engine-model.create-session";
const EXPORT_GENERATE: &str =
    "tegmentum:cognition-llm-engine/types@0.1.0#[method]session.generate";
const EXPORT_NEXT: &str =
    "tegmentum:cognition-llm-engine/types@0.1.0#[method]generation.next";

// ── Host-call satisfier for cognition:ggml-webgpu-consumer/backend ──

/// Native-side stub for the `register` host-call the composed guest
/// imports. Native runs use ggml's CPU backend so register is a
/// no-op success; the WebGPU backend the shim would activate is
/// browser-scope (browser:webgpu/*).
struct BackendRegisterHost;

#[host_iface(sync)]
impl BackendRegisterHost {
    fn register(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<bool> {
        Ok(true)
    }
}

// ── Val constructors for the guest's record / variant types ────────

/// `record load-options { tokenizer: option<tokenizer-ref>, device: option<device-kind> }`.
fn val_load_options_empty() -> Value {
    Value::Record(vec![
        ("tokenizer".into(), Value::Option(None)),
        ("device".into(), Value::Option(None)),
    ])
}

/// `record session-options { max-context: option<u32>, preallocate-kv: option<bool>, seed: option<u64> }`.
fn val_session_options_default() -> Value {
    Value::Record(vec![
        ("max-context".into(), Value::Option(None)),
        ("preallocate-kv".into(), Value::Option(None)),
        ("seed".into(), Value::Option(None)),
    ])
}

/// `record generation-options { ... 11 fields ... }`.
fn val_generation_options(max_tokens: u32) -> Value {
    Value::Record(vec![
        ("max-output-tokens".into(), Value::Option(Some(Box::new(Value::U32(max_tokens))))),
        ("temperature".into(), Value::Option(None)),
        ("top-p".into(), Value::Option(None)),
        ("top-k".into(), Value::Option(None)),
        ("min-p".into(), Value::Option(None)),
        ("seed".into(), Value::Option(None)),
        ("stop".into(), Value::List(Vec::new())),
        ("repetition-penalty".into(), Value::Option(None)),
        ("grammar".into(), Value::Option(None)),
        ("response-format".into(), Value::Option(None)),
        ("tools".into(), Value::List(Vec::new())),
    ])
}

/// `variant content { text(string), image(...), audio(...), video(...) }` —
/// native harness only ever constructs `text(string)`.
fn val_content_text(s: String) -> Value {
    Value::Variant {
        discriminant: "text".into(),
        payload: Some(Box::new(Value::String(s))),
    }
}

/// `record message { role: enum, content: list<content> }`.
fn val_message_user_text(text: String) -> Value {
    Value::Record(vec![
        ("role".into(), Value::Enum("user".into())),
        ("content".into(), Value::List(vec![val_content_text(text)])),
    ])
}

/// `record message { role: assistant, content: list<content> }`.
fn val_message_assistant_text(text: String) -> Value {
    Value::Record(vec![
        ("role".into(), Value::Enum("assistant".into())),
        ("content".into(), Value::List(vec![val_content_text(text)])),
    ])
}

/// A `list<u8>` arg from a `Vec<u8>`. Keeps the call-site tidy.
fn val_bytes(bytes: Vec<u8>) -> Value {
    Value::List(bytes.into_iter().map(Value::U8).collect())
}

// ── Val extractors for the guest's return values ───────────────────

/// Unwrap `result<T, E>` → T; `E` surfaces as `anyhow::Error`.
fn unwrap_result_ok<'a>(v: &'a Value, where_: &str) -> Result<&'a Value> {
    match v {
        Value::Result(Ok(Some(inner))) => Ok(inner.as_ref()),
        Value::Result(Ok(None)) => {
            Err(anyhow!("{where_}: result<ok=()> returned ok but harness expected a payload"))
        }
        Value::Result(Err(Some(err))) => {
            Err(anyhow!("{where_}: wit error variant: {err:?}"))
        }
        Value::Result(Err(None)) => Err(anyhow!("{where_}: wit error (payload-less)")),
        other => Err(anyhow!("{where_}: expected Value::Result, got {other:?}")),
    }
}

/// Expect a single top-level `Value` from the Vec returned by
/// `call_export`.
fn single_return(vs: Vec<Value>, where_: &str) -> Result<Value> {
    if vs.len() != 1 {
        return Err(anyhow!("{where_}: expected 1 return, got {}", vs.len()));
    }
    Ok(vs.into_iter().next().unwrap())
}

/// Expect the extracted inner value is a `Value::Resource`. Clones
/// the resource for the next call (resources are id-mediated per
/// `runtime/api/src/value.rs` Phase 5.2 — cloning is cheap).
fn expect_resource(v: &Value, where_: &str) -> Result<Value> {
    match v {
        Value::Resource { .. } => Ok(v.clone()),
        other => Err(anyhow!("{where_}: expected Value::Resource, got {other:?}")),
    }
}

// ── Main ────────────────────────────────────────────────────────────

fn main() -> Result<()> {
    // Locate the consumer wasm.
    let consumer_wasm = std::env::var("CONSUMER_WASM").ok().map(PathBuf::from);
    let wasm_path = consumer_wasm.unwrap_or_else(|| {
        PathBuf::from("target/wasm32-wasip2/release/ggml_webgpu_consumer.wasm")
    });
    if !wasm_path.is_file() {
        return Err(anyhow!(
            "consumer wasm not found at {wasm_path:?} — build with \
             `LLAMA_LIB_DIR=/tmp/llama_link_dir_plain cargo build \
             --target wasm32-wasip2 --release -p ggml-webgpu-consumer` \
             first, or set CONSUMER_WASM to point elsewhere"
        ));
    }
    let wasm_bytes = std::fs::read(&wasm_path)?;
    eprintln!(
        "[harness] loaded consumer wasm: {} bytes from {}",
        wasm_bytes.len(),
        wasm_path.display(),
    );

    // GGUF fixture — required for the inference path.
    let Ok(gguf_path) = std::env::var("GGUF_PATH") else {
        eprintln!(
            "[harness] SKIP: GGUF_PATH env var not set. Set it to a \
             .gguf model to run end-to-end inference. Structural \
             component-load probe follows.",
        );
        return structural_probe(&wasm_bytes);
    };
    let gguf_bytes = std::fs::read(&gguf_path)?;
    eprintln!(
        "[harness] loaded GGUF: {} bytes from {gguf_path}",
        gguf_bytes.len(),
    );

    // Staging preopen.
    let staging = if let Ok(d) = std::env::var("STAGING_DIR") {
        std::fs::create_dir_all(&d).ok();
        PathBuf::from(d)
    } else {
        tempfile::tempdir()?.keep()
    };
    eprintln!("[harness] wasi:filesystem staging preopen: {}", staging.display());

    // Prompt + generation options.
    let prompt = std::env::var("PROMPT").unwrap_or_else(|_| "Once upon a time".into());
    let max_tokens: u32 = std::env::var("MAX_TOKENS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(16);
    eprintln!("[harness] prompt: {prompt:?}, max_tokens: {max_tokens}");

    // Runtime + component. ggml + llama.cpp lower C++ exceptions
    // via wasi-sdk-33 clang++; `with_wasm_exceptions(true)` is
    // required.
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::Balanced);
    let runtime = SelectedSyncRuntime::new(config)
        .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::from(wasm_bytes),
                name: Some("ggml-webgpu-consumer".into()),
            },
            CompileOptions::default(),
        )
        .map_err(|e| anyhow!("compile_component: {e}"))?;

    // HostImports — one host handler (backend/register). The
    // composed guest's wasi:* imports are satisfied by the
    // abstraction's built-in WASI plumbing via
    // `ExecutionContext::with_wasi(WasiEnvironment)`.
    let imports = HostImports::new().register_sync(BACKEND_IFACE, BackendRegisterHost);

    // WASI env — preopen the staging dir at /staging (matches the
    // consumer's Phase C.c expectation).
    let wasi = WasiEnvironment::default()
        .with_preopen(Preopen::read_write(staging.clone(), "/staging"))
        .inherit_stderr()
        .inherit_stdout();

    let ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_host_imports(imports);

    let mut instance = runtime
        .instantiate(&component, ctx)
        .map_err(|e| anyhow!("instantiate: {e}"))?;

    // load(artifact-bytes, load-options) -> result<engine-model, engine-error>
    let t_load = Instant::now();
    let load_ret = instance
        .call_export(
            EXPORT_LOAD,
            &[val_bytes(gguf_bytes), val_load_options_empty()],
        )
        .map_err(|e| anyhow!("call_export({EXPORT_LOAD}): {e}"))?;
    let load_val = single_return(load_ret, EXPORT_LOAD)?;
    let engine_model_inner = unwrap_result_ok(&load_val, EXPORT_LOAD)?;
    let engine_model = expect_resource(engine_model_inner, EXPORT_LOAD)?;
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
    eprintln!("[harness] load() succeeded in {load_ms:.1} ms");

    // engine-model.create-session(options) -> result<session, engine-error>
    let session_ret = instance
        .call_export(
            EXPORT_CREATE_SESSION,
            &[engine_model.clone(), val_session_options_default()],
        )
        .map_err(|e| anyhow!("call_export({EXPORT_CREATE_SESSION}): {e}"))?;
    let session_val = single_return(session_ret, EXPORT_CREATE_SESSION)?;
    let session_inner = unwrap_result_ok(&session_val, EXPORT_CREATE_SESSION)?;
    let session = expect_resource(session_inner, EXPORT_CREATE_SESSION)?;
    eprintln!("[harness] session created");

    let multi_turn = std::env::var("MULTI_TURN").ok().is_some_and(|s| s != "0");
    let gen_opts = val_generation_options(max_tokens);

    let (gen_ms_1, tokens_1, text_1) =
        run_turn(&mut instance, &session, &gen_opts, vec![val_message_user_text(prompt.clone())], "turn1")?;

    let (gen_ms_2, tokens_2, _text_2) = if multi_turn {
        let turn2 = vec![
            val_message_user_text(prompt.clone()),
            val_message_assistant_text(text_1.clone()),
            val_message_user_text("What was my first question?".to_string()),
        ];
        run_turn(&mut instance, &session, &gen_opts, turn2, "turn2")?
    } else {
        (0.0, 0, String::new())
    };

    let tokens_per_second_1 = if gen_ms_1 > 0.0 {
        (tokens_1 as f64) / (gen_ms_1 / 1000.0)
    } else {
        0.0
    };

    let model_stem = std::path::Path::new(&gguf_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("gguf");
    if multi_turn {
        let tokens_per_second_2 = if gen_ms_2 > 0.0 {
            (tokens_2 as f64) / (gen_ms_2 / 1000.0)
        } else {
            0.0
        };
        println!(
            "BENCH: provider=ggml-webgpu-composed model={model_stem} \
             load_ms={load_ms:.1} \
             turn1_ms={gen_ms_1:.1} turn1_tps={tokens_per_second_1:.2} \
             turn2_ms={gen_ms_2:.1} turn2_tps={tokens_per_second_2:.2}"
        );
    } else {
        println!(
            "BENCH: provider=ggml-webgpu-composed model={model_stem} \
             load_ms={load_ms:.1} tokens_emitted={tokens_1} \
             generate_ms={gen_ms_1:.1} tokens_per_second={tokens_per_second_1:.2}"
        );
    }

    Ok(())
}

/// Drives one `session.generate` → `generation.next` loop until
/// a terminal event (Done / Error). Returns (gen_ms, tokens,
/// decoded_text).
fn run_turn(
    instance: &mut wasmos_runtime_select::SelectedSyncInstance,
    session: &Value,
    gen_opts: &Value,
    messages: Vec<Value>,
    label: &str,
) -> Result<(f64, u32, String)> {
    let t_gen = Instant::now();
    let gen_ret = instance
        .call_export(
            EXPORT_GENERATE,
            &[session.clone(), Value::List(messages), gen_opts.clone()],
        )
        .map_err(|e| anyhow!("call_export({EXPORT_GENERATE}) [{label}]: {e}"))?;
    let gen_val = single_return(gen_ret, EXPORT_GENERATE)?;
    let gen_inner = unwrap_result_ok(&gen_val, EXPORT_GENERATE)?;
    let generation = expect_resource(gen_inner, EXPORT_GENERATE)?;

    let mut tokens_emitted: u32 = 0;
    let mut collected_pieces: Vec<u8> = Vec::new();
    loop {
        let next_ret = instance
            .call_export(EXPORT_NEXT, &[generation.clone()])
            .map_err(|e| anyhow!("call_export({EXPORT_NEXT}) [{label}]: {e}"))?;
        let next_val = single_return(next_ret, EXPORT_NEXT)?;
        let next_inner = unwrap_result_ok(&next_val, EXPORT_NEXT)?;
        // `result<option<generation-event>, generation-error>` — inner is `option`.
        match next_inner {
            Value::Option(None) => break,
            Value::Option(Some(ev)) => match ev.as_ref() {
                Value::Variant {
                    discriminant,
                    payload,
                } => match discriminant.as_str() {
                    "token" => {
                        tokens_emitted += 1;
                        // `token-event` is a record { token: u32, piece: list<u8>, ... }.
                        if let Some(payload) = payload {
                            if let Value::Record(fields) = payload.as_ref() {
                                for (name, v) in fields {
                                    if name == "piece" {
                                        if let Value::List(bs) = v {
                                            for b in bs {
                                                if let Value::U8(byte) = b {
                                                    collected_pieces.push(*byte);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    "text" => {
                        // `text-event` is a record { text: string, ... }.
                        if let Some(payload) = payload {
                            if let Value::Record(fields) = payload.as_ref() {
                                for (name, v) in fields {
                                    if name == "text" {
                                        if let Value::String(s) = v {
                                            collected_pieces.extend_from_slice(s.as_bytes());
                                        }
                                    }
                                }
                            }
                        }
                    }
                    "finish" => break,
                    _ => {}
                },
                other => return Err(anyhow!("unexpected generation-event shape: {other:?}")),
            },
            other => return Err(anyhow!("unexpected `next` inner shape: {other:?}")),
        }
    }

    let gen_ms = t_gen.elapsed().as_secs_f64() * 1000.0;
    let text = String::from_utf8_lossy(&collected_pieces).into_owned();
    eprintln!("[harness] {label}: {tokens_emitted} tokens in {gen_ms:.1} ms");
    eprintln!("[harness] {label} output: {text:?}");
    Ok((gen_ms, tokens_emitted, text))
}

fn structural_probe(wasm_bytes: &[u8]) -> Result<()> {
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::Balanced);
    let runtime = SelectedSyncRuntime::new(config)
        .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::copy_from_slice(wasm_bytes),
                name: Some("ggml-webgpu-consumer-probe".into()),
            },
            CompileOptions::default(),
        )
        .map_err(|e| anyhow!("compile_component: {e}"))?;

    let imports = HostImports::new().register_sync(BACKEND_IFACE, BackendRegisterHost);
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::default())
        .with_host_imports(imports);
    let _instance = runtime
        .instantiate(&component, ctx)
        .map_err(|e| anyhow!("instantiate: {e}"))?;
    eprintln!("[harness] SKIP-mode structural instantiation OK.");
    eprintln!(
        "[harness] To run end-to-end inference:\n\
         [harness]   GGUF_PATH=/path/to/model.gguf \\\n\
         [harness]     cargo run --release -p ggml-webgpu-consumer-harness",
    );
    Ok(())
}
