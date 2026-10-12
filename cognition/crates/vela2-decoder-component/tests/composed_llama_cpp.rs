//! Load `dist/vela2-decoder-llama-cpp.composed.wasm` under
//! wasmtime 48.  This composed artifact is
//! vela2-decoder-component plugged with
//! `llama-cpp-llm-runtime-component` via `wac plug`; the
//! decoder's `tegmentum:cognition-llm-engine` import is
//! satisfied by a REAL wasip2 engine component that routes
//! generation through `host:llama-runtime`.
//!
//! This test satisfies `host:llama-runtime` at the wasmtime
//! layer by installing the ADR-0029 abstraction
//! `cognition_llama_runtime_host::LlamaRuntimeHost` onto a raw
//! wasmtime `Linker` via the escape-hatch bridge
//! `wasmos_runtime_select::sync_bridge_resource::install_host_call`
//! — same shape the `decision-composed-host` and
//! `text-generation-runner` crates use.
//!
//! End-to-end call stack:
//!
//!   vela2-decoder-component.wasm        (guest, wasip2)
//!     complete_text → llme::load / create-session / generate
//!   ↓ wac plug
//!   llama-cpp-llm-runtime-component.wasm (guest, wasip2)
//!     load → host:llama-runtime::load
//!     generate → host:llama-runtime::session::generate
//!   ↓ wasmtime linker
//!   cognition-llama-runtime-host         (Rust, native)
//!     routes to cognition-ggml-adapter::LlamaCppBackend
//!   ↓ FFI
//!   llama.cpp                            (native)
//!     real text generation on a real GGUF model
//!
//! Prerequisites:
//!
//!     cargo build --target wasm32-wasip2 --release \
//!         -p vela2-decoder-component -p llama-cpp-llm-runtime-component
//!     wac plug \
//!         --plug target/wasm32-wasip2/release/llama_cpp_llm_runtime_component.wasm \
//!         target/wasm32-wasip2/release/vela2_decoder_component.wasm \
//!         -o dist/vela2-decoder-llama-cpp.composed.wasm
//!     # Any small GGUF model works; set VELA2_LLM_GGUF to point at it.
//!     export VELA2_LLM_GGUF=~/.claude/jobs/6fa1b494/tmp/gguf-models/qwen.gguf
//!
//! Skipped (prints a reason + returns Ok) when the composed
//! wasm or the GGUF model aren't both present.

use std::path::PathBuf;

use wasmtime::component::{Component, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

const COMPOSED_PATH: &str = "../../dist/vela2-decoder-llama-cpp.composed.wasm";
const LLM_GGUF_ENV: &str = "VELA2_LLM_GGUF";

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        // The composed artifact's world: decoder-component +
        // llama-cpp-llm-runtime, imports host:llama-runtime +
        // tokenizer-source, exports vela2-decide.
        inline: "
            package local:vela2-decoder-composed-llama-cpp;
            world w {
                import host:llama-runtime/runtime@0.1.0;
                import tegmentum:tokenizer/tokenizer-source@0.1.0;
                export tegmentum:ai/vela2-decide;
            }
        ",
        with: {
            "tegmentum:tokenizer/tokenizer-source@0.1.0.tokenizer-handle":
                super::NullTokenizer,
        },
        imports: { default: trappable },
    });
}

use bindings::W;
use bindings::exports::tegmentum::ai::vela2_decide::{Vela2Label, Vela2State};

pub struct NullTokenizer {}

pub struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    llama_table: ResourceTable,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

use bindings::tegmentum::tokenizer::tokenizer_source as tok_host;

impl tok_host::Host for HostState {}

impl tok_host::HostTokenizerHandle for HostState {
    fn from_json(&mut self, _json: String)
        -> wasmtime::Result<Result<Resource<NullTokenizer>, tok_host::TokenizerError>>
    { Ok(Ok(self.table.push(NullTokenizer {})?)) }
    fn from_bytes(&mut self, _bytes: Vec<u8>)
        -> wasmtime::Result<Result<Resource<NullTokenizer>, tok_host::TokenizerError>>
    { Ok(Ok(self.table.push(NullTokenizer {})?)) }
    fn get_capabilities(&mut self, _h: Resource<NullTokenizer>) -> wasmtime::Result<tok_host::Capabilities> {
        Ok(tok_host::Capabilities {
            model_type: "null".into(), variant_id: "null".into(),
            version: "0.0.0".into(), vocab_size: 0,
            has_byte_fallback: false, has_special_tokens: false,
        })
    }
    fn encode(&mut self, _h: Resource<NullTokenizer>, _text: String)
        -> wasmtime::Result<Result<tok_host::Encoding, tok_host::TokenizerError>>
    {
        Ok(Ok(tok_host::Encoding {
            ids: vec![], offsets: vec![],
            special_mask: vec![], type_ids: vec![], attention_mask: vec![],
        }))
    }
    fn decode(&mut self, _h: Resource<NullTokenizer>, _ids: Vec<u32>)
        -> wasmtime::Result<Result<String, tok_host::TokenizerError>>
    { Ok(Ok(String::new())) }
    fn count(&mut self, _h: Resource<NullTokenizer>, _text: String)
        -> wasmtime::Result<Result<u32, tok_host::TokenizerError>>
    { Ok(Ok(0)) }
    fn drop(&mut self, h: Resource<NullTokenizer>) -> wasmtime::Result<()> {
        self.table.delete(h)?; Ok(())
    }
}

fn composed_path() -> Option<PathBuf> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let p = PathBuf::from(manifest).join(COMPOSED_PATH);
    if p.exists() { Some(p) } else { None }
}

