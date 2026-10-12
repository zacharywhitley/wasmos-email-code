//! Wasmtime host state + linker wiring for the
//! text-generation-composed guest.
//!
//! Structural mini-sibling of
//! `crates/piper-tts-composed-host/src/host/mod.rs`: same
//! wasmos-runtime driver, same wasmtime backend pin.  Much
//! smaller because the composed guest only imports `wasi:*`
//! (no `host:onnx-runtime`, no `host:artifact-service`, no
//! `tegmentum:ai/cancel`) — we only need wasmos's full linker
//! surface plus wasi:preview2.
//!
//! Bindgen target: `world text-generation-composed` in
//! `wit/world.wit` — exports `tegmentum:ai/text-generation`,
//! nothing else.

use std::sync::Arc;

use std::path::Path;

use anyhow::Result;
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "text-generation-composed",
        imports: { default: trappable },
        exports: { default: async },
    });
}

pub use bindings::exports;
pub use bindings::TextGenerationComposed;

/// Type alias for the app-facing SamplingOptions the composed
/// guest's `generate` method accepts.  Re-exported so callers
/// (cognition-openai-server, etc.) don't have to spell the
/// nested bindgen path.
pub use exports::tegmentum::ai::text_generation::{Event, SamplingOptions, StopReason};

/// Multi-turn variant re-exports.  Types mirror the single-turn
/// surface's shapes verbatim; callers of
/// [`ComposedGuestHost::generate_chat`] see `Vec<Event>` (with
/// `StopReason` inside) because the host converts on the way
/// back.  The two type families are duplicated at the WIT level
/// so a component exporting both surfaces stays clean under the
/// component-model type system.
pub use exports::tegmentum::ai_chat::text_generation_chat::{
    ChatEvent, ChatMessage, ChatRole, ChatSamplingOptions, ChatStopReason, ChatToolCall,
};

/// Store-attached state.  Wraps `wasmos_runtime::HostState`,
/// which owns the WasiCtx + wasmos-side resource tables.  The
/// wasi_table field is kept private inside wasmos; we delegate
/// the `WasiView` impl to it below.
pub struct HostState {
    /// Wasmos's own state.  Owns the `WasiCtx` (populated via
    /// [`HostState::from_wasi`]) and every wasmos-registered
    /// resource table.
    pub wasmos: wasmos_runtime::HostState,
    /// Empty resource table.  Kept even though the composed
    /// guest doesn't declare any host resource imports, so the
    /// linker + Store shape matches the piper sibling and a
    /// future extension (e.g. wiring `host:llama-runtime`) can
    /// hang tables here without changing the signature.
    pub extra_table: ResourceTable,
    /// wasi:http state.  Populated for every composed guest;
    /// only the `openai-remote-llm-runtime-component`-backed
    /// composed guest actually invokes the surface (imports
    /// `wasi:http/{types, outgoing-handler}` and calls
    /// `outgoing-handler.handle` to POST to OpenAI-compat
    /// endpoints).  The other satisfiers ignore it.
    pub http: wasmtime_wasi_http::WasiHttpCtx,
}

impl HostState {
    /// Build a HostState with inherited stdio + env and no
    /// preopens (the mock satisfier doesn't need any).  Real
    /// backend satisfiers that load model files from disk
    /// wire a `WasiCtxBuilder::preopened_dir(...)` before
    /// handing the resulting `WasiCtx` to [`Self::from_wasi`].
    pub fn new_no_preopens() -> Self {
        Self::new_no_preopens_with_env(&[])
    }

    /// Variant that also seeds additional env vars on the
    /// guest's WasiCtx.  `inherit_env` is applied first, then
    /// each `(name, value)` pair overrides any inherited
    /// same-named var.  Callers use this to configure
    /// composed guests (e.g. the openai-remote satisfier's
    /// `OPENAI_API_BASE`) without touching process env.
    pub fn new_no_preopens_with_env(env: &[(String, String)]) -> Self {
        let mut builder = WasiCtxBuilder::new();
        builder.inherit_stdio().inherit_env();
        for (k, v) in env {
            builder.env(k, v);
        }
        let wasi_ctx = builder.build();
        Self::from_wasi(wasi_ctx)
    }

    /// Escape hatch for callers that need to construct their
    /// own [`WasiCtx`] — e.g. wire a preopen for a model dir.
    pub fn from_wasi(wasi_ctx: WasiCtx) -> Self {
        let wasmos = wasmos_runtime::HostState::with_wasi(wasi_ctx);
        Self {
            wasmos,
            extra_table: ResourceTable::new(),
            http: wasmtime_wasi_http::WasiHttpCtx::new(),
        }
    }

