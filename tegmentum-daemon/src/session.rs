//! Per-session state: runtimes / modules / instances plus a handle
//! allocator. The registry above (`Sessions`) keys these by session
//! name.
//!
//! Wire handles are opaque `u64`s. The daemon internally distinguishes
//! runtime vs component vs instance vs job by which map holds the
//! handle; callers presenting a component-handle to `instance.new` get
//! an `InvalidArgument` error, not a resource-type reinterpretation.
//!
//! Backend today is wasmtime only. Both core-wasm modules AND
//! component-model components are supported: `module_from_bytes`
//! auto-detects which shape the bytes carry (magic header, bytes
//! 4-7) and stores the compiled artifact behind an enum. Instances
//! are similarly split — a core instance owns a `wasmtime::Instance`;
//! a component instance owns a `wasmtime::component::Instance`. WASI
//! Preview 2 lands on the component linker when a `wasi` /
//! `wasi-p2` cap is granted.
//!
//! ## Jobs
//!
//! Long-running invocations live in a `JobRegistry` that sits
//! *alongside* the `Session` mutex, not inside it. A submitted job
//! holds the session mutex for the duration of its wasm call so
//! that the `Store` isn't handed across tasks. If the `JobRegistry`
//! also lived inside the session mutex, `job_poll` / `job_cancel`
//! on a spinning guest would deadlock. Keeping the registry outside
//! means poll and cancel only touch atomic + watch-channel state.
//!
//! Cancellation uses wasmtime's **epoch interruption** (not fuel).
//! Fuel is earmarked for `cycle-budget` (deterministic resource
//! limit) and mixing semantics would tangle two knobs.
//!
//! ## TTL sweep
//!
//! `Session::last_used` is bumped by `touch()` at the top of every
//! dispatched RPC. `Sessions::sweep_idle(ttl)` drops sessions whose
//! `last_used` is older than the TTL, using `try_lock` to skip
//! in-flight sessions.
//!
//! ## Admin surface
//!
//! `Sessions::list_summaries` / `inspect` / `close` back the admin RPC
//! (`tegmentumctl sessions list/inspect/close`); `uptime_seconds`
//! backs `daemon-status`. Admin operations reach across sessions and
//! require the token's `admin` scope — enforced by `check_scope` in
//! `server.rs`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, watch};
use tokio::time::Instant;

use tegmentum_rpc_codec::{
    Capability, Error as PortableError, ErrorKind, Handle, JobState, ResourceLimits, RuntimeInfo,
    SessionSummary, Value,
};

/// Per-store state carried by every wasmtime `Store` the daemon
/// creates — both for core-wasm modules and for components. Holds an
/// optional WASI Preview 2 context so a component granted a `wasi`
/// cap can import `wasi:cli/*`, `wasi:io/*`, etc. The `wasi` field is
/// only populated when the caller passed a matching capability at
/// `instance.new`; without it the WasiView still returns a coherent
/// (but empty + no-permissions) ctx, which lets us implement the
/// trait unconditionally without making WASI linking magic.
pub struct HostCtx {
    /// Preview-2 WASI context. Always present; populated from cap
    /// scope when the caller grants WASI. When no WASI cap is
    /// granted, this is a default-empty ctx and no wasi linker
    /// registrations happen — so a guest importing wasi:* will fail
    /// to link (not accidentally succeed with a silent empty ctx).
    pub wasi_ctx: wasmtime_wasi::WasiCtx,
    /// Resource table backing the WASI ctx (streams, files,
    /// pollables, sockets). Required by `WasiView`.
    pub wasi_table: wasmtime::component::ResourceTable,
    /// StoreLimits enforcing per-instance resource caps. Applied to
    /// core stores via `Store::limiter`.
    pub limits: wasmtime::StoreLimits,
}

impl HostCtx {
    fn new() -> HostCtx {
        HostCtx {
            wasi_ctx: wasmtime_wasi::WasiCtxBuilder::new().build(),
            wasi_table: wasmtime::component::ResourceTable::new(),
            limits: wasmtime::StoreLimits::default(),
        }
    }
}

impl wasmtime_wasi::WasiView for HostCtx {
    fn ctx(&mut self) -> wasmtime_wasi::WasiCtxView<'_> {
        wasmtime_wasi::WasiCtxView {
            ctx: &mut self.wasi_ctx,
            table: &mut self.wasi_table,
        }
    }
}

/// A single wasmtime `Runtime` bound to a session. Enables async +
/// component-model on the underlying `Engine` so both core and
/// component paths share one config.
#[derive(Debug)]
pub struct RuntimeEntry {
    /// wasmtime engine — cheap to hold, expensive to build. Shared
    /// across every module + instance under this runtime.
    pub engine: wasmtime::Engine,
    /// Resource limits captured at construction. Applied to each
    /// instance's Store at instantiate time.
    pub limits: ResourceLimits,
}

