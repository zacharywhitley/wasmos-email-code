//! Slice 8c — per-capability runners.
//!
//! Each runner implements the slice-8b [`CapabilityRunner`]
//! trait and knows how to:
//!
//! 1. Compile the archived composed wasm into a
//!    `wasmtime::component::Component`.
//! 2. Set up a `wasmtime::component::Linker` (default wires
//!    nothing; a caller-supplied [`LinkerCustomizer`] closure
//!    plugs in wasi + capability host imports).
//! 3. Instantiate + look up the capability's WIT interface +
//!    function export by name.
//! 4. Project the vector's TOML `input` into positional
//!    `wasmtime::component::Value` arguments.
//! 5. Invoke the function synchronously.
//! 6. Project the returned `Value` list into a [`VectorOutcome`]
//!    by comparing against the vector's TOML `expected`.
//!
//! # Why dynamic Value invocation rather than bindgen
//!
//! Bindgen would need a compile-time WIT world binding cognition-
//! verify to each capability's interface. That's expensive
//! ceremony (four wit trees, four `bindgen!` invocations, four
//! Cargo dep chains) for a runner that only reads types
//! shallowly. The dynamic Value surface — [`wasmtime::component::Func::call`]
//! with `&[Value]` in + `&mut [Value]` out — supports every wire
//! shape the capability WITs use. The projection layer stays
//! narrow + testable in isolation from wasmtime.
//!
//! # Scope of the shipped surface
//!
//! Slice 8c ships the projection strategy + wasmtime dispatch
//! for all four capabilities. The default [`LinkerCustomizer`]
//! wires *nothing* — a composed wasm whose imports go beyond a
//! bare component (i.e. anything that needs `host:onnx-runtime`,
//! `host:llama-runtime`, wasi:*, wasmos primitives) fails to
//! instantiate and surfaces as [`VectorOutcome::Errored`] with
//! the underlying wasmtime message. Slice 8d (out of scope
//! here) is the fat runner that pulls in
//! `wasi-nn-native-host` + `wasmos-runtime` and can drive
//! actual model-real vectors.
//!
//! # Projection cheat sheet
//!
//! Each per-capability constructor bakes in an input +
//! expected schema that matches the reference CMP verification
//! vectors:
//!
//! | Runner | Vector `input` shape | Vector `expected` shape |
//! |---|---|---|
//! | [`SpeechRunner`] | `{ text = "…", voice = "…"?, language = "…"?, speed = 1.0? }` | `{ sample-rate = N, channels = N, min-samples = N?, max-samples = N? }` |
//! | [`TranscribeRunner`] | `{ audio = { sample-rate, channels, samples-b64 or samples-len }, language = "…"?, prompt = "…"? }` | `{ text = "…" }` or `{ contains = "…" }` |
//! | [`EmbedRunner`] | `{ text = "…", task = "document|query|classification|clustering", target-dim = N? }` | `{ dimensions = N, l2-norm = 1.0? }` |
//! | [`TextGenerationRunner`] | `{ prompt = "…", max-tokens = N?, temperature = N?, seed = N?, stop-sequences = [ … ]? }` | `{ event-count-ge = N?, contains = "…"?, stop-reason = "…"? }` |
//!
//! Unknown fields on either side are ignored so a vector can
//! carry additional metadata (comments, provenance hints)
//! without needing schema changes.

use std::sync::{Arc, Mutex};

use cognition_manifest::VerificationVector;
use thiserror::Error;
use wasmos_runtime_api::{
    wasi::WasiEnvironment, CompileOptions, ComponentSource, ExecutionContext,
    HostImports, Value,
};
#[cfg(test)]
use wasmos_runtime_api::RuntimeConfig;
use wasmos_runtime_select::SelectedSyncRuntime;

use crate::{CapabilityRunner, VectorOutcome};

/// Callback a caller can plug into a runner to register host
/// imports on the `HostImports` before instantiation. Default
/// is a no-op (see [`WasmtimeCapabilityRunner::new_default`]);
/// callers wanting host:onnx-runtime / host:llama-runtime /
/// host:tvm-runtime / host:litert-runtime / host:openvino-
/// runtime pass a closure that installs those handlers.
///
/// The closure is called once per `run()` call — one
/// `HostImports` per vector so state does not leak between
/// vectors.
///
/// Migrated from the pre-ADR-0029 `LinkerCustomizer` signature
/// (`&mut Linker<VerifyStoreState>`) on 2026-10-11.
pub type LinkerCustomizer = Arc<
    dyn Fn(HostImports) -> Result<HostImports, String> + Send + Sync,
>;

/// Input-projection closure — reads the vector's TOML `input`
/// and produces the positional `Value` arguments the WIT
/// function expects. Returns an [`InvocationError`] describing
/// which field was missing / malformed, surfaced as
/// [`VectorOutcome::Errored`] by [`WasmtimeCapabilityRunner::run`].
pub type InputProjector = Arc<
    dyn Fn(&toml::Value) -> Result<Vec<Value>, InvocationError>
        + Send
        + Sync,
>;

/// Output-projection closure — receives the `Value` list the
/// WIT function returned + the vector's TOML `expected` and
/// classifies the result as passed / failed / errored.
pub type OutputProjector = Arc<
    dyn Fn(&[Value], &toml::Value) -> VectorOutcome + Send + Sync,
>;

/// One WIT function's dispatch address inside a component.
#[derive(Clone, Debug)]
pub struct InvocationTarget {
    /// The fully-qualified interface name the capability
    /// exports, e.g. `"tegmentum:ai/speech"`.
    pub interface: String,
    /// The function name inside that interface, e.g.
    /// `"synthesize"`.
    pub function: String,
}