    /// Build a HostState for the llama-cpp composed guest.
    /// Preopens `model_dir` on the guest as `/models/llm` so
    /// `llama-cpp-llm-runtime-component` (default
    /// `MODEL_PATH = /models/llm/model.gguf`) can read the
    /// GGUF file via wasi:filesystem.  Inherits stdio + env
    /// from the host.
    ///
    /// The `MODEL_PATH` env var can still override the fixed
    /// path per-invocation — a call site setting
    /// `WasiCtxBuilder::env("MODEL_PATH", "/models/llm/foo.gguf")`
    /// re-points the guest without touching the preopen mount.
    pub fn new_with_llama_model_dir(model_dir: &Path) -> Result<Self> {
        Self::new_with_llama_model_dir_and_env(model_dir, &[])
    }

    /// Variant of [`Self::new_with_llama_model_dir`] that also
    /// seeds additional env vars on the guest's WasiCtx.
    /// Same env semantics as
    /// [`Self::new_no_preopens_with_env`].
    pub fn new_with_llama_model_dir_and_env(
        model_dir: &Path,
        env: &[(String, String)],
    ) -> Result<Self> {
        let mut builder = WasiCtxBuilder::new();
        builder.inherit_stdio().inherit_env();
        for (k, v) in env {
            builder.env(k, v);
        }
        // Preopen ReadWrite even though llama.cpp only READS
        // the GGUF: wasi-sdk-33/34's mmap emulation requires
        // write access to the preopen for mmap/mprotect to
        // succeed on the mapped region.  Under ReadOnly the
        // mmap call fails and llama.cpp's fallback path
        // populates tensors incompletely, causing
        // llama_decode to reject the batch with rc=-1.
        // (Direct-artifact harness works because it preopens
        // its staging dir as ReadWrite.)
        builder
            .preopened_dir(model_dir, "/models/llm", FsPerms::ReadWrite)
            .map_err(|e| anyhow::anyhow!("preopen {}: {e}", model_dir.display()))?;
        let wasi_ctx = builder.build();
        Ok(Self::from_wasi(wasi_ctx))
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        // Delegate to wasmos's WasiView — the WasiCtx +
        // private wasi_table live on `self.wasmos`.
        self.wasmos.ctx()
    }
}

impl wasmtime_wasi_http::WasiHttpView for HostState {
    fn http(&mut self) -> wasmtime_wasi_http::WasiHttpCtxView<'_> {
        // wasi:http shares wasmos's resource table so http
        // resources (outgoing-request, incoming-response, …)
        // land in the same handle space as the WASI ones.
        // Pattern mirrors `crates/wasi-nn-native-host/src/native.rs`.
        wasmtime_wasi_http::WasiHttpCtxView {
            hooks: wasmtime_wasi_http::default_hooks(),
            table: self.wasmos.ctx().table,
            ctx: &mut self.http,
        }
    }
}

/// Wire wasmos's full linker surface + wasi:preview2 onto
/// `linker`.  The composed guest today imports only
/// `wasi:cli/*`, `wasi:io/*`, `wasi:clocks/wall-clock`, and
/// `wasi:filesystem/*` — every one of those is covered by
/// `wasmtime_wasi::p2::add_to_linker_async`.  Wiring
/// `add_all_to_linker` too costs nothing (unused-import
/// registrations are free) and keeps the setup uniform with
/// the piper/detect/embed/inflect siblings for the day the
/// composed guest grows a `host:*` import.
pub fn add_to_linker_composed(
    engine: &Engine,
    component: &Component,
    linker: &mut Linker<HostState>,
) -> Result<()> {
    wasmos_runtime::add_all_to_linker(linker, |s: &mut HostState| &mut s.wasmos)?;
    wasmtime_wasi::p2::add_to_linker_async::<HostState>(linker)?;
    // wasi:http — needed by the openai-remote satisfier (which
    // POSTs to a chat-completions endpoint via
    // `outgoing-handler.handle`); no-op imports on the mock /
    // scripted / llama-cpp composed guests that don't touch
    // wasi:http.  Registration cost is negligible; unused
    // linker entries don't affect instantiation.
    wasmtime_wasi_http::p2::add_only_http_to_linker_async(linker)?;
    // host:llama-runtime via the ADR-0029 bridge: install the
    // `LlamaRuntimeHost` abstraction handler onto this raw-
    // wasmtime Linker via `wasmos_runtime_select::sync_bridge_
    // resource::install_host_call`. Migrated 2026-10-11 as Slice
    // 2A of the cognition ADR-0029 arc; the previous
    // `add_llama_runtime_to_linker(linker, getter)` call retired
    // along with the host crate's raw wasmtime dep.
    #[cfg(feature = "llama-runtime")]
    {
        let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
            std::sync::Arc::new(cognition_llama_runtime_host::LlamaRuntimeHost::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            engine,
            linker,
            component,
            cognition_llama_runtime_host::INTERFACE_NAME,
            handler,
        )
        .map_err(|e| anyhow::anyhow!("install host:llama-runtime: {e}"))?;
    }
    // ggml-webgpu-consumer's backend/register import — a
    // sibling satisfier that needs the imported
    // `cognition:ggml-webgpu-consumer/backend@0.1.0#register:
    // func() -> bool` on the linker.  In native mode we
    // return true unconditionally: ggml uses its CPU backend,
    // the WebGPU backend the shim would activate is
    // browser-scope.  Composed guests that don't include the
    // ggml-webgpu-consumer (mock, scripted, openai-remote,
    // llama-cpp) don't reference this instance so the entry
    // is a no-op for them.
    {
        let mut backend = linker
            .instance("cognition:ggml-webgpu-consumer/backend@0.1.0")
            .map_err(|e| anyhow::anyhow!("linker.instance backend: {e}"))?;
        backend
            .func_wrap(
                "register",
                |_: wasmtime::StoreContextMut<'_, HostState>, (): ()| Ok((true,)),
            )
            .map_err(|e| anyhow::anyhow!("func_wrap register: {e}"))?;
    }
    Ok(())
}