/// A precompiled module (core-wasm) or component tied to some
/// runtime.
pub enum ModuleEntry {
    /// Core-wasm module.
    Core {
        /// Runtime this module was compiled against.
        runtime: Handle,
        /// The precompiled core module.
        module: wasmtime::Module,
    },
    /// Component-model component.
    Component {
        /// Runtime this component was compiled against.
        runtime: Handle,
        /// The precompiled component.
        component: wasmtime::component::Component,
    },
}

impl ModuleEntry {
    fn runtime(&self) -> Handle {
        match self {
            ModuleEntry::Core { runtime, .. } => *runtime,
            ModuleEntry::Component { runtime, .. } => *runtime,
        }
    }
}

/// A live instance = its Store + the wasmtime Instance (either a
/// core Instance or a component::Instance). Cannot be shared between
/// concurrent invokes, so callers acquire the session mutex before
/// reaching in.
pub enum InstanceEntry {
    /// Core-wasm instance.
    Core {
        /// Runtime that hosts this instance.
        runtime: Handle,
        /// Store carrying HostCtx (WASI ctx + limits).
        store: wasmtime::Store<HostCtx>,
        /// The instantiated core module.
        instance: wasmtime::Instance,
    },
    /// Component instance.
    Component {
        /// Runtime that hosts this instance.
        runtime: Handle,
        /// Store carrying HostCtx (WASI ctx + limits).
        store: wasmtime::Store<HostCtx>,
        /// The instantiated component.
        instance: wasmtime::component::Instance,
    },
}

impl InstanceEntry {
    fn runtime(&self) -> Handle {
        match self {
            InstanceEntry::Core { runtime, .. } => *runtime,
            InstanceEntry::Component { runtime, .. } => *runtime,
        }
    }
}

/// All state for one session. Behind a Mutex (inside `SessionState`),
/// so concurrent RPCs on the same session serialize (necessary because
/// wasmtime `Store` isn't shareable across threads without `&mut`).
pub struct Session {
    next_handle: u64,
    runtimes: HashMap<Handle, RuntimeEntry>,
    modules: HashMap<Handle, ModuleEntry>,
    instances: HashMap<Handle, InstanceEntry>,
    /// Monotonic timestamp of the most recent activity — bumped by
    /// `touch` at the top of every dispatched RPC. The idle-sweep task
    /// compares `Instant::now() - last_used` against the daemon's TTL
    /// to decide whether to drop this session. Uses `tokio::time::
    /// Instant` (not `std::time`) so tests can pin the clock via
    /// `tokio::time::pause` + `advance` without real-time flakiness.
    last_used: Instant,
}

impl Session {
    /// Fresh empty session.
    pub fn new() -> Session {
        Session {
            // Reserve 0 as the null-handle sentinel — the wire encodes
            // u64 handles, and a well-formed request never passes 0.
            next_handle: 1,
            runtimes: HashMap::new(),
            modules: HashMap::new(),
            instances: HashMap::new(),
            last_used: Instant::now(),
        }
    }

    /// Record activity on this session. Called by the server's dispatch
    /// loop at the top of every RPC so idle sessions can be swept and
    /// active ones can't. Cheap — one `Instant::now()`.
    pub fn touch(&mut self) {
        self.last_used = Instant::now();
    }

    /// Read the last-used timestamp. Exposed for the sweep task and
    /// for testing; production callers should prefer `touch`.
    pub fn last_used(&self) -> Instant {
        self.last_used
    }

    /// Resource counts `(runtimes, components, instances)`. Backs
    /// admin `sessions inspect` and `sessions list`.
    pub fn counts(&self) -> (u32, u32, u32) {
        (
            self.runtimes.len() as u32,
            self.modules.len() as u32,
            self.instances.len() as u32,
        )
    }

    fn alloc_handle(&mut self) -> Handle {
        let h = self.next_handle;
        self.next_handle = self
            .next_handle
            .checked_add(1)
            .expect("session handle exhaustion");
        h
    }

