//! Slice 8d — fat capability runners for cognition-verify.
//!
//! Migrated 2026-10-11 from the raw `wasmtime::Engine` +
//! `wasmtime::component::{Component, Linker, InstancePre, Store,
//! Val}` triad onto `wasmos_runtime_select::SelectedSyncRuntime` +
//! `wasmos_runtime_api::{CompiledComponent, ComponentSource,
//! ExecutionContext, HostImports, Value}` as Session 4(d) of the
//! cognition ADR-0029 arc. The llama-runtime, onnx-runtime, LiteRT,
//! ExecuTorch, TVM, OpenVINO handlers now install on `HostImports`
//! via their Slice-2A `install_on` wires rather than through the
//! `sync_bridge_resource::install_host_call` bridge used in the
//! intermediate 4(b)/4(c) steps.
//!
//! # What lands in this crate
//!
//! [`NativeTextGenerationRunner`] — a
//! [`cognition_verify::CapabilityRunner`] impl backed by native
//! llama.cpp via `host:llama-runtime@0.1.0`.
//!
//! [`NativeSpeechRunner`], [`NativeTranscribeRunner`],
//! [`NativeEmbedRunner`] — ORT-lane runners that additionally
//! wire `host:onnx-runtime@0.1.0`. The three share a
//! [`NativeCapabilityConfig`] + [`ExtraLinker`] seam so slice 8f
//! (`cognition-verify-native-all`) can register additional engine
//! lanes (LiteRT / TVM / OpenVINO) and slice 8f2
//! (`cognition-verify-native-all-executorch`) can add ExecuTorch,
//! all without duplicating the runner shell.
//!
//! # Slice 8g — component compile cache
//!
//! [`ComponentCache`] is a thread-safe cache keyed by SHA-256 of
//! the composed-wasm bytes. Runners chain
//! `.with_component_cache(cache)` at construction; when a vector's
//! `composed_wasm` bytes hash to a key the cache already holds,
//! the runner skips the compile.
//!
//! # Usage sketch
//!
//! ```no_run
//! use cognition_verify::{VerifyRunner, RunnerRegistry};
//! use cognition_verify_native::NativeTextGenerationRunner;
//! use std::path::PathBuf;
//!
//! let runner = NativeTextGenerationRunner::new()
//!     .with_model_dir(PathBuf::from("/path/to/models"))
//!     .with_model_file_name("model.gguf".into());
//!
//! let mut registry = RunnerRegistry::new();
//! registry.insert(
//!     NativeTextGenerationRunner::CAPABILITY,
//!     Box::new(runner),
//! );
//!
//! let verify = VerifyRunner::open("mypkg.cognition".as_ref(), registry).unwrap();
//! let report = verify.run_all().unwrap();
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cognition_manifest::VerificationVector;
use cognition_verify::{
    capabilities::{
        project_embed_input, project_embed_output, project_speech_input,
        project_speech_output, project_text_generation_input,
        project_text_generation_output, project_transcribe_input,
        project_transcribe_output,
    },
    CapabilityRunner, VectorOutcome,
};
use sha2::{Digest as Sha2Digest, Sha256};
use wasmos_host_primitives_w48::onnx::HostOrtRuntime;
use wasmos_runtime_api::wasi::{Preopen as WasiPreopen, WasiEnvironment};
use wasmos_runtime_api::{
    CompileOptions, CompiledComponent, ComponentSource, ExecutionContext,
    HostImports, RuntimeConfig,
};
use wasmos_runtime_select::SelectedSyncRuntime;

/// Install the ADR-0029 `cognition_llama_runtime_host::LlamaRuntimeHost`
/// handler on `imports` via its abstraction-side `install_on` wire.
///
/// Factored out so every runner (text-gen plus the three ORT-lane
/// runners) wires the llama-runtime seam identically.
fn install_llama_runtime(imports: HostImports) -> HostImports {
    cognition_llama_runtime_host::LlamaRuntimeHost::new().install_on(imports)
}

/// Install the ADR-0029 `wasmos_host_primitives_w48::onnx::HostOrtRuntime`
/// handler on `imports` via its abstraction-side `install_on` wire.
fn install_onnx_runtime(imports: HostImports) -> HostImports {
    HostOrtRuntime::new().install_on(imports)
}