/// Errors the projection layer + wasmtime dispatch can surface
/// per-vector. Instances are rendered into a
/// [`VectorOutcome::Errored`] payload, never propagated up
/// through the trait signature (which only distinguishes
/// pass / fail / skip / error).
#[derive(Debug, Error)]
pub enum InvocationError {
    #[error("vector input missing required field {field:?}")]
    MissingInputField { field: &'static str },

    #[error(
        "vector input field {field:?} has wrong type: expected {expected}, got {got}"
    )]
    InputFieldType {
        field: &'static str,
        expected: &'static str,
        got: &'static str,
    },

    #[error("vector input value out of range for {field:?}: {reason}")]
    InputFieldRange { field: &'static str, reason: String },

    #[error("wasmtime component compile failed: {0}")]
    Compile(String),

    #[error("wasmtime linker customization failed: {0}")]
    LinkerSetup(String),

    #[error("wasmtime instantiate failed: {0}")]
    Instantiate(String),

    #[error(
        "component does not export interface {interface:?} — required for {capability:?}"
    )]
    MissingInterface {
        interface: String,
        capability: String,
    },

    #[error(
        "component interface {interface:?} does not export function {function:?}"
    )]
    MissingFunction {
        interface: String,
        function: String,
    },

    #[error("wasmtime call failed: {0}")]
    CallFailed(String),

    #[error("expected result arity {expected} — WIT function returned {got} value(s)")]
    ResultArity { expected: usize, got: usize },
}

/// Generic runner that dispatches a single WIT function inside
/// the composed wasm. Each of the four capability-specific
/// runners is built on top with a pre-baked
/// [`InvocationTarget`] + input / output projectors.
///
/// Migrated from the pre-ADR-0029 `wasmtime::Engine` +
/// `wasmtime::component::{Linker, Store, Func}` triad onto
/// `wasmos_runtime_select::SelectedSyncRuntime` + `call_export`
/// on 2026-10-11 (Session 4 of the cognition ADR-0029 arc).
pub struct WasmtimeCapabilityRunner {
    runtime: Arc<Mutex<SelectedSyncRuntime>>,
    capability: String,
    target: InvocationTarget,
    project_input: InputProjector,
    project_output: OutputProjector,
    customize_imports: LinkerCustomizer,
}

impl WasmtimeCapabilityRunner {
    /// Build a bare runner with a no-op host-imports
    /// customizer. Only works with composed wasm that has no
    /// imports at all — real capability components need
    /// [`Self::with_linker_customizer`].
    pub fn new_default(
        runtime: Arc<Mutex<SelectedSyncRuntime>>,
        capability: impl Into<String>,
        target: InvocationTarget,
        project_input: InputProjector,
        project_output: OutputProjector,
    ) -> Self {
        Self {
            runtime,
            capability: capability.into(),
            target,
            project_input,
            project_output,
            customize_imports: Arc::new(|i| Ok(i)),
        }
    }

    /// Swap in a host-imports customizer that installs the
    /// capability-specific handlers. Callers that need to run
    /// real models on real hosts pass in a closure that calls
    /// e.g. `cognition_llama_runtime_host::LlamaRuntimeHost::
    /// new().install_on(imports)` + similar `install_on` wires
    /// for the other engine handlers.
    pub fn with_linker_customizer(
        mut self,
        customize: LinkerCustomizer,
    ) -> Self {
        self.customize_imports = customize;
        self
    }

    /// Shared `SelectedSyncRuntime` — a caller wiring several
    /// runners against the same runtime (a factory building
    /// all four for a suite) reuses this rather than building
    /// four. Returns a cloned `Arc` so callers can hand it off.
    pub fn runtime(&self) -> Arc<Mutex<SelectedSyncRuntime>> {
        Arc::clone(&self.runtime)
    }

    /// Reference to the invocation target — useful for logs
    /// and inspector tooling.
    pub fn target(&self) -> &InvocationTarget {
        &self.target
    }
}

impl CapabilityRunner for WasmtimeCapabilityRunner {
    fn capability(&self) -> &str {
        &self.capability
    }

    fn run(
        &self,
        vector: &VerificationVector,
        composed_wasm: &[u8],
    ) -> VectorOutcome {
        // 1. Project TOML input → Value args.
        let args = match (self.project_input)(&vector.input) {
            Ok(v) => v,
            Err(e) => {
                return VectorOutcome::Errored {
                    error: e.to_string(),
                };
            }
        };

        // 2. Compile + instantiate + call_export.
        let runtime = self.runtime.lock().unwrap();
        let component = match runtime.compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::copy_from_slice(composed_wasm),
                name: Some(self.capability.clone()),
            },
            CompileOptions::default(),
        ) {
            Ok(c) => c,
            Err(e) => {
                return VectorOutcome::Errored {
                    error: InvocationError::Compile(format!("{e:#}")).to_string(),
                };
            }
        };

        let imports = match (self.customize_imports)(HostImports::new()) {
            Ok(i) => i,
            Err(e) => {
                return VectorOutcome::Errored {
                    error: InvocationError::LinkerSetup(e).to_string(),
                };
            }
        };

        let ctx = ExecutionContext::new()
            .with_wasi(WasiEnvironment::default())
            .with_host_imports(imports);

        let mut instance = match runtime.instantiate(&component, ctx) {
            Ok(i) => i,
            Err(e) => {
                return VectorOutcome::Errored {
                    error: InvocationError::Instantiate(format!("{e:#}")).to_string(),
                };
            }
        };

        // `call_export` returns the full `Vec<Value>` for the
        // WIT function's return arity — every capability WIT
        // here returns exactly one value, but the projector
        // sees the raw slice so it can short-circuit on arity.
        let export_name = format!("{}#{}", self.target.interface, self.target.function);
        let results = match instance.call_export(&export_name, &args) {
            Ok(r) => r,
            Err(e) => {
                return VectorOutcome::Errored {
                    error: InvocationError::CallFailed(format!("{e:#}")).to_string(),
                };
            }
        };

        // 3. Project the result → outcome.
        (self.project_output)(&results, &vector.expected)
    }
}

// ─────────────────────────────────────────────────────────────
// Per-capability constructors
//
// Each of these bakes a specific InvocationTarget + input +
// output projector into a `WasmtimeCapabilityRunner`. Callers
// that need to customize (different linker wiring, non-default
// interface package) construct `WasmtimeCapabilityRunner` by
// hand.
// ─────────────────────────────────────────────────────────────

