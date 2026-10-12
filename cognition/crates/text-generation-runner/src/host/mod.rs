//! ADR-0029 abstraction-side host for the text-generation-composed
//! guest.  Migrated 2026-10-11 from `wasmtime::component::bindgen!`
//! + Engine/Store/Linker + world-level typed accessors onto
//! `wasmos_runtime_select::SelectedSyncRuntime` + Val-based
//! `call_export`.
//!
//! Pre-migration this crate owned:
//!   * `wasmtime::component::bindgen!` on the `text-generation-
//!     composed` world (typed accessors for `tegmentum:ai/text-
//!     generation#generate`, `tegmentum:ai-chat/text-generation-
//!     chat#generate-chat`, and the `stream-generation` resource).
//!   * A `HostState` carrying `wasmos_runtime::HostState` +
//!     `wasmtime_wasi_http::WasiHttpCtx`, with `WasiView` +
//!     `WasiHttpView` impls.
//!   * `add_to_linker_composed` wiring wasmos + wasi:preview2 +
//!     wasi:http + the `cognition:ggml-webgpu-consumer/backend`
//!     register fn + (gated) `host:llama-runtime` via the Slice-2A
//!     bridge.
//!
//! Post-migration the Engine/Store/Linker triad is replaced by
//! `SelectedSyncRuntime` + `ExecutionContext::new().with_wasi(
//! WasiEnvironment).with_host_imports(HostImports)`.
//!   * wasi:http is auto-wired by `WasiEnvironment` (default
//!     `enable_http: true`) — the openai-remote variant's wasi:http
//!     imports resolve the same way the pre-migration
//!     `add_only_http_to_linker_async` call used to supply them.
//!   * `host:llama-runtime` installs on `HostImports` via its
//!     `install_on` abstraction-side wire (same seam
//!     `decision-composed-host` uses).
//!   * `cognition:ggml-webgpu-consumer/backend#register` migrates
//!     from a raw `linker.func_wrap` onto a `#[host_iface(sync)]`
//!     impl + `HostImports::register_sync`.
//!   * Public types (`Event`, `SamplingOptions`, `ChatEvent`,
//!     `ChatMessage`, …) are now plain Rust structs/enums defined
//!     here — mirror the WIT shapes verbatim so consumers that
//!     imported them from `text_generation_runner::host::*` keep
//!     working without edits.
//!   * `ComposedGuestHost`'s public surface preserved verbatim:
//!     `new` / `new_with_model_dir` / `with_env` / `generate` /
//!     `generate_chat` / `generate_chat_stream` — same signatures,
//!     same semantics, same async shape.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Result};

use wasmos_runtime_api::{
    config::OptimizationLevel, host_iface, wasi::{Preopen, WasiEnvironment},
    CompileOptions, CompiledComponent, ComponentSource, ExecutionContext, HostCallContext,
    HostImports, RuntimeConfig, RuntimeResult, Value,
};
use wasmos_runtime_select::{SelectedSyncInstance, SelectedSyncRuntime};

/// Interface name the composed guest imports for the ggml-webgpu
/// consumer's `backend/register` host-call.  Composed guests that
/// don't include the ggml-webgpu consumer (mock / scripted /
/// openai-remote / llama-cpp) don't reference this instance so the
/// registration is a no-op for them — same safety posture the
/// pre-migration `linker.instance(...).func_wrap(...)` call had.
const BACKEND_IFACE: &str = "cognition:ggml-webgpu-consumer/backend@0.1.0";

/// Export method names on the composed guest.  Each is the full
/// `interface#method` string the Val-based `call_export` dispatches
/// on — mirrors the web runtime-guest's spelling (see
/// `web/src/runtime/generated/generate-via-*.runtime-guest.mjs`).
const EXPORT_GENERATE: &str = "tegmentum:ai/text-generation#generate";
const EXPORT_GENERATE_CHAT: &str =
    "tegmentum:ai-chat/text-generation-chat#generate-chat";
const EXPORT_GENERATE_CHAT_STREAM: &str =
    "tegmentum:ai-chat/text-generation-chat#generate-chat-stream";
const EXPORT_STREAM_NEXT: &str =
    "tegmentum:ai-chat/text-generation-chat#[method]stream-generation.next";