/// Slice 8g — thread-safe cache of compiled components keyed by
/// SHA-256 of the composed-wasm bytes.
///
/// A suite running N vectors against the same CMP passes the
/// same `composed_wasm` bytes to each `run()` call. Without a
/// cache each call pays `SelectedSyncRuntime::compile_component`
/// (wasm parse + validate + cranelift compile — seconds for a
/// 100 MB composed artifact). Sharing one cache across all
/// runners in a suite pays that cost once per unique CMP.
///
/// `CompiledComponent` wraps an `Arc<dyn ...>` internally, so
/// cloning is cheap and sharing across threads via [`Arc`] is
/// safe. Cache entries live for the lifetime of the cache — a
/// suite that wants entry eviction wraps this with an outer LRU.
///
/// # Usage
///
/// ```no_run
/// use std::sync::Arc;
/// use cognition_verify_native::{ComponentCache, NativeTextGenerationRunner};
///
/// let cache = Arc::new(ComponentCache::default());
///
/// let text_gen = NativeTextGenerationRunner::new()
///     .with_component_cache(Arc::clone(&cache));
/// // All runners sharing `cache` skip recompile for identical
/// // composed wasms.
/// ```
#[derive(Debug, Default)]
pub struct ComponentCache {
    /// digest → cached CompiledComponent. Guarded by `Mutex`
    /// because the insert path is rare (once per unique CMP) and
    /// the lookup path is short enough that mutex contention
    /// doesn't outweigh the lock overhead vs. a heavier RwLock.
    inner: Mutex<HashMap<[u8; 32], CompiledComponent>>,
}

impl ComponentCache {
    /// Look `wasm_bytes` up + return the cached CompiledComponent,
    /// or compile via [`SelectedSyncRuntime::compile_component`]
    /// on miss + insert + return. The digest is a sha256 of
    /// `wasm_bytes` — same hash a caller who wants to poke the
    /// cache from outside can pre-compute.
    pub fn get_or_compile(
        &self,
        runtime: &SelectedSyncRuntime,
        wasm_bytes: &[u8],
        name: Option<String>,
    ) -> Result<CompiledComponent, String> {
        let digest = sha256_bytes(wasm_bytes);
        {
            let g = self.inner.lock().unwrap();
            if let Some(c) = g.get(&digest) {
                return Ok(c.clone());
            }
        }
        // Compile OUTSIDE the mutex — a 100 MB compile is seconds;
        // holding the lock across it would serialize every runner
        // in a suite even when hitting.
        let compiled = runtime
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::copy_from_slice(wasm_bytes),
                    name,
                },
                CompileOptions::default(),
            )
            .map_err(|e| format!("compile_component: {e:#}"))?;
        let mut g = self.inner.lock().unwrap();
        // Handle the race: another thread may have compiled +
        // inserted while we were compiling. Keep the first
        // inserted value; drop ours (both are semantically
        // identical).
        Ok(g.entry(digest).or_insert(compiled).clone())
    }

    /// Number of unique compiled components cached. Diagnostic
    /// use — a suite that expects a single unique CMP asserts
    /// this stayed at 1 after `run_all()`.
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().len()
    }

    /// True when no components have been cached.
    pub fn is_empty(&self) -> bool {
        self.inner.lock().unwrap().is_empty()
    }
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// Build the base `HostImports` for runners that need
/// `host:llama-runtime@0.1.0` wired. The text-generation runner
/// uses this; the ORT-lane runners add `host:onnx-runtime@0.1.0`
/// on top via [`build_base_imports_fat`].
fn build_base_imports_llama() -> HostImports {
    install_llama_runtime(HostImports::new())
}

/// Build the base `HostImports` for the ORT-lane runners —
/// llama-runtime + onnx-runtime. Any additional engines plug in
/// through the runner's optional [`ExtraLinker`].
fn build_base_imports_fat() -> HostImports {
    install_onnx_runtime(install_llama_runtime(HostImports::new()))
}

/// Build the default `SelectedSyncRuntime`. Each runner builds
/// its own by default; a caller wiring several runners against
/// one shared runtime can swap in a shared instance via
/// `.with_runtime(runtime)`.
fn default_runtime() -> Result<SelectedSyncRuntime, String> {
    SelectedSyncRuntime::new(RuntimeConfig::default())
        .map_err(|e| format!("SelectedSyncRuntime::new: {e:#}"))
}