/// A hosted text-generation composed guest.  Owns an
/// `Engine` + compiled `Component` + a shared `Linker` so
/// every `generate()` call reuses the pre-resolved import
/// set — only the `Store` + `Instance` are fresh per call.
///
/// Cheap to clone via [`Arc`] — internal state is thread-
/// safe.  The `wasmtime::Engine` is designed for shared use
/// across threads; the compiled `Component` and `Linker` are
/// wrapped in `Arc` so consumer crates (cognition-openai-
/// server, integration tests, benches) can hold a single
/// host and dispatch concurrent `generate()` calls without
/// re-compiling.
#[derive(Clone)]
pub struct ComposedGuestHost {
    inner: Arc<ComposedGuestHostInner>,
}

struct ComposedGuestHostInner {
    engine: Engine,
    component: Component,
    linker: Linker<HostState>,
    /// Optional GGUF model directory to preopen at
    /// `/models/llm` on every `generate()` call's fresh
    /// WasiCtx.  Set via [`ComposedGuestHost::new_with_model_dir`];
    /// used by the llama-cpp composed guest to read its
    /// GGUF file.  When `None`, `generate()` builds the
    /// WasiCtx with no preopens (mock + scripted composed
    /// guests don't need any).
    model_dir: Option<std::path::PathBuf>,
    /// Env vars to set on the guest's WasiCtx alongside the
    /// inherited process env.  Used by the openai-remote
    /// composed guest to pin `OPENAI_API_BASE` /
    /// `OPENAI_API_KEY` / `OPENAI_MODEL` without polluting
    /// the process's env — set via
    /// [`ComposedGuestHost::with_env`].  Applied AFTER
    /// `inherit_env` so explicit values here win over any
    /// same-named process env var.
    extra_env: Vec<(String, String)>,
}

impl ComposedGuestHost {
    /// Build a host that runs the composed component in
    /// `composed_wasm`.  Compiles the component + resolves
    /// the linker's import graph once; subsequent
    /// `generate()` calls only instantiate + invoke.
    pub fn new(composed_wasm: &[u8]) -> Result<Self> {
        Self::new_impl(composed_wasm, None, Vec::new())
    }

    /// Sibling to [`Self::new`] that also preopens
    /// `model_dir` at `/models/llm` on every `generate()`
    /// call's fresh WasiCtx.  Use this when hosting the
    /// llama-cpp composed guest (which reads a GGUF file
    /// from that preopen).
    pub fn new_with_model_dir(
        composed_wasm: &[u8],
        model_dir: std::path::PathBuf,
    ) -> Result<Self> {
        Self::new_impl(composed_wasm, Some(model_dir), Vec::new())
    }

