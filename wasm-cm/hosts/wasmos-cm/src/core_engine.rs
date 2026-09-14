//! ADR-0029 §Phase 6.8.b Session 3 — `wasmcm:host/core-engine` port.
//!
//! Companion module to the crate root (`component-runtime`). Same
//! authoring pattern: WIT types via `WitBridge` derives, resource
//! handles via `#[derive(HostResourceType)]` + `Resource<T>`,
//! host-implementable async-trait `CoreEngineHost` lifted through
//! `#[host_iface]` on a non-generic `Arc<dyn ...>` adapter.
//!
//! Surface: 7 resources (module, instance, function, memory, table,
//! global, guest-dispatch — the last deferred to Session 4 for its
//! `[constructor]` shape), ~15 record/variant/enum types, ~32
//! methods across module / instance / function / memory / table /
//! global.
//!
//! # WIT-modeling notes
//!
//! * WIT `tuple<A, B>` shapes are modeled as `WitRecord` structs with
//!   named fields (`hi`, `lo` for `v128`; `key`, `binding` for
//!   `extern-import`) instead of `(A, B)` — the `#[host_iface]`
//!   classifier doesn't cross tuple returns/args, and named-field
//!   records give better error messages besides.
//! * `core-value.funcref(option<own<function>>)` — a resource inside
//!   an Option inside a variant payload — is modeled as
//!   `Option<u32>` at the trait layer (opaque handle-id). Real
//!   `Resource<Function>` marshaling inside a variant payload would
//!   need a `WitVariant`-with-resource-payload macro extension the
//!   current release doesn't have. Consumer is responsible for
//!   mapping the u32 id to its own function-handle registry.
//! * The `error` variant's `trap(trap-code)` arm carries the full
//!   `TrapCode` enum this session; Session 2 had it as a `String`
//!   placeholder.

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeResult, WitEnum,
    WitRecord, WitVariant,
};

use crate::WasmcmError;

/// Stable interface name for `wasmcm:host/core-engine`. Callers look
/// up the registered handler by this string.
pub const CORE_ENGINE_IFACE: &str = "wasmcm:host/core-engine";

// ─── Resource marker types ────────────────────────────────────────────

/// Marker for `wasmcm:host/core-engine.module` — a compiled core-Wasm
/// module handle.
#[derive(HostResourceType)]
#[wit_resource(interface = "wasmcm:host/core-engine", name = "module")]
pub struct Module;

/// Marker for `wasmcm:host/core-engine.instance` — a live core-Wasm
/// instance handle.
#[derive(HostResourceType)]
#[wit_resource(interface = "wasmcm:host/core-engine", name = "instance")]
pub struct CoreInstance;

/// Marker for `wasmcm:host/core-engine.function` — a function-export
/// handle. Distinct from the CM-side `component-runtime.instance`
/// (see [`crate::Instance`]).
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "wasmcm:host/core-engine", name = "function")]
pub struct Function;

/// Marker for `wasmcm:host/core-engine.memory`.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "wasmcm:host/core-engine", name = "memory")]
pub struct Memory;

/// Marker for `wasmcm:host/core-engine.table`.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "wasmcm:host/core-engine", name = "table")]
pub struct Table;

/// Marker for `wasmcm:host/core-engine.global`.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "wasmcm:host/core-engine", name = "global")]
pub struct Global;

/// Marker for `wasmcm:host/core-engine.guest-dispatch` — the guest-
/// registered dispatch-export handle for function-import bindings.
///
/// A consumer constructs one via [`CoreEngineHost::guest_dispatch_new`]
/// (which the macro maps to the wit-bindgen-style `[constructor]
/// guest-dispatch` method name); subsequent `func-binding`s inside
/// `ExternBinding::Function(FuncBinding { callback_id, .. })` refer
/// to this handle implicitly (the callback-id is opaque to the
/// wasmos-side adapter, but well-known to the guest).
///
/// Only the `constructor` is exposed here; the dispatch runtime
/// invocations happen inside the guest and don't cross this host
/// boundary. See the WIT source comments on the resource for the
/// dispatcher-frame v1 ABI.
#[derive(HostResourceType)]
#[wit_resource(interface = "wasmcm:host/core-engine", name = "guest-dispatch")]
pub struct GuestDispatch;

// ─── Value types ────────────────────────────────────────────────────

/// Core-Wasm value type discriminator. Matches
/// `core-engine.core-val-type` (7 arms). Kebab-name overrides pin
/// the WIT-side identifier shape (`i32` not `i-32`, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum CoreValType {
    /// 32-bit integer.
    #[wit_variant("i32")]
    I32,
    /// 64-bit integer.
    #[wit_variant("i64")]
    I64,
    /// 32-bit float.
    #[wit_variant("f32")]
    F32,
    /// 64-bit float.
    #[wit_variant("f64")]
    F64,
    /// 128-bit vector (SIMD).
    #[wit_variant("v128")]
    V128,
    /// Function reference.
    Funcref,
    /// External reference.
    Externref,
}

