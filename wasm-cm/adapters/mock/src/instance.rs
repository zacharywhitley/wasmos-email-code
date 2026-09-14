//! Instance state and per-resource handle allocation.
//!
//! An [`InstanceState`] is what the engine stores in its instance
//! table after a successful `instantiate`. It groups the concrete
//! backing objects (memories, tables, globals) for the instance's
//! own exports and the resolved import bindings that were supplied
//! at instantiate time.
//!
//! Functions are stored in per-instance function tables and referred
//! to by [`FuncEntry`] variants:
//!
//! - `Host` — a function defined by the descriptor (Rust closure).
//! - `Dispatched` — a function import satisfied via a numeric
//!   callback id, dispatched through
//!   [`crate::MockEngine::register_dispatcher`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmcm_host_api::engine::{HostFuncCallback, HostFuncCallbackAsync, HostFuncCallbackExt};
use wasmcm_host_api::handle::{FuncHandle, GlobalHandle, MemoryHandle, TableHandle};
use wasmcm_host_api::value::{FuncType, ImportKey};

use crate::module::MockFnBody;
use crate::storage::{GlobalStore, MemoryStore, TableStore};

/// One entry in the per-instance function table.
#[derive(Clone)]
pub enum FuncEntry {
    /// A function whose body is a hand-authored Rust closure.
    Host {
        /// The advertised signature.
        ty: FuncType,
        /// The Rust closure.
        body: MockFnBody,
    },
    /// A function import satisfied via the dispatcher callback pattern.
    Dispatched {
        /// The signature declared by the importing module.
        ty: FuncType,
        /// The callback id supplied at bind time.
        callback_id: u64,
    },
    /// A callback-backed func synthesized via
    /// [`wasmcm_host_api::engine::HostEngine::create_host_func`].
    ///
    /// Every call goes straight to the stored closure — no dispatcher
    /// id, no instance context. Introduced for the runtime's
    /// canon-lower ⇒ `HostCallback` bridge: the wire only needs a
    /// `FuncHandle` that, when invoked, hands args to a runtime-side
    /// closure that owns the lift/lower + Java-side dispatch.
    HostCallback {
        /// The advertised signature — mock's `typecheck_call` enforces
        /// the arg types before firing.
        ty: FuncType,
        /// The runtime-supplied closure.
        callback: HostFuncCallback,
    },
    /// A callback-backed func synthesized via
    /// [`wasmcm_host_api::engine::HostEngine::create_host_func_ext`]
    /// — the widened variant that receives a `&dyn HostEngine` at
    /// dispatch time so the closure body can read / write guest
    /// memory + drive `cabi_realloc` for memory-mode aggregate
    /// signatures (`string`, `list<T>`, or nested aggregates over
    /// them). Introduced for holdout-3's memory-mode follow-up.
    HostCallbackExt {
        /// The advertised signature — same typecheck contract as
        /// [`Self::HostCallback`].
        ty: FuncType,
        /// The widened closure. Receives a `&dyn HostEngine` at
        /// dispatch time.
        callback: HostFuncCallbackExt,
    },
    /// A callback-backed func synthesized via
    /// [`wasmcm_host_api::engine::HostEngine::create_host_func_async`]
    /// — the async cousin of [`Self::HostCallbackExt`]. The engine-
    /// side dispatch is identical (hand `&dyn HostEngine` + args to
    /// the closure) but the closure body is contractually the
    /// trampoline that runs the underlying async host dispatch AND
    /// fires an `opts.callback` [`FuncHandle`] via `engine.call`
    /// before returning. Introduced for M12e-beta.3 fully-automatic
    /// callback invocation.
    HostCallbackAsync {
        /// The advertised signature — same typecheck contract as
        /// [`Self::HostCallback`].
        ty: FuncType,
        /// The async closure. Receives a `&dyn HostEngine` at
        /// dispatch time.
        callback: HostFuncCallbackAsync,
    },
}

impl FuncEntry {
    /// The function's signature, regardless of variant.
    #[must_use]
    pub fn ty(&self) -> &FuncType {
        match self {
            Self::Host { ty, .. }
            | Self::Dispatched { ty, .. }
            | Self::HostCallback { ty, .. }
            | Self::HostCallbackExt { ty, .. }
            | Self::HostCallbackAsync { ty, .. } => ty,
        }
    }
}

impl std::fmt::Debug for FuncEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Host { ty, .. } => f
                .debug_struct("Host")
                .field("ty", ty)
                .field("body", &"<closure>")
                .finish(),
            Self::Dispatched { ty, callback_id } => f
                .debug_struct("Dispatched")
                .field("ty", ty)
                .field("callback_id", callback_id)
                .finish(),
            Self::HostCallback { ty, .. } => f
                .debug_struct("HostCallback")
                .field("ty", ty)
                .field("callback", &"<Arc<Fn>>")
                .finish(),
            Self::HostCallbackExt { ty, .. } => f
                .debug_struct("HostCallbackExt")
                .field("ty", ty)
                .field("callback", &"<Arc<Fn>>")
                .finish(),
            Self::HostCallbackAsync { ty, .. } => f
                .debug_struct("HostCallbackAsync")
                .field("ty", ty)
                .field("callback", &"<Arc<Fn>>")
                .finish(),
        }
    }
}

/// Everything the mock engine remembers about one live instance.
#[derive(Debug)]
pub struct InstanceState {
    /// Human-readable name (module descriptor namespace). Used only
    /// in Debug / diagnostics.
    pub descriptor_hash: Vec<u8>,
    /// Named function exports. Names map to handles in the per-engine
    /// function table.
    pub func_exports: HashMap<String, FuncHandle>,
    /// Named memory exports.
    pub memory_exports: HashMap<String, MemoryHandle>,
    /// Named table exports.
    pub table_exports: HashMap<String, TableHandle>,
    /// Named global exports.
    pub global_exports: HashMap<String, GlobalHandle>,
    /// Resolved import bindings, keyed by `(module, name)`. Present
    /// for introspection only; the engine treats imports as ordinary
    /// per-instance function-table entries once resolved.
    #[allow(dead_code)]
    pub imports: HashMap<ImportKey, ResolvedImport>,
}

/// The concrete host reference an import resolved to.
#[derive(Clone, Debug)]
pub enum ResolvedImport {
    /// Function import: reserved a callback slot and a func handle.
    Func {
        /// Callback id supplied at bind time.
        callback_id: u64,
        /// The synthetic func handle installed for this import.
        handle: FuncHandle,
    },
    /// Memory import — reuses the caller-supplied handle.
    Memory(MemoryHandle),
    /// Table import — reuses the caller-supplied handle.
    Table(TableHandle),
    /// Global import — reuses the caller-supplied handle.
    Global(GlobalHandle),
}

/// Storage backing for a single memory. Wrapped in `Arc<Mutex<_>>` so
/// that the engine can hand out multiple handle-based accesses
/// (borrow-checker satisfies) without re-borrowing the engine mutex
/// on every op.
pub type SharedMemory = Arc<Mutex<MemoryStore>>;
/// See [`SharedMemory`].
pub type SharedTable = Arc<Mutex<TableStore>>;
/// See [`SharedMemory`].
pub type SharedGlobal = Arc<Mutex<GlobalStore>>;