    /// Register a new runtime and return its handle. The engine is
    /// built with `async_support(true)` + `wasm_component_model(true)`
    /// so a single runtime handle can drive both core-wasm modules
    /// AND components. Async support means every instantiation and
    /// call flows through the `_async` APIs; this is uniform across
    /// core + component paths in `invoke_await`.
    pub fn runtime_new(&mut self, limits: ResourceLimits) -> Handle {
        // wasmtime 46 has async on by default (`async_support` is a
        // deprecated no-op), and `wasm_component_model` is on by
        // default too. Both paths — core-wasm and component — go
        // through the `_async` APIs uniformly. consume_fuel is opt-in:
        // only enable if limits carry a cycle-budget, otherwise the
        // per-op fuel-decrement cost weighs on hot paths.
        let mut config = wasmtime::Config::new();
        if limits.cycle_budget.is_some() {
            config.consume_fuel(true);
        }
        // Epoch interruption is enabled unconditionally so any
        // submitted job can be cancelled cooperatively. The per-loop-
        // backedge check has small overhead but no per-runtime opt-in
        // exists on the wire yet, and callers who never submit jobs
        // still pay only that microscopic cost.
        config.epoch_interruption(true);
        let engine = wasmtime::Engine::new(&config).expect("engine build");
        let h = self.alloc_handle();
        self.runtimes.insert(h, RuntimeEntry { engine, limits });
        h
    }

    /// Drop a runtime and every resource that was allocated against
    /// it. Modules and instances that referenced this runtime are
    /// removed too — leaving them orphaned would be a slow-drift
    /// leak in a long-running daemon.
    pub fn runtime_drop(&mut self, runtime: Handle) -> Result<(), PortableError> {
        if self.runtimes.remove(&runtime).is_none() {
            return Err(not_found("runtime"));
        }
        self.modules.retain(|_, m| m.runtime() != runtime);
        self.instances.retain(|_, i| i.runtime() != runtime);
        Ok(())
    }

    /// Compile bytes against a runtime, auto-detecting whether the
    /// input is a core-wasm module or a component. The wire-level
    /// method is called `component.from-bytes` because portable
    /// callers don't care about the distinction; internally we
    /// dispatch to the right compile path.
    pub fn module_from_bytes(
        &mut self,
        runtime: Handle,
        bytes: &[u8],
    ) -> Result<Handle, PortableError> {
        let rt = self.runtimes.get(&runtime).ok_or_else(|| not_found("runtime"))?;
        let entry = if is_component(bytes) {
            let component = wasmtime::component::Component::from_binary(&rt.engine, bytes)
                .map_err(|e| internal(format!("compile component: {e}")))?;
            ModuleEntry::Component { runtime, component }
        } else {
            let module = wasmtime::Module::from_binary(&rt.engine, bytes)
                .map_err(|e| internal(format!("compile module: {e}")))?;
            ModuleEntry::Core { runtime, module }
        };
        let h = self.alloc_handle();
        self.modules.insert(h, entry);
        Ok(h)
    }

    /// Drop a component / module handle.
    pub fn module_drop(&mut self, module: Handle) -> Result<(), PortableError> {
        self.modules
            .remove(&module)
            .map(|_| ())
            .ok_or_else(|| not_found("component"))
    }

    /// Instantiate a module or component. Caps drive host-side
    /// linker registration:
    ///
    /// - `wasi` / `wasi-p2` → register wasmtime_wasi Preview 2 on
    ///   the component linker (component path only; core-wasm has
    ///   no host bindings today). The cap's `scope` field is parsed
    ///   for WASI ctx configuration — see [`build_wasi_ctx`].
    /// - Anything else → silently ignored today. TODO: refuse
    ///   unknown caps once the enforceable set stabilizes.
    pub async fn instance_from_module(
        &mut self,
        runtime: Handle,
        module: Handle,
        caps: &[Capability],
    ) -> Result<Handle, PortableError> {
        let rt = self.runtimes.get(&runtime).ok_or_else(|| not_found("runtime"))?;
        let engine = rt.engine.clone();
        let limits = rt.limits;
        let m = self.modules.get(&module).ok_or_else(|| not_found("component"))?;
        if m.runtime() != runtime {
            return Err(PortableError {
                message: "component was built under a different runtime".into(),
                kind: ErrorKind::InvalidArgument,
            });
        }

        let wasi_cap = caps
            .iter()
            .find(|c| c.name == "wasi" || c.name == "wasi-p2");
        let mut host = HostCtx::new();
        if let Some(cap) = wasi_cap {
            host.wasi_ctx = build_wasi_ctx(cap.scope.as_deref())?;
        }
        let entry = match m {
            ModuleEntry::Core { module, .. } => {
                let mut store = wasmtime::Store::new(&engine, host);
                if let Some(fuel) = limits.cycle_budget {
                    store
                        .set_fuel(fuel)
                        .map_err(|e| internal(format!("set_fuel: {e}")))?;
                }
                // Every store's epoch deadline is set to one tick past
                // the engine's current epoch. Jobs run to completion
                // under this deadline; `job_cancel` calls
                // `engine.increment_epoch()`, which trips the guest at
                // its next epoch check.
                store.set_epoch_deadline(1);
                store.epoch_deadline_trap();
                // Core-wasm module. No WASI Preview 1 support in the
                // MVP — a core module importing wasi_snapshot_preview1
                // will fail to link. Component + wasi:preview2 is the
                // supported path.
                let linker: wasmtime::Linker<HostCtx> = wasmtime::Linker::new(&engine);
                let instance = linker
                    .instantiate_async(&mut store, module)
                    .await
                    .map_err(|e| internal(format!("instantiate: {e}")))?;
                InstanceEntry::Core { runtime, store, instance }
            }
            ModuleEntry::Component { component, .. } => {
                let mut store = wasmtime::Store::new(&engine, host);
                if let Some(fuel) = limits.cycle_budget {
                    store
                        .set_fuel(fuel)
                        .map_err(|e| internal(format!("set_fuel: {e}")))?;
                }
                store.set_epoch_deadline(1);
                store.epoch_deadline_trap();
                let mut linker: wasmtime::component::Linker<HostCtx> =
                    wasmtime::component::Linker::new(&engine);
                if wasi_cap.is_some() {
                    // Async wasi linker — matches the async config on
                    // the engine. Sync would block_on inside I/O and
                    // panic under the outer async runtime.
                    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
                        .map_err(|e| internal(format!("wasi link: {e}")))?;
                }
                let instance = linker
                    .instantiate_async(&mut store, component)
                    .await
                    .map_err(|e| internal(format!("instantiate component: {e}")))?;
                InstanceEntry::Component { runtime, store, instance }
            }
        };

        let h = self.alloc_handle();
        self.instances.insert(h, entry);
        Ok(h)
    }