/// WIT `tuple<u64, u64>` shape for a v128 payload — Phase 6.12
/// Session 3d moved this from a `WitRecord` shape to a real Rust
/// tuple so the wire matches WIT `Value::Tuple` instead of
/// `Value::Record`. The Session 3b `impl<A: WitBridgeCtx, B:
/// WitBridgeCtx> WitBridgeCtx for (A, B)` container impl makes
/// tuple payloads inside `WitVariant` derives just work.
///
/// Constructor / field access: use `.0` for `hi`, `.1` for `lo`.
/// This is a modest ergonomic regression vs the named fields, but
/// matches the WIT type-system semantics exactly.
pub type V128Payload = (u64, u64);

/// Reference-typed slot payload — matches `core-engine.core-value`
/// (7 arms). After Phase 6.12 Session 3c, `funcref` carries an
/// `Option<Resource<Function>>` — the wasmos ctx-mediated typed-
/// resource path handles store-side allocation. `externref` stays
/// on `Option<u64>` because the WIT `externref` payload is a raw
/// host slot id (matches WIT `option<u64>` verbatim), not a
/// resource type.
///
/// The container ctx impl (Phase 6.12 Session 3b) makes
/// `Option<Resource<Function>>` a valid `WitBridgeCtx` variant
/// payload; combined with `#[wit_ctx]` on this enum, both arms
/// marshal end-to-end.
#[derive(Debug, Clone, PartialEq, WitVariant)]
#[wit_ctx]
pub enum CoreValue {
    /// 32-bit integer.
    #[wit_case("i32")]
    I32(i32),
    /// 64-bit integer.
    #[wit_case("i64")]
    I64(i64),
    /// 32-bit float.
    #[wit_case("f32")]
    F32(f32),
    /// 64-bit float.
    #[wit_case("f64")]
    F64(f64),
    /// 128-bit vector.
    #[wit_case("v128")]
    V128(V128Payload),
    /// Function reference — real `Resource<Function>` handle when
    /// Some, null when None. Session 3c upgrade from
    /// `Option<u32>`.
    Funcref(Option<Resource<Function>>),
    /// External reference — opaque host slot id when Some.
    /// Matches WIT `externref(option<u64>)` verbatim; distinct
    /// from `Resource<T>` because the WIT type is a raw u64, not
    /// a resource handle.
    Externref(Option<u64>),
}

/// Function type — matches `core-engine.func-type`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct FuncType {
    /// Parameter types in declaration order.
    pub params: Vec<CoreValType>,
    /// Result types in declaration order.
    pub results: Vec<CoreValType>,
}

/// Memory type — matches `core-engine.memory-type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitRecord)]
pub struct MemoryType {
    /// Minimum size in pages.
    pub min_pages: u64,
    /// Maximum size in pages, if bounded.
    pub max_pages: Option<u64>,
    /// Shared-memory flag.
    pub shared: bool,
    /// 64-bit-addressable flag (memory64 proposal).
    pub is64: bool,
}

/// Table type — matches `core-engine.table-type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitRecord)]
pub struct TableType {
    /// Element type — must be a reference type.
    pub element: CoreValType,
    /// Minimum element count.
    pub min: u32,
    /// Maximum element count, if bounded.
    pub max: Option<u32>,
}

/// Global type — matches `core-engine.global-type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitRecord)]
pub struct GlobalType {
    /// Value type.
    pub content: CoreValType,
    /// Whether writable after initialization.
    pub mutable: bool,
}

/// Import / export kind discriminator — matches
/// `core-engine.external-type`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum ExternalType {
    /// Function import/export.
    Function(FuncType),
    /// Memory import/export.
    Memory(MemoryType),
    /// Table import/export.
    Table(TableType),
    /// Global import/export.
    Global(GlobalType),
}

// ─── Trap taxonomy ────────────────────────────────────────────────

/// Runtime trap classification — matches `core-engine.trap-code`
/// (12 arms). Adapters that can't classify a trap emit
/// `Other(String)` preserving the runtime's message verbatim.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TrapCode {
    /// `unreachable` instruction executed.
    Unreachable,
    /// Memory access out of bounds.
    MemoryOutOfBounds,
    /// Table access out of bounds.
    TableOutOfBounds,
    /// `call_indirect` type mismatch.
    IndirectCallTypeMismatch,
    /// Integer divide by zero.
    IntegerDivideByZero,
    /// Integer overflow (signed division / conversion).
    IntegerOverflow,
    /// Invalid float → integer conversion.
    InvalidConversionToInteger,
    /// Null reference dereferenced.
    NullReference,
    /// `ref.cast` failure.
    CastFailure,
    /// Stack overflow (recursion / call depth).
    StackOverflow,
    /// Execution interrupted (epoch / deadline / cancellation).
    Interrupted,
    /// Trap the adapter couldn't classify — message carries the
    /// original runtime text.
    Other(String),
}