// ── Public WIT-mirror types ────────────────────────────────────

/// Mirror of `tegmentum:ai/text-generation.stop-reason` (enum).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    StopToken,
    MaxTokens,
    Cancelled,
    OutOfCache,
}

/// Mirror of `tegmentum:ai/text-generation.event`.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Token(String),
    Done(StopReason),
    Error(String),
}

/// Mirror of `tegmentum:ai/text-generation.sampling-options`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SamplingOptions {
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub seed: Option<u64>,
    pub stop_sequences: Option<Vec<String>>,
}

/// Mirror of `tegmentum:ai-chat/text-generation-chat.chat-role`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

/// Mirror of
/// `tegmentum:ai-chat/text-generation-chat.chat-stop-reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatStopReason {
    StopToken,
    MaxTokens,
    Cancelled,
    OutOfCache,
}

/// Mirror of `tegmentum:ai-chat/text-generation-chat.chat-tool-call`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatToolCall {
    pub id: String,
    pub name: String,
    pub arguments_json: String,
}

/// Mirror of `tegmentum:ai-chat/text-generation-chat.chat-event`.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatEvent {
    Token(String),
    ToolCall(ChatToolCall),
    Done(ChatStopReason),
    Error(String),
}

/// Mirror of `tegmentum:ai-chat/text-generation-chat.chat-message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
}

/// Mirror of
/// `tegmentum:ai-chat/text-generation-chat.chat-sampling-options`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatSamplingOptions {
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub seed: Option<u64>,
    pub stop_sequences: Option<Vec<String>>,
}

// ── Host-call satisfiers ──────────────────────────────────────

/// Native-side stub for `cognition:ggml-webgpu-consumer/backend@
/// 0.1.0#register`.  Native runs use ggml's CPU backend so register
/// is a no-op success; the WebGPU backend the shim would activate is
/// browser-scope.  Composed guests that don't include the
/// ggml-webgpu-consumer (mock / scripted / openai-remote /
/// llama-cpp) don't reference this instance so the entry is a no-op
/// for them.
struct BackendRegisterHost;