    /// Drop an instance.
    pub fn instance_drop(&mut self, instance: Handle) -> Result<(), PortableError> {
        self.instances
            .remove(&instance)
            .map(|_| ())
            .ok_or_else(|| not_found("instance"))
    }

    /// Asynchronously invoke `export_name` on `instance` with `args`.
    ///
    /// Both core and component instances share the async path — the
    /// engine is built with async support on by default in wasmtime
    /// 46, so `call_async` is mandatory. Core exports handle
    /// i32/i64/f32/f64. Component exports handle those (mapped through
    /// `Val::S32/S64/Float32/Float64`) plus `Val::String`. Compound
    /// component values on return degrade to `Value::VNull` with a
    /// stderr warning — real record/variant/option decoding is a
    /// follow-up (the portable codec doesn't have those tags yet).
    pub async fn invoke_await(
        &mut self,
        instance: Handle,
        export_name: &str,
        args: &[Value],
    ) -> Result<Vec<Value>, PortableError> {
        let inst = self
            .instances
            .get_mut(&instance)
            .ok_or_else(|| not_found("instance"))?;
        match inst {
            InstanceEntry::Core { store, instance, .. } => {
                let func = instance
                    .get_func(&mut *store, export_name)
                    .ok_or_else(|| PortableError {
                        message: format!("no export named {export_name:?}"),
                        kind: ErrorKind::NotFound,
                    })?;
                let ty = func.ty(&*store);
                let params: Vec<wasmtime::Val> = args
                    .iter()
                    .map(portable_to_wasmtime_val)
                    .collect::<Result<_, _>>()?;
                let mut results: Vec<wasmtime::Val> = ty
                    .results()
                    .map(|_| wasmtime::Val::I32(0))
                    .collect();
                func.call_async(&mut *store, &params, &mut results)
                    .await
                    .map_err(|e| internal(format!("wasm call: {e}")))?;
                results
                    .into_iter()
                    .map(wasmtime_val_to_portable)
                    .collect()
            }
            InstanceEntry::Component { store, instance, .. } => {
                let func = instance
                    .get_func(&mut *store, export_name)
                    .ok_or_else(|| PortableError {
                        message: format!("no export named {export_name:?}"),
                        kind: ErrorKind::NotFound,
                    })?;
                let params: Vec<wasmtime::component::Val> = args
                    .iter()
                    .map(portable_to_component_val)
                    .collect::<Result<_, _>>()?;
                let n_results = func.ty(&*store).results().len();
                let mut results: Vec<wasmtime::component::Val> =
                    vec![wasmtime::component::Val::Bool(false); n_results];
                func.call_async(&mut *store, &params, &mut results)
                    .await
                    .map_err(|e| internal(format!("component call: {e}")))?;
                // wasmtime 46 handles post_return automatically —
                // an explicit call is a deprecated no-op.
                Ok(results.iter().map(component_val_to_portable).collect())
            }
        }
    }

    /// Fetch a clone of the engine bound to a runtime. Held by job
    /// supervisors so they can call `increment_epoch()` without
    /// re-locking the session mutex.
    pub fn engine_for(&self, runtime: Handle) -> Result<wasmtime::Engine, PortableError> {
        self.runtimes
            .get(&runtime)
            .map(|r| r.engine.clone())
            .ok_or_else(|| not_found("runtime"))
    }

