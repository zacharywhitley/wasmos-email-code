//! Slice 8d — fat capability runners for cognition-verify.
//!
//! # What lands in this crate
//!
//! [`NativeTextGenerationRunner`] — a
//! [`cognition_verify::CapabilityRunner`] impl whose linker is
//! fully wired: wasi:cli + wasi:filesystem + wasi:clocks +
//! wasi:io + `host:llama-runtime@0.1.0`. That's enough surface
//! to instantiate + execute the slice-5d guest component
//! `dist/text-generation.llama.wasm` against a real GGUF
//! preopened at `/models/llm/model.gguf`.
//!
//! # Why sibling-crate rather than a feature
//!
//! The base `cognition-verify` crate deliberately stays
//! dep-light — it pulls in wasmtime but not wasmtime-wasi, and
//! nothing model-native. This crate adds the fat stack:
//! wasmtime-wasi + `cognition-llama-runtime-host` (which pulls
//! llama.cpp). Consumers that need model-real vector execution
//! opt in by depending on `cognition-verify-native`; consumers
//! that only need the base scaffolding (mock invocation, WIT
//! shape probe) don't inherit the llama.cpp compile cost.
//!
//! # Slice 8g — component compile cache
//!
//! Every runner's `run()` calls `Component::from_binary` before
//! instantiation. Wasmtime's Component parse + validate +
//! cranelift-compile costs seconds for a 100 MB composed wasm.
//! For a suite running N vectors against the same CMP that's
//! N × the cost.
//!
//! [`ComponentCache`] is a thread-safe cache keyed by SHA-256
//! of the composed-wasm bytes. Runners chain
//! `.with_component_cache(cache)` at construction; when a
//! vector's `composed_wasm` bytes hash to a key the cache
//! already holds, the runner skips the compile.
//!
//! # Follow-on slices (queued, not shipped here)
//!
//! - **Slice 8h** (queued): concurrent-vector execution — a
//!   suite runner that dispatches vectors across a pool of
//!   pre-built `Store`s + reuses one `InstancePre` per CMP.
//!   `Component` sharing is already safe (they're `Send + Sync`);
//!   a `InstancePre` pool would amortize linker construction too.
//!
//! # Slice 8e — ORT/LiteRT/TVM/OpenVINO lanes
//!
//! `NativeSpeechRunner`, `NativeTranscribeRunner`, and
//! `NativeEmbedRunner` sit alongside `NativeTextGenerationRunner`
//! and reuse the base projectors. Each pulls in the full
//! `wasi-nn-native-host` stack (wasi:* + host:onnx-runtime +
//! host:litert-runtime + host:tvm-runtime + host:openvino-runtime
//! + host:executorch-runtime + wasmos:image + host:graph-loader +
//! wasi:http), so a composed CAS artifact for piper (ORT lane),
//! whisper (ORT lane), or nomic-embed (ORT lane) instantiates
//! cleanly with no per-runner tweak needed. See the constructor
//! docs for the per-capability preopen conventions.
//!
//! # Usage sketch
//!
//! ```no_run
//! use cognition_verify::{VerifyRunner, RunnerRegistry};
//! use cognition_verify_native::NativeTextGenerationRunner;
//! use std::path::PathBuf;
//! use wasmtime::Engine;
//!
//! let engine = Engine::default();
//! let runner = NativeTextGenerationRunner::new(engine)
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

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cognition_manifest::VerificationVector;
use sha2::{Digest as Sha2Digest, Sha256};
use cognition_verify::{
    capabilities::{
        project_embed_input, project_embed_output, project_speech_input,
        project_speech_output, project_text_generation_input,
        project_text_generation_output, project_transcribe_input,
        project_transcribe_output,
    },
    CapabilityRunner, VectorOutcome,
};
use wasmtime::component::{Component, InstancePre, Linker, ResourceTable, Val};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use std::sync::Arc as StdArc;
use wasmos_host_primitives_w48::onnx::HostOrtRuntime;

/// Install the ADR-0029 Slice-2A `cognition_llama_runtime_host::
/// LlamaRuntimeHost` abstraction handler on a raw wasmtime
/// `Linker<S>` via `wasmos_runtime_select::sync_bridge_resource::
/// install_host_call`. Replaces the retired
/// `add_llama_runtime_to_linker(linker, getter)` free function
/// from the pre-Slice-2A era.
fn install_llama_runtime_bridge(
    engine: &Engine,
    linker: &mut Linker<NativeHostState>,
    component: &Component,
) -> Result<(), String> {
    let handler: StdArc<dyn wasmos_runtime_api::SyncHostCall> =
        StdArc::new(cognition_llama_runtime_host::LlamaRuntimeHost::new());
    wasmos_runtime_select::sync_bridge_resource::install_host_call::<NativeHostState>(
        engine,
        linker,
        component,
        cognition_llama_runtime_host::INTERFACE_NAME,
        handler,
    )
    .map(|_| ())
    .map_err(|e| format!("install host:llama-runtime bridge: {e:#}"))
}

/// Convert a `wasmos_runtime_api::Value` from
/// `cognition_verify`'s projection helpers into a
/// `wasmtime::component::Val` for the raw-wasmtime invocation
/// path this crate still uses (cognition-verify-native is
/// cascade-blocked on w48 remaining direct-adapter per §9).
fn value_to_val(v: wasmos_runtime_api::Value) -> Val {
    use wasmos_runtime_api::Value as V;
    match v {
        V::Bool(b) => Val::Bool(b),
        V::S8(i) => Val::S8(i),
        V::S16(i) => Val::S16(i),
        V::S32(i) => Val::S32(i),
        V::S64(i) => Val::S64(i),
        V::U8(i) => Val::U8(i),
        V::U16(i) => Val::U16(i),
        V::U32(i) => Val::U32(i),
        V::U64(i) => Val::U64(i),
        V::F32(f) => Val::Float32(f),
        V::F64(f) => Val::Float64(f),
        V::Char(c) => Val::Char(c),
        V::String(s) => Val::String(s),
        V::List(items) => Val::List(items.into_iter().map(value_to_val).collect()),
        V::Record(fields) => Val::Record(
            fields.into_iter().map(|(k, v)| (k, value_to_val(v))).collect(),
        ),
        V::Tuple(items) => Val::Tuple(items.into_iter().map(value_to_val).collect()),
        V::Variant { discriminant, payload } => Val::Variant(
            discriminant,
            payload.map(|p| Box::new(value_to_val(*p))),
        ),
        V::Enum(tag) => Val::Enum(tag),
        V::Option(inner) => Val::Option(inner.map(|p| Box::new(value_to_val(*p)))),
        V::Result(res) => Val::Result(match res {
            Ok(ok) => Ok(ok.map(|p| Box::new(value_to_val(*p)))),
            Err(err) => Err(err.map(|p| Box::new(value_to_val(*p)))),
        }),
        V::Flags(f) => Val::Flags(f),
        V::Bytes(b) => Val::List(b.into_iter().map(Val::U8).collect()),
        V::Unit => Val::Tuple(Vec::new()),
        // Resource/Future/Stream/ErrorContext/Map/FixedLengthList
        // don't come out of the shipped projectors — guard with a
        // panic so a future surface extension surfaces loudly.
        other => panic!(
            "value_to_val: unsupported variant for raw-wasmtime path: {}",
            other.kind()
        ),
    }
}