    /// Return a new host that also sets `env` on every
    /// `generate()` call's WasiCtx.  Chainable so a caller
    /// can build a host with a specific `OPENAI_API_BASE` /
    /// `OPENAI_API_KEY` without touching process env vars:
    ///
    /// ```ignore
    /// let host = ComposedGuestHost::new(&bytes)?
    ///     .with_env(vec![
    ///         ("OPENAI_API_BASE".into(), "http://127.0.0.1:8123".into()),
    ///         ("OPENAI_API_KEY".into(), "sk-test".into()),
    ///     ]);
    /// ```
    ///
    /// Values in `env` win over any same-named process env
    /// var (`inherit_env` is applied first, then this).
    pub fn with_env(self, env: Vec<(String, String)>) -> Self {
        let inner = &self.inner;
        Self {
            inner: Arc::new(ComposedGuestHostInner {
                engine: inner.engine.clone(),
                component: inner.component.clone(),
                linker: inner.linker.clone(),
                model_dir: inner.model_dir.clone(),
                extra_env: env,
            }),
        }
    }

    fn new_impl(
        composed_wasm: &[u8],
        model_dir: Option<std::path::PathBuf>,
        extra_env: Vec<(String, String)>,
    ) -> Result<Self> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        let engine =
            Engine::new(&config).map_err(|e| anyhow::anyhow!("wasmtime engine: {e}"))?;

        let component = Component::from_binary(&engine, composed_wasm)
            .map_err(|e| anyhow::anyhow!("Component::from_binary: {e}"))?;

        let mut linker: Linker<HostState> = Linker::new(&engine);
        add_to_linker_composed(&engine, &component, &mut linker)?;

        Ok(Self {
            inner: Arc::new(ComposedGuestHostInner {
                engine,
                component,
                linker,
                model_dir,
                extra_env,
            }),
        })
    }

    /// Invoke `tegmentum:ai/text-generation.generate(prompt,
    /// options)` on a fresh Store.  Returns the drained event
    /// list — mirrors the WIT signature exactly.
    ///
    /// Every call gets its own Store + HostState so the guest
    /// sees no cross-call state on the WASI side.  The Engine
    /// + Component + Linker are shared; only the Instance is
    /// per-call.
    pub async fn generate(
        &self,
        prompt: &str,
        options: &SamplingOptions,
    ) -> Result<Vec<Event>> {
        let state = match &self.inner.model_dir {
            Some(dir) => HostState::new_with_llama_model_dir_and_env(dir, &self.inner.extra_env)?,
            None => HostState::new_no_preopens_with_env(&self.inner.extra_env),
        };
        let mut store = Store::new(&self.inner.engine, state);

        let instance = TextGenerationComposed::instantiate_async(
            &mut store,
            &self.inner.component,
            &self.inner.linker,
        )
        .await
        .map_err(|e| anyhow::anyhow!("instantiate composed component: {e}"))?;

        let events = instance
            .tegmentum_ai_text_generation()
            .call_generate(&mut store, prompt, options)
            .await
            .map_err(|e| anyhow::anyhow!("call generate: {e}"))?;

        Ok(events)
    }

    /// Multi-turn variant of `generate`.  Invokes the
    /// `tegmentum:ai-chat/text-generation-chat.generate-chat`
    /// export, passing the full structured messages list
    /// through to the composed guest — which bridges it onto
    /// `llm-engine.session.generate(list<message>, ...)` on
    /// the satisfier side.
    ///
    /// Accepts the single-turn `SamplingOptions` (internally
    /// converts to `ChatSamplingOptions`) and returns
    /// `Vec<ChatEvent>` so tool-call events surface at the
    /// caller — the single-turn `Event` type from
    /// `text-generation` doesn't carry them.  Callers that
    /// only care about text can pattern-match `ChatEvent::Token`
    /// and ignore the rest.
    ///
    /// Same store-per-call discipline as `generate`.
    pub async fn generate_chat(
        &self,
        messages: &[ChatMessage],
        options: &SamplingOptions,
    ) -> Result<Vec<ChatEvent>> {
        let state = match &self.inner.model_dir {
            Some(dir) => HostState::new_with_llama_model_dir_and_env(dir, &self.inner.extra_env)?,
            None => HostState::new_no_preopens_with_env(&self.inner.extra_env),
        };
        let mut store = Store::new(&self.inner.engine, state);

        let instance = TextGenerationComposed::instantiate_async(
            &mut store,
            &self.inner.component,
            &self.inner.linker,
        )
        .await
        .map_err(|e| anyhow::anyhow!("instantiate composed component: {e}"))?;

        let chat_options = ChatSamplingOptions {
            max_tokens: options.max_tokens,
            temperature: options.temperature,
            top_p: options.top_p,
            top_k: options.top_k,
            seed: options.seed,
            stop_sequences: options.stop_sequences.clone(),
        };

        let chat_events = instance
            .tegmentum_ai_chat_text_generation_chat()
            .call_generate_chat(&mut store, messages, &chat_options)
            .await
            .map_err(|e| anyhow::anyhow!("call generate-chat: {e}"))?;

        Ok(chat_events)
    }

    /// Streaming counterpart of `generate_chat`.  Opens the
    /// composed guest's `stream-generation` resource and
    /// yields events as the underlying satisfier produces
    /// them — the SSE handler side flushes each frame as soon
    /// as it lands rather than waiting for the whole
    /// `list<event>` buffer.
    ///
    /// The returned stream owns the wasmtime `Store` for the
    /// duration of the pull; each `next()` call is a fresh
    /// wasmtime resource-method invocation.  When the guest
    /// yields `None` (or an `Err`), the stream terminates.
    pub async fn generate_chat_stream(
        &self,
        messages: &[ChatMessage],
        options: &SamplingOptions,
    ) -> Result<impl futures_util::Stream<Item = Result<ChatEvent>> + Send + 'static> {
        let state = match &self.inner.model_dir {
            Some(dir) => HostState::new_with_llama_model_dir_and_env(dir, &self.inner.extra_env)?,
            None => HostState::new_no_preopens_with_env(&self.inner.extra_env),
        };
        let mut store = Store::new(&self.inner.engine, state);

        let instance = TextGenerationComposed::instantiate_async(
            &mut store,
            &self.inner.component,
            &self.inner.linker,
        )
        .await
        .map_err(|e| anyhow::anyhow!("instantiate composed component: {e}"))?;

        let chat_options = ChatSamplingOptions {
            max_tokens: options.max_tokens,
            temperature: options.temperature,
            top_p: options.top_p,
            top_k: options.top_k,
            seed: options.seed,
            stop_sequences: options.stop_sequences.clone(),
        };

        let stream_resource = instance
            .tegmentum_ai_chat_text_generation_chat()
            .call_generate_chat_stream(&mut store, messages, &chat_options)
            .await
            .map_err(|e| anyhow::anyhow!("call generate-chat-stream: {e}"))?;

        // Own the resource + store for the duration of the pull.
        // async_stream would be nice but adds a dep; a hand-rolled
        // async stream via `stream::unfold` keeps the dep list
        // tight.
        let state = StreamPullState {
            store,
            resource: stream_resource,
            iface: instance,
            done: false,
        };
        Ok(futures_util::stream::unfold(state, move |mut state| async move {
            if state.done {
                return None;
            }
            let iface = state.iface.tegmentum_ai_chat_text_generation_chat();
            let ops = iface.stream_generation();
            match ops.call_next(&mut state.store, state.resource).await {
                Ok(Some(ev)) => {
                    if matches!(ev, ChatEvent::Done(_) | ChatEvent::Error(_)) {
                        state.done = true;
                    }
                    Some((Ok(ev), state))
                }
                Ok(None) => {
                    // Terminating: `state` is about to be
                    // dropped anyway; no need to flip `done`
                    // when we return None from the unfold.
                    None
                }
                Err(e) => {
                    state.done = true;
                    Some((Err(anyhow::anyhow!("stream-generation.next: {e}")), state))
                }
            }
        }))
    }
}