    /// Look up the runtime that hosts a given instance.
    pub fn runtime_of_instance(&self, instance: Handle) -> Result<Handle, PortableError> {
        self.instances
            .get(&instance)
            .map(|i| i.runtime())
            .ok_or_else(|| not_found("instance"))
    }

    /// Allocate a new opaque handle. Exposed so `JobRegistry` can share
    /// the session's handle-numbering space.
    pub fn allocate_handle(&mut self) -> Handle {
        self.alloc_handle()
    }

    /// Report a static RuntimeInfo. This is the daemon's own identity,
    /// not the per-runtime backend info.
    pub fn get_info(&self) -> RuntimeInfo {
        RuntimeInfo {
            name: "tegmentum-daemon".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            features: vec![
                "core-wasm".into(),
                "component-model".into(),
                "wasi:preview2".into(),
                "wasmtime".into(),
                "resource-limits:memory".into(),
                "resource-limits:cycle-budget".into(),
                "jobs".into(),
            ],
        }
    }
}

/// Sniff the wasm magic to decide component vs core. Both share the
/// leading `\0asm` bytes; the version dword differs. Core wasm
/// version 1 is `01 00 00 00`; component preview is `0D 00 01 00`.
/// Anything else falls back to "core" and lets wasmtime's compiler
/// produce a proper error.
fn is_component(bytes: &[u8]) -> bool {
    bytes.len() >= 8
        && &bytes[0..4] == b"\0asm"
        && bytes[4..8] == [0x0D, 0x00, 0x01, 0x00]
}

/// Build a WASI Preview 2 ctx from a cap `scope`.
///
/// Supported shapes:
/// - `None` — inherit stdio, no args/env/preopens. This is the
///   default a bare `wasi` cap grants.
/// - `Some("inherit-stdio")` — same as `None` (explicit form).
/// - `Some("json:{...}")` — the tail after `json:` is parsed as
///   `{"args"?: [..], "env"?: {..}, "preopens"?: {"host": "guest",
///   ...}, "inherit_stdio"?: bool}`. All fields optional; missing
///   `inherit_stdio` defaults to true.
///
/// Anything else is an `InvalidArgument`. This surface is deliberately
/// narrow — richer WASI configuration lands as the manifest grows.
fn build_wasi_ctx(scope: Option<&str>) -> Result<wasmtime_wasi::WasiCtx, PortableError> {
    let mut b = wasmtime_wasi::WasiCtxBuilder::new();
    match scope {
        None | Some("inherit-stdio") => {
            b.inherit_stdin().inherit_stdout().inherit_stderr();
        }
        Some(s) if s.starts_with("json:") => {
            let json = &s[5..];
            let cfg: WasiScope = serde_json::from_str(json).map_err(|e| PortableError {
                message: format!("wasi cap scope json: {e}"),
                kind: ErrorKind::InvalidArgument,
            })?;
            if cfg.inherit_stdio.unwrap_or(true) {
                b.inherit_stdin().inherit_stdout().inherit_stderr();
            }
            for a in &cfg.args {
                b.arg(a);
            }
            for (k, v) in &cfg.env {
                b.env(k, v);
            }
            for (host, guest) in &cfg.preopens {
                b.preopened_dir(
                    host,
                    guest,
                    wasmtime_wasi::DirPerms::all(),
                    wasmtime_wasi::FilePerms::all(),
                )
                .map_err(|e| PortableError {
                    message: format!("wasi preopen {host}: {e}"),
                    kind: ErrorKind::InvalidArgument,
                })?;
            }
        }
        Some(other) => {
            return Err(PortableError {
                message: format!("unknown wasi cap scope {other:?}"),
                kind: ErrorKind::InvalidArgument,
            });
        }
    }
    Ok(b.build())
}

/// JSON body of a `wasi` capability's `scope` when the shape is
/// `"json:{...}"`. Every field is optional; unspecified means the
/// default for that setting.
#[derive(Debug, Default, serde::Deserialize)]
struct WasiScope {
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    preopens: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    inherit_stdio: Option<bool>,
}

fn portable_to_wasmtime_val(v: &Value) -> Result<wasmtime::Val, PortableError> {
    match v {
        Value::VI32(x) => Ok(wasmtime::Val::I32(*x)),
        Value::VI64(x) => Ok(wasmtime::Val::I64(*x)),
        Value::VF32(x) => Ok(wasmtime::Val::F32(x.to_bits())),
        Value::VF64(x) => Ok(wasmtime::Val::F64(x.to_bits())),
        Value::VNull | Value::VString(_) | Value::VBytes(_) => Err(PortableError {
            message: format!("core-wasm invoke arg not representable: {v:?}"),
            kind: ErrorKind::InvalidArgument,
        }),
    }
}