/// `tegmentum:ai/speech.synthesize`.
pub struct SpeechRunner;

impl SpeechRunner {
    /// Full canonical capability TRI a suite writes into
    /// `vector.capability` to dispatch to this runner.
    pub const CAPABILITY: &'static str = "tegmentum:ai/speech@0.1.0";

    /// Interface exported by the composed wasm.
    pub const INTERFACE: &'static str = "tegmentum:ai/speech";

    /// Function name inside the interface.
    pub const FUNCTION: &'static str = "synthesize";

    /// Build a runner with the default (no-op) linker
    /// customizer. Callers who need wasi + inference hosts
    /// chain [`WasmtimeCapabilityRunner::with_linker_customizer`].
    pub fn new(runtime: Arc<Mutex<SelectedSyncRuntime>>) -> WasmtimeCapabilityRunner {
        WasmtimeCapabilityRunner::new_default(
            runtime,
            Self::CAPABILITY,
            InvocationTarget {
                interface: Self::INTERFACE.into(),
                function: Self::FUNCTION.into(),
            },
            Arc::new(project_speech_input),
            Arc::new(project_speech_output),
        )
    }
}

/// `tegmentum:ai/transcribe.transcribe`.
pub struct TranscribeRunner;

impl TranscribeRunner {
    pub const CAPABILITY: &'static str = "tegmentum:ai/transcribe@0.1.0";
    pub const INTERFACE: &'static str = "tegmentum:ai/transcribe";
    pub const FUNCTION: &'static str = "transcribe";

    pub fn new(runtime: Arc<Mutex<SelectedSyncRuntime>>) -> WasmtimeCapabilityRunner {
        WasmtimeCapabilityRunner::new_default(
            runtime,
            Self::CAPABILITY,
            InvocationTarget {
                interface: Self::INTERFACE.into(),
                function: Self::FUNCTION.into(),
            },
            Arc::new(project_transcribe_input),
            Arc::new(project_transcribe_output),
        )
    }
}

/// `tegmentum:ai/embed.embed`.
pub struct EmbedRunner;

impl EmbedRunner {
    pub const CAPABILITY: &'static str = "tegmentum:ai/embed@0.1.0";
    pub const INTERFACE: &'static str = "tegmentum:ai/embed";
    pub const FUNCTION: &'static str = "embed";

    pub fn new(runtime: Arc<Mutex<SelectedSyncRuntime>>) -> WasmtimeCapabilityRunner {
        WasmtimeCapabilityRunner::new_default(
            runtime,
            Self::CAPABILITY,
            InvocationTarget {
                interface: Self::INTERFACE.into(),
                function: Self::FUNCTION.into(),
            },
            Arc::new(project_embed_input),
            Arc::new(project_embed_output),
        )
    }
}

/// `tegmentum:ai/text-generation.generate`.
pub struct TextGenerationRunner;

impl TextGenerationRunner {
    pub const CAPABILITY: &'static str = "tegmentum:ai/text-generation@0.1.0";
    pub const INTERFACE: &'static str = "tegmentum:ai/text-generation";
    pub const FUNCTION: &'static str = "generate";

    pub fn new(runtime: Arc<Mutex<SelectedSyncRuntime>>) -> WasmtimeCapabilityRunner {
        WasmtimeCapabilityRunner::new_default(
            runtime,
            Self::CAPABILITY,
            InvocationTarget {
                interface: Self::INTERFACE.into(),
                function: Self::FUNCTION.into(),
            },
            Arc::new(project_text_generation_input),
            Arc::new(project_text_generation_output),
        )
    }
}

// ─────────────────────────────────────────────────────────────
// Projection helpers.
//
// These are `pub(crate)` rather than private so the runner
// tests can exercise them directly without spinning a full
// wasmtime store. Kept in this module (not a sibling) so the
// capability constructors right above stay one lookup away.
// ─────────────────────────────────────────────────────────────

fn require_table(input: &toml::Value) -> Result<&toml::Table, InvocationError> {
    input.as_table().ok_or(InvocationError::InputFieldType {
        field: "<root>",
        expected: "table",
        got: toml_kind(input),
    })
}

fn require_string(t: &toml::Table, field: &'static str) -> Result<String, InvocationError> {
    match t.get(field) {
        Some(v) => match v.as_str() {
            Some(s) => Ok(s.to_string()),
            None => Err(InvocationError::InputFieldType {
                field,
                expected: "string",
                got: toml_kind(v),
            }),
        },
        None => Err(InvocationError::MissingInputField { field }),
    }
}

fn optional_string(t: &toml::Table, field: &'static str) -> Result<Option<String>, InvocationError> {
    match t.get(field) {
        Some(v) => match v.as_str() {
            Some(s) => Ok(Some(s.to_string())),
            None => Err(InvocationError::InputFieldType {
                field,
                expected: "string",
                got: toml_kind(v),
            }),
        },
        None => Ok(None),
    }
}

fn optional_u32(t: &toml::Table, field: &'static str) -> Result<Option<u32>, InvocationError> {
    match t.get(field) {
        Some(v) => match v.as_integer() {
            Some(i) if (0..=u32::MAX as i64).contains(&i) => Ok(Some(i as u32)),
            Some(i) => Err(InvocationError::InputFieldRange {
                field,
                reason: format!("value {i} outside u32 range"),
            }),
            None => Err(InvocationError::InputFieldType {
                field,
                expected: "integer",
                got: toml_kind(v),
            }),
        },
        None => Ok(None),
    }
}

fn optional_u64(t: &toml::Table, field: &'static str) -> Result<Option<u64>, InvocationError> {
    match t.get(field) {
        Some(v) => match v.as_integer() {
            Some(i) if i >= 0 => Ok(Some(i as u64)),
            Some(i) => Err(InvocationError::InputFieldRange {
                field,
                reason: format!("value {i} negative for u64"),
            }),
            None => Err(InvocationError::InputFieldType {
                field,
                expected: "integer",
                got: toml_kind(v),
            }),
        },
        None => Ok(None),
    }
}