/// Per-stream state threaded through the async unfold closure.
/// Owns the wasmtime Store, the guest's stream-generation
/// resource handle, and the composed-guest bindgen wrapper so
/// each `next()` call can re-enter the resource-method path.
struct StreamPullState {
    store: Store<HostState>,
    resource: wasmtime::component::ResourceAny,
    iface: TextGenerationComposed,
    done: bool,
}

/// Best-effort lossy conversion from `ChatEvent` down to the
/// single-turn `Event` for callers that only surface text.
/// `ChatEvent::ToolCall` collapses to a text token containing
/// a JSON representation of the call — losing the structured
/// shape but keeping the surface non-empty so downstream
/// text-only clients see SOMETHING happened.  Real tool-call
/// consumers pattern-match `ChatEvent` directly.
pub fn chat_event_to_event(ev: ChatEvent) -> Event {
    match ev {
        ChatEvent::Token(s) => Event::Token(s),
        ChatEvent::ToolCall(tc) => Event::Token(format!(
            "[tool_call: id={} name={} args={}]",
            tc.id, tc.name, tc.arguments_json
        )),
        ChatEvent::Done(r) => Event::Done(match r {
            ChatStopReason::StopToken => StopReason::StopToken,
            ChatStopReason::MaxTokens => StopReason::MaxTokens,
            ChatStopReason::Cancelled => StopReason::Cancelled,
            ChatStopReason::OutOfCache => StopReason::OutOfCache,
        }),
        ChatEvent::Error(s) => Event::Error(s),
    }
}