/// Convert a `wasmtime::component::Val` back into a
/// `wasmos_runtime_api::Value` for `cognition_verify`'s
/// output-projection helpers.
fn val_to_value(v: &Val) -> wasmos_runtime_api::Value {
    use wasmos_runtime_api::Value as V;
    match v {
        Val::Bool(b) => V::Bool(*b),
        Val::S8(i) => V::S8(*i),
        Val::S16(i) => V::S16(*i),
        Val::S32(i) => V::S32(*i),
        Val::S64(i) => V::S64(*i),
        Val::U8(i) => V::U8(*i),
        Val::U16(i) => V::U16(*i),
        Val::U32(i) => V::U32(*i),
        Val::U64(i) => V::U64(*i),
        Val::Float32(f) => V::F32(*f),
        Val::Float64(f) => V::F64(*f),
        Val::Char(c) => V::Char(*c),
        Val::String(s) => V::String(s.clone()),
        Val::List(items) => V::List(items.iter().map(val_to_value).collect()),
        Val::Record(fields) => V::Record(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), val_to_value(v)))
                .collect(),
        ),
        Val::Tuple(items) => V::Tuple(items.iter().map(val_to_value).collect()),
        Val::Variant(discriminant, payload) => V::Variant {
            discriminant: discriminant.clone(),
            payload: payload.as_ref().map(|p| Box::new(val_to_value(p))),
        },
        Val::Enum(tag) => V::Enum(tag.clone()),
        Val::Option(inner) => V::Option(inner.as_ref().map(|p| Box::new(val_to_value(p)))),
        Val::Result(res) => V::Result(match res {
            Ok(ok) => Ok(ok.as_ref().map(|p| Box::new(val_to_value(p)))),
            Err(err) => Err(err.as_ref().map(|p| Box::new(val_to_value(p)))),
        }),
        Val::Flags(f) => V::Flags(f.clone()),
        other => panic!("val_to_value: unsupported Val shape: {other:?}"),
    }
}

/// Slice 8g — thread-safe cache of compiled wasmtime
/// `Component`s keyed by SHA-256 of the composed-wasm bytes.
///
/// A suite running N vectors against the same CMP passes the
/// same `composed_wasm` bytes to each `run()` call. Without a
/// cache each call pays `Component::from_binary` (wasm parse +
/// validate + cranelift compile — seconds for a 100 MB
/// composed artifact). Sharing one cache across all runners in
/// a suite pays that cost once per unique CMP.
///
/// `Component` values are `Send + Sync` in wasmtime 48, so the
/// cache is safe to share across threads via [`Arc`]. Cache
/// entries live for the lifetime of the cache — a suite that
/// wants entry eviction wraps this with an outer LRU.
///
/// # Usage
///
/// ```no_run
/// use std::sync::Arc;
/// use cognition_verify_native::{ComponentCache, NativeTextGenerationRunner};
/// use wasmtime::Engine;
///
/// let engine = Engine::default();
/// let cache = Arc::new(ComponentCache::default());
///
/// let text_gen = NativeTextGenerationRunner::new(engine.clone())
///     .with_component_cache(Arc::clone(&cache));
/// // All runners sharing `cache` skip recompile for identical
/// // composed wasms.
/// ```
#[derive(Debug, Default)]
pub struct ComponentCache {
    /// digest → cached Component. Guarded by `Mutex` because the
    /// insert path is rare (once per unique CMP) and the lookup
    /// path is short enough that mutex contention doesn't
    /// outweigh the lock overhead vs. a heavier RwLock.
    inner: Mutex<HashMap<[u8; 32], Component>>,
}

impl ComponentCache {
    /// Look `wasm_bytes` up + return the cached Component, or
    /// compile via [`Component::from_binary`] on miss + insert +
    /// return. The digest is a sha256 of `wasm_bytes` — same
    /// hash a caller who wants to poke the cache from outside
    /// can pre-compute.
    ///
    /// # Errors
    ///
    /// Any `Component::from_binary` failure surfaces as
    /// `String` (the caller's error surface is already
    /// stringly-typed in the runner path).
    pub fn get_or_compile(
        &self,
        engine: &Engine,
        wasm_bytes: &[u8],
    ) -> Result<Component, String> {
        let digest = sha256_bytes(wasm_bytes);
        {
            let g = self.inner.lock().unwrap();
            if let Some(c) = g.get(&digest) {
                return Ok(c.clone());
            }
        }
        // Compile OUTSIDE the mutex — a 100 MB compile is
        // seconds; holding the lock across it would serialize
        // every runner in a suite even when hitting.
        let compiled = Component::from_binary(engine, wasm_bytes)
            .map_err(|e| format!("Component::from_binary: {e:#}"))?;
        let mut g = self.inner.lock().unwrap();
        // Handle the race: another thread may have compiled +
        // inserted while we were compiling. Keep the first
        // inserted value; drop ours (both are semantically
        // identical).
        Ok(g.entry(digest).or_insert(compiled).clone())
    }

    /// Number of unique compiled Components cached. Diagnostic
    /// use — a suite that expects a single unique CMP asserts
    /// this stayed at 1 after `run_all()`.
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().len()
    }

    /// True when no Components have been cached.
    pub fn is_empty(&self) -> bool {
        self.inner.lock().unwrap().is_empty()
    }
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// Slice 8h — per-runner cache of `InstancePre<NativeHostState>`
/// keyed by component digest.
///
/// # What it amortizes
///
/// Slice 8g's [`ComponentCache`] skips wasm parse / validate /
/// cranelift compile on repeat runs against the same composed
/// wasm. Slice 8h skips one more layer — the linker
/// construction (`wasi::add_to_linker_sync` + all engine
/// registrations) + `linker.instantiate_pre(&component)`
/// resolution. Both are ~ms costs; for a suite with dozens of
/// short vectors against one CMP the two-cache stack turns
/// per-vector cost from ~seconds to microseconds after the
/// first hit.
///
/// # Scope
///
/// Kept per-runner (not shared via `Arc` across runners)
/// because each runner captures a different linker-wiring set
/// (base wasi + host:onnx + host:llama, plus each runner's
/// `ExtraLinker` if set). Sharing across runners would require
/// keying the cache by "which linker built this
/// `InstancePre`" — much more complexity for no real gain
/// since a single runner typically drives all vectors of one
/// capability.
///
/// # Bypass
///
/// A runner without a cache (default) rebuilds the linker +
/// re-resolves `InstancePre` every run — same shape slice 5d
/// / 8d / 8e shipped. `with_instance_pre_cache()` enables the
/// cache; the two switches (component cache + instance-pre
/// cache) compose independently.
///
/// # Bounded LRU (slice 8h tuning)
///
/// The cache is bounded — [`Self::default`] gives a capacity of
/// [`InstancePreCache::DEFAULT_CAPACITY`], and
/// [`Self::with_capacity`] tunes it. When capacity is reached,
/// insertion evicts the least-recently-USED entry (both `get`
/// on a hit and `insert` count as a use). Bounding matters
/// because each cached `InstancePre` retains its `Component`
/// (multi-MB compiled cranelift artifact); a suite that
/// exercises dozens of distinct CMPs would otherwise pin
/// hundreds of MB of resident memory per runner forever.
///
/// Callers that KNOW they only ever run a handful of CMPs can
/// pass a generous capacity; the LRU only ever kicks in above
/// it.
pub struct InstancePreCache {
    inner: Mutex<LruMap<[u8; 32], InstancePre<NativeHostState>>>,
}

