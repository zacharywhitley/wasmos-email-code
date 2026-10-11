// Roadmap §1 Phase E — native harness for the ggml-webgpu-
// consumer component, revision 3 (typed resource dispatch).
//
// Rev 2 shipped a raw Val::Resource path that resolved
// load(gguf_bytes) but couldn't chain into
// engine-model.create-session().generate().next() because
// the raw Val API lacks resource-method dispatch.  Rev 3
// wires wasmtime::component::bindgen! against the consumer's
// WIT world, generating typed accessors for
// EngineModel/Session/Generation resources.
//
// The bindgen route also lets us write the `backend/register`
// host stub as a plain Rust Host-trait impl instead of a
// dynamically-typed linker.func_wrap.

use anyhow::{anyhow, Result};
use std::path::PathBuf;
use std::time::Instant;
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// Bindgen against the consumer's WIT world.  We remap all
// wasi:* interfaces to wasmtime_wasi's own generated bindings
// so the linker.add_to_linker_sync path resolves through the
// existing wasi impl instead of generating a duplicate host
// trait we'd have to hand-implement.
mod bindings {
    wasmtime::component::bindgen!({
        path: "../ggml-webgpu-consumer/wit",
        world: "consumer",
        // Sync required so the wasi remap to
        // wasmtime_wasi::p2::bindings::sync lines up; async
        // would need add_to_linker_async on the wasi side.
        with: {
            "wasi": wasmtime_wasi::p2::bindings::sync,
        },
        imports: { default: trappable },
        require_store_data_send: true,
    });
}

use bindings::cognition::ggml_webgpu_consumer::backend::Host as BackendHost;
use bindings::exports::tegmentum::cognition_llm_engine::types::{
    GenerationEvent, GenerationOptions, LoadOptions, Message, Role,
};
use bindings::Consumer;

struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