/// Fat runner for `tegmentum:ai/text-generation.generate`
/// backed by native llama.cpp via `host:llama-runtime@0.1.0`.
///
/// Each `run()` builds a fresh `ExecutionContext` per vector so
/// state doesn't leak between them; the underlying
/// `LlamaCppBackend` is idempotent + process-wide, so per-vector
/// model loading is the cost.
pub struct NativeTextGenerationRunner {
    runtime: Arc<Mutex<SelectedSyncRuntime>>,
    /// Host directory to preopen. When set, the guest reads
    /// `/models/llm/<model_file_name>` from this dir.
    pub(crate) model_dir: Option<PathBuf>,
    /// File name under `model_dir` the guest opens as its
    /// GGUF. Defaults to `"model.gguf"`.
    pub(crate) model_file_name: String,
    /// Slice 8g — optional shared component compile cache.
    pub(crate) component_cache: Option<Arc<ComponentCache>>,
}

impl NativeTextGenerationRunner {
    /// Capability TRI this runner claims. Matches the shipped
    /// `cognition_verify::TextGenerationRunner::CAPABILITY`.
    pub const CAPABILITY: &'static str = "tegmentum:ai/text-generation@0.1.0";

    /// WIT interface name to look up on the guest.
    pub const INTERFACE: &'static str = "tegmentum:ai/text-generation";

    /// Function name inside the interface.
    pub const FUNCTION: &'static str = "generate";

    /// Build a runner against a fresh default `SelectedSyncRuntime`.
    /// Panics only if `SelectedSyncRuntime::new` fails on the
    /// default config — in practice that would require an
    /// adapter-level misconfiguration.
    pub fn new() -> Self {
        Self::try_new().expect("SelectedSyncRuntime::new(default)")
    }

    /// Fallible constructor; returns the underlying runtime
    /// error on failure.
    pub fn try_new() -> Result<Self, String> {
        Ok(Self::with_runtime(default_runtime()?))
    }

    /// Build a runner against an existing (optionally shared)
    /// runtime. `Arc<Mutex<...>>` so several runners in one
    /// suite share compile + instantiation state.
    pub fn with_runtime(runtime: SelectedSyncRuntime) -> Self {
        Self {
            runtime: Arc::new(Mutex::new(runtime)),
            model_dir: None,
            model_file_name: "model.gguf".to_string(),
            component_cache: None,
        }
    }

    /// Share a `SelectedSyncRuntime` arc built by the caller.
    pub fn with_shared_runtime(runtime: Arc<Mutex<SelectedSyncRuntime>>) -> Self {
        Self {
            runtime,
            model_dir: None,
            model_file_name: "model.gguf".to_string(),
            component_cache: None,
        }
    }

    /// Set the host directory to preopen as `/models/llm`.
    pub fn with_model_dir(mut self, dir: PathBuf) -> Self {
        self.model_dir = Some(dir);
        self
    }

    /// Set the file name the guest reads under `/models/llm/`.
    pub fn with_model_file_name(mut self, name: String) -> Self {
        self.model_file_name = name;
        self
    }

    /// Share a [`ComponentCache`] so repeated runs against the
    /// same composed wasm skip the recompile. Slice 8g.
    pub fn with_component_cache(mut self, cache: Arc<ComponentCache>) -> Self {
        self.component_cache = Some(cache);
        self
    }

    /// Clone the shared runtime handle — useful when a caller
    /// builds several runners against the same runtime.
    pub fn runtime(&self) -> Arc<Mutex<SelectedSyncRuntime>> {
        Arc::clone(&self.runtime)
    }

    /// Build the `WasiEnvironment` the text-gen guest needs.
    fn build_wasi(&self) -> Result<WasiEnvironment, String> {
        let mut env = WasiEnvironment::default()
            .inherit_stdout()
            .inherit_stderr()
            .with_env(
                "MODEL_PATH",
                format!("/models/llm/{}", self.model_file_name),
            );
        if let Some(dir) = &self.model_dir {
            if !dir.is_dir() {
                return Err(format!(
                    "model_dir {dir:?} does not exist or isn't a directory"
                ));
            }
            env = env.with_preopen(WasiPreopen::read_only(dir.clone(), "/models/llm"));
        }
        Ok(env)
    }
}

impl Default for NativeTextGenerationRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityRunner for NativeTextGenerationRunner {
    fn capability(&self) -> &str {
        Self::CAPABILITY
    }