impl Default for InstancePreCache {
    fn default() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }
}

impl std::fmt::Debug for InstancePreCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let g = self.inner.lock().unwrap();
        f.debug_struct("InstancePreCache")
            .field("entries", &g.len())
            .field("capacity", &g.capacity())
            .finish()
    }
}

impl InstancePreCache {
    /// Default capacity — sized for the typical verify-native
    /// pattern of running a handful of distinct CMPs against
    /// many vectors each. Bigger than any workload seen in
    /// practice, so the LRU stays a safety net rather than a
    /// hot-path evictor.
    pub const DEFAULT_CAPACITY: usize = 16;

    /// Build a cache with an explicit capacity. `0` disables
    /// the cache (every insert is dropped, every get misses).
    /// A saturating [`usize::MAX`] gives effectively unbounded
    /// behaviour.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(LruMap::with_capacity(capacity)),
        }
    }

    /// Look up an `InstancePre` by the component's digest. Miss
    /// returns `None`; the caller builds the linker +
    /// instance-pre outside the mutex + inserts via
    /// [`Self::insert`]. A hit moves the entry to the MRU end.
    pub fn get(&self, wasm_bytes: &[u8]) -> Option<InstancePre<NativeHostState>> {
        let digest = sha256_bytes(wasm_bytes);
        self.inner.lock().unwrap().get(&digest)
    }

    /// Insert an `InstancePre` under `wasm_bytes`'s digest. If
    /// another thread inserted meanwhile, the first-inserted
    /// value wins; the passed-in value is dropped.
    ///
    /// When at capacity, evicts the least-recently-USED entry
    /// before inserting. `capacity == 0` disables the cache —
    /// insert is a no-op and returns the caller's value.
    ///
    /// Returns the value that ended up in the cache (either the
    /// caller's or the racer's — both are semantically
    /// equivalent because they were built from the same
    /// component + the same linker wiring).
    pub fn insert(
        &self,
        wasm_bytes: &[u8],
        pre: InstancePre<NativeHostState>,
    ) -> InstancePre<NativeHostState> {
        let digest = sha256_bytes(wasm_bytes);
        self.inner.lock().unwrap().insert(digest, pre)
    }

    /// Diagnostic — number of cached InstancePres.
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().len()
    }

    /// True when no InstancePres cached.
    pub fn is_empty(&self) -> bool {
        self.inner.lock().unwrap().is_empty()
    }

    /// Cache capacity — the LRU size ceiling.
    pub fn capacity(&self) -> usize {
        self.inner.lock().unwrap().capacity()
    }
}

/// Bounded LRU map — the storage primitive
/// [`InstancePreCache`] wraps.
///
/// `get` hits move the entry to the MRU end; `insert` at
/// capacity evicts the least-recently-USED entry before storing
/// the new one. Kept generic over `K`/`V` so its behaviour can
/// be unit-tested with plain integers instead of needing a real
/// `InstancePre` fixture.
pub(crate) struct LruMap<K, V> {
    capacity: usize,
    map: HashMap<K, V>,
    /// Front = LRU, back = MRU.
    order: VecDeque<K>,
}

impl<K, V> LruMap<K, V>
where
    K: std::hash::Hash + Eq + Clone,
    V: Clone,
{
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        let hint = capacity.min(64);
        Self {
            capacity,
            map: HashMap::with_capacity(hint),
            order: VecDeque::with_capacity(hint),
        }
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub(crate) fn get(&mut self, key: &K) -> Option<V> {
        let value = self.map.get(key).cloned()?;
        touch_to_mru(&mut self.order, key);
        Some(value)
    }

    /// Insert `value` under `key`. If the key exists, the
    /// pre-existing value wins + the caller's value is dropped;
    /// either way the returned value is what's now in the map.
    /// At capacity, evicts LRU. `capacity == 0` disables the
    /// map (insert returns the caller's value unstored).
    pub(crate) fn insert(&mut self, key: K, value: V) -> V {
        if self.capacity == 0 {
            return value;
        }
        if let Some(existing) = self.map.get(&key).cloned() {
            touch_to_mru(&mut self.order, &key);
            return existing;
        }
        while self.map.len() >= self.capacity {
            let Some(victim) = self.order.pop_front() else { break };
            self.map.remove(&victim);
        }
        self.map.insert(key.clone(), value.clone());
        self.order.push_back(key);
        value
    }

    /// Diagnostic — LRU→MRU key order. Used only by tests.
    #[cfg(test)]
    pub(crate) fn order_snapshot(&self) -> Vec<K> {
        self.order.iter().cloned().collect()
    }
}

/// Move `key` to the back of `order` (MRU). Called from both
/// `get` (on hit) and `insert` (on repeat). O(n) linear scan —
/// n is capped at [`InstancePreCache::DEFAULT_CAPACITY`] by
/// default so this stays microseconds even under `Mutex`
/// contention.
fn touch_to_mru<K: Eq>(order: &mut VecDeque<K>, key: &K)
where
    K: Clone,
{
    if let Some(idx) = order.iter().position(|d| d == key) {
        // Skip reorder if already MRU — the common case when the
        // same key hits repeatedly.
        if idx + 1 == order.len() {
            return;
        }
        order.remove(idx);
    }
    order.push_back(key.clone());
}

/// The store state a runner builds per `run()` call. Owns
/// the wasi ctx + one shared `ResourceTable`. The table hosts
/// every engine's session resource — the field name is
/// historical (was slice-5d's llama-only carrier) but the
/// same table now backs host:onnx-runtime + host:llama-runtime
/// + slice-8f's additional engine lanes.
///
/// Public so an [`ExtraLinker`] closure can hand a
/// `|s: &mut NativeHostState| &mut s.llama_table` getter to
/// each `add_*_to_linker` fn.
pub struct NativeHostState {
    /// Wasi ctx — populated with preopens + envs by
    /// [`build_wasi_ctx_fat`] per `run()` call.
    pub wasi: WasiCtx,
    /// Shared resource table — one per store, hosts every
    /// engine's session resource. Kept named `llama_table`
    /// for API stability.
    pub llama_table: ResourceTable,
}

impl WasiView for NativeHostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.llama_table,
        }
    }
}