fn optional_f32(t: &toml::Table, field: &'static str) -> Result<Option<f32>, InvocationError> {
    match t.get(field) {
        Some(v) => match v.as_float() {
            Some(f) => Ok(Some(f as f32)),
            None => match v.as_integer() {
                Some(i) => Ok(Some(i as f32)),
                None => Err(InvocationError::InputFieldType {
                    field,
                    expected: "float",
                    got: toml_kind(v),
                }),
            },
        },
        None => Ok(None),
    }
}

fn optional_string_list(
    t: &toml::Table,
    field: &'static str,
) -> Result<Option<Vec<String>>, InvocationError> {
    match t.get(field) {
        Some(v) => match v.as_array() {
            Some(a) => {
                let mut out = Vec::with_capacity(a.len());
                for item in a {
                    match item.as_str() {
                        Some(s) => out.push(s.to_string()),
                        None => {
                            return Err(InvocationError::InputFieldType {
                                field,
                                expected: "list<string>",
                                got: toml_kind(item),
                            });
                        }
                    }
                }
                Ok(Some(out))
            }
            None => Err(InvocationError::InputFieldType {
                field,
                expected: "list<string>",
                got: toml_kind(v),
            }),
        },
        None => Ok(None),
    }
}

fn toml_kind(v: &toml::Value) -> &'static str {
    match v {
        toml::Value::String(_) => "string",
        toml::Value::Integer(_) => "integer",
        toml::Value::Float(_) => "float",
        toml::Value::Boolean(_) => "boolean",
        toml::Value::Datetime(_) => "datetime",
        toml::Value::Array(_) => "array",
        toml::Value::Table(_) => "table",
    }
}

// ── SpeechRunner projections ────────────────────────────────

pub fn project_speech_input(input: &toml::Value) -> Result<Vec<Value>, InvocationError> {
    let table = require_table(input)?;
    let text = require_string(table, "text")?;

    // synthesis-options is `option<...>`. If any option field
    // is set, emit `Some({...})`; else `None`.
    let voice = optional_string(table, "voice")?;
    let language = optional_string(table, "language")?;
    let speed = optional_f32(table, "speed")?;
    let variation = optional_f32(table, "variation")?;
    let seed = optional_u64(table, "seed")?;

    let has_options =
        voice.is_some() || language.is_some() || speed.is_some() || variation.is_some() || seed.is_some();

    let options_val = if has_options {
        let record_fields = vec![
            ("speed".to_string(), option_f32_val(speed)),
            ("variation".to_string(), option_f32_val(variation)),
            ("seed".to_string(), option_u64_val(seed)),
            ("voice".to_string(), option_string_val(voice)),
            ("language".to_string(), option_string_val(language)),
        ];
        Value::Option(Some(Box::new(Value::Record(record_fields))))
    } else {
        Value::Option(None)
    };

    Ok(vec![Value::String(text), options_val])
}

pub fn project_speech_output(results: &[Value], expected: &toml::Value) -> VectorOutcome {
    // Result shape: `result<audio, speech-error>` — one Value on
    // the results list, a `Result` wrapper.
    if results.len() != 1 {
        return VectorOutcome::Errored {
            error: format!(
                "speech.synthesize expected 1 return value, got {}",
                results.len()
            ),
        };
    }
    let audio = match &results[0] {
        Value::Result(Ok(Some(inner))) => inner.as_ref(),
        Value::Result(Ok(None)) => {
            return VectorOutcome::Failed {
                diff: "speech.synthesize returned ok with no audio value".into(),
            };
        }
        Value::Result(Err(err_val)) => {
            return VectorOutcome::Failed {
                diff: format!("speech.synthesize errored: {err_val:?}"),
            };
        }
        other => {
            return VectorOutcome::Errored {
                error: format!(
                    "speech.synthesize returned non-result Value: {}",
                    val_kind(other)
                ),
            };
        }
    };

    let (sample_rate, channels, samples_len) = match extract_audio_shape(audio) {
        Ok(v) => v,
        Err(e) => return VectorOutcome::Errored { error: e },
    };

    check_audio_expected(sample_rate, channels, samples_len, expected)
}

fn extract_audio_shape(v: &Value) -> Result<(u32, u32, usize), String> {
    let fields = match v {
        Value::Record(fs) => fs,
        other => {
            return Err(format!(
                "expected audio record, got {}",
                val_kind(other)
            ));
        }
    };
    let sample_rate = record_u32(fields, "sample-rate")?;
    let channels = record_u32(fields, "channels")?;
    let samples_len = record_list_len(fields, "samples")?;
    Ok((sample_rate, channels, samples_len))
}

fn check_audio_expected(
    sample_rate: u32,
    channels: u32,
    samples_len: usize,
    expected: &toml::Value,
) -> VectorOutcome {
    let t = match expected.as_table() {
        Some(t) => t,
        None => {
            return VectorOutcome::Errored {
                error: format!(
                    "vector expected must be a table, got {}",
                    toml_kind(expected)
                ),
            };
        }
    };

    if let Some(expected_sr) = t.get("sample-rate").and_then(|v| v.as_integer()) {
        if expected_sr as u32 != sample_rate {
            return VectorOutcome::Failed {
                diff: format!(
                    "sample-rate: expected {expected_sr}, got {sample_rate}"
                ),
            };
        }
    }
    if let Some(expected_ch) = t.get("channels").and_then(|v| v.as_integer()) {
        if expected_ch as u32 != channels {
            return VectorOutcome::Failed {
                diff: format!(
                    "channels: expected {expected_ch}, got {channels}"
                ),
            };
        }
    }
    if let Some(min) = t.get("min-samples").and_then(|v| v.as_integer()) {
        if samples_len < min as usize {
            return VectorOutcome::Failed {
                diff: format!(
                    "min-samples: expected ≥ {min}, got {samples_len}"
                ),
            };
        }
    }
    if let Some(max) = t.get("max-samples").and_then(|v| v.as_integer()) {
        if samples_len > max as usize {
            return VectorOutcome::Failed {
                diff: format!(
                    "max-samples: expected ≤ {max}, got {samples_len}"
                ),
            };
        }
    }

    VectorOutcome::Passed
}