#[host_iface(sync)]
impl BackendRegisterHost {
    fn register(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<bool> {
        Ok(true)
    }
}

// ── Val constructors ──────────────────────────────────────────

fn val_option<T, F: FnOnce(T) -> Value>(opt: Option<T>, map: F) -> Value {
    match opt {
        None => Value::Option(None),
        Some(x) => Value::Option(Some(Box::new(map(x)))),
    }
}

fn val_sampling_options(options: &SamplingOptions) -> Value {
    Value::Record(vec![
        (
            "max-tokens".into(),
            val_option(options.max_tokens, Value::U32),
        ),
        (
            "temperature".into(),
            val_option(options.temperature, Value::F32),
        ),
        ("top-p".into(), val_option(options.top_p, Value::F32)),
        ("top-k".into(), val_option(options.top_k, Value::U32)),
        ("seed".into(), val_option(options.seed, Value::U64)),
        (
            "stop-sequences".into(),
            val_option(options.stop_sequences.clone(), |v| {
                Value::List(v.into_iter().map(Value::String).collect())
            }),
        ),
    ])
}

fn val_chat_sampling_options(options: &ChatSamplingOptions) -> Value {
    Value::Record(vec![
        (
            "max-tokens".into(),
            val_option(options.max_tokens, Value::U32),
        ),
        (
            "temperature".into(),
            val_option(options.temperature, Value::F32),
        ),
        ("top-p".into(), val_option(options.top_p, Value::F32)),
        ("top-k".into(), val_option(options.top_k, Value::U32)),
        ("seed".into(), val_option(options.seed, Value::U64)),
        (
            "stop-sequences".into(),
            val_option(options.stop_sequences.clone(), |v| {
                Value::List(v.into_iter().map(Value::String).collect())
            }),
        ),
    ])
}

fn val_chat_role(role: ChatRole) -> Value {
    Value::Enum(
        match role {
            ChatRole::System => "system",
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
            ChatRole::Tool => "tool",
        }
        .into(),
    )
}

fn val_chat_message(msg: &ChatMessage) -> Value {
    Value::Record(vec![
        ("role".into(), val_chat_role(msg.role)),
        ("content".into(), Value::String(msg.content.clone())),
    ])
}

// ── Val extractors ────────────────────────────────────────────

fn single_return(mut vs: Vec<Value>, where_: &str) -> Result<Value> {
    if vs.len() != 1 {
        return Err(anyhow!("{where_}: expected 1 return, got {}", vs.len()));
    }
    Ok(vs.remove(0))
}

fn expect_string(v: Value, where_: &str) -> Result<String> {
    match v {
        Value::String(s) => Ok(s),
        other => Err(anyhow!("{where_}: expected string, got {other:?}")),
    }
}

fn expect_record(v: Value, where_: &str) -> Result<Vec<(String, Value)>> {
    match v {
        Value::Record(fields) => Ok(fields),
        other => Err(anyhow!("{where_}: expected record, got {other:?}")),
    }
}

fn take_field(
    fields: &mut Vec<(String, Value)>,
    name: &str,
    where_: &str,
) -> Result<Value> {
    let idx = fields
        .iter()
        .position(|(k, _)| k == name)
        .ok_or_else(|| anyhow!("{where_}: missing field `{name}`"))?;
    Ok(fields.remove(idx).1)
}

fn parse_stop_reason(v: Value, where_: &str) -> Result<StopReason> {
    let disc = match v {
        Value::Enum(s) => s,
        Value::Variant { discriminant, .. } => discriminant,
        other => {
            return Err(anyhow!(
                "{where_}: expected enum/variant for stop-reason, got {other:?}"
            ))
        }
    };
    Ok(match disc.as_str() {
        "stop-token" => StopReason::StopToken,
        "max-tokens" => StopReason::MaxTokens,
        "cancelled" => StopReason::Cancelled,
        "out-of-cache" => StopReason::OutOfCache,
        other => return Err(anyhow!("{where_}: unknown stop-reason case `{other}`")),
    })
}

fn parse_chat_stop_reason(v: Value, where_: &str) -> Result<ChatStopReason> {
    let disc = match v {
        Value::Enum(s) => s,
        Value::Variant { discriminant, .. } => discriminant,
        other => {
            return Err(anyhow!(
                "{where_}: expected enum/variant for chat-stop-reason, got {other:?}"
            ))
        }
    };
    Ok(match disc.as_str() {
        "stop-token" => ChatStopReason::StopToken,
        "max-tokens" => ChatStopReason::MaxTokens,
        "cancelled" => ChatStopReason::Cancelled,
        "out-of-cache" => ChatStopReason::OutOfCache,
        other => return Err(anyhow!("{where_}: unknown chat-stop-reason case `{other}`")),
    })
}

fn parse_event(v: Value) -> Result<Event> {
    let (discriminant, payload) = match v {
        Value::Variant { discriminant, payload } => (discriminant, payload),
        other => return Err(anyhow!("event: expected variant, got {other:?}")),
    };
    Ok(match discriminant.as_str() {
        "token" => {
            let p = payload
                .ok_or_else(|| anyhow!("event: token missing payload"))?;
            Event::Token(expect_string(*p, "event.token")?)
        }
        "done" => {
            let p = payload
                .ok_or_else(|| anyhow!("event: done missing payload"))?;
            Event::Done(parse_stop_reason(*p, "event.done")?)
        }
        "error" => {
            let p = payload
                .ok_or_else(|| anyhow!("event: error missing payload"))?;
            Event::Error(expect_string(*p, "event.error")?)
        }
        other => return Err(anyhow!("event: unknown variant `{other}`")),
    })
}

fn parse_chat_tool_call(v: Value) -> Result<ChatToolCall> {
    let mut fields = expect_record(v, "chat-tool-call")?;
    let id = expect_string(take_field(&mut fields, "id", "chat-tool-call")?, "id")?;
    let name =
        expect_string(take_field(&mut fields, "name", "chat-tool-call")?, "name")?;
    let arguments_json = expect_string(
        take_field(&mut fields, "arguments-json", "chat-tool-call")?,
        "arguments-json",
    )?;
    Ok(ChatToolCall {
        id,
        name,
        arguments_json,
    })
}

fn parse_chat_event(v: Value) -> Result<ChatEvent> {
    let (discriminant, payload) = match v {
        Value::Variant { discriminant, payload } => (discriminant, payload),
        other => return Err(anyhow!("chat-event: expected variant, got {other:?}")),
    };
    Ok(match discriminant.as_str() {
        "token" => {
            let p = payload
                .ok_or_else(|| anyhow!("chat-event: token missing payload"))?;
            ChatEvent::Token(expect_string(*p, "chat-event.token")?)
        }
        "tool-call" => {
            let p = payload
                .ok_or_else(|| anyhow!("chat-event: tool-call missing payload"))?;
            ChatEvent::ToolCall(parse_chat_tool_call(*p)?)
        }
        "done" => {
            let p = payload
                .ok_or_else(|| anyhow!("chat-event: done missing payload"))?;
            ChatEvent::Done(parse_chat_stop_reason(*p, "chat-event.done")?)
        }
        "error" => {
            let p = payload
                .ok_or_else(|| anyhow!("chat-event: error missing payload"))?;
            ChatEvent::Error(expect_string(*p, "chat-event.error")?)
        }
        other => return Err(anyhow!("chat-event: unknown variant `{other}`")),
    })
}

fn parse_event_list(v: Value) -> Result<Vec<Event>> {
    match v {
        Value::List(items) => items.into_iter().map(parse_event).collect(),
        other => Err(anyhow!("generate: expected list<event>, got {other:?}")),
    }
}

fn parse_chat_event_list(v: Value) -> Result<Vec<ChatEvent>> {
    match v {
        Value::List(items) => items.into_iter().map(parse_chat_event).collect(),
        other => Err(anyhow!(
            "generate-chat: expected list<chat-event>, got {other:?}"
        )),
    }
}

fn expect_resource(v: Value, where_: &str) -> Result<Value> {
    match v {
        Value::Resource { .. } => Ok(v),
        other => Err(anyhow!("{where_}: expected resource, got {other:?}")),
    }
}

// ── Environment plumbing ──────────────────────────────────────

fn build_wasi(
    model_dir: Option<&Path>,
    extra_env: &[(String, String)],
) -> Result<WasiEnvironment> {
    let mut wasi = WasiEnvironment::default()
        .inherit_stdin()
        .inherit_stdout()
        .inherit_stderr()
        .inherit_env();
    if let Some(dir) = model_dir {
        // Preopen the GGUF model dir ReadWrite — llama.cpp's mmap
        // emulation under wasi-sdk-33/34 requires write perms for
        // mprotect/mmap on the mapped region (ReadOnly fails to
        // populate tensors, causing llama_decode rc=-1).  Same
        // choice the pre-migration code made.
        wasi = wasi
            .with_preopen(Preopen::read_write(dir.to_path_buf(), "/models/llm"));
    }
    for (k, v) in extra_env {
        wasi = wasi.with_env(k, v);
    }
    Ok(wasi)
}

fn build_host_imports() -> HostImports {
    let imports = HostImports::new().register_sync(BACKEND_IFACE, BackendRegisterHost);

    #[cfg(feature = "llama-runtime")]
    let imports = cognition_llama_runtime_host::LlamaRuntimeHost::new().install_on(imports);

    imports
}

// ── ComposedGuestHost ─────────────────────────────────────────

/// A hosted text-generation composed guest.  Owns a
/// `SelectedSyncRuntime` + a compiled `CompiledComponent`; each
/// `generate*` call instantiates a fresh `SelectedSyncInstance`
/// so the guest sees no cross-call state on the WASI side.
///
/// Cheap to clone — the heavy state (runtime + compiled
/// component + model-dir path) is behind an `Arc`; cloning
/// duplicates only the env vector (a few owned `String`s).
#[derive(Clone)]
pub struct ComposedGuestHost {
    inner: Arc<ComposedGuestHostInner>,
    /// Extra env vars layered on top of the inherited process
    /// env.  Set via [`ComposedGuestHost::with_env`].  Later-set
    /// `with_env` values win over same-named inherited vars.
    extra_env: Vec<(String, String)>,
}

struct ComposedGuestHostInner {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
    /// Optional GGUF model dir preopened at `/models/llm` on every
    /// `generate*` call's fresh WASI env.  Set via
    /// [`ComposedGuestHost::new_with_model_dir`]; used by the
    /// llama-cpp composed guest.
    model_dir: Option<PathBuf>,
}

impl ComposedGuestHost {
    /// Build a host that runs the composed component in
    /// `composed_wasm`.  Compiles the component once; subsequent
    /// `generate*` calls only instantiate + invoke.
    pub fn new(composed_wasm: &[u8]) -> Result<Self> {
        Self::new_impl(composed_wasm, None, Vec::new())
    }