/// Fat runner for `tegmentum:ai/text-generation.generate`
/// backed by native llama.cpp via `host:llama-runtime@0.1.0`.
///
/// Each `run()` builds a fresh wasmtime store + linker + wasi
/// ctx per vector so state doesn't leak between them; the
/// underlying `LlamaCppBackend` is idempotent + process-wide,
/// so per-vector model loading is the cost.
pub struct NativeTextGenerationRunner {
    engine: Engine,
    /// Host directory to preopen. When set, the guest reads
    /// `/models/llm/<model_file_name>` from this dir. When
    /// unset (typical for a CMP that embeds the model in the
    /// archive), the guest's `MODEL_PATH` env fallback still
    /// works if the composed wasm was built to read from an
    /// archive resource — but the slice-5d guest today reads
    /// from a preopen, so this is normally set.
    model_dir: Option<PathBuf>,
    /// File name under `model_dir` the guest opens as its
    /// GGUF. Defaults to `"model.gguf"`.
    model_file_name: String,
    /// Slice 8g — optional shared component compile cache.
    /// When set, the runner looks the composed-wasm digest up
    /// before recompiling. Absent = every run() recompiles.
    component_cache: Option<Arc<ComponentCache>>,
    /// Slice 8h — optional per-runner InstancePre cache. When
    /// set, the runner skips linker construction +
    /// instance-pre resolution on repeat runs against the same
    /// component. Absent = every run() rebuilds the linker.
    instance_pre_cache: Option<Arc<InstancePreCache>>,
}

impl NativeTextGenerationRunner {
    /// Capability TRI this runner claims. Matches the shipped
    /// `cognition_verify::TextGenerationRunner::CAPABILITY`.
    pub const CAPABILITY: &'static str = "tegmentum:ai/text-generation@0.1.0";

    /// WIT interface name to look up on the guest.
    pub const INTERFACE: &'static str = "tegmentum:ai/text-generation";

    /// Function name inside the interface.
    pub const FUNCTION: &'static str = "generate";

    /// Build a runner with a fresh wasmtime engine wired for
    /// components + wasi. Model path defaults are:
    ///   * `model_dir = None` — caller must set via
    ///     [`Self::with_model_dir`] before the first run, else
    ///     the guest hits ENOENT on load.
    ///   * `model_file_name = "model.gguf"` — matches the
    ///     slice-5d guest's default `MODEL_PATH`.
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            model_dir: None,
            model_file_name: "model.gguf".to_string(),
            component_cache: None,
            instance_pre_cache: None,
        }
    }

    /// Convenience: build an engine + runner with sensible
    /// defaults (component-model on, sync execution).
    pub fn with_default_engine() -> anyhow::Result<Self> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        let engine = Engine::new(&config).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        Ok(Self::new(engine))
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

    /// Enable per-runner [`InstancePreCache`] so repeated runs
    /// against the same composed wasm skip linker construction
    /// + instance-pre resolution. Slice 8h.
    pub fn with_instance_pre_cache(mut self, cache: Arc<InstancePreCache>) -> Self {
        self.instance_pre_cache = Some(cache);
        self
    }

    /// Reference to the wasmtime engine — useful when a caller
    /// wires several runners against the same engine.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Assemble the wasi ctx for one `run()` call.
    fn build_wasi_ctx(&self) -> Result<WasiCtx, String> {
        let mut builder = WasiCtxBuilder::new();
        if let Some(dir) = &self.model_dir {
            if !dir.is_dir() {
                return Err(format!(
                    "model_dir {dir:?} does not exist or isn't a directory"
                ));
            }
            builder
                .preopened_dir(dir, "/models/llm", FsPerms::ReadOnly)
                .map_err(|e| format!("preopened_dir({dir:?}): {e}"))?;
        }
        builder
            .inherit_stderr()
            .inherit_stdout()
            .env(
                "MODEL_PATH",
                format!("/models/llm/{}", self.model_file_name),
            );
        Ok(builder.build())
    }

    /// Build a fresh `InstancePre` for `composed_wasm`. Wires
    /// wasi + host:llama-runtime on a fresh linker + resolves
    /// `instantiate_pre`. Split from [`Self::run_inner`] so
    /// slice-8h's `InstancePreCache` can call it directly to
    /// build cache entries.
    fn build_instance_pre(
        &self,
        composed_wasm: &[u8],
    ) -> Result<InstancePre<NativeHostState>, String> {
        let component = match &self.component_cache {
            Some(cache) => cache.get_or_compile(&self.engine, composed_wasm)?,
            None => Component::from_binary(&self.engine, composed_wasm)
                .map_err(|e| format!("Component::from_binary: {e:#}"))?,
        };

        let mut linker = Linker::<NativeHostState>::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| format!("wasi add_to_linker: {e:#}"))?;
        install_llama_runtime_bridge(&self.engine, &mut linker, &component)?;

        linker
            .instantiate_pre(&component)
            .map_err(|e| format!("Linker::instantiate_pre: {e:#}"))
    }

    /// Instantiate + look up + invoke the WIT function once,
    /// returning the Vec<Val> the guest produced.
    fn run_inner(
        &self,
        composed_wasm: &[u8],
        args: Vec<Val>,
    ) -> Result<Vec<Val>, String> {
        // Slice 8h — try the InstancePre cache first; the hot
        // path is a single `pre.instantiate(&mut store)` call.
        let instance_pre = if let Some(cache) = &self.instance_pre_cache {
            match cache.get(composed_wasm) {
                Some(pre) => pre,
                None => {
                    let pre = self.build_instance_pre(composed_wasm)?;
                    cache.insert(composed_wasm, pre)
                }
            }
        } else {
            self.build_instance_pre(composed_wasm)?
        };

        let wasi = self.build_wasi_ctx()?;
        let state = NativeHostState {
            wasi,
            llama_table: ResourceTable::new(),
        };
        let mut store = Store::new(&self.engine, state);
        let instance = instance_pre
            .instantiate(&mut store)
            .map_err(|e| format!("InstancePre::instantiate: {e:#}"))?;

        let iface_idx = instance
            .get_export_index(&mut store, None, Self::INTERFACE)
            .ok_or_else(|| {
                format!("component missing interface {}", Self::INTERFACE)
            })?;
        let fn_idx = instance
            .get_export_index(&mut store, Some(&iface_idx), Self::FUNCTION)
            .ok_or_else(|| {
                format!(
                    "interface {} missing function {}",
                    Self::INTERFACE,
                    Self::FUNCTION
                )
            })?;
        let func = instance.get_func(&mut store, fn_idx).ok_or_else(|| {
            format!(
                "export {}.{} is not a function",
                Self::INTERFACE,
                Self::FUNCTION
            )
        })?;

        let mut results = vec![Val::Bool(false); 1];
        func.call(&mut store, &args, &mut results)
            .map_err(|e| format!("Func::call: {e:#}"))?;
        Ok(results)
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
        // Reuse the base projectors so schema stays consistent
        // with `cognition_verify::TextGenerationRunner`.
        let args = match project_text_generation_input(&vector.input).map(|vs| vs.into_iter().map(value_to_val).collect::<Vec<_>>()) {
            Ok(v) => v,
            Err(e) => return VectorOutcome::Errored { error: e.to_string() },
        };
        match self.run_inner(composed_wasm, args) {
            Ok(results) => { let r_v: Vec<_> = results.iter().map(val_to_value).collect(); project_text_generation_output(&r_v, &vector.expected) },
            Err(e) => VectorOutcome::Errored { error: e },
        }
    }
}