// ── TranscribeRunner projections ────────────────────────────

pub fn project_transcribe_input(input: &toml::Value) -> Result<Vec<Value>, InvocationError> {
    let table = require_table(input)?;
    let audio = table.get("audio").ok_or(InvocationError::MissingInputField {
        field: "audio",
    })?;
    let audio_table = audio.as_table().ok_or(InvocationError::InputFieldType {
        field: "audio",
        expected: "table",
        got: toml_kind(audio),
    })?;

    let sample_rate = require_u32(audio_table, "sample-rate")?;
    let channels = require_u32(audio_table, "channels")?;
    let samples = extract_samples(audio_table)?;

    let audio_val = Value::Record(vec![
        ("sample-rate".into(), Value::U32(sample_rate)),
        ("channels".into(), Value::U32(channels)),
        (
            "samples".into(),
            Value::List(samples.into_iter().map(Value::F32).collect()),
        ),
    ]);

    // transcribe-options is `option<record>` and every inner
    // field is `option<T>`.
    let model = optional_string(table, "model")?;
    let language = optional_string(table, "language")?;
    let prompt = optional_string(table, "prompt")?;
    let translate = table
        .get("translate")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let temperature = optional_f32(table, "temperature")?;

    let has_options = model.is_some()
        || language.is_some()
        || prompt.is_some()
        || translate
        || temperature.is_some();

    let options_val = if has_options {
        Value::Option(Some(Box::new(Value::Record(vec![
            ("model".into(), option_string_val(model)),
            ("language".into(), option_string_val(language)),
            ("prompt".into(), option_string_val(prompt)),
            ("translate".into(), Value::Bool(translate)),
            ("temperature".into(), option_f32_val(temperature)),
        ]))))
    } else {
        Value::Option(None)
    };

    Ok(vec![audio_val, options_val])
}

pub fn project_transcribe_output(results: &[Value], expected: &toml::Value) -> VectorOutcome {
    if results.len() != 1 {
        return VectorOutcome::Errored {
            error: format!(
                "transcribe.transcribe expected 1 return value, got {}",
                results.len()
            ),
        };
    }
    let transcription = match &results[0] {
        Value::Result(Ok(Some(inner))) => inner.as_ref(),
        Value::Result(Ok(None)) => {
            return VectorOutcome::Failed {
                diff: "transcribe.transcribe returned ok with no transcription".into(),
            };
        }
        Value::Result(Err(err_val)) => {
            return VectorOutcome::Failed {
                diff: format!("transcribe.transcribe errored: {err_val:?}"),
            };
        }
        other => {
            return VectorOutcome::Errored {
                error: format!(
                    "transcribe.transcribe returned non-result Value: {}",
                    val_kind(other)
                ),
            };
        }
    };
    let fields = match transcription {
        Value::Record(fs) => fs,
        other => {
            return VectorOutcome::Errored {
                error: format!(
                    "expected transcription record, got {}",
                    val_kind(other)
                ),
            };
        }
    };
    let text = match fields.iter().find(|(k, _)| k == "text") {
        Some((_, Value::String(s))) => s.clone(),
        _ => {
            return VectorOutcome::Errored {
                error: "transcription record missing .text: string".into(),
            };
        }
    };
    check_text_expected(&text, expected)
}

// ── EmbedRunner projections ─────────────────────────────────

pub fn project_embed_input(input: &toml::Value) -> Result<Vec<Value>, InvocationError> {
    let table = require_table(input)?;
    let text = require_string(table, "text")?;
    let task_str = optional_string(table, "task")?
        .unwrap_or_else(|| "document".to_string());
    let task_case = match task_str.as_str() {
        "document" => "document",
        "query" => "query",
        "classification" => "classification",
        "clustering" => "clustering",
        other => {
            return Err(InvocationError::InputFieldRange {
                field: "task",
                reason: format!(
                    "unknown embed-task variant {other:?} \
                     (want document|query|classification|clustering)"
                ),
            });
        }
    };
    let target_dim = optional_u32(table, "target-dim")?;

    Ok(vec![
        Value::String(text),
        Value::Enum(task_case.into()),
        Value::Option(target_dim.map(|d| Box::new(Value::U32(d)))),
    ])
}

pub fn project_embed_output(results: &[Value], expected: &toml::Value) -> VectorOutcome {
    if results.len() != 1 {
        return VectorOutcome::Errored {
            error: format!(
                "embed.embed expected 1 return value, got {}",
                results.len()
            ),
        };
    }
    let vec_val = match &results[0] {
        Value::Result(Ok(Some(inner))) => inner.as_ref(),
        Value::Result(Ok(None)) => {
            return VectorOutcome::Failed {
                diff: "embed.embed returned ok with no vector".into(),
            };
        }
        Value::Result(Err(err_val)) => {
            return VectorOutcome::Failed {
                diff: format!("embed.embed errored: {err_val:?}"),
            };
        }
        other => {
            return VectorOutcome::Errored {
                error: format!("embed.embed returned non-result Value: {}", val_kind(other)),
            };
        }
    };
    let list = match vec_val {
        Value::List(items) => items,
        other => {
            return VectorOutcome::Errored {
                error: format!("expected list<f32>, got {}", val_kind(other)),
            };
        }
    };

    let t = match expected.as_table() {
        Some(t) => t,
        None => {
            return VectorOutcome::Errored {
                error: format!(
                    "vector expected must be a table, got {}",
                    toml_kind(expected)
                ),
            };
        }
    };
    if let Some(dim) = t.get("dimensions").and_then(|v| v.as_integer()) {
        if list.len() != dim as usize {
            return VectorOutcome::Failed {
                diff: format!(
                    "dimensions: expected {dim}, got {}",
                    list.len()
                ),
            };
        }
    }
    if let Some(expected_norm) = t.get("l2-norm").and_then(|v| v.as_float()) {
        let sum: f64 = list
            .iter()
            .filter_map(|v| match v {
                Value::F32(f) => Some(*f as f64 * *f as f64),
                _ => None,
            })
            .sum();
        let norm = sum.sqrt();
        let tolerance = t
            .get("l2-norm-tolerance")
            .and_then(|v| v.as_float())
            .unwrap_or(1e-3);
        if (norm - expected_norm).abs() > tolerance {
            return VectorOutcome::Failed {
                diff: format!(
                    "l2-norm: expected {expected_norm:.4} ± {tolerance:.4}, got {norm:.4}"
                ),
            };
        }
    }
    VectorOutcome::Passed
}