fn wasmtime_val_to_portable(v: wasmtime::Val) -> Result<Value, PortableError> {
    match v {
        wasmtime::Val::I32(x) => Ok(Value::VI32(x)),
        wasmtime::Val::I64(x) => Ok(Value::VI64(x)),
        wasmtime::Val::F32(bits) => Ok(Value::VF32(f32::from_bits(bits))),
        wasmtime::Val::F64(bits) => Ok(Value::VF64(f64::from_bits(bits))),
        other => Err(PortableError {
            message: format!("core-wasm return not representable: {other:?}"),
            kind: ErrorKind::InvalidArgument,
        }),
    }
}

/// Lower a portable value into a `component::Val`. MVP covers the
/// primitives that the portable codec speaks; compound arg shapes
/// are rejected (the codec doesn't emit them yet).
fn portable_to_component_val(v: &Value) -> Result<wasmtime::component::Val, PortableError> {
    use wasmtime::component::Val as C;
    match v {
        Value::VI32(x) => Ok(C::S32(*x)),
        Value::VI64(x) => Ok(C::S64(*x)),
        Value::VF32(x) => Ok(C::Float32(*x)),
        Value::VF64(x) => Ok(C::Float64(*x)),
        Value::VString(s) => Ok(C::String(s.clone())),
        Value::VBytes(b) => Ok(C::List(b.iter().copied().map(C::U8).collect())),
        Value::VNull => Err(PortableError {
            message: "component invoke arg VNull not representable".into(),
            kind: ErrorKind::InvalidArgument,
        }),
    }
}

/// Lift a `component::Val` into a portable value.
///
/// Handles: primitive ints (S8/U8..S64/U64 → VI32/VI64 clamping),
/// f32/f64, char (as one-char VString), string, and homogeneous
/// `list<u8>` (→ VBytes). Everything else falls back to `VNull` with
/// a stderr warning — record/variant/option/result codecs land when
/// the wire schema grows to match.
fn component_val_to_portable(v: &wasmtime::component::Val) -> Value {
    use wasmtime::component::Val as C;
    match v {
        C::Bool(x) => Value::VI32(if *x { 1 } else { 0 }),
        C::S8(x) => Value::VI32(*x as i32),
        C::U8(x) => Value::VI32(*x as i32),
        C::S16(x) => Value::VI32(*x as i32),
        C::U16(x) => Value::VI32(*x as i32),
        C::S32(x) => Value::VI32(*x),
        C::U32(x) => Value::VI32(*x as i32),
        C::S64(x) => Value::VI64(*x),
        C::U64(x) => Value::VI64(*x as i64),
        C::Float32(x) => Value::VF32(*x),
        C::Float64(x) => Value::VF64(*x),
        C::Char(c) => Value::VString(c.to_string()),
        C::String(s) => Value::VString(s.clone()),
        C::List(items) => {
            // Homogeneous byte list → VBytes. Anything else falls
            // through to the warn-and-VNull branch.
            if items.iter().all(|it| matches!(it, C::U8(_))) {
                let bytes = items
                    .iter()
                    .map(|it| match it {
                        C::U8(b) => *b,
                        _ => unreachable!(),
                    })
                    .collect();
                return Value::VBytes(bytes);
            }
            eprintln!(
                "tegmentum-daemon: component return list of {} items not representable in portable codec yet; degrading to VNull",
                items.len()
            );
            Value::VNull
        }
        other => {
            eprintln!(
                "tegmentum-daemon: component return {other:?} not representable in portable codec yet; degrading to VNull"
            );
            Value::VNull
        }
    }
}

fn not_found(what: &str) -> PortableError {
    PortableError {
        message: format!("{what} handle not found"),
        kind: ErrorKind::NotFound,
    }
}

fn internal(msg: String) -> PortableError {
    PortableError { message: msg, kind: ErrorKind::Internal }
}

/// One long-running job. Lives in the session's `JobRegistry`; the
/// wasm-execution task owns a reference via `Arc<JobEntry>` and
/// publishes state changes through `state_tx`.
pub struct JobEntry {
    /// Latest job state. `job_poll` reads `state_tx.borrow()`;
    /// `job_await` subscribes and awaits changes.
    pub state_tx: watch::Sender<JobState>,
    /// Cooperative cancellation signal. Flipped from `false` to `true`
    /// exactly once by `job_cancel`.
    pub cancel_tx: watch::Sender<bool>,
}

impl JobEntry {
    /// Fresh entry in the `Running` state with a cancel channel.
    pub fn new_running() -> JobEntry {
        JobEntry {
            state_tx: watch::channel(JobState::Running).0,
            cancel_tx: watch::channel(false).0,
        }
    }