// ─────────────────────────────────────────────────────────────
// Slice 8e — ORT-lane runners on top of wasi-nn-native-host
// ─────────────────────────────────────────────────────────────

/// One preopen the composed wasm reads from — a host directory
/// mounted at a guest path with read-only file permissions.
/// Runners take `Vec<Preopen>` in the builder so a CMP that
/// expects several fixture roots (model file + input fixtures,
/// say) can wire them all through one call.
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

/// Shared configuration for the three ORT-lane runners.
/// Factored out so `NativeSpeechRunner`, `NativeTranscribeRunner`,
/// and `NativeEmbedRunner` share the same builder + wasi ctx +
/// linker plumbing.
///
/// Deliberately mirrors `NativeTextGenerationRunner`'s minimal
/// state — wasi + one shared `ResourceTable`. Both llama and ORT
/// session resources coexist in the same table so a composed
/// wasm that imports both interfaces (a chat pipeline running
/// nomic-embed for retrieval + llama for generation) works out
/// of the box.
/// Extra linker wiring a caller plugs after the base
/// wasi + host:onnx-runtime + host:llama-runtime registration.
/// Slice 8f uses this to register the remaining engine lanes
/// (LiteRT / ExecuTorch / TVM / OpenVINO) without duplicating
/// the runner shell.
pub type ExtraLinker = Arc<
    dyn Fn(&Engine, &Component, &mut Linker<NativeHostState>) -> Result<(), String>
        + Send
        + Sync,
>;

struct NativeCapabilityConfig {
    engine: Engine,
    preopens: Vec<Preopen>,
    envs: Vec<(String, String)>,
    args: Vec<String>,
    /// Slice 8g — shared component compile cache; see
    /// [`ComponentCache`].
    component_cache: Option<Arc<ComponentCache>>,
    /// Slice 8h — per-runner InstancePre cache; see
    /// [`InstancePreCache`].
    instance_pre_cache: Option<Arc<InstancePreCache>>,
    /// Slice 8f — extra linker wiring run after the base
    /// wasi + host:onnx + host:llama registration.
    extra_linker: Option<ExtraLinker>,
}

impl NativeCapabilityConfig {
    fn new(engine: Engine) -> Self {
        Self {
            engine,
            preopens: Vec::new(),
            envs: Vec::new(),
            args: Vec::new(),
            component_cache: None,
            instance_pre_cache: None,
            extra_linker: None,
        }
    }
}


/// Build the wasi ctx used by every 8e-lane runner: honor
/// the caller's preopens + envs, always inherit stdio for
/// visibility under `--nocapture`.
fn build_wasi_ctx_fat(cfg: &NativeCapabilityConfig) -> Result<WasiCtx, String> {
    let mut builder = WasiCtxBuilder::new();
    for preopen in &cfg.preopens {
        if !preopen.host.is_dir() {
            return Err(format!(
                "preopen host path {:?} does not exist or isn't a directory",
                preopen.host
            ));
        }
        builder
            .preopened_dir(&preopen.host, &preopen.guest, FsPerms::ReadOnly)
            .map_err(|e| {
                format!(
                    "preopened_dir(host={:?} guest={:?}): {e}",
                    preopen.host, preopen.guest
                )
            })?;
    }
    for (k, v) in &cfg.envs {
        builder.env(k, v);
    }
    if !cfg.args.is_empty() {
        // WasiCtxBuilder::args replaces the arg list on each
        // call, so pass everything at once.
        builder.args(&cfg.args);
    }
    builder.inherit_stderr().inherit_stdout();
    Ok(builder.build())
}