    fn run(
        &self,
        vector: &VerificationVector,
        composed_wasm: &[u8],
    ) -> VectorOutcome {
        // 1. Project TOML input → Value args.
        let args = match project_text_generation_input(&vector.input) {
            Ok(v) => v,
            Err(e) => {
                return VectorOutcome::Errored {
                    error: e.to_string(),
                };
            }
        };

        // 2. Compile the composed wasm (cache-aware).
        let runtime = self.runtime.lock().unwrap();
        let component = match &self.component_cache {
            Some(cache) => match cache.get_or_compile(
                &runtime,
                composed_wasm,
                Some(Self::CAPABILITY.into()),
            ) {
                Ok(c) => c,
                Err(e) => return VectorOutcome::Errored { error: e },
            },
            None => match runtime.compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::copy_from_slice(composed_wasm),
                    name: Some(Self::CAPABILITY.into()),
                },
                CompileOptions::default(),
            ) {
                Ok(c) => c,
                Err(e) => {
                    return VectorOutcome::Errored {
                        error: format!("compile_component: {e:#}"),
                    };
                }
            },
        };

        // 3. Build HostImports + WasiEnvironment.
        let wasi = match self.build_wasi() {
            Ok(w) => w,
            Err(e) => return VectorOutcome::Errored { error: e },
        };
        let imports = build_base_imports_llama();
        let ctx = ExecutionContext::new()
            .with_wasi(wasi)
            .with_host_imports(imports);

        // 4. Instantiate + call_export.
        let mut instance = match runtime.instantiate(&component, ctx) {
            Ok(i) => i,
            Err(e) => {
                return VectorOutcome::Errored {
                    error: format!("instantiate: {e:#}"),
                };
            }
        };
        let export_name = format!("{}#{}", Self::INTERFACE, Self::FUNCTION);
        let results = match instance.call_export(&export_name, &args) {
            Ok(r) => r,
            Err(e) => {
                return VectorOutcome::Errored {
                    error: format!("call_export({export_name}): {e:#}"),
                };
            }
        };

        project_text_generation_output(&results, &vector.expected)
    }
}

// ─────────────────────────────────────────────────────────────
// Slice 8e — ORT-lane runners on top of host:onnx-runtime
// ─────────────────────────────────────────────────────────────

/// One preopen the composed wasm reads from — a host directory
/// mounted at a guest path with read-only file permissions.
/// Runners take `Vec<Preopen>` in the builder so a CMP that
/// expects several fixture roots (model file + input fixtures,
/// say) can wire them all through one call.
///
/// Mirrors [`wasmos_runtime_api::wasi::Preopen`] with the
/// pre-migration two-field shape kept for API stability.
#[derive(Debug, Clone)]
pub struct Preopen {
    pub host: PathBuf,
    pub guest: String,
}

impl Preopen {
    pub fn new(host: impl Into<PathBuf>, guest: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            guest: guest.into(),
        }
    }
}

/// Extra host-imports wiring a caller plugs after the base
/// `wasi:* + host:onnx-runtime + host:llama-runtime` registration.
/// Slice 8f (`cognition-verify-native-all`) uses this to register
/// the remaining engine lanes (LiteRT / TVM / OpenVINO) without
/// duplicating the runner shell; slice 8f2
/// (`cognition-verify-native-all-executorch`) adds ExecuTorch.
///
/// Migrated 2026-10-11 from the pre-ADR-0029 signature
/// `(&Engine, &Component, &mut Linker<NativeHostState>) -> Result<(), String>`.
/// The new signature takes + returns `HostImports` so handlers
/// can install via their `install_on` wires.
pub type ExtraLinker = Arc<
    dyn Fn(HostImports) -> Result<HostImports, String>
        + Send
        + Sync,
>;

pub(crate) struct NativeCapabilityConfig {
    pub(crate) runtime: Arc<Mutex<SelectedSyncRuntime>>,
    pub(crate) preopens: Vec<Preopen>,
    pub(crate) envs: Vec<(String, String)>,
    pub(crate) args: Vec<String>,
    /// Slice 8g — shared component compile cache.
    pub(crate) component_cache: Option<Arc<ComponentCache>>,
    /// Slice 8f — extra host-imports wiring.
    pub(crate) extra_linker: Option<ExtraLinker>,
}

impl NativeCapabilityConfig {
    fn new(runtime: Arc<Mutex<SelectedSyncRuntime>>) -> Self {
        Self {
            runtime,
            preopens: Vec::new(),
            envs: Vec::new(),
            args: Vec::new(),
            component_cache: None,
            extra_linker: None,
        }
    }
}

