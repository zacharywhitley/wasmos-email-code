//! `HostState<O>` — the consumer-state type wasmos threads through
//! `ExecutionContext.consumer_state` (Any-typed slot). Previously (pre-
//! 2026-09-28 wasmos-bindgen migration) this held wasmtime's `WasiCtx` +
//! `ResourceTable`; now WASI lives on `ExecutionContext.wasi` and
//! per-handle resource state lives in the `resource_state` HashMap.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use object_store::ObjectStore;

use crate::backends::wasi_fs_ro::{RoDescriptorState, RoDirEntryStreamState, RoFsRegistry};
use crate::stats::{NoopObserver, ObjectStoreObserver};

/// Compression / AEAD host resource per-handle state. Under wasmtime
/// bindgen this lived in `wasmtime::component::ResourceTable`; under
/// wasmos the consumer state owns it explicitly, indexed by
/// `Resource<T>.handle()`.
pub struct CompressorHandleState {
    #[allow(dead_code)] // reserved for level-aware backends
    pub level: u8,
}
pub struct DecompressorHandleState;

/// Consumer state held per wasmos `Instance`, retrieved from
/// `HostCallContext::consumer_state_mut::<HostState<O>>()` inside each
/// host-import trait method body.
///
/// `O: ObjectStoreObserver` defaults to `NoopObserver` so most call
/// sites need no explicit type parameter; `bench` chooses
/// `AtomicStatsObserver`.
pub struct HostState<O: ObjectStoreObserver = NoopObserver> {
    pub store: Arc<dyn ObjectStore>,
    pub observer: Arc<O>,
    /// WASI environment description carried alongside the consumer state
    /// so builders can hand it off to `ExecutionContext.with_wasi` when
    /// the caller sets up the instance. The wasmos adapter owns the
    /// actual WASI runtime; consumers describe intent here.
    pub wasi_intent: WasiIntent,
    /// Compression provider handle table. Indexed by
    /// `Resource<Compressor>.handle()` — a plain u32.
    pub compressors: HashMap<u32, CompressorHandleState>,
    pub decompressors: HashMap<u32, DecompressorHandleState>,
    /// Read-only s3ro preopens the guest sees over wasi:filesystem.
    /// Empty when no `--preopen s3ro:*` is registered; each entry
    /// becomes one wasi preopened directory served by the
    /// [`crate::backends::wasi_fs_ro`] provider.
    pub ro_fs: RoFsRegistry,
    /// Per-Descriptor state for s3ro-provided fs handles.
    pub ro_descriptors: HashMap<u32, RoDescriptorState>,
    /// Per-DirectoryEntryStream state for s3ro-provided listings.
    pub ro_dir_streams: HashMap<u32, RoDirEntryStreamState>,
    /// Monotonic handle allocator for host-owned resources
    /// (compression + AEAD + s3ro descriptors).
    next_handle: Arc<AtomicU32>,
}

/// Consumer-side description of the WASI environment the guest should
/// run against. Consumed by `StateBuilder::build_execution_context`.
#[derive(Debug, Clone, Default)]
pub struct WasiIntent {
    pub inherit_stdout: bool,
    pub inherit_stderr: bool,
    pub inherit_stdin: bool,
    pub inherit_env: bool,
    pub argv: Vec<String>,
}

impl<O: ObjectStoreObserver> HostState<O> {
    /// Allocate a fresh handle id for the compression / AEAD host tables.
    pub fn alloc_handle(&self) -> u32 {
        self.next_handle.fetch_add(1, Ordering::Relaxed)
    }
}

/// Fluent builder for `HostState`. Defaults to inherit-stdout+stderr
/// (matches the pre-migration `host` and `bench` binaries);
/// `stdfs_runner` uses `.inherit_stdin(true).inherit_env(true).args(...)`.
pub struct StateBuilder {
    intent: WasiIntent,
}

impl Default for StateBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl StateBuilder {
    pub fn new() -> Self {
        Self {
            intent: WasiIntent {
                inherit_stdout: true,
                inherit_stderr: true,
                inherit_stdin: false,
                inherit_env: false,
                argv: Vec::new(),
            },
        }
    }

    pub fn inherit_stdin(mut self, on: bool) -> Self {
        self.intent.inherit_stdin = on;
        self
    }

    pub fn inherit_env(mut self, on: bool) -> Self {
        self.intent.inherit_env = on;
        self
    }

    pub fn args(mut self, argv: &[&str]) -> Self {
        self.intent.argv = argv.iter().map(|s| (*s).to_string()).collect();
        self
    }

    /// Build with the default (`NoopObserver`) instrumentation.
    pub fn build(self, store: Arc<dyn ObjectStore>) -> HostState<NoopObserver> {
        self.build_with(store, Arc::new(NoopObserver))
    }

    /// Build with a caller-supplied observer.
    pub fn build_with<O: ObjectStoreObserver>(
        self,
        store: Arc<dyn ObjectStore>,
        observer: Arc<O>,
    ) -> HostState<O> {
        HostState {
            store,
            observer,
            wasi_intent: self.intent,
            compressors: HashMap::new(),
            decompressors: HashMap::new(),
            ro_fs: RoFsRegistry::new(),
            ro_descriptors: HashMap::new(),
            ro_dir_streams: HashMap::new(),
            next_handle: Arc::new(AtomicU32::new(1)),
        }
    }
}

/// Translate a `WasiIntent` into a wasmos `WasiEnvironment`.
pub fn wasi_environment_from_intent(intent: &WasiIntent) -> wasmos_runtime_api::WasiEnvironment {
    let mut env = wasmos_runtime_api::WasiEnvironment::sandboxed();
    if intent.inherit_stdout {
        env = env.inherit_stdout();
    }
    if intent.inherit_stderr {
        env = env.inherit_stderr();
    }
    if intent.inherit_stdin {
        env = env.inherit_stdin();
    }
    if intent.inherit_env {
        env = env.inherit_env();
    }
    for arg in &intent.argv {
        env = env.with_arg(arg);
    }
    env
}