fn gguf_path() -> Option<PathBuf> {
    let raw = std::env::var(LLM_GGUF_ENV).ok()?;
    let p = if let Some(stripped) = raw.strip_prefix("~/") {
        let home = std::env::var("HOME").ok()?;
        PathBuf::from(home).join(stripped)
    } else {
        PathBuf::from(raw)
    };
    if p.exists() { Some(p) } else { None }
}

struct LinkerDataT;
impl wasmtime::component::HasData for LinkerDataT {
    type Data<'a> = &'a mut HostState;
}

fn instantiate() -> Option<(Store<HostState>, W)> {
    let composed = composed_path()?;
    let gguf = gguf_path()?;
    // Stage the gguf at /models/llm/model.gguf inside the guest's
    // WASI preopen so the llama-cpp-llm-runtime-component finds
    // it at the default `MODEL_PATH`.
    let stage = std::path::Path::new("/tmp/vela2-decoder-llm-stage");
    std::fs::create_dir_all(stage.join("llm")).ok()?;
    let dest = stage.join("llm/model.gguf");
    if !dest.exists() {
        // Symlink if source and dest are on same fs; fall back to copy.
        if std::os::unix::fs::symlink(&gguf, &dest).is_err() {
            std::fs::copy(&gguf, &dest).ok()?;
        }
    }

    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    let engine = Engine::new(&cfg).expect("engine");
    let component = Component::from_file(&engine, &composed).expect("component load");

    let mut builder = WasiCtxBuilder::new();
    builder.inherit_stdio()
        .preopened_dir(stage, "/models", FsPerms::ReadOnly)
        .expect("preopen /models");
    let wasi = builder.build();
    let state = HostState {
        wasi, table: ResourceTable::new(), llama_table: ResourceTable::new(),
    };
    let mut store = Store::new(&engine, state);
    store.set_hostcall_fuel(1 * 1024 * 1024 * 1024);  // 1 GiB for small GGUFs
    let mut linker = Linker::<HostState>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).expect("wasi");
    {
        // Session-2A ADR-0029 migration: `add_llama_runtime_to_linker`
        // retired; install `LlamaRuntimeHost` via the Slice-2A bridge.
        let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
            std::sync::Arc::new(cognition_llama_runtime_host::LlamaRuntimeHost::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            &engine,
            &mut linker,
            &component,
            cognition_llama_runtime_host::INTERFACE_NAME,
            handler,
        )
        .expect("llama-runtime satisfier via bridge");
    }
    bindings::tegmentum::tokenizer::tokenizer_source::add_to_linker::<_, LinkerDataT>(
        &mut linker, |s| s).expect("tokenizer null");
    let b = W::instantiate(&mut store, &component, &linker)
        .expect("instantiate");
    Some((store, b))
}

fn label(k: &str) -> Vela2Label {
    Vela2Label { key: k.into(), description: String::new() }
}

#[test]
fn decoder_component_runs_through_composed_llama_cpp_pipeline() {
    let Some((mut store, b)) = instantiate() else {
        eprintln!("skip: composed decoder wasm or GGUF model missing \
                   (set VELA2_LLM_GGUF to a local GGUF file)");
        return;
    };
    let state = Vela2State {
        request: Some("What's the derivative of sin(x) with respect to x?".into()),
        context: None, answer: None,
    };
    let labels = vec![label("health"), label("math"), label("other")];
    // The llama.cpp generation returns raw text; the decoder-
    // component's `parse_choice` matches against the label set.
    // Small GGUFs may not produce the semantically correct label,
    // but the pipeline executes end-to-end — load → session →
    // generate → stream events → parse — against real weights.
    let r = b.tegmentum_ai_vela2_decide()
        .call_choice(&mut store, &state,
            "Which subject area is this request about?",
            "request", &labels, None);
    // Three allowed outcomes, all proving the pipeline executed
    // end-to-end against real weights:
    //
    //   1. Ok(Ok(_))    — llama.cpp generated text, parser matched a label.
    //   2. Ok(Err(parser)) — llama.cpp generated text but it didn't
    //      contain any label (small GGUF, chatty output).
    //   3. Ok(Err(engine)) — llama.cpp attempted generation but ran
    //      into a decode / KV-cache limit (small GGUF context).
    //
    // Any of these three proves the WIT pipeline reached llama.cpp
    // with real weights.  What we reject is `wasmtime trap` or an
    // "inference-failed: llm-engine satisfier not wired" message —
    // those would indicate the composition didn't execute.
    match r {
        Ok(Ok(result)) => {
            eprintln!("decoder-component via composed+llama.cpp picked: {:?}", result.choice);
            assert!(labels.iter().any(|l| l.key == result.choice),
                "decoder returned {:?}, which isn't one of the supplied labels", result);
        }
        Ok(Err(e)) => {
            eprintln!("decoder-component via composed+llama.cpp errored: {:?}", e);
            let msg = format!("{:?}", e);
            // Reject the "composition didn't execute" error path.
            assert!(!msg.contains("not wired"),
                "composition didn't execute: {}", msg);
            // Accept any error that traces to real llama.cpp
            // activity: load failed, decode failed, parser didn't
            // match.  All prove the pipeline reached llama.cpp.
            assert!(
                msg.contains("did not match any label")
                    || msg.contains("decoder response")
                    || msg.contains("Decode Error")
                    || msg.contains("llm-engine generate")
                    || msg.contains("llm-engine load"),
                "unexpected error path: {}", msg);
        }
        Err(trap) => panic!("wasmtime trap (composition broken): {:?}", trap),
    }
}