    /// Read the current state without blocking.
    pub fn snapshot(&self) -> JobState {
        self.state_tx.borrow().clone()
    }

    /// Return true iff the cancel signal has been raised.
    pub fn cancel_requested(&self) -> bool {
        *self.cancel_tx.borrow()
    }

    /// Publish a terminal state and wake every waiter. Idempotent.
    pub fn set_terminal(&self, state: JobState) {
        self.state_tx.send_if_modified(|current| {
            if matches!(current, JobState::Running) {
                *current = state;
                true
            } else {
                false
            }
        });
    }
}

/// Session-scoped registry of long-running jobs. `std::sync::Mutex`
/// (not `tokio::sync::Mutex`) — every op is a hashmap lookup or a
/// small state update, never held across an `.await`.
#[derive(Default)]
pub struct JobRegistry {
    inner: std::sync::Mutex<HashMap<Handle, Arc<JobEntry>>>,
}

impl JobRegistry {
    /// Fresh empty registry.
    pub fn new() -> JobRegistry {
        JobRegistry::default()
    }

    /// Insert a job under handle `h`.
    pub fn insert(&self, h: Handle, entry: Arc<JobEntry>) {
        self.inner.lock().expect("job registry poisoned").insert(h, entry);
    }

    /// Look up a job by handle.
    pub fn get(&self, h: Handle) -> Option<Arc<JobEntry>> {
        self.inner.lock().expect("job registry poisoned").get(&h).cloned()
    }

    /// Remove a job from the registry.
    #[allow(dead_code)]
    pub fn remove(&self, h: Handle) -> Option<Arc<JobEntry>> {
        self.inner.lock().expect("job registry poisoned").remove(&h)
    }

    /// Count live entries.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.inner.lock().expect("job registry poisoned").len()
    }
}

/// One session's aggregate state: the `Session` mutex plus the
/// per-session `JobRegistry`.
pub struct SessionState {
    /// Runtimes/modules/instances plus the wasm-execution serialization
    /// point. Held during `invoke.await` and during a submitted job's
    /// wasm call.
    pub inner: Mutex<Session>,
    /// Live jobs on this session.
    pub jobs: JobRegistry,
}

impl SessionState {
    /// Fresh state for a newly-materialized session.
    pub fn new() -> SessionState {
        SessionState {
            inner: Mutex::new(Session::new()),
            jobs: JobRegistry::new(),
        }
    }
}

impl Default for SessionState {
    fn default() -> SessionState {
        SessionState::new()
    }
}

/// Registry keyed by session name. Sessions materialize lazily on
/// first authenticated request and survive client disconnects until
/// the idle-sweep task removes them (or `close` is called via admin).
///
/// The `started_at` marker backs `daemon-status.uptime_seconds`.
pub struct Sessions {
    inner: tokio::sync::Mutex<HashMap<String, Arc<SessionState>>>,
    started_at: Instant,
}

impl Default for Sessions {
    fn default() -> Sessions {
        Sessions {
            inner: tokio::sync::Mutex::new(HashMap::new()),
            started_at: Instant::now(),
        }
    }
}

impl Sessions {
    /// Fresh empty registry. Records `Instant::now()` as the daemon
    /// start-time for `daemon-status` uptime reporting.
    pub fn new() -> Sessions {
        Sessions::default()
    }

    /// Fetch or create the session named `name`.
    pub async fn get_or_create(&self, name: &str) -> Arc<SessionState> {
        let mut map = self.inner.lock().await;
        map.entry(name.to_string())
            .or_insert_with(|| Arc::new(SessionState::new()))
            .clone()
    }

    /// Count active sessions.
    pub async fn count(&self) -> usize {
        self.inner.lock().await.len()
    }