// ─── Import bindings ─────────────────────────────────────────────

/// Function-import binding — matches `core-engine.func-binding`.
///
/// The WIT source has `%type: func-type` (renamed to escape the
/// keyword); on the Rust side we use `func_type` and let the
/// `WitRecord` derive kebab it back to `func-type` — matching the
/// WIT-visible field name.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct FuncBinding {
    /// Function signature the binding must satisfy.
    #[wit_field("type")]
    pub func_type: FuncType,
    /// 64-bit callback id the host will pass to
    /// `guest-dispatch.dispatch` when the function is invoked.
    pub callback_id: u64,
}

/// Extern-binding variants — matches `core-engine.extern-binding`.
///
/// After Phase 6.12 Session 3c, the Memory / Table / Global arms
/// carry real `Resource<T>` handles instead of the u32 proxies
/// used from Session 6.8.b Session 3 through 6.12 Session 3. The
/// `#[wit_ctx]` opt-in routes the variant through
/// `WitBridgeCtx`, so `ctx.new_typed_resource /
/// typed_resource_rep` handles the store-side allocation
/// automatically.
///
/// The former sibling `ExternBindingCtx` merged back into this
/// type as part of Session 3c.
#[derive(Debug, Clone, PartialEq, WitVariant)]
#[wit_ctx]
pub enum ExternBinding {
    /// Function import — carries a callback binding.
    Function(FuncBinding),
    /// Memory import — real `Resource<Memory>` handle.
    Memory(Resource<Memory>),
    /// Table import — real `Resource<Table>` handle.
    Table(Resource<Table>),
    /// Global import — real `Resource<Global>` handle.
    Global(Resource<Global>),
}

/// Import key — `(module, name)` pair matching
/// `core-engine.import-key`.
///
/// WIT source has `%module: string` (keyword-escape); Rust side
/// uses `module` with a `#[wit_field("module")]` override to keep
/// the wire name.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ImportKey {
    /// The importing module's namespace (e.g. `"env"`).
    #[wit_field("module")]
    pub module: String,
    /// The item name within that namespace.
    pub name: String,
}

/// Extern-import — an `(ImportKey, ExternBinding)` pair matching
/// `core-engine.extern-import`.
///
/// Uses `#[wit_ctx]` after Session 3c so its `binding` field —
/// itself a `#[wit_ctx]`-derived `ExternBinding` — marshals
/// through the ctx-mediated path. The former sibling
/// `ExternImportCtx` merged back into this type.
#[derive(Debug, Clone, PartialEq, WitRecord)]
#[wit_ctx]
pub struct ExternImport {
    /// The two-level import identifier.
    pub key: ImportKey,
    /// The concrete binding satisfying it — real `Resource<T>`
    /// handles for the Memory / Table / Global arms.
    pub binding: ExternBinding,
}

/// WIT `tuple<import-key, external-type>` shape for
/// `module-imports`. Phase 6.12 Session 3d — moved from a
/// `WitRecord` to a real Rust tuple so the wire matches WIT
/// exactly (`Value::Tuple`, not `Value::Record`).
///
/// Field access: `.0` for the key, `.1` for the external type.
pub type ImportDescriptor = (ImportKey, ExternalType);

/// WIT `tuple<string, external-type>` shape for `module-exports`.
/// Same Session 3d treatment as [`ImportDescriptor`].
///
/// Field access: `.0` for the export name, `.1` for the external
/// type.
pub type ExportDescriptor = (String, ExternalType);

// ─── Engine capabilities ─────────────────────────────────────────

/// Wasm feature-flag report matching `core-engine.engine-capabilities`.
/// Consumers use this to short-circuit component loading when a
/// required feature is absent, with a precise error rather than a
/// runtime trap.
///
/// The 11 boolean fields are what the WIT interface defines — the
/// clippy `struct_excessive_bools` lint doesn't apply to types
/// whose shape is dictated by an external contract.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitRecord)]
pub struct EngineCapabilities {
    /// Multi-value returns.
    pub multi_value: bool,
    /// Reference types.
    pub reference_types: bool,
    /// Bulk-memory operations.
    pub bulk_memory: bool,
    /// Multiple memories per module.
    pub multi_memory: bool,
    /// 64-bit-addressable memories.
    pub memory64: bool,
    /// Typed function references.
    pub function_references: bool,
    /// GC proposal.
    pub gc: bool,
    /// Exception handling.
    pub exceptions: bool,
    /// Threads / atomics.
    pub threads: bool,
    /// SIMD (v128).
    pub simd: bool,
    /// Tail-call optimization.
    pub tail_call: bool,
}

// ─── Host trait ─────────────────────────────────────────────────