/// Build the `WasiEnvironment` used by every 8e-lane runner:
/// honor the caller's preopens + envs + args, always inherit
/// stdio for visibility under `--nocapture`.
fn build_wasi_env_fat(cfg: &NativeCapabilityConfig) -> Result<WasiEnvironment, String> {
    let mut env = WasiEnvironment::default()
        .inherit_stdout()
        .inherit_stderr();
    for preopen in &cfg.preopens {
        if !preopen.host.is_dir() {
            return Err(format!(
                "preopen host path {:?} does not exist or isn't a directory",
                preopen.host
            ));
        }
        env = env.with_preopen(WasiPreopen::read_only(
            preopen.host.clone(),
            preopen.guest.clone(),
        ));
    }
    for (k, v) in &cfg.envs {
        env = env.with_env(k.clone(), v.clone());
    }
    if !cfg.args.is_empty() {
        env = env.with_args(cfg.args.iter().cloned());
    }
    Ok(env)
}

/// Compile `composed_wasm` through the shared cache (or directly).
fn compile_cached(
    cfg: &NativeCapabilityConfig,
    runtime: &SelectedSyncRuntime,
    composed_wasm: &[u8],
    name: &str,
) -> Result<CompiledComponent, String> {
    match &cfg.component_cache {
        Some(cache) => cache.get_or_compile(runtime, composed_wasm, Some(name.into())),
        None => runtime
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::copy_from_slice(composed_wasm),
                    name: Some(name.into()),
                },
                CompileOptions::default(),
            )
            .map_err(|e| format!("compile_component: {e:#}")),
    }
}

/// Common body of the three 8e-lane runners — differs only in
/// the WIT interface / function names + which projectors run on
/// the returned values.
fn run_fat_capability(
    cfg: &NativeCapabilityConfig,
    composed_wasm: &[u8],
    interface: &str,
    function: &str,
    args: Vec<wasmos_runtime_api::Value>,
) -> Result<Vec<wasmos_runtime_api::Value>, String> {
    let runtime = cfg.runtime.lock().unwrap();
    let component = compile_cached(cfg, &runtime, composed_wasm, interface)?;

    let wasi = build_wasi_env_fat(cfg)?;
    let mut imports = build_base_imports_fat();
    if let Some(extra) = &cfg.extra_linker {
        imports = extra(imports)?;
    }
    let ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_host_imports(imports);

    let mut instance = runtime
        .instantiate(&component, ctx)
        .map_err(|e| format!("instantiate: {e:#}"))?;

    let export_name = format!("{interface}#{function}");
    instance
        .call_export(&export_name, &args)
        .map_err(|e| format!("call_export({export_name}): {e:#}"))
}

/// Fat runner for `tegmentum:ai/speech.synthesize`.
pub struct NativeSpeechRunner {
    pub(crate) cfg: NativeCapabilityConfig,
}

impl NativeSpeechRunner {
    pub const CAPABILITY: &'static str = "tegmentum:ai/speech@0.1.0";
    pub const INTERFACE: &'static str = "tegmentum:ai/speech";
    pub const FUNCTION: &'static str = "synthesize";

    /// Build a runner against a fresh default `SelectedSyncRuntime`.
    pub fn new() -> Self {
        Self::try_new().expect("SelectedSyncRuntime::new(default)")
    }

    pub fn try_new() -> Result<Self, String> {
        Ok(Self::with_runtime(default_runtime()?))
    }

    pub fn with_runtime(runtime: SelectedSyncRuntime) -> Self {
        Self {
            cfg: NativeCapabilityConfig::new(Arc::new(Mutex::new(runtime))),
        }
    }

    pub fn with_shared_runtime(runtime: Arc<Mutex<SelectedSyncRuntime>>) -> Self {
        Self {
            cfg: NativeCapabilityConfig::new(runtime),
        }
    }

    pub fn with_preopen(mut self, preopen: Preopen) -> Self {
        self.cfg.preopens.push(preopen);
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.cfg.envs.push((key.into(), value.into()));
        self
    }

    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.cfg.args = args;
        self
    }

    pub fn with_component_cache(mut self, cache: Arc<ComponentCache>) -> Self {
        self.cfg.component_cache = Some(cache);
        self
    }

    pub fn with_extra_linker(mut self, extra: ExtraLinker) -> Self {
        self.cfg.extra_linker = Some(extra);
        self
    }

    pub fn runtime(&self) -> Arc<Mutex<SelectedSyncRuntime>> {
        Arc::clone(&self.cfg.runtime)
    }
}