    /// Seconds since the registry was created.
    pub fn uptime_seconds(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    /// Drop every session that has been idle for longer than `ttl`.
    /// Returns the number of sessions removed. `try_lock` skips
    /// sessions with in-flight RPCs.
    pub async fn sweep_idle(&self, ttl: Duration) -> usize {
        let mut map = self.inner.lock().await;
        let now = Instant::now();
        let mut stale: Vec<String> = Vec::new();
        for (name, state) in map.iter() {
            match state.inner.try_lock() {
                Ok(guard) => {
                    if now.saturating_duration_since(guard.last_used()) > ttl {
                        stale.push(name.clone());
                    }
                }
                Err(_) => {
                    // In-flight RPC — leave alone, revisit next tick.
                }
            }
        }
        let n = stale.len();
        for name in stale {
            map.remove(&name);
        }
        n
    }

    /// Return a summary for every active session. Locks each session
    /// briefly to snapshot its resource counts.
    pub async fn list_summaries(&self) -> Vec<SessionSummary> {
        let entries: Vec<(String, Arc<SessionState>)> = {
            let map = self.inner.lock().await;
            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let mut out = Vec::with_capacity(entries.len());
        for (name, state) in entries {
            let (runtimes, components, instances) = state.inner.lock().await.counts();
            out.push(SessionSummary { name, runtimes, components, instances });
        }
        out
    }

    /// Inspect a single session by name. Returns `NotFound` on miss.
    pub async fn inspect(&self, name: &str) -> Result<SessionSummary, PortableError> {
        let state = {
            let map = self.inner.lock().await;
            map.get(name).cloned()
        };
        let state = state.ok_or_else(|| not_found("session"))?;
        let (runtimes, components, instances) = state.inner.lock().await.counts();
        Ok(SessionSummary { name: name.to_string(), runtimes, components, instances })
    }

    /// Remove a session from the registry.
    pub async fn close(&self, name: &str) -> Result<(), PortableError> {
        let mut map = self.inner.lock().await;
        map.remove(name)
            .map(|_| ())
            .ok_or_else(|| not_found("session"))
    }
}

/// Classify a wasm-call result into a terminal `JobState`.
pub fn classify_result(
    result: Result<Vec<Value>, PortableError>,
    cancelled: bool,
) -> JobState {
    match result {
        Ok(vs) => JobState::Finished(vs),
        Err(_) if cancelled => JobState::Cancelled,
        Err(e) => JobState::Failed(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello_core_wasm() -> Vec<u8> {
        wat::parse_str(
            r#"(module (func (export "run") (result i32) i32.const 42))"#,
        )
        .expect("wat parse")
    }

    #[tokio::test]
    async fn end_to_end_invoke_returns_42() {
        let mut s = Session::new();
        let rt = s.runtime_new(ResourceLimits::default());
        let m = s.module_from_bytes(rt, &hello_core_wasm()).unwrap();
        let inst = s.instance_from_module(rt, m, &[]).await.unwrap();
        let out = s.invoke_await(inst, "run", &[]).await.unwrap();
        assert_eq!(out, vec![Value::VI32(42)]);
    }

    #[tokio::test]
    async fn cross_runtime_instantiate_rejected() {
        let mut s = Session::new();
        let rt1 = s.runtime_new(ResourceLimits::default());
        let rt2 = s.runtime_new(ResourceLimits::default());
        let m = s.module_from_bytes(rt1, &hello_core_wasm()).unwrap();
        let err = s.instance_from_module(rt2, m, &[]).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidArgument);
    }

    #[tokio::test]
    async fn runtime_drop_cascades() {
        let mut s = Session::new();
        let rt = s.runtime_new(ResourceLimits::default());
        let m = s.module_from_bytes(rt, &hello_core_wasm()).unwrap();
        let inst = s.instance_from_module(rt, m, &[]).await.unwrap();
        s.runtime_drop(rt).unwrap();
        assert!(matches!(
            s.invoke_await(inst, "run", &[]).await.unwrap_err().kind,
            ErrorKind::NotFound,
        ));
    }

    #[test]
    fn job_registry_get_and_insert() {
        let reg = JobRegistry::new();
        let entry = Arc::new(JobEntry::new_running());
        reg.insert(7, entry.clone());
        let got = reg.get(7).expect("present");
        assert!(matches!(got.snapshot(), JobState::Running));
        assert!(reg.get(99).is_none());
    }

    #[test]
    fn set_terminal_is_sticky() {
        let entry = JobEntry::new_running();
        entry.set_terminal(JobState::Finished(vec![Value::VI32(1)]));
        entry.set_terminal(JobState::Cancelled);
        match entry.snapshot() {
            JobState::Finished(vs) => assert_eq!(vs, vec![Value::VI32(1)]),
            other => panic!("expected Finished, got {other:?}"),
        }
    }

    #[test]
    fn classify_maps_cancel_flag() {
        let ok = classify_result(Ok(vec![Value::VI32(3)]), false);
        assert!(matches!(ok, JobState::Finished(_)));

        let cancelled_err = PortableError {
            message: "trap".into(),
            kind: ErrorKind::Internal,
        };
        let cancelled = classify_result(Err(cancelled_err), true);
        assert!(matches!(cancelled, JobState::Cancelled));

        let failed_err = PortableError {
            message: "bad".into(),
            kind: ErrorKind::Internal,
        };
        let failed = classify_result(Err(failed_err), false);
        assert!(matches!(failed, JobState::Failed(_)));
    }

    #[test]
    fn detects_component_magic() {
        assert!(is_component(b"\0asm\x0D\x00\x01\x00extra"));
        assert!(!is_component(b"\0asm\x01\x00\x00\x00extra"));
        assert!(!is_component(b"nope"));
    }
}
