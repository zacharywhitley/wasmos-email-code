//! Slice-5d integration test — the full guest → host session
//! path against a real GGUF, bridged through the ADR-0029
//! abstraction handler.
//!
//! Composes the three pieces slice 5d ships:
//!
//!   1. `dist/text-generation.llama.wasm` — the guest wasi-p2
//!      component built via
//!      `scripts/build-text-generation-component-llama.sh`.
//!   2. `cognition_llama_runtime_host::LlamaRuntimeHost` — the
//!      ADR-0029 handler for `host:llama-runtime/runtime@0.1.0`,
//!      wired onto a raw-wasmtime `Linker` via
//!      `wasmos_runtime_select::sync_bridge_resource::install_host_call`
//!      (Slice 2A migration path).
//!   3. `wasmtime_wasi` — satisfies the guest's wasi:filesystem
//!      preopen for reading the GGUF at `/models/llm/model.gguf`.
//!
//! # Skip semantics
//!
//! The test skips (returns Ok cleanly) when either:
//!
//!   * `COGNITION_GGML_TEST_MODEL` env var isn't set — the
//!     workspace doesn't ship real GGUF weights.
//!   * `dist/text-generation.llama.wasm` isn't on disk — the
//!     caller hasn't run
//!     `scripts/build-text-generation-component-llama.sh` yet.
//!
//! Both skips print a stderr line so `cargo test -- --nocapture`
//! surfaces the reason. This matches how
//! `cognition-ggml-adapter/tests/llama_cpp_load.rs` gates its
//! real-model tests.
//!
//! # What the test asserts (when it runs)
//!
//! * Guest instantiates cleanly against the composed linker
//!   (host:llama-runtime + wasi:*).
//! * A call to
//!   `tegmentum:ai/text-generation.generate("The capital of
//!    France is ", ...)` returns a non-empty `list<event>`.
//! * The stream contains at least one `token(String)` event
//!   with non-empty text.
//! * The stream terminates with exactly one terminal event
//!   (`done` or `error`).
//! * No panics inside the wasmtime store — the whole
//!   invocation returns cleanly.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use wasmtime::component::{Component, Linker, ResourceTable, Val};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use cognition_llama_runtime_host::{LlamaRuntimeHost, INTERFACE_NAME};
use wasmos_runtime_api::SyncHostCall;
use wasmos_runtime_select::sync_bridge_resource;

/// Skip-reason marker so the test body reads linearly.
enum Fixtures {
    Ready {
        composed_wasm: Vec<u8>,
        model_dir: PathBuf,
        model_file_name: String,
    },
    Skip(String),
}

fn resolve_fixtures() -> Fixtures {
    let Some(model_path) = std::env::var_os("COGNITION_GGML_TEST_MODEL")
        .map(PathBuf::from)
    else {
        return Fixtures::Skip(
            "COGNITION_GGML_TEST_MODEL unset — set it to a GGUF path to run".into(),
        );
    };

    let composed_path = workspace_root().join("dist/text-generation.llama.wasm");
    if !composed_path.is_file() {
        return Fixtures::Skip(format!(
            "{} missing — run scripts/build-text-generation-component-llama.sh",
            composed_path.display()
        ));
    }

    let composed_wasm = match fs::read(&composed_path) {
        Ok(b) => b,
        Err(e) => {
            return Fixtures::Skip(format!(
                "failed to read {}: {e}",
                composed_path.display()
            ));
        }
    };

    if !model_path.is_file() {
        return Fixtures::Skip(format!(
            "COGNITION_GGML_TEST_MODEL={} does not exist on disk",
            model_path.display()
        ));
    }

    let model_dir = model_path
        .parent()
        .expect("model path has a parent")
        .to_path_buf();
    let model_file_name = model_path
        .file_name()
        .and_then(|n| n.to_str())
        .expect("model file has a valid filename")
        .to_string();

    Fixtures::Ready {
        composed_wasm,
        model_dir,
        model_file_name,
    }
}