    /// Sibling to [`Self::new`] that preopens `model_dir` at
    /// `/models/llm` on every fresh WASI env.  Use when hosting the
    /// llama-cpp composed guest (which reads a GGUF file from that
    /// preopen).
    pub fn new_with_model_dir(composed_wasm: &[u8], model_dir: PathBuf) -> Result<Self> {
        Self::new_impl(composed_wasm, Some(model_dir), Vec::new())
    }

    /// Return a new host that also sets `env` on every
    /// `generate*` call's WASI env.  Values here win over any
    /// same-named inherited env var.  Chainable.
    pub fn with_env(self, env: Vec<(String, String)>) -> Self {
        Self {
            inner: self.inner,
            extra_env: env,
        }
    }

    fn new_impl(
        composed_wasm: &[u8],
        model_dir: Option<PathBuf>,
        extra_env: Vec<(String, String)>,
    ) -> Result<Self> {
        // `wasm_exceptions(true)` matches the ADR-0029 Session 10
        // sibling (`decision-composed-host`) — llama.cpp lowers
        // C++ exceptions via wasi-sdk clang++, so the composed
        // llama-cpp guest needs exception handling.  The flag is
        // a no-op for the other variants.
        let config = RuntimeConfig::default()
            .with_wasm_exceptions(true)
            .with_optimization(OptimizationLevel::Balanced);
        let runtime = SelectedSyncRuntime::new(config)
            .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
        let component = runtime
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::copy_from_slice(composed_wasm),
                    name: Some("text-generation-composed".into()),
                },
                CompileOptions::default(),
            )
            .map_err(|e| anyhow!("compile_component: {e}"))?;
        Ok(Self {
            inner: Arc::new(ComposedGuestHostInner {
                runtime,
                component,
                model_dir,
            }),
            extra_env,
        })
    }

    fn instantiate(&self) -> Result<SelectedSyncInstance> {
        let wasi = build_wasi(self.inner.model_dir.as_deref(), &self.extra_env)?;
        let imports = build_host_imports();
        let ctx = ExecutionContext::new()
            .with_wasi(wasi)
            .with_host_imports(imports);
        self.inner
            .runtime
            .instantiate(&self.inner.component, ctx)
            .map_err(|e| anyhow!("instantiate composed component: {e}"))
    }

    /// Invoke `tegmentum:ai/text-generation.generate(prompt,
    /// options)` on a fresh instance.  Returns the drained event
    /// list — mirrors the WIT signature exactly.
    pub async fn generate(
        &self,
        prompt: &str,
        options: &SamplingOptions,
    ) -> Result<Vec<Event>> {
        let mut instance = self.instantiate()?;
        let args = [
            Value::String(prompt.to_string()),
            val_sampling_options(options),
        ];
        let ret = instance
            .call_export(EXPORT_GENERATE, &args)
            .map_err(|e| anyhow!("call_export({EXPORT_GENERATE}): {e}"))?;
        let v = single_return(ret, EXPORT_GENERATE)?;
        parse_event_list(v)
    }

    /// Multi-turn variant of [`Self::generate`].  Invokes
    /// `tegmentum:ai-chat/text-generation-chat.generate-chat` on a
    /// fresh instance; returns the drained chat-event list.
    ///
    /// Accepts the single-turn `SamplingOptions` and internally
    /// converts to `ChatSamplingOptions`.
    pub async fn generate_chat(
        &self,
        messages: &[ChatMessage],
        options: &SamplingOptions,
    ) -> Result<Vec<ChatEvent>> {
        let chat_options = ChatSamplingOptions {
            max_tokens: options.max_tokens,
            temperature: options.temperature,
            top_p: options.top_p,
            top_k: options.top_k,
            seed: options.seed,
            stop_sequences: options.stop_sequences.clone(),
        };
        let mut instance = self.instantiate()?;
        let args = [
            Value::List(messages.iter().map(val_chat_message).collect()),
            val_chat_sampling_options(&chat_options),
        ];
        let ret = instance
            .call_export(EXPORT_GENERATE_CHAT, &args)
            .map_err(|e| anyhow!("call_export({EXPORT_GENERATE_CHAT}): {e}"))?;
        let v = single_return(ret, EXPORT_GENERATE_CHAT)?;
        parse_chat_event_list(v)
    }

    /// Streaming counterpart of [`Self::generate_chat`].  Opens the
    /// composed guest's `stream-generation` resource and yields
    /// events as the underlying satisfier produces them — SSE
    /// handlers flush each frame as soon as it lands rather than
    /// waiting for the whole buffer.
    ///
    /// The returned stream owns the `SelectedSyncInstance` + the
    /// stream-generation resource for the duration of the pull.
    /// Each `next()` is a fresh resource-method invocation; the
    /// terminal `Done`/`Error` event is delivered BEFORE the stream
    /// yields `None` (same contract the WIT resource declares).
    pub async fn generate_chat_stream(
        &self,
        messages: &[ChatMessage],
        options: &SamplingOptions,
    ) -> Result<impl futures_util::Stream<Item = Result<ChatEvent>> + Send + 'static> {
        let chat_options = ChatSamplingOptions {
            max_tokens: options.max_tokens,
            temperature: options.temperature,
            top_p: options.top_p,
            top_k: options.top_k,
            seed: options.seed,
            stop_sequences: options.stop_sequences.clone(),
        };
        let mut instance = self.instantiate()?;
        let args = [
            Value::List(messages.iter().map(val_chat_message).collect()),
            val_chat_sampling_options(&chat_options),
        ];
        let ret = instance
            .call_export(EXPORT_GENERATE_CHAT_STREAM, &args)
            .map_err(|e| anyhow!("call_export({EXPORT_GENERATE_CHAT_STREAM}): {e}"))?;
        let v = single_return(ret, EXPORT_GENERATE_CHAT_STREAM)?;
        let resource = expect_resource(v, EXPORT_GENERATE_CHAT_STREAM)?;

        let state = StreamPullState {
            instance,
            resource,
            done: false,
        };
        Ok(futures_util::stream::unfold(state, |mut state| async move {
            if state.done {
                return None;
            }
            match state
                .instance
                .call_export(EXPORT_STREAM_NEXT, &[state.resource.clone()])
            {
                Ok(ret) => {
                    let v = match single_return(ret, EXPORT_STREAM_NEXT) {
                        Ok(v) => v,
                        Err(e) => {
                            state.done = true;
                            return Some((Err(e), state));
                        }
                    };
                    match v {
                        Value::Option(None) => None,
                        Value::Option(Some(inner)) => match parse_chat_event(*inner) {
                            Ok(ev) => {
                                if matches!(ev, ChatEvent::Done(_) | ChatEvent::Error(_)) {
                                    state.done = true;
                                }
                                Some((Ok(ev), state))
                            }
                            Err(e) => {
                                state.done = true;
                                Some((Err(e), state))
                            }
                        },
                        other => {
                            state.done = true;
                            Some((
                                Err(anyhow!(
                                    "stream-generation.next: expected option, got {other:?}"
                                )),
                                state,
                            ))
                        }
                    }
                }
                Err(e) => {
                    state.done = true;
                    Some((
                        Err(anyhow!("stream-generation.next: {e}")),
                        state,
                    ))
                }
            }
        }))
    }
}

/// Per-stream state threaded through the async unfold closure.
/// Owns the `SelectedSyncInstance` + the guest's stream-generation
/// resource handle so each `next()` call can re-enter the
/// resource-method path.
struct StreamPullState {
    instance: SelectedSyncInstance,
    resource: Value,
    done: bool,
}

/// Best-effort lossy conversion from `ChatEvent` down to the
/// single-turn `Event` for callers that only surface text.
/// `ChatEvent::ToolCall` collapses to a text token carrying a JSON
/// representation of the call — losing the structured shape but
/// keeping the surface non-empty so downstream text-only clients
/// see SOMETHING happened.  Real tool-call consumers pattern-match
/// `ChatEvent` directly.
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