// ── TextGenerationRunner projections ────────────────────────

pub fn project_text_generation_input(
    input: &toml::Value,
) -> Result<Vec<Value>, InvocationError> {
    let table = require_table(input)?;
    let prompt = require_string(table, "prompt")?;

    let max_tokens = optional_u32(table, "max-tokens")?;
    let temperature = optional_f32(table, "temperature")?;
    let top_p = optional_f32(table, "top-p")?;
    let top_k = optional_u32(table, "top-k")?;
    let seed = optional_u64(table, "seed")?;
    let stop_sequences = optional_string_list(table, "stop-sequences")?;

    let options_val = Value::Record(vec![
        ("max-tokens".into(), option_u32_val(max_tokens)),
        ("temperature".into(), option_f32_val(temperature)),
        ("top-p".into(), option_f32_val(top_p)),
        ("top-k".into(), option_u32_val(top_k)),
        ("seed".into(), option_u64_val(seed)),
        (
            "stop-sequences".into(),
            match stop_sequences {
                Some(l) => Value::Option(Some(Box::new(Value::List(
                    l.into_iter().map(Value::String).collect(),
                )))),
                None => Value::Option(None),
            },
        ),
    ]);

    Ok(vec![Value::String(prompt), options_val])
}

pub fn project_text_generation_output(
    results: &[Value],
    expected: &toml::Value,
) -> VectorOutcome {
    if results.len() != 1 {
        return VectorOutcome::Errored {
            error: format!(
                "text-generation.generate expected 1 return value, got {}",
                results.len()
            ),
        };
    }
    let events = match &results[0] {
        Value::List(l) => l,
        other => {
            return VectorOutcome::Errored {
                error: format!(
                    "text-generation.generate expected list<event>, got {}",
                    val_kind(other)
                ),
            };
        }
    };

    let t = match expected.as_table() {
        Some(t) => t,
        None => {
            return VectorOutcome::Errored {
                error: format!(
                    "vector expected must be a table, got {}",
                    toml_kind(expected)
                ),
            };
        }
    };

    if let Some(n) = t.get("event-count-ge").and_then(|v| v.as_integer()) {
        if events.len() < n as usize {
            return VectorOutcome::Failed {
                diff: format!(
                    "event-count-ge: expected ≥ {n}, got {}",
                    events.len()
                ),
            };
        }
    }

    // Collect all `token(string)` payloads for text search.
    let concatenated: String = events
        .iter()
        .filter_map(|v| match v {
            Value::Variant { discriminant, payload: Some(inner) } if discriminant == "token" => match inner.as_ref() {
                Value::String(s) => Some(s.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();

    if let Some(substr) = t.get("contains").and_then(|v| v.as_str()) {
        if !concatenated.contains(substr) {
            return VectorOutcome::Failed {
                diff: format!(
                    "contains: {substr:?} not present in decoded text ({} chars)",
                    concatenated.len()
                ),
            };
        }
    }

    if let Some(expected_reason) = t.get("stop-reason").and_then(|v| v.as_str()) {
        let seen = events.iter().find_map(|v| match v {
            Value::Variant { discriminant, payload: Some(inner) } if discriminant == "done" => match inner.as_ref() {
                Value::Enum(reason) => Some(reason.clone()),
                _ => None,
            },
            _ => None,
        });
        match seen {
            Some(reason) if reason == expected_reason => {}
            Some(reason) => {
                return VectorOutcome::Failed {
                    diff: format!(
                        "stop-reason: expected {expected_reason:?}, got {reason:?}"
                    ),
                };
            }
            None => {
                return VectorOutcome::Failed {
                    diff: format!(
                        "stop-reason: no done(...) event emitted; expected {expected_reason:?}"
                    ),
                };
            }
        }
    }

    VectorOutcome::Passed
}

// ── Shared helpers ──────────────────────────────────────────

fn require_u32(t: &toml::Table, field: &'static str) -> Result<u32, InvocationError> {
    match t.get(field) {
        Some(v) => match v.as_integer() {
            Some(i) if (0..=u32::MAX as i64).contains(&i) => Ok(i as u32),
            Some(i) => Err(InvocationError::InputFieldRange {
                field,
                reason: format!("value {i} outside u32 range"),
            }),
            None => Err(InvocationError::InputFieldType {
                field,
                expected: "integer",
                got: toml_kind(v),
            }),
        },
        None => Err(InvocationError::MissingInputField { field }),
    }
}

fn extract_samples(t: &toml::Table) -> Result<Vec<f32>, InvocationError> {
    // Prefer inline array of floats for tiny vectors + fall
    // back to base64 or samples-len for larger ones.
    if let Some(arr) = t.get("samples").and_then(|v| v.as_array()) {
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            match item.as_float() {
                Some(f) => out.push(f as f32),
                None => match item.as_integer() {
                    Some(i) => out.push(i as f32),
                    None => {
                        return Err(InvocationError::InputFieldType {
                            field: "samples",
                            expected: "list<float>",
                            got: toml_kind(item),
                        });
                    }
                },
            }
        }
        return Ok(out);
    }
    // Silence — a caller who provides only `samples-len`
    // gets that many zero samples. Useful for shape-only
    // tests that don't care about the audio content.
    if let Some(len) = t.get("samples-len").and_then(|v| v.as_integer()) {
        if len < 0 {
            return Err(InvocationError::InputFieldRange {
                field: "samples-len",
                reason: format!("negative length {len}"),
            });
        }
        return Ok(vec![0.0; len as usize]);
    }
    Err(InvocationError::MissingInputField { field: "samples" })
}

fn check_text_expected(text: &str, expected: &toml::Value) -> VectorOutcome {
    let t = match expected.as_table() {
        Some(t) => t,
        None => {
            return VectorOutcome::Errored {
                error: format!(
                    "vector expected must be a table, got {}",
                    toml_kind(expected)
                ),
            };
        }
    };
    if let Some(exact) = t.get("text").and_then(|v| v.as_str()) {
        if text != exact {
            return VectorOutcome::Failed {
                diff: format!("text: expected {exact:?}, got {text:?}"),
            };
        }
    }
    if let Some(substr) = t.get("contains").and_then(|v| v.as_str()) {
        if !text.contains(substr) {
            return VectorOutcome::Failed {
                diff: format!(
                    "contains: {substr:?} not present in text ({} chars)",
                    text.len()
                ),
            };
        }
    }
    VectorOutcome::Passed
}

fn record_u32(fields: &[(String, Value)], name: &str) -> Result<u32, String> {
    match fields.iter().find(|(k, _)| k == name) {
        Some((_, Value::U32(v))) => Ok(*v),
        Some((_, other)) => Err(format!(
            "record field {name:?} expected u32, got {}",
            val_kind(other)
        )),
        None => Err(format!("record missing {name:?}")),
    }
}

fn record_list_len(fields: &[(String, Value)], name: &str) -> Result<usize, String> {
    match fields.iter().find(|(k, _)| k == name) {
        Some((_, Value::List(items))) => Ok(items.len()),
        Some((_, other)) => Err(format!(
            "record field {name:?} expected list, got {}",
            val_kind(other)
        )),
        None => Err(format!("record missing {name:?}")),
    }
}

fn option_string_val(v: Option<String>) -> Value {
    Value::Option(v.map(|s| Box::new(Value::String(s))))
}

fn option_u32_val(v: Option<u32>) -> Value {
    Value::Option(v.map(|n| Box::new(Value::U32(n))))
}

fn option_u64_val(v: Option<u64>) -> Value {
    Value::Option(v.map(|n| Box::new(Value::U64(n))))
}

fn option_f32_val(v: Option<f32>) -> Value {
    Value::Option(v.map(|f| Box::new(Value::F32(f))))
}

fn val_kind(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "bool",
        Value::S8(_) => "s8",
        Value::U8(_) => "u8",
        Value::S16(_) => "s16",
        Value::U16(_) => "u16",
        Value::S32(_) => "s32",
        Value::U32(_) => "u32",
        Value::S64(_) => "s64",
        Value::U64(_) => "u64",
        Value::F32(_) => "float32",
        Value::F64(_) => "float64",
        Value::Char(_) => "char",
        Value::String(_) => "string",
        Value::List(_) => "list",
        Value::Record(_) => "record",
        Value::Tuple(_) => "tuple",
        Value::Variant { .. } => "variant",
        Value::Enum(_) => "enum",
        Value::Option(_) => "option",
        Value::Result(_) => "result",
        Value::Flags(_) => "flags",
        Value::Resource { .. } => "resource",
        // Wasmtime 48 also carries these variants — cognition-
        // verify does not project into any of them, so a WIT
        // function returning one is a well-formed but unsupported
        // shape at slice 8c.
        Value::Map(_) => "map",
        Value::Future { .. } => "future",
        Value::Stream { .. } => "stream",
        Value::ErrorContext { .. } => "error-context",
        Value::FixedLengthList(_) => "fixed-length-list",
        Value::Unit => "unit",
        Value::Bytes(_) => "bytes",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> toml::Value {
        toml::from_str(s).unwrap()
    }

    // ── SpeechRunner input ──

    #[test]
    fn speech_input_text_only_emits_none_options() {
        let args = project_speech_input(&parse(r#"text = "hi""#)).unwrap();
        assert_eq!(args.len(), 2);
        assert!(matches!(&args[0], Value::String(s) if s == "hi"));
        assert!(matches!(&args[1], Value::Option(None)));
    }

    #[test]
    fn speech_input_with_voice_promotes_options_to_some() {
        let args = project_speech_input(&parse(
            r#"text = "hi"
voice = "en_US-lessac-medium""#,
        ))
        .unwrap();
        assert!(matches!(&args[1], Value::Option(Some(_))));
    }

    #[test]
    fn speech_input_missing_text_errors() {
        let e = project_speech_input(&parse(r#"voice = "x""#)).unwrap_err();
        assert!(
            matches!(e, InvocationError::MissingInputField { field: "text" }),
            "got {e:?}"
        );
    }

    // ── SpeechRunner output ──

    fn audio_val(sample_rate: u32, channels: u32, samples: usize) -> Value {
        Value::Result(Ok(Some(Box::new(Value::Record(vec![
            ("sample-rate".into(), Value::U32(sample_rate)),
            ("channels".into(), Value::U32(channels)),
            (
                "samples".into(),
                Value::List(vec![Value::F32(0.0); samples]),
            ),
        ])))))
    }

    #[test]
    fn speech_output_matches_sample_rate_and_min_samples() {
        let results = vec![audio_val(22050, 1, 10_000)];
        let expected = parse(
            r#"sample-rate = 22050
channels = 1
min-samples = 8000"#,
        );
        assert!(matches!(
            project_speech_output(&results, &expected),
            VectorOutcome::Passed
        ));
    }

    #[test]
    fn speech_output_sample_rate_mismatch_fails() {
        let results = vec![audio_val(16000, 1, 10_000)];
        let expected = parse("sample-rate = 22050");
        match project_speech_output(&results, &expected) {
            VectorOutcome::Failed { diff } => assert!(diff.contains("sample-rate")),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn speech_output_under_min_samples_fails() {
        let results = vec![audio_val(22050, 1, 100)];
        let expected = parse("min-samples = 8000");
        match project_speech_output(&results, &expected) {
            VectorOutcome::Failed { diff } => assert!(diff.contains("min-samples")),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    // ── TranscribeRunner input/output ──

    #[test]
    fn transcribe_input_bare_audio() {
        let args = project_transcribe_input(&parse(
            r#"[audio]
sample-rate = 16000
channels = 1
samples-len = 8000"#,
        ))
        .unwrap();
        assert_eq!(args.len(), 2);
        assert!(matches!(&args[0], Value::Record(_)));
        assert!(matches!(&args[1], Value::Option(None)));
    }

    #[test]
    fn transcribe_output_matches_text() {
        let transcription = Value::Result(Ok(Some(Box::new(Value::Record(vec![(
            "text".into(),
            Value::String("hello world".into()),
        )])))));
        let expected = parse(r#"text = "hello world""#);
        assert!(matches!(
            project_transcribe_output(&[transcription], &expected),
            VectorOutcome::Passed
        ));
    }

    #[test]
    fn transcribe_output_contains_substring() {
        let transcription = Value::Result(Ok(Some(Box::new(Value::Record(vec![(
            "text".into(),
            Value::String("hello world".into()),
        )])))));
        let expected = parse(r#"contains = "world""#);
        assert!(matches!(
            project_transcribe_output(&[transcription], &expected),
            VectorOutcome::Passed
        ));
    }

    // ── EmbedRunner input/output ──

    #[test]
    fn embed_input_default_task_and_no_target_dim() {
        let args = project_embed_input(&parse(r#"text = "hi""#)).unwrap();
        assert_eq!(args.len(), 3);
        assert!(matches!(&args[1], Value::Enum(v) if v == "document"));
        assert!(matches!(&args[2], Value::Option(None)));
    }

    #[test]
    fn embed_input_unknown_task_errors() {
        let e = project_embed_input(&parse(
            r#"text = "hi"
task = "banana""#,
        ))
        .unwrap_err();
        assert!(matches!(e, InvocationError::InputFieldRange { field: "task", .. }));
    }

    #[test]
    fn embed_output_dimensions_match() {
        let vec_val = Value::Result(Ok(Some(Box::new(Value::List(
            (0..64).map(|_| Value::F32(0.125)).collect(),
        )))));
        let expected = parse("dimensions = 64");
        assert!(matches!(
            project_embed_output(&[vec_val], &expected),
            VectorOutcome::Passed
        ));
    }

    #[test]
    fn embed_output_dimensions_mismatch_fails() {
        let vec_val = Value::Result(Ok(Some(Box::new(Value::List(
            (0..32).map(|_| Value::F32(0.125)).collect(),
        )))));
        let expected = parse("dimensions = 64");
        match project_embed_output(&[vec_val], &expected) {
            VectorOutcome::Failed { diff } => assert!(diff.contains("dimensions")),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    // ── TextGenerationRunner input/output ──

    #[test]
    fn text_generation_input_prompt_only() {
        let args = project_text_generation_input(&parse(r#"prompt = "once""#)).unwrap();
        assert_eq!(args.len(), 2);
        assert!(matches!(&args[0], Value::String(s) if s == "once"));
        assert!(matches!(&args[1], Value::Record(_)));
    }

    #[test]
    fn text_generation_output_contains_matches() {
        // Simulate: [token("hello "), token("world"), done(stop-token)]
        let events = Value::List(vec![
            Value::Variant { discriminant: "token".into(), payload: Some(Box::new(Value::String("hello ".into()))) },
            Value::Variant { discriminant: "token".into(), payload: Some(Box::new(Value::String("world".into()))) },
            Value::Variant {
                discriminant: "done".into(),
                payload: Some(Box::new(Value::Enum("stop-token".into()))),
            },
        ]);
        let expected = parse(
            r#"contains = "world"
event-count-ge = 3
stop-reason = "stop-token""#,
        );
        assert!(matches!(
            project_text_generation_output(&[events], &expected),
            VectorOutcome::Passed
        ));
    }

    #[test]
    fn text_generation_output_wrong_stop_reason_fails() {
        let events = Value::List(vec![
            Value::Variant {
                discriminant: "done".into(),
                payload: Some(Box::new(Value::Enum("max-tokens".into()))),
            },
        ]);
        let expected = parse(r#"stop-reason = "stop-token""#);
        match project_text_generation_output(&[events], &expected) {
            VectorOutcome::Failed { diff } => assert!(diff.contains("stop-reason")),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    // ── End-to-end: constructor produces working CapabilityRunner ──

    #[test]
    fn constructors_produce_runners_with_expected_capability_tris() {
        let runtime = Arc::new(Mutex::new(SelectedSyncRuntime::new(RuntimeConfig::default()).unwrap()));
        assert_eq!(
            SpeechRunner::new(Arc::clone(&runtime)).capability(),
            "tegmentum:ai/speech@0.1.0"
        );
        assert_eq!(
            TranscribeRunner::new(Arc::clone(&runtime)).capability(),
            "tegmentum:ai/transcribe@0.1.0"
        );
        assert_eq!(
            EmbedRunner::new(Arc::clone(&runtime)).capability(),
            "tegmentum:ai/embed@0.1.0"
        );
        assert_eq!(
            TextGenerationRunner::new(runtime).capability(),
            "tegmentum:ai/text-generation@0.1.0"
        );
    }

    #[test]
    fn runner_reports_errored_when_composed_wasm_is_empty() {
        let runtime = Arc::new(Mutex::new(SelectedSyncRuntime::new(RuntimeConfig::default()).unwrap()));
        let runner = SpeechRunner::new(runtime);
        let vector = VerificationVector {
            name: "smoke".into(),
            capability: SpeechRunner::CAPABILITY.into(),
            input: parse(r#"text = "hi""#),
            expected: parse("sample-rate = 22050"),
            tolerance: None,
        };
        match runner.run(&vector, &[]) {
            VectorOutcome::Errored { error } => {
                assert!(
                    error.contains("compile") || error.contains("Compile"),
                    "expected compile error, got {error}"
                );
            }
            other => panic!("expected Errored, got {other:?}"),
        }
    }
}