// Host impl for `cognition:ggml-webgpu-consumer/backend@0.1.0`:
// native runs use ggml's CPU backend so register is a no-op
// success.  The WebGPU backend the shim would activate is
// browser-scope (browser:webgpu/*).
impl BackendHost for HostState {
    fn register(&mut self) -> wasmtime::Result<bool> {
        Ok(true)
    }
}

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
        // Keep the tempdir alive for the process lifetime by
        // .keep()'ing it — dropping the handle would rm -rf
        // the dir while wasmtime still has files open under it.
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

    // Engine + component.
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    // ggml + llama.cpp lower C++ exceptions via wasi-sdk-33
    // clang++; wasmtime needs wasm-exceptions + gc-drc.
    cfg.wasm_exceptions(true);
    let engine = Engine::new(&cfg).map_err(w)?;
    let component = Component::from_binary(&engine, &wasm_bytes).map_err(w)?;

    // Wasi ctx: preopen the staging dir at `/staging`.  The
    // consumer's Phase C.c path calls
    // `wasi:filesystem/preopens#get-directories` and picks the
    // first entry; `/staging` is that entry.
    let mut wasi_builder = WasiCtxBuilder::new();
    wasi_builder
        .preopened_dir(&staging, "/staging", FsPerms::ReadWrite)
        .map_err(|e| anyhow!("preopened_dir: {e}"))?;
    wasi_builder.inherit_stderr().inherit_stdout();
    let wasi = wasi_builder.build();
    let state = HostState { wasi, table: ResourceTable::new() };
    let mut store = Store::new(&engine, state);
    // Big GGUFs need fuel; TinyStories is small so 1 GiB is
    // more than enough.  See [[wasmtime_hostcall_fuel_default]].
    store.set_hostcall_fuel(1 << 30);

    let mut linker = Linker::<HostState>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(w)?;
    bindings::cognition::ggml_webgpu_consumer::backend::add_to_linker::<
        _,
        HasSelf<HostState>,
    >(&mut linker, |s| s)
        .map_err(w)?;

    let consumer = Consumer::instantiate(&mut store, &component, &linker).map_err(w)?;

    // load(artifact-bytes, load-options) -> result<engine-model, engine-error>
    let load_opts = LoadOptions {
        tokenizer: None,
        device: None,
    };
    let llm = consumer.tegmentum_cognition_llm_engine_llm_engine();
    let t_load = Instant::now();
    let engine_model = llm
        .call_load(&mut store, &gguf_bytes, &load_opts)
        .map_err(w)?
        .map_err(|e| anyhow!("load returned engine-error: {e:?}"))?;
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
    eprintln!("[harness] load() succeeded in {load_ms:.1} ms");

    // engine-model.create-session(options) -> result<session, engine-error>
    let types = consumer.tegmentum_cognition_llm_engine_types();
    let session_opts = build_session_options();
    let session = types
        .engine_model()
        .call_create_session(&mut store, engine_model, session_opts)
        .map_err(w)?
        .map_err(|e| anyhow!("create-session returned engine-error: {e:?}"))?;
    eprintln!("[harness] session created");

    // session.generate(messages, options) -> result<generation, generation-error>
    let multi_turn = std::env::var("MULTI_TURN").ok().is_some_and(|s| s != "0");
    let gen_opts = GenerationOptions {
        max_output_tokens: Some(max_tokens),
        temperature: None,
        top_p: None,
        top_k: None,
        min_p: None,
        seed: None,
        stop: vec![],
        repetition_penalty: None,
        grammar: None,
        response_format: None,
        tools: vec![],
    };

    let types_iface = types.session();
    let generation_iface = types.generation();

    let run_turn = |store: &mut Store<HostState>,
                    messages: Vec<Message>,
                    label: &str|
     -> Result<(f64, u32, String)> {
        let t_gen = Instant::now();
        let generation = types_iface
            .call_generate(&mut *store, session, &messages, &gen_opts)
            .map_err(w)?
            .map_err(|e| anyhow!("generate ({label}): {e:?}"))?;
        let mut tokens_emitted: u32 = 0;
        let mut collected_pieces: Vec<u8> = Vec::new();
        loop {
            match generation_iface
                .call_next(&mut *store, generation)
                .map_err(w)?
                .map_err(|e| anyhow!("generation.next ({label}): {e:?}"))?
            {
                None => break,
                Some(GenerationEvent::Token(t)) => {
                    tokens_emitted += 1;
                    collected_pieces.extend_from_slice(&t.piece);
                }
                Some(GenerationEvent::Text(t)) => {
                    collected_pieces.extend_from_slice(t.text.as_bytes());
                }
                Some(GenerationEvent::Finish(_reason)) => break,
                Some(_) => {}
            }
        }
        let gen_ms = t_gen.elapsed().as_secs_f64() * 1000.0;
        let text = String::from_utf8_lossy(&collected_pieces).into_owned();
        eprintln!("[harness] {label}: {tokens_emitted} tokens in {gen_ms:.1} ms");
        eprintln!("[harness] {label} output: {text:?}");
        Ok((gen_ms, tokens_emitted, text))
    };

    let turn1_messages = vec![Message {
        role: Role::User,
        content: vec![
            bindings::exports::tegmentum::cognition_llm_engine::types::Content::Text(
                prompt.clone(),
            ),
        ],
    }];
    let (gen_ms_1, tokens_1, text_1) = run_turn(&mut store, turn1_messages.clone(), "turn1")?;

    let (gen_ms_2, tokens_2, _text_2) = if multi_turn {
        // Turn 2 replays turn 1 + adds the assistant reply +
        // a fresh user question that references it.  The
        // Session's prev_tokens prefix-matches turn 1's prompt
        // + response, so llama_decode only runs on the new
        // question — the KV reuse win visible as gen_ms.
        use bindings::exports::tegmentum::cognition_llm_engine::types::Content;
        let mut turn2_messages = turn1_messages.clone();
        turn2_messages.push(Message {
            role: Role::Assistant,
            content: vec![Content::Text(text_1.clone())],
        });
        turn2_messages.push(Message {
            role: Role::User,
            content: vec![Content::Text(
                "What was my first question?".to_string(),
            )],
        });
        run_turn(&mut store, turn2_messages, "turn2")?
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
        } else { 0.0 };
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

fn build_session_options() -> bindings::exports::tegmentum::cognition_llm_engine::types::SessionOptions {
    use bindings::exports::tegmentum::cognition_llm_engine::types::SessionOptions;
    SessionOptions {
        max_context: None,
        preallocate_kv: None,
        seed: None,
    }
}

fn structural_probe(wasm_bytes: &[u8]) -> Result<()> {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    cfg.wasm_exceptions(true);
    let engine = Engine::new(&cfg).map_err(w)?;
    let component = Component::from_binary(&engine, wasm_bytes).map_err(w)?;
    let mut store = Store::new(&engine, HostState {
        wasi: WasiCtxBuilder::new().build(),
        table: ResourceTable::new(),
    });
    let mut linker = Linker::<HostState>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(w)?;
    bindings::cognition::ggml_webgpu_consumer::backend::add_to_linker::<
        _,
        HasSelf<HostState>,
    >(&mut linker, |s| s)
        .map_err(w)?;
    let _ = Consumer::instantiate(&mut store, &component, &linker).map_err(w)?;
    eprintln!("[harness] SKIP-mode structural instantiation OK.");
    eprintln!(
        "[harness] To run end-to-end inference:\n\
         [harness]   GGUF_PATH=/path/to/model.gguf \\\n\
         [harness]     cargo run --release -p ggml-webgpu-consumer-harness",
    );
    Ok(())
}

// Bridge wasmtime::Error (which no longer impls std::error::Error
// in wasmtime 48) into anyhow via a `{e:#}` Display capture.
fn w(e: wasmtime::Error) -> anyhow::Error {
    anyhow!("{e:#}")
}