/// Path to the cognition repo root. Test lives at
/// `crates/cognition-llama-runtime-host/tests/end_to_end.rs`;
/// climb three parents (`tests/` → crate → `crates/` → root).
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("CARGO_MANIFEST_DIR resolves to a nested crate")
        .to_path_buf()
}

/// Store state carries the wasi ctx (for the guest's wasi:cli +
/// wasi:filesystem imports) and a wasmtime `ResourceTable` the
/// wasi plumbing hangs off of. `host:llama-runtime` session
/// resources are OWNED by the `LlamaRuntimeHost` handler in its
/// own side-table — not on `HostState` — now that the crate is on
/// the ADR-0029 abstraction.
struct HostState {
    wasi: WasiCtx,
    wasi_table: ResourceTable,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.wasi_table,
        }
    }
}

#[test]
fn text_generation_llama_end_to_end() -> wasmtime::Result<()> {
    let (composed_wasm, model_dir, model_file_name) = match resolve_fixtures() {
        Fixtures::Ready {
            composed_wasm,
            model_dir,
            model_file_name,
        } => (composed_wasm, model_dir, model_file_name),
        Fixtures::Skip(reason) => {
            eprintln!("SKIP text_generation_llama_end_to_end: {reason}");
            return Ok(());
        }
    };

    // 1. Wasmtime engine — default config is fine; the guest is
    //    a plain wasi-p2 component with no wasm-eh / gc / etc.
    let engine = Engine::new(Config::new().wasm_component_model(true))?;

    // 2. Component parsed from the built .wasm bytes.
    let component = Component::from_binary(&engine, &composed_wasm)?;

    // 3. Linker wiring. wasmtime-wasi covers wasi:cli +
    //    wasi:filesystem + wasi:clocks + wasi:io. Then we plug
    //    host:llama-runtime via the ADR-0029 bridge: wrap the
    //    `LlamaRuntimeHost` abstraction handler in an
    //    `Arc<dyn SyncHostCall>` and install it onto this raw
    //    wasmtime Linker. The bridge reads the component's imports
    //    to discover the method / resource shapes and registers
    //    the right wasmtime closures. See `wasmos-artifact-service-
    //    host`'s module doc for the pattern.
    let mut linker = Linker::<HostState>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    let handler: Arc<dyn SyncHostCall> = Arc::new(LlamaRuntimeHost::new());
    sync_bridge_resource::install_host_call::<HostState>(
        &engine,
        &mut linker,
        &component,
        INTERFACE_NAME,
        handler,
    )
    .expect("sync_bridge_resource::install_host_call for host:llama-runtime");

    // 4. Wasi ctx — mount the model directory at /models/llm so
    //    the guest's default MODEL_PATH resolves. The guest's
    //    src/lib.rs defaults to /models/llm/model.gguf; we make
    //    that reachable by preopening the model's parent dir
    //    at /models/llm and either renaming or overriding the
    //    filename via MODEL_PATH env.
    let mut wasi_builder = WasiCtxBuilder::new();
    // Preopen ReadWrite — wasi-sdk-33/34's mmap emulation requires
    // write access to the preopen for mmap/mprotect to succeed on
    // the mapped region. Under ReadOnly the mmap call fails and
    // llama.cpp's fallback path populates tensors incompletely,
    // causing llama_decode to reject the batch with rc=-1.
    // Pattern mirrors text-generation-runner's host state.
    wasi_builder
        .preopened_dir(&model_dir, "/models/llm", FsPerms::ReadWrite)?
        .inherit_stderr()
        .inherit_stdout()
        .env("MODEL_PATH", format!("/models/llm/{model_file_name}"));
    let wasi = wasi_builder.build();

    let state = HostState {
        wasi,
        wasi_table: ResourceTable::new(),
    };
    let mut store = Store::new(&engine, state);
    // Bump hostcall-fuel to cover the GGUF-bytes copy across
    // wasi:filesystem — a 150 MB SmolLM2 Q8_0 model vastly
    // exceeds wasmtime's 128 MiB default. See memory
    // [[wasmtime_hostcall_fuel_default]].
    let _ = store.set_hostcall_fuel(usize::MAX);

    // 5. Instantiate. Sync linker → sync instantiate.
    let instance = linker.instantiate(&mut store, &component)?;

    // 6. Look up tegmentum:ai/text-generation.generate via
    //    dynamic component::Val — no bindgen dep for the test.
    let iface_idx = instance
        .get_export_index(&mut store, None, "tegmentum:ai/text-generation")
        .expect("component exports tegmentum:ai/text-generation");
    let generate_idx = instance
        .get_export_index(&mut store, Some(&iface_idx), "generate")
        .expect("interface exports generate");
    let generate_fn = instance
        .get_func(&mut store, generate_idx)
        .expect("generate export is a func");

    // 7. Build the sampling-options record + prompt args.
    //    sampling-options fields (per the WIT) in declaration
    //    order: max-tokens, temperature, top-p, top-k, seed,
    //    stop-sequences. Empty options → all None (including the
    //    stop-sequences field, which is `option<list<string>>` in
    //    the current WIT — the pre-close test had it as a bare
    //    `list<string>` which no longer matches). Cap max-tokens
    //    at 8 to keep the test fast.
    let options = Val::Record(vec![
        ("max-tokens".into(), Val::Option(Some(Box::new(Val::U32(8))))),
        ("temperature".into(), Val::Option(None)),
        ("top-p".into(), Val::Option(None)),
        ("top-k".into(), Val::Option(None)),
        ("seed".into(), Val::Option(None)),
        ("stop-sequences".into(), Val::Option(None)),
    ]);
    let args = vec![
        Val::String("The capital of France is ".into()),
        options,
    ];

    // 8. Invoke. generate returns `list<event>` — one Val out.
    let mut results = vec![Val::Bool(false)];
    generate_fn.call(&mut store, &args, &mut results)?;

    // 9. Assert the stream shape.
    let events = match &results[0] {
        Val::List(items) => items,
        other => panic!("expected list<event>, got {other:?}"),
    };
    assert!(!events.is_empty(), "generate produced no events");

    let mut token_count = 0usize;
    let mut token_text_joined = String::new();
    let mut terminal_seen = None;
    for ev in events {
        match ev {
            Val::Variant(name, Some(inner)) if name == "token" => match inner.as_ref() {
                Val::String(s) => {
                    assert!(!s.is_empty(), "token event carried empty string");
                    token_count += 1;
                    token_text_joined.push_str(s);
                }
                other => panic!("token payload not a string: {other:?}"),
            },
            Val::Variant(name, Some(inner)) if name == "done" => {
                assert!(terminal_seen.is_none(), "multiple terminal events");
                let stop_reason = match inner.as_ref() {
                    Val::Enum(r) => r.clone(),
                    other => panic!("done payload not an enum: {other:?}"),
                };
                terminal_seen = Some(("done", stop_reason));
            }
            Val::Variant(name, Some(inner)) if name == "error" => {
                assert!(terminal_seen.is_none(), "multiple terminal events");
                let msg = match inner.as_ref() {
                    Val::String(s) => s.clone(),
                    other => format!("{other:?}"),
                };
                terminal_seen = Some(("error", msg));
            }
            other => panic!("unexpected event variant: {other:?}"),
        }
    }

    let (terminal_kind, terminal_payload) =
        terminal_seen.expect("stream missing terminal event");
    assert_eq!(
        terminal_kind, "done",
        "generate terminated with error: {terminal_payload}"
    );
    assert!(
        token_count > 0,
        "expected at least one token event, got 0 (terminal={terminal_payload})"
    );
    assert!(
        token_count <= 8,
        "max-tokens=8 must cap the stream, saw {token_count}"
    );

    eprintln!(
        "text_generation_llama_end_to_end: {token_count} tokens ({} chars) → \
         terminated with done({terminal_payload})",
        token_text_joined.len()
    );
    Ok(())
}