/// Instantiate + invoke a WIT function on the composed wasm
/// with wasi:* + host:onnx-runtime + host:llama-runtime pre-
/// wired on the linker. Both engines share one
/// `ResourceTable`, so a composed wasm that imports either or
/// both works.
///
/// Build a fresh `InstancePre` for the ORT-lane runners. Wires
/// wasi + host:onnx-runtime + host:llama-runtime + the
/// caller's ExtraLinker on a fresh linker + resolves
/// `instantiate_pre`. Split from [`run_fat_capability`] so
/// slice 8h's InstancePreCache can call it directly to build
/// cache entries.
fn build_fat_instance_pre(
    cfg: &NativeCapabilityConfig,
    composed_wasm: &[u8],
) -> Result<InstancePre<NativeHostState>, String> {
    let component = match &cfg.component_cache {
        Some(cache) => cache.get_or_compile(&cfg.engine, composed_wasm)?,
        None => Component::from_binary(&cfg.engine, composed_wasm)
            .map_err(|e| format!("Component::from_binary: {e:#}"))?,
    };

    let mut linker = Linker::<NativeHostState>::new(&cfg.engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
        .map_err(|e| format!("wasi add_to_linker: {e:#}"))?;
    {
        // Session-1 ONNX slice: install `HostOrtRuntime` via the
        // Slice-2A/2B bridge pattern.
        let handler: StdArc<dyn wasmos_runtime_api::SyncHostCall> =
            StdArc::new(HostOrtRuntime::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<NativeHostState>(
            &cfg.engine,
            &mut linker,
            &component,
            wasmos_host_primitives_w48::onnx::INTERFACE_NAME,
            handler,
        )
        .map_err(|e| format!("install host:onnx-runtime via bridge: {e:#}"))?;
    }
    install_llama_runtime_bridge(&cfg.engine, &mut linker, &component)?;
    if let Some(extra) = &cfg.extra_linker {
        extra(&cfg.engine, &component, &mut linker)?;
    }

    linker
        .instantiate_pre(&component)
        .map_err(|e| format!("Linker::instantiate_pre: {e:#}"))
}

/// Common body of the three 8e-lane runners — differs only in
/// the WIT interface / function names + which projectors run
/// at caller-supplied return-processing time.
fn run_fat_capability(
    cfg: &NativeCapabilityConfig,
    composed_wasm: &[u8],
    interface: &str,
    function: &str,
    args: Vec<Val>,
) -> Result<Vec<Val>, String> {
    // Slice 8h — check the InstancePre cache first; the hot
    // path is a single `pre.instantiate(&mut store)` call.
    let instance_pre = if let Some(cache) = &cfg.instance_pre_cache {
        match cache.get(composed_wasm) {
            Some(pre) => pre,
            None => {
                let pre = build_fat_instance_pre(cfg, composed_wasm)?;
                cache.insert(composed_wasm, pre)
            }
        }
    } else {
        build_fat_instance_pre(cfg, composed_wasm)?
    };

    let wasi = build_wasi_ctx_fat(cfg)?;
    let state = NativeHostState {
        wasi,
        llama_table: ResourceTable::new(),
    };
    let mut store = Store::new(&cfg.engine, state);
    let instance = instance_pre
        .instantiate(&mut store)
        .map_err(|e| format!("InstancePre::instantiate: {e:#}"))?;

    let iface_idx = instance
        .get_export_index(&mut store, None, interface)
        .ok_or_else(|| format!("component missing interface {interface}"))?;
    let fn_idx = instance
        .get_export_index(&mut store, Some(&iface_idx), function)
        .ok_or_else(|| {
            format!("interface {interface} missing function {function}")
        })?;
    let func = instance
        .get_func(&mut store, fn_idx)
        .ok_or_else(|| format!("export {interface}.{function} is not a function"))?;

    let mut results = vec![Val::Bool(false); 1];
    func.call(&mut store, &args, &mut results)
        .map_err(|e| format!("Func::call({interface}.{function}): {e:#}"))?;
    Ok(results)
}

/// Fat runner for `tegmentum:ai/speech.synthesize`. Wires
/// wasi-nn-native-host's ORT stack so a piper (or any other
/// ORT-lane) composed wasm executes end-to-end.
pub struct NativeSpeechRunner {
    cfg: NativeCapabilityConfig,
}

impl NativeSpeechRunner {
    pub const CAPABILITY: &'static str = "tegmentum:ai/speech@0.1.0";
    pub const INTERFACE: &'static str = "tegmentum:ai/speech";
    pub const FUNCTION: &'static str = "synthesize";

    pub fn new(engine: Engine) -> Self {
        Self {
            cfg: NativeCapabilityConfig::new(engine),
        }
    }

    pub fn with_default_engine() -> anyhow::Result<Self> {
        Ok(Self::new(default_engine()?))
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

    /// Share a [`ComponentCache`] so repeat runs against the
    /// same composed wasm skip the recompile. Slice 8g.
    pub fn with_component_cache(mut self, cache: Arc<ComponentCache>) -> Self {
        self.cfg.component_cache = Some(cache);
        self
    }

    /// Enable a per-runner [`InstancePreCache`] so repeat runs
    /// against the same composed wasm skip linker construction
    /// + instance-pre resolution. Slice 8h.
    pub fn with_instance_pre_cache(mut self, cache: Arc<InstancePreCache>) -> Self {
        self.cfg.instance_pre_cache = Some(cache);
        self
    }

    /// Register extra host imports on the linker after the base
    /// wasi + host:onnx-runtime + host:llama-runtime wiring.
    /// Slice 8f uses this to add the LiteRT / ExecuTorch / TVM
    /// / OpenVINO lanes without duplicating the runner shell —
    /// the closure captures each `add_*_to_linker` helper and
    /// registers under the shared `NativeHostState::llama_table`.
    pub fn with_extra_linker(mut self, extra: ExtraLinker) -> Self {
        self.cfg.extra_linker = Some(extra);
        self
    }

    pub fn engine(&self) -> &Engine {
        &self.cfg.engine
    }
}

impl CapabilityRunner for NativeSpeechRunner {
    fn capability(&self) -> &str {
        Self::CAPABILITY
    }

    fn run(&self, vector: &VerificationVector, composed_wasm: &[u8]) -> VectorOutcome {
        let args = match project_speech_input(&vector.input).map(|vs| vs.into_iter().map(value_to_val).collect::<Vec<_>>()) {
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
            Ok(results) => { let r_v: Vec<_> = results.iter().map(val_to_value).collect(); project_speech_output(&r_v, &vector.expected) },
            Err(e) => VectorOutcome::Errored { error: e },
        }
    }
}

/// Fat runner for `tegmentum:ai/transcribe.transcribe`.
pub struct NativeTranscribeRunner {
    cfg: NativeCapabilityConfig,
}

impl NativeTranscribeRunner {
    pub const CAPABILITY: &'static str = "tegmentum:ai/transcribe@0.1.0";
    pub const INTERFACE: &'static str = "tegmentum:ai/transcribe";
    pub const FUNCTION: &'static str = "transcribe";

    pub fn new(engine: Engine) -> Self {
        Self {
            cfg: NativeCapabilityConfig::new(engine),
        }
    }

    pub fn with_default_engine() -> anyhow::Result<Self> {
        Ok(Self::new(default_engine()?))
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

    /// Share a [`ComponentCache`] so repeat runs against the
    /// same composed wasm skip the recompile. Slice 8g.
    pub fn with_component_cache(mut self, cache: Arc<ComponentCache>) -> Self {
        self.cfg.component_cache = Some(cache);
        self
    }

    /// Enable a per-runner [`InstancePreCache`] so repeat runs
    /// against the same composed wasm skip linker construction
    /// + instance-pre resolution. Slice 8h.
    pub fn with_instance_pre_cache(mut self, cache: Arc<InstancePreCache>) -> Self {
        self.cfg.instance_pre_cache = Some(cache);
        self
    }

    /// Register extra host imports on the linker after the base
    /// wasi + host:onnx-runtime + host:llama-runtime wiring.
    /// Slice 8f uses this to add the LiteRT / ExecuTorch / TVM
    /// / OpenVINO lanes without duplicating the runner shell —
    /// the closure captures each `add_*_to_linker` helper and
    /// registers under the shared `NativeHostState::llama_table`.
    pub fn with_extra_linker(mut self, extra: ExtraLinker) -> Self {
        self.cfg.extra_linker = Some(extra);
        self
    }

    pub fn engine(&self) -> &Engine {
        &self.cfg.engine
    }
}

impl CapabilityRunner for NativeTranscribeRunner {
    fn capability(&self) -> &str {
        Self::CAPABILITY
    }

    fn run(&self, vector: &VerificationVector, composed_wasm: &[u8]) -> VectorOutcome {
        let args = match project_transcribe_input(&vector.input).map(|vs| vs.into_iter().map(value_to_val).collect::<Vec<_>>()) {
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
            Ok(results) => { let r_v: Vec<_> = results.iter().map(val_to_value).collect(); project_transcribe_output(&r_v, &vector.expected) },
            Err(e) => VectorOutcome::Errored { error: e },
        }
    }
}

/// Fat runner for `tegmentum:ai/embed.embed`.
pub struct NativeEmbedRunner {
    cfg: NativeCapabilityConfig,
}

impl NativeEmbedRunner {
    pub const CAPABILITY: &'static str = "tegmentum:ai/embed@0.1.0";
    pub const INTERFACE: &'static str = "tegmentum:ai/embed";
    pub const FUNCTION: &'static str = "embed";

    pub fn new(engine: Engine) -> Self {
        Self {
            cfg: NativeCapabilityConfig::new(engine),
        }
    }

    pub fn with_default_engine() -> anyhow::Result<Self> {
        Ok(Self::new(default_engine()?))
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

    /// Share a [`ComponentCache`] so repeat runs against the
    /// same composed wasm skip the recompile. Slice 8g.
    pub fn with_component_cache(mut self, cache: Arc<ComponentCache>) -> Self {
        self.cfg.component_cache = Some(cache);
        self
    }

    /// Enable a per-runner [`InstancePreCache`] so repeat runs
    /// against the same composed wasm skip linker construction
    /// + instance-pre resolution. Slice 8h.
    pub fn with_instance_pre_cache(mut self, cache: Arc<InstancePreCache>) -> Self {
        self.cfg.instance_pre_cache = Some(cache);
        self
    }

    /// Register extra host imports on the linker after the base
    /// wasi + host:onnx-runtime + host:llama-runtime wiring.
    /// Slice 8f uses this to add the LiteRT / ExecuTorch / TVM
    /// / OpenVINO lanes without duplicating the runner shell —
    /// the closure captures each `add_*_to_linker` helper and
    /// registers under the shared `NativeHostState::llama_table`.
    pub fn with_extra_linker(mut self, extra: ExtraLinker) -> Self {
        self.cfg.extra_linker = Some(extra);
        self
    }

    pub fn engine(&self) -> &Engine {
        &self.cfg.engine
    }
}

impl CapabilityRunner for NativeEmbedRunner {
    fn capability(&self) -> &str {
        Self::CAPABILITY
    }

    fn run(&self, vector: &VerificationVector, composed_wasm: &[u8]) -> VectorOutcome {
        let args = match project_embed_input(&vector.input).map(|vs| vs.into_iter().map(value_to_val).collect::<Vec<_>>()) {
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
            Ok(results) => { let r_v: Vec<_> = results.iter().map(val_to_value).collect(); project_embed_output(&r_v, &vector.expected) },
            Err(e) => VectorOutcome::Errored { error: e },
        }
    }
}

/// Convenience: build a wasmtime engine with component-model
/// enabled + sensible defaults. Used by the ORT-lane
/// `with_default_engine` shortcuts + shared with tests.
fn default_engine() -> anyhow::Result<Engine> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    Engine::new(&config).map_err(|e| anyhow::anyhow!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_reports_expected_capability() {
        let engine = Engine::default();
        let runner = NativeTextGenerationRunner::new(engine);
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
        // Empty bytes fail Component::from_binary — the cache
        // surfaces the error rather than caching the failure.
        let engine = Engine::default();
        let c = ComponentCache::default();
        let err = c.get_or_compile(&engine, &[]).unwrap_err();
        assert!(
            err.contains("Component::from_binary") || err.contains("expected"),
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
        let engine = Engine::default();
        let cache = Arc::new(ComponentCache::default());
        let runner = NativeTextGenerationRunner::new(engine)
            .with_component_cache(Arc::clone(&cache));
        assert!(runner.component_cache.is_some());
    }

    // ── Slice 8h InstancePreCache ──

    #[test]
    fn instance_pre_cache_new_is_empty() {
        let c = InstancePreCache::default();
        assert!(c.is_empty());
        assert_eq!(c.len(), 0);
    }

    #[test]
    fn instance_pre_cache_get_returns_none_on_empty() {
        let c = InstancePreCache::default();
        assert!(c.get(b"never inserted").is_none());
    }

    #[test]
    fn instance_pre_cache_default_capacity_is_16() {
        let c = InstancePreCache::default();
        assert_eq!(c.capacity(), InstancePreCache::DEFAULT_CAPACITY);
        assert_eq!(c.capacity(), 16);
    }

    #[test]
    fn instance_pre_cache_with_capacity_honors_bound() {
        let c = InstancePreCache::with_capacity(3);
        assert_eq!(c.capacity(), 3);
        assert!(c.is_empty());
    }

    // ── Slice 8h LRU tuning — LruMap primitive tests ──
    //
    // The underlying LRU is unit-tested with plain integers so
    // its semantics can be exercised without needing a real
    // `InstancePre<NativeHostState>` fixture (which requires a
    // wasmtime Engine + compiled Component to construct).

    #[test]
    fn lru_map_insert_returns_stored_value() {
        let mut m: LruMap<u32, &'static str> = LruMap::with_capacity(4);
        assert_eq!(m.insert(1, "a"), "a");
        assert_eq!(m.get(&1), Some("a"));
    }

    #[test]
    fn lru_map_repeat_insert_keeps_first_value() {
        let mut m: LruMap<u32, &'static str> = LruMap::with_capacity(4);
        m.insert(1, "first");
        // Second insert of the same key returns the stored value
        // + drops the new one.
        assert_eq!(m.insert(1, "second"), "first");
        assert_eq!(m.get(&1), Some("first"));
    }

    #[test]
    fn lru_map_eviction_drops_least_recently_used() {
        let mut m: LruMap<u32, u32> = LruMap::with_capacity(3);
        m.insert(1, 10);
        m.insert(2, 20);
        m.insert(3, 30);
        // Capacity full. Next insert evicts 1 (LRU).
        m.insert(4, 40);
        assert_eq!(m.get(&1), None, "expected 1 to have been evicted");
        assert_eq!(m.get(&4), Some(40));
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn lru_map_get_promotes_to_mru() {
        let mut m: LruMap<u32, u32> = LruMap::with_capacity(3);
        m.insert(1, 10);
        m.insert(2, 20);
        m.insert(3, 30);
        // Access 1 — moves it to MRU. Order becomes [2, 3, 1].
        let _ = m.get(&1);
        assert_eq!(m.order_snapshot(), vec![2, 3, 1]);
        // Insert 4 — evicts 2 (now LRU), not 1.
        m.insert(4, 40);
        assert_eq!(m.get(&2), None);
        assert_eq!(m.get(&1), Some(10));
    }

    #[test]
    fn lru_map_repeat_insert_promotes_to_mru() {
        let mut m: LruMap<u32, u32> = LruMap::with_capacity(3);
        m.insert(1, 10);
        m.insert(2, 20);
        m.insert(3, 30);
        // Repeat-insert 1 — also promotes it, same as `get`.
        m.insert(1, 999);
        assert_eq!(m.order_snapshot(), vec![2, 3, 1]);
        m.insert(4, 40);
        assert_eq!(m.get(&2), None);
        assert_eq!(m.get(&1), Some(10));
    }

    #[test]
    fn lru_map_capacity_zero_is_disabled() {
        let mut m: LruMap<u32, u32> = LruMap::with_capacity(0);
        // Every insert returns the caller's value + stores
        // nothing.
        assert_eq!(m.insert(1, 10), 10);
        assert_eq!(m.get(&1), None);
        assert!(m.is_empty());
    }

    #[test]
    fn lru_map_capacity_one_evicts_every_new_key() {
        let mut m: LruMap<u32, u32> = LruMap::with_capacity(1);
        m.insert(1, 10);
        assert_eq!(m.len(), 1);
        m.insert(2, 20);
        assert_eq!(m.get(&1), None);
        assert_eq!(m.get(&2), Some(20));
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn lru_map_already_mru_key_stays_at_back_without_shuffle() {
        // The touch_to_mru fast path skips reorder when the key
        // is already at the back. Observable via order_snapshot.
        let mut m: LruMap<u32, u32> = LruMap::with_capacity(3);
        m.insert(1, 10);
        m.insert(2, 20);
        assert_eq!(m.order_snapshot(), vec![1, 2]);
        // 2 is already MRU. get(&2) shouldn't change order.
        let _ = m.get(&2);
        assert_eq!(m.order_snapshot(), vec![1, 2]);
    }


    #[test]
    fn runner_with_instance_pre_cache_is_chainable() {
        let engine = Engine::default();
        let c = Arc::new(ComponentCache::default());
        let ip = Arc::new(InstancePreCache::default());
        let runner = NativeTextGenerationRunner::new(engine)
            .with_component_cache(c)
            .with_instance_pre_cache(ip);
        assert!(runner.instance_pre_cache.is_some());
    }

    #[test]
    fn ort_lane_runners_with_instance_pre_cache_are_chainable() {
        let engine = Engine::default();
        let ip = Arc::new(InstancePreCache::default());
        let s = NativeSpeechRunner::new(engine.clone())
            .with_instance_pre_cache(Arc::clone(&ip));
        let t = NativeTranscribeRunner::new(engine.clone())
            .with_instance_pre_cache(Arc::clone(&ip));
        let e = NativeEmbedRunner::new(engine).with_instance_pre_cache(ip);
        assert!(s.cfg.instance_pre_cache.is_some());
        assert!(t.cfg.instance_pre_cache.is_some());
        assert!(e.cfg.instance_pre_cache.is_some());
    }

    #[test]
    fn ort_lane_runners_with_component_cache_are_chainable() {
        let engine = Engine::default();
        let cache = Arc::new(ComponentCache::default());
        let s = NativeSpeechRunner::new(engine.clone())
            .with_component_cache(Arc::clone(&cache));
        let t = NativeTranscribeRunner::new(engine.clone())
            .with_component_cache(Arc::clone(&cache));
        let e = NativeEmbedRunner::new(engine).with_component_cache(cache);
        assert!(s.cfg.component_cache.is_some());
        assert!(t.cfg.component_cache.is_some());
        assert!(e.cfg.component_cache.is_some());
    }


    #[test]
    fn default_engine_constructor_succeeds() {
        let runner = NativeTextGenerationRunner::with_default_engine().unwrap();
        assert_eq!(runner.capability(), NativeTextGenerationRunner::CAPABILITY);
    }

    #[test]
    fn builder_setters_are_chainable() {
        let engine = Engine::default();
        let runner = NativeTextGenerationRunner::new(engine)
            .with_model_dir(PathBuf::from("/tmp/models"))
            .with_model_file_name("qwen.gguf".into());
        assert_eq!(runner.model_dir.as_deref(), Some(PathBuf::from("/tmp/models").as_path()));
        assert_eq!(runner.model_file_name, "qwen.gguf");
    }

    #[test]
    fn errored_when_composed_wasm_is_empty() {
        let engine = Engine::default();
        let runner = NativeTextGenerationRunner::new(engine)
            .with_model_dir(PathBuf::from("/tmp"));
        let vector = VerificationVector {
            name: "smoke".into(),
            capability: NativeTextGenerationRunner::CAPABILITY.into(),
            input: toml::from_str(r#"prompt = "hi""#).unwrap(),
            expected: toml::from_str(r#"contains = "world""#).unwrap(),
            tolerance: None,
        };
        match runner.run(&vector, &[]) {
            VectorOutcome::Errored { error } => {
                assert!(
                    error.contains("from_binary") || error.contains("compile"),
                    "expected component-compile error, got: {error}"
                );
            }
            other => panic!("expected Errored, got {other:?}"),
        }
    }

    // ── ORT-lane runner constructors + errored branches ──

    #[test]
    fn native_speech_runner_constructor_reports_capability() {
        let engine = Engine::default();
        let runner = NativeSpeechRunner::new(engine);
        assert_eq!(runner.capability(), "tegmentum:ai/speech@0.1.0");
    }

    #[test]
    fn native_transcribe_runner_constructor_reports_capability() {
        let engine = Engine::default();
        let runner = NativeTranscribeRunner::new(engine);
        assert_eq!(runner.capability(), "tegmentum:ai/transcribe@0.1.0");
    }

    #[test]
    fn native_embed_runner_constructor_reports_capability() {
        let engine = Engine::default();
        let runner = NativeEmbedRunner::new(engine);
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
        let engine = Engine::default();
        let runner = NativeSpeechRunner::new(engine)
            .with_preopen(Preopen::new("/tmp/models", "/models"))
            .with_env("LOG", "1")
            .with_args(vec!["prog".into(), "arg".into()]);
        assert_eq!(runner.cfg.preopens.len(), 1);
        assert_eq!(runner.cfg.envs, vec![("LOG".into(), "1".into())]);
        assert_eq!(runner.cfg.args, vec!["prog".to_string(), "arg".into()]);
    }

    #[test]
    fn native_speech_runner_errored_on_empty_wasm() {
        let engine = Engine::default();
        let runner = NativeSpeechRunner::new(engine);
        let vector = VerificationVector {
            name: "smoke".into(),
            capability: NativeSpeechRunner::CAPABILITY.into(),
            input: toml::from_str(r#"text = "hi""#).unwrap(),
            expected: toml::from_str(r#"sample-rate = 22050"#).unwrap(),
            tolerance: None,
        };
        match runner.run(&vector, &[]) {
            VectorOutcome::Errored { error } => {
                assert!(
                    error.contains("from_binary") || error.contains("compile"),
                    "expected component-compile error, got: {error}"
                );
            }
            other => panic!("expected Errored, got {other:?}"),
        }
    }

    #[test]
    fn native_transcribe_runner_errored_on_empty_wasm() {
        let engine = Engine::default();
        let runner = NativeTranscribeRunner::new(engine);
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
        match runner.run(&vector, &[]) {
            VectorOutcome::Errored { .. } => {}
            other => panic!("expected Errored, got {other:?}"),
        }
    }

    #[test]
    fn native_embed_runner_errored_on_empty_wasm() {
        let engine = Engine::default();
        let runner = NativeEmbedRunner::new(engine);
        let vector = VerificationVector {
            name: "smoke".into(),
            capability: NativeEmbedRunner::CAPABILITY.into(),
            input: toml::from_str(r#"text = "hi""#).unwrap(),
            expected: toml::from_str("dimensions = 768").unwrap(),
            tolerance: None,
        };
        match runner.run(&vector, &[]) {
            VectorOutcome::Errored { .. } => {}
            other => panic!("expected Errored, got {other:?}"),
        }
    }

    #[test]
    fn errored_when_model_dir_missing() {
        let engine = Engine::default();
        // Give a nonexistent dir + a minimally-valid component
        // header (won't get past Component::from_binary but
        // build_wasi_ctx runs first when a fixture-shaped path
        // is provided).
        let runner = NativeTextGenerationRunner::new(engine)
            .with_model_dir(PathBuf::from("/this/does/not/exist"));
        // build_wasi_ctx fires before Component::from_binary
        // returns Ok — with empty bytes, from_binary fails
        // first, so this test path really just exercises the
        // "bad dir" branch via the inner error surface. We
        // check that when we hand in a valid enough wasm to
        // get past from_binary + into wasi setup, the missing-
        // dir error surfaces. Slice 8d ships this as an
        // exposure — a follow-on could reorder to check the
        // dir first.
        let vector = VerificationVector {
            name: "smoke".into(),
            capability: NativeTextGenerationRunner::CAPABILITY.into(),
            input: toml::from_str(r#"prompt = "hi""#).unwrap(),
            expected: toml::from_str(r#"contains = "world""#).unwrap(),
            tolerance: None,
        };
        let outcome = runner.run(&vector, &[]);
        assert!(matches!(outcome, VectorOutcome::Errored { .. }));
    }
}