impl Default for NativeSpeechRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityRunner for NativeSpeechRunner {
    fn capability(&self) -> &str {
        Self::CAPABILITY
    }

    fn run(&self, vector: &VerificationVector, composed_wasm: &[u8]) -> VectorOutcome {
        let args = match project_speech_input(&vector.input) {
            Ok(v) => v,
            Err(e) => return VectorOutcome::Errored { error: e.to_string() },
        };
        match run_fat_capability(
            &self.cfg,
            composed_wasm,
            Self::INTERFACE,
            Self::FUNCTION,
            args,
        ) {
            Ok(results) => project_speech_output(&results, &vector.expected),
            Err(e) => VectorOutcome::Errored { error: e },
        }
    }
}

/// Fat runner for `tegmentum:ai/transcribe.transcribe`.
pub struct NativeTranscribeRunner {
    pub(crate) cfg: NativeCapabilityConfig,
}

impl NativeTranscribeRunner {
    pub const CAPABILITY: &'static str = "tegmentum:ai/transcribe@0.1.0";
    pub const INTERFACE: &'static str = "tegmentum:ai/transcribe";
    pub const FUNCTION: &'static str = "transcribe";

    pub fn new() -> Self {
        Self::try_new().expect("SelectedSyncRuntime::new(default)")
    }

    pub fn try_new() -> Result<Self, String> {
        Ok(Self::with_runtime(default_runtime()?))
    }

    pub fn with_runtime(runtime: SelectedSyncRuntime) -> Self {
        Self {
            cfg: NativeCapabilityConfig::new(Arc::new(Mutex::new(runtime))),
        }
    }

    pub fn with_shared_runtime(runtime: Arc<Mutex<SelectedSyncRuntime>>) -> Self {
        Self {
            cfg: NativeCapabilityConfig::new(runtime),
        }
    }

    pub fn with_preopen(mut self, preopen: Preopen) -> Self {
        self.cfg.preopens.push(preopen);
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.cfg.envs.push((key.into(), value.into()));
        self
    }

    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.cfg.args = args;
        self
    }

    pub fn with_component_cache(mut self, cache: Arc<ComponentCache>) -> Self {
        self.cfg.component_cache = Some(cache);
        self
    }

    pub fn with_extra_linker(mut self, extra: ExtraLinker) -> Self {
        self.cfg.extra_linker = Some(extra);
        self
    }

    pub fn runtime(&self) -> Arc<Mutex<SelectedSyncRuntime>> {
        Arc::clone(&self.cfg.runtime)
    }
}

impl Default for NativeTranscribeRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityRunner for NativeTranscribeRunner {
    fn capability(&self) -> &str {
        Self::CAPABILITY
    }

    fn run(&self, vector: &VerificationVector, composed_wasm: &[u8]) -> VectorOutcome {
        let args = match project_transcribe_input(&vector.input) {
            Ok(v) => v,
            Err(e) => return VectorOutcome::Errored { error: e.to_string() },
        };
        match run_fat_capability(
            &self.cfg,
            composed_wasm,
            Self::INTERFACE,
            Self::FUNCTION,
            args,
        ) {
            Ok(results) => project_transcribe_output(&results, &vector.expected),
            Err(e) => VectorOutcome::Errored { error: e },
        }
    }
}

/// Fat runner for `tegmentum:ai/embed.embed`.
pub struct NativeEmbedRunner {
    pub(crate) cfg: NativeCapabilityConfig,
}

impl NativeEmbedRunner {
    pub const CAPABILITY: &'static str = "tegmentum:ai/embed@0.1.0";
    pub const INTERFACE: &'static str = "tegmentum:ai/embed";
    pub const FUNCTION: &'static str = "embed";

    pub fn new() -> Self {
        Self::try_new().expect("SelectedSyncRuntime::new(default)")
    }

    pub fn try_new() -> Result<Self, String> {
        Ok(Self::with_runtime(default_runtime()?))
    }

    pub fn with_runtime(runtime: SelectedSyncRuntime) -> Self {
        Self {
            cfg: NativeCapabilityConfig::new(Arc::new(Mutex::new(runtime))),
        }
    }

    pub fn with_shared_runtime(runtime: Arc<Mutex<SelectedSyncRuntime>>) -> Self {
        Self {
            cfg: NativeCapabilityConfig::new(runtime),
        }
    }