/// Host trait a consumer implements to satisfy the
/// `wasmcm:host/core-engine` imports. Full 32-method surface
/// matching the WIT interface 1:1 (minus the `guest-dispatch`
/// constructor, deferred to Session 4).
///
/// Method organisation mirrors the WIT source order: capability
/// query first, then modules → instances → functions → memory →
/// tables → globals.
///
/// See the [module docs](self) for the WIT-modeling notes on tuple
/// shapes + funcref-inside-variant.
#[async_trait]
pub trait CoreEngineHost: Send + Sync + 'static {
    // ── Capability query ─────────────────────────────────────

    /// Report the engine's Wasm feature flags.
    async fn query_engine_capabilities(&self) -> EngineCapabilities;

    // ── Guest-dispatch (resource constructor) ────────────────

    /// Construct a `guest-dispatch` handle for the given dispatcher
    /// instance + export name. Maps to the WIT `[constructor]
    /// guest-dispatch` (dispatcher-instance: borrow<instance>,
    /// export-name: string) — the trait's Rust name is
    /// `guest_dispatch_new` because Rust methods can't be named
    /// `new` in a trait signature without conflicting with
    /// idiomatic constructors on impls.
    ///
    /// Registered once per adapter session before any instantiation
    /// that supplies function-import bindings. See the WIT source
    /// comments on the resource for the dispatcher-frame v1 ABI
    /// contract the named export must satisfy.
    async fn guest_dispatch_new(
        &self,
        dispatcher_instance: Resource<CoreInstance>,
        export_name: String,
    ) -> Result<Resource<GuestDispatch>, WasmcmError>;

    // ── Modules ──────────────────────────────────────────────

    /// Compile core-Wasm bytes into a `Module` handle.
    async fn compile(&self, bytes: Vec<u8>) -> Result<Resource<Module>, WasmcmError>;

    /// Enumerate a module's imports.
    async fn module_imports(&self, module: Resource<Module>) -> Vec<ImportDescriptor>;

    /// Enumerate a module's exports.
    async fn module_exports(&self, module: Resource<Module>) -> Vec<ExportDescriptor>;

    // ── Instances ────────────────────────────────────────────

    /// Instantiate a module against a set of extern imports.
    async fn instantiate(
        &self,
        module: Resource<Module>,
        imports: Vec<ExternImport>,
    ) -> Result<Resource<CoreInstance>, WasmcmError>;

    /// Look up a function export by name.
    async fn instance_export_func(
        &self,
        instance: Resource<CoreInstance>,
        name: String,
    ) -> Result<Option<Resource<Function>>, WasmcmError>;

    /// Look up a memory export by name.
    async fn instance_export_memory(
        &self,
        instance: Resource<CoreInstance>,
        name: String,
    ) -> Result<Option<Resource<Memory>>, WasmcmError>;

    /// Look up a table export by name.
    async fn instance_export_table(
        &self,
        instance: Resource<CoreInstance>,
        name: String,
    ) -> Result<Option<Resource<Table>>, WasmcmError>;

    /// Look up a global export by name.
    async fn instance_export_global(
        &self,
        instance: Resource<CoreInstance>,
        name: String,
    ) -> Result<Option<Resource<Global>>, WasmcmError>;

    // ── Functions ────────────────────────────────────────────

    /// Return a function's declared signature.
    async fn func_type_of(&self, function: Resource<Function>) -> FuncType;

    /// Invoke a function with the given args, returning its results.
    async fn call(
        &self,
        function: Resource<Function>,
        args: Vec<CoreValue>,
    ) -> Result<Vec<CoreValue>, WasmcmError>;

    // ── Memory ───────────────────────────────────────────────

    /// Return a memory's declared type.
    async fn memory_type_of(&self, memory: Resource<Memory>) -> MemoryType;

    /// Return the memory's current size in Wasm pages.
    async fn memory_size_pages(&self, memory: Resource<Memory>) -> u64;

    /// Grow the memory by `delta_pages`; returns the previous page
    /// count. Fails if the grow would exceed the max.
    async fn memory_grow(
        &self,
        memory: Resource<Memory>,
        delta_pages: u64,
    ) -> Result<u64, WasmcmError>;

    /// Bulk read `length` bytes from `offset`.
    async fn memory_read(
        &self,
        memory: Resource<Memory>,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, WasmcmError>;

    /// Bulk write `bytes` at `offset`.
    async fn memory_write(
        &self,
        memory: Resource<Memory>,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<(), WasmcmError>;

    /// Typed load — u8. See WIT source for the u16 / u32 / u64 /
    /// f32 / f64 siblings.
    async fn memory_read_u8(
        &self,
        memory: Resource<Memory>,
        offset: u64,
    ) -> Result<u8, WasmcmError>;
    /// Typed load — u16.
    async fn memory_read_u16(
        &self,
        memory: Resource<Memory>,
        offset: u64,
    ) -> Result<u16, WasmcmError>;
    /// Typed load — u32.
    async fn memory_read_u32(
        &self,
        memory: Resource<Memory>,
        offset: u64,
    ) -> Result<u32, WasmcmError>;
    /// Typed load — u64.
    async fn memory_read_u64(
        &self,
        memory: Resource<Memory>,
        offset: u64,
    ) -> Result<u64, WasmcmError>;
    /// Typed load — f32.
    async fn memory_read_f32(
        &self,
        memory: Resource<Memory>,
        offset: u64,
    ) -> Result<f32, WasmcmError>;
    /// Typed load — f64.
    async fn memory_read_f64(
        &self,
        memory: Resource<Memory>,
        offset: u64,
    ) -> Result<f64, WasmcmError>;

    /// Typed store — u8. See WIT source for u16 / u32 / u64 / f32 /
    /// f64 siblings.
    async fn memory_write_u8(
        &self,
        memory: Resource<Memory>,
        offset: u64,
        v: u8,
    ) -> Result<(), WasmcmError>;
    /// Typed store — u16.
    async fn memory_write_u16(
        &self,
        memory: Resource<Memory>,
        offset: u64,
        v: u16,
    ) -> Result<(), WasmcmError>;
    /// Typed store — u32.
    async fn memory_write_u32(
        &self,
        memory: Resource<Memory>,
        offset: u64,
        v: u32,
    ) -> Result<(), WasmcmError>;
    /// Typed store — u64.
    async fn memory_write_u64(
        &self,
        memory: Resource<Memory>,
        offset: u64,
        v: u64,
    ) -> Result<(), WasmcmError>;
    /// Typed store — f32.
    async fn memory_write_f32(
        &self,
        memory: Resource<Memory>,
        offset: u64,
        v: f32,
    ) -> Result<(), WasmcmError>;
    /// Typed store — f64.
    async fn memory_write_f64(
        &self,
        memory: Resource<Memory>,
        offset: u64,
        v: f64,
    ) -> Result<(), WasmcmError>;

    // ── Tables ───────────────────────────────────────────────

    /// Return a table's declared type.
    async fn table_type_of(&self, table: Resource<Table>) -> TableType;

    /// Return the current element count.
    async fn table_size(&self, table: Resource<Table>) -> u32;

    /// Grow the table by `delta` elements, initialized to `init`;
    /// returns the previous size. Fails if the grow would exceed max.
    async fn table_grow(
        &self,
        table: Resource<Table>,
        delta: u32,
        init: CoreValue,
    ) -> Result<u32, WasmcmError>;

    /// Read the element at `index`.
    async fn table_get(&self, table: Resource<Table>, index: u32)
        -> Result<CoreValue, WasmcmError>;

    /// Write `v` at `index`.
    async fn table_set(
        &self,
        table: Resource<Table>,
        index: u32,
        v: CoreValue,
    ) -> Result<(), WasmcmError>;

    // ── Globals ──────────────────────────────────────────────

    /// Return a global's declared type.
    async fn global_type_of(&self, global: Resource<Global>) -> GlobalType;

    /// Read the current value.
    async fn global_get(&self, global: Resource<Global>) -> CoreValue;

    /// Write a new value. Fails if the global is immutable.
    async fn global_set(&self, global: Resource<Global>, v: CoreValue) -> Result<(), WasmcmError>;
}

// ─── HostAdapter — #[host_iface]-lifted dispatch ────────────────

/// Non-generic adapter storing an `Arc<dyn CoreEngineHost>`. The
/// `#[host_iface]` macro (Phase 6.6, no generic impl blocks in MVP)
/// scans this impl block and generates a `HostCall` impl with a
/// dispatch table for all 32 methods.
struct CoreEngineHostAdapter {
    host: Arc<dyn CoreEngineHost>,
}

#[host_iface]
impl CoreEngineHostAdapter {
    // ── Capability query ─────────────────────────────────────

    async fn query_engine_capabilities(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<EngineCapabilities> {
        Ok(self.host.query_engine_capabilities().await)
    }

    // ── Guest-dispatch (resource constructor) ────────────────

    /// The `#[method("[constructor]guest-dispatch")]` override maps
    /// this Rust fn to the wit-bindgen-generated dispatch name for a
    /// resource constructor. Without the override the auto-kebab pass
    /// would produce `"guest-dispatch-new"`, which no
    /// bindgen!-hosted equivalent would recognise.
    #[method("[constructor]guest-dispatch")]
    async fn guest_dispatch_new(
        &self,
        _ctx: &mut HostCallContext<'_>,
        dispatcher_instance: Resource<CoreInstance>,
        export_name: String,
    ) -> RuntimeResult<Resource<GuestDispatch>> {
        Ok(self
            .host
            .guest_dispatch_new(dispatcher_instance, export_name)
            .await?)
    }

    // ── Modules ──────────────────────────────────────────────

    async fn compile(
        &self,
        _ctx: &mut HostCallContext<'_>,
        bytes: Vec<u8>,
    ) -> RuntimeResult<Resource<Module>> {
        Ok(self.host.compile(bytes).await?)
    }

    async fn module_imports(
        &self,
        _ctx: &mut HostCallContext<'_>,
        module: Resource<Module>,
    ) -> RuntimeResult<Vec<ImportDescriptor>> {
        Ok(self.host.module_imports(module).await)
    }

    async fn module_exports(
        &self,
        _ctx: &mut HostCallContext<'_>,
        module: Resource<Module>,
    ) -> RuntimeResult<Vec<ExportDescriptor>> {
        Ok(self.host.module_exports(module).await)
    }

    // ── Instances ────────────────────────────────────────────

    async fn instantiate(
        &self,
        _ctx: &mut HostCallContext<'_>,
        module: Resource<Module>,
        imports: Vec<ExternImport>,
    ) -> RuntimeResult<Resource<CoreInstance>> {
        Ok(self.host.instantiate(module, imports).await?)
    }

    async fn instance_export_func(
        &self,
        _ctx: &mut HostCallContext<'_>,
        instance: Resource<CoreInstance>,
        name: String,
    ) -> RuntimeResult<Option<Resource<Function>>> {
        Ok(self.host.instance_export_func(instance, name).await?)
    }

    async fn instance_export_memory(
        &self,
        _ctx: &mut HostCallContext<'_>,
        instance: Resource<CoreInstance>,
        name: String,
    ) -> RuntimeResult<Option<Resource<Memory>>> {
        Ok(self.host.instance_export_memory(instance, name).await?)
    }

    async fn instance_export_table(
        &self,
        _ctx: &mut HostCallContext<'_>,
        instance: Resource<CoreInstance>,
        name: String,
    ) -> RuntimeResult<Option<Resource<Table>>> {
        Ok(self.host.instance_export_table(instance, name).await?)
    }

    async fn instance_export_global(
        &self,
        _ctx: &mut HostCallContext<'_>,
        instance: Resource<CoreInstance>,
        name: String,
    ) -> RuntimeResult<Option<Resource<Global>>> {
        Ok(self.host.instance_export_global(instance, name).await?)
    }

    // ── Functions ────────────────────────────────────────────

    async fn func_type_of(
        &self,
        _ctx: &mut HostCallContext<'_>,
        function: Resource<Function>,
    ) -> RuntimeResult<FuncType> {
        Ok(self.host.func_type_of(function).await)
    }

    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        function: Resource<Function>,
        args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        Ok(self.host.call(function, args).await?)
    }

    // ── Memory ───────────────────────────────────────────────

    async fn memory_type_of(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
    ) -> RuntimeResult<MemoryType> {
        Ok(self.host.memory_type_of(memory).await)
    }

    async fn memory_size_pages(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
    ) -> RuntimeResult<u64> {
        Ok(self.host.memory_size_pages(memory).await)
    }

    async fn memory_grow(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        delta_pages: u64,
    ) -> RuntimeResult<u64> {
        Ok(self.host.memory_grow(memory, delta_pages).await?)
    }

    async fn memory_read(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
        length: u64,
    ) -> RuntimeResult<Vec<u8>> {
        Ok(self.host.memory_read(memory, offset, length).await?)
    }

    async fn memory_write(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
        bytes: Vec<u8>,
    ) -> RuntimeResult<()> {
        Ok(self.host.memory_write(memory, offset, bytes).await?)
    }

    async fn memory_read_u8(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
    ) -> RuntimeResult<u8> {
        Ok(self.host.memory_read_u8(memory, offset).await?)
    }
    async fn memory_read_u16(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
    ) -> RuntimeResult<u16> {
        Ok(self.host.memory_read_u16(memory, offset).await?)
    }
    async fn memory_read_u32(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
    ) -> RuntimeResult<u32> {
        Ok(self.host.memory_read_u32(memory, offset).await?)
    }
    async fn memory_read_u64(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
    ) -> RuntimeResult<u64> {
        Ok(self.host.memory_read_u64(memory, offset).await?)
    }
    async fn memory_read_f32(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
    ) -> RuntimeResult<f32> {
        Ok(self.host.memory_read_f32(memory, offset).await?)
    }
    async fn memory_read_f64(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
    ) -> RuntimeResult<f64> {
        Ok(self.host.memory_read_f64(memory, offset).await?)
    }

    async fn memory_write_u8(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
        v: u8,
    ) -> RuntimeResult<()> {
        Ok(self.host.memory_write_u8(memory, offset, v).await?)
    }
    async fn memory_write_u16(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
        v: u16,
    ) -> RuntimeResult<()> {
        Ok(self.host.memory_write_u16(memory, offset, v).await?)
    }
    async fn memory_write_u32(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
        v: u32,
    ) -> RuntimeResult<()> {
        Ok(self.host.memory_write_u32(memory, offset, v).await?)
    }
    async fn memory_write_u64(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
        v: u64,
    ) -> RuntimeResult<()> {
        Ok(self.host.memory_write_u64(memory, offset, v).await?)
    }
    async fn memory_write_f32(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
        v: f32,
    ) -> RuntimeResult<()> {
        Ok(self.host.memory_write_f32(memory, offset, v).await?)
    }
    async fn memory_write_f64(
        &self,
        _ctx: &mut HostCallContext<'_>,
        memory: Resource<Memory>,
        offset: u64,
        v: f64,
    ) -> RuntimeResult<()> {
        Ok(self.host.memory_write_f64(memory, offset, v).await?)
    }

    // ── Tables ───────────────────────────────────────────────

    async fn table_type_of(
        &self,
        _ctx: &mut HostCallContext<'_>,
        table: Resource<Table>,
    ) -> RuntimeResult<TableType> {
        Ok(self.host.table_type_of(table).await)
    }

    async fn table_size(
        &self,
        _ctx: &mut HostCallContext<'_>,
        table: Resource<Table>,
    ) -> RuntimeResult<u32> {
        Ok(self.host.table_size(table).await)
    }

    async fn table_grow(
        &self,
        _ctx: &mut HostCallContext<'_>,
        table: Resource<Table>,
        delta: u32,
        init: CoreValue,
    ) -> RuntimeResult<u32> {
        Ok(self.host.table_grow(table, delta, init).await?)
    }

    async fn table_get(
        &self,
        _ctx: &mut HostCallContext<'_>,
        table: Resource<Table>,
        index: u32,
    ) -> RuntimeResult<CoreValue> {
        Ok(self.host.table_get(table, index).await?)
    }

    async fn table_set(
        &self,
        _ctx: &mut HostCallContext<'_>,
        table: Resource<Table>,
        index: u32,
        v: CoreValue,
    ) -> RuntimeResult<()> {
        Ok(self.host.table_set(table, index, v).await?)
    }

    // ── Globals ──────────────────────────────────────────────

    async fn global_type_of(
        &self,
        _ctx: &mut HostCallContext<'_>,
        global: Resource<Global>,
    ) -> RuntimeResult<GlobalType> {
        Ok(self.host.global_type_of(global).await)
    }

    async fn global_get(
        &self,
        _ctx: &mut HostCallContext<'_>,
        global: Resource<Global>,
    ) -> RuntimeResult<CoreValue> {
        Ok(self.host.global_get(global).await)
    }

    async fn global_set(
        &self,
        _ctx: &mut HostCallContext<'_>,
        global: Resource<Global>,
        v: CoreValue,
    ) -> RuntimeResult<()> {
        Ok(self.host.global_set(global, v).await?)
    }
}

/// Install a [`CoreEngineHost`] implementation on a wasmos
/// [`HostImports`] under the standard
/// `"wasmcm:host/core-engine"` interface name. Wasmos analogue of
/// `hosts/rust-cm`'s `add_to_linker`.
pub fn add_core_engine_to_wasmos_imports<H: CoreEngineHost>(
    imports: &mut HostImports,
    host: Arc<H>,
) {
    let adapter = CoreEngineHostAdapter {
        host: host as Arc<dyn CoreEngineHost>,
    };
    let owned = std::mem::take(imports);
    *imports = owned.register(CORE_ENGINE_IFACE, Arc::new(adapter));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use wasmos_runtime_api::{HostCallContext, HostCallCtxImpl, WitBridge, WitBridgeCtx};

    // Session 3c — some types (CoreValue, ExternBinding) migrated
    // to `#[wit_ctx]` only, so their round-trips need a ctx. This
    // stub matches the shape used in other test files in this
    // crate.
    #[derive(Default)]
    struct StubCtxState {
        reps: HashMap<(u64, u64), u32>,
        next_handle: u64,
    }
    #[derive(Clone, Default)]
    struct SharedStubCtxState {
        inner: Arc<Mutex<StubCtxState>>,
    }
    struct StubCtx {
        shared: SharedStubCtxState,
    }
    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _interface: &str,
            _resource_name: &str,
            rep: u32,
        ) -> RuntimeResult<wasmos_runtime_api::Value> {
            let mut s = self.shared.inner.lock().unwrap();
            let handle_id = s.next_handle;
            s.next_handle += 1;
            s.reps.insert((0xCAFE, handle_id), rep);
            Ok(wasmos_runtime_api::Value::Resource {
                store_id: 0xCAFE,
                handle_id,
            })
        }
        fn resource_rep(&mut self, value: &wasmos_runtime_api::Value) -> RuntimeResult<u32> {
            let wasmos_runtime_api::Value::Resource {
                store_id,
                handle_id,
            } = value
            else {
                return Err(wasmos_runtime_api::RuntimeError::msg(format!(
                    "unit-test stub: expected Resource, got {value:?}"
                )));
            };
            let s = self.shared.inner.lock().unwrap();
            s.reps
                .get(&(*store_id, *handle_id))
                .copied()
                .ok_or_else(|| {
                    wasmos_runtime_api::RuntimeError::msg(format!(
                        "unit-test stub: no rep for ({store_id}, {handle_id})"
                    ))
                })
        }
    }
    fn stub_ctx() -> HostCallContext<'static> {
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx {
            shared: SharedStubCtxState::default(),
        }));
        HostCallContext::new(boxed)
    }

    #[test]
    fn resource_markers_have_expected_wit_metadata() {
        assert_eq!(Module::INTERFACE, "wasmcm:host/core-engine");
        assert_eq!(Module::NAME, "module");
        assert_eq!(CoreInstance::NAME, "instance");
        assert_eq!(Function::NAME, "function");
        assert_eq!(Memory::NAME, "memory");
        assert_eq!(Table::NAME, "table");
        assert_eq!(Global::NAME, "global");
    }

    #[test]
    fn core_val_type_round_trips_all_arms() {
        for v in [
            CoreValType::I32,
            CoreValType::I64,
            CoreValType::F32,
            CoreValType::F64,
            CoreValType::V128,
            CoreValType::Funcref,
            CoreValType::Externref,
        ] {
            let wire = v.to_value();
            assert_eq!(CoreValType::from_value(wire).unwrap(), v);
        }
    }

    #[test]
    fn core_value_v128_round_trips_via_tuple_payload() {
        // Session 3d — V128Payload is now the real Rust tuple
        // `(u64, u64)`; wire is Value::Tuple, not Value::Record.
        let v = CoreValue::V128((0xDEADBEEFu64, 0xCAFEBABEu64));
        let mut ctx = stub_ctx();
        let wire = v.clone().to_value_ctx(&mut ctx).unwrap();
        // Verify the wire is a Value::Tuple (not Value::Record).
        match &wire {
            wasmos_runtime_api::Value::Variant {
                discriminant,
                payload: Some(boxed),
            } => {
                assert_eq!(discriminant, "v128");
                assert!(matches!(
                    boxed.as_ref(),
                    wasmos_runtime_api::Value::Tuple(_)
                ));
            }
            other => panic!("expected v128 Variant, got {other:?}"),
        }
        assert_eq!(CoreValue::from_value_ctx(wire, &mut ctx).unwrap(), v);
    }

    #[test]
    fn core_value_funcref_some_and_none_round_trip() {
        // Session 3c — Funcref payload changed from Option<u32> to
        // Option<Resource<Function>>; still round-trips via ctx.
        let mut ctx = stub_ctx();
        // None arm — no ctx allocation.
        let none = CoreValue::Funcref(None);
        let wire = none.clone().to_value_ctx(&mut ctx).unwrap();
        assert_eq!(CoreValue::from_value_ctx(wire, &mut ctx).unwrap(), none);
        // Some arm — a real Resource<Function>.
        let some = CoreValue::Funcref(Some(Resource::<Function>::from_raw(42, true)));
        let wire = some.clone().to_value_ctx(&mut ctx).unwrap();
        assert_eq!(CoreValue::from_value_ctx(wire, &mut ctx).unwrap(), some);
    }

    #[test]
    fn trap_code_other_round_trips_with_payload() {
        let v = TrapCode::Other("kaboom".into());
        let wire = v.clone().to_value();
        assert_eq!(TrapCode::from_value(wire).unwrap(), v);
    }

    #[test]
    fn trap_code_unit_arm_round_trips() {
        let v = TrapCode::Unreachable;
        let wire = v.clone().to_value();
        assert_eq!(TrapCode::from_value(wire).unwrap(), v);
    }

    #[test]
    fn extern_binding_variants_round_trip() {
        // Session 3c — ExternBinding is #[wit_ctx]-only; goes
        // through ctx.
        let fb = FuncBinding {
            func_type: FuncType {
                params: vec![CoreValType::I32],
                results: vec![CoreValType::I64],
            },
            callback_id: 0xDEADBEEF_u64,
        };
        let v = ExternBinding::Function(fb.clone());
        let mut ctx = stub_ctx();
        let wire = v.clone().to_value_ctx(&mut ctx).unwrap();
        assert_eq!(ExternBinding::from_value_ctx(wire, &mut ctx).unwrap(), v);
    }

    #[test]
    fn engine_capabilities_round_trips() {
        let c = EngineCapabilities {
            multi_value: true,
            reference_types: true,
            bulk_memory: true,
            multi_memory: false,
            memory64: false,
            function_references: false,
            gc: false,
            exceptions: false,
            threads: true,
            simd: true,
            tail_call: false,
        };
        let wire = c.to_value();
        assert_eq!(EngineCapabilities::from_value(wire).unwrap(), c);
    }
}