    pub fn with_preopen(mut self, preopen: Preopen) -> Self {
        self.cfg.preopens.push(preopen);
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.cfg.envs.push((key.into(), value.into()));
        self
    }

    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.cfg.args = args;
        self
    }

    pub fn with_component_cache(mut self, cache: Arc<ComponentCache>) -> Self {
        self.cfg.component_cache = Some(cache);
        self
    }

    pub fn with_extra_linker(mut self, extra: ExtraLinker) -> Self {
        self.cfg.extra_linker = Some(extra);
        self
    }

    pub fn runtime(&self) -> Arc<Mutex<SelectedSyncRuntime>> {
        Arc::clone(&self.cfg.runtime)
    }
}

impl Default for NativeEmbedRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityRunner for NativeEmbedRunner {
    fn capability(&self) -> &str {
        Self::CAPABILITY
    }

    fn run(&self, vector: &VerificationVector, composed_wasm: &[u8]) -> VectorOutcome {
        let args = match project_embed_input(&vector.input) {
            Ok(v) => v,
            Err(e) => return VectorOutcome::Errored { error: e.to_string() },
        };
        match run_fat_capability(
            &self.cfg,
            composed_wasm,
            Self::INTERFACE,
            Self::FUNCTION,
            args,
        ) {
            Ok(results) => project_embed_output(&results, &vector.expected),
            Err(e) => VectorOutcome::Errored { error: e },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_reports_expected_capability() {
        let runner = NativeTextGenerationRunner::new();
        assert_eq!(runner.capability(), "tegmentum:ai/text-generation@0.1.0");
    }

    // ── Slice 8g ComponentCache ──

    #[test]
    fn component_cache_new_is_empty() {
        let c = ComponentCache::default();
        assert!(c.is_empty());
        assert_eq!(c.len(), 0);
    }

    #[test]
    fn component_cache_rejects_empty_wasm() {
        let runtime = default_runtime().unwrap();
        let c = ComponentCache::default();
        let err = c.get_or_compile(&runtime, &[], Some("empty".into())).unwrap_err();
        assert!(
            err.contains("compile_component") || err.contains("compile"),
            "expected compile error, got: {err}"
        );
        // Nothing cached after a failed compile.
        assert!(c.is_empty());
    }

    #[test]
    fn sha256_bytes_is_stable() {
        let a = sha256_bytes(b"hello");
        let b = sha256_bytes(b"hello");
        assert_eq!(a, b);
        // Sha256("hello") — known vector.
        let expected: [u8; 32] = [
            0x2c, 0xf2, 0x4d, 0xba, 0x5f, 0xb0, 0xa3, 0x0e,
            0x26, 0xe8, 0x3b, 0x2a, 0xc5, 0xb9, 0xe2, 0x9e,
            0x1b, 0x16, 0x1e, 0x5c, 0x1f, 0xa7, 0x42, 0x5e,
            0x73, 0x04, 0x33, 0x62, 0x93, 0x8b, 0x98, 0x24,
        ];
        assert_eq!(a, expected);
    }

    #[test]
    fn runner_with_component_cache_is_chainable() {
        let cache = Arc::new(ComponentCache::default());
        let runner = NativeTextGenerationRunner::new()
            .with_component_cache(Arc::clone(&cache));
        assert!(runner.component_cache.is_some());
    }

    #[test]
    fn builder_setters_are_chainable() {
        let runner = NativeTextGenerationRunner::new()
            .with_model_dir(PathBuf::from("/tmp/models"))
            .with_model_file_name("qwen.gguf".into());
        assert_eq!(
            runner.model_dir.as_deref(),
            Some(PathBuf::from("/tmp/models").as_path())
        );
        assert_eq!(runner.model_file_name, "qwen.gguf");
    }

    #[test]
    fn errored_when_composed_wasm_is_empty() {
        let runner = NativeTextGenerationRunner::new()
            .with_model_dir(PathBuf::from("/tmp"));
        let vector = VerificationVector {
            name: "smoke".into(),
            capability: NativeTextGenerationRunner::CAPABILITY.into(),
            input: toml::from_str(r#"prompt = "hi""#).unwrap(),
            expected: toml::from_str(r#"contains = "world""#).unwrap(),
            tolerance: None,
        };
        assert!(matches!(runner.run(&vector, &[]), VectorOutcome::Errored { .. }));
    }

    // ── ORT-lane runner constructors + errored branches ──

    #[test]
    fn native_speech_runner_constructor_reports_capability() {
        let runner = NativeSpeechRunner::new();
        assert_eq!(runner.capability(), "tegmentum:ai/speech@0.1.0");
    }

    #[test]
    fn native_transcribe_runner_constructor_reports_capability() {
        let runner = NativeTranscribeRunner::new();
        assert_eq!(runner.capability(), "tegmentum:ai/transcribe@0.1.0");
    }

    #[test]
    fn native_embed_runner_constructor_reports_capability() {
        let runner = NativeEmbedRunner::new();
        assert_eq!(runner.capability(), "tegmentum:ai/embed@0.1.0");
    }

    #[test]
    fn preopen_new_constructs_with_conversion() {
        let p = Preopen::new("/tmp/models", "/models");
        assert_eq!(p.host, PathBuf::from("/tmp/models"));
        assert_eq!(p.guest, "/models");
    }

    #[test]
    fn native_speech_runner_setters_chain() {
        let runner = NativeSpeechRunner::new()
            .with_preopen(Preopen::new("/tmp/models", "/models"))
            .with_env("LOG", "1")
            .with_args(vec!["prog".into(), "arg".into()]);
        assert_eq!(runner.cfg.preopens.len(), 1);
        assert_eq!(runner.cfg.envs, vec![("LOG".into(), "1".into())]);
        assert_eq!(runner.cfg.args, vec!["prog".to_string(), "arg".into()]);
    }

    #[test]
    fn ort_lane_runners_with_component_cache_are_chainable() {
        let cache = Arc::new(ComponentCache::default());
        let s = NativeSpeechRunner::new()
            .with_component_cache(Arc::clone(&cache));
        let t = NativeTranscribeRunner::new()
            .with_component_cache(Arc::clone(&cache));
        let e = NativeEmbedRunner::new().with_component_cache(cache);
        assert!(s.cfg.component_cache.is_some());
        assert!(t.cfg.component_cache.is_some());
        assert!(e.cfg.component_cache.is_some());
    }

    #[test]
    fn native_speech_runner_errored_on_empty_wasm() {
        let runner = NativeSpeechRunner::new();
        let vector = VerificationVector {
            name: "smoke".into(),
            capability: NativeSpeechRunner::CAPABILITY.into(),
            input: toml::from_str(r#"text = "hi""#).unwrap(),
            expected: toml::from_str(r#"sample-rate = 22050"#).unwrap(),
            tolerance: None,
        };
        assert!(matches!(runner.run(&vector, &[]), VectorOutcome::Errored { .. }));
    }

    #[test]
    fn native_transcribe_runner_errored_on_empty_wasm() {
        let runner = NativeTranscribeRunner::new();
        let vector = VerificationVector {
            name: "smoke".into(),
            capability: NativeTranscribeRunner::CAPABILITY.into(),
            input: toml::from_str(
                r#"[audio]
sample-rate = 16000
channels = 1
samples-len = 8000"#,
            )
            .unwrap(),
            expected: toml::from_str(r#"text = "hello""#).unwrap(),
            tolerance: None,
        };
        assert!(matches!(runner.run(&vector, &[]), VectorOutcome::Errored { .. }));
    }

    #[test]
    fn native_embed_runner_errored_on_empty_wasm() {
        let runner = NativeEmbedRunner::new();
        let vector = VerificationVector {
            name: "smoke".into(),
            capability: NativeEmbedRunner::CAPABILITY.into(),
            input: toml::from_str(r#"text = "hi""#).unwrap(),
            expected: toml::from_str("dimensions = 768").unwrap(),
            tolerance: None,
        };
        assert!(matches!(runner.run(&vector, &[]), VectorOutcome::Errored { .. }));
    }

    #[test]
    fn errored_when_model_dir_missing() {
        let runner = NativeTextGenerationRunner::new()
            .with_model_dir(PathBuf::from("/this/does/not/exist"));
        let vector = VerificationVector {
            name: "smoke".into(),
            capability: NativeTextGenerationRunner::CAPABILITY.into(),
            input: toml::from_str(r#"prompt = "hi""#).unwrap(),
            expected: toml::from_str(r#"contains = "world""#).unwrap(),
            tolerance: None,
        };
        assert!(matches!(runner.run(&vector, &[]), VectorOutcome::Errored { .. }));
    }
}
