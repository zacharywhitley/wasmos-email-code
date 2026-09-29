//! Internal per-store host state for the LTS adapter.
//!
//! Owns the [`wasmtime_wasi::WasiCtx`] + [`wasmtime::component::ResourceTable`]
//! that the wasip2 host trait impls read from. Implements
//! [`wasmtime_wasi::WasiView`] so `wasmtime_wasi::p2::add_to_linker_async`
//! can wire the generated Host impls in.
//!
//! This type is `pub(crate)` — it never leaves the adapter.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use wasmos_runtime_api::RuntimeResult;
use wasmos_runtime_api::config::ExecutionLimits;
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmtime::component::{Instance, ResourceAny, Val};
use wasmtime_wasi::p1::WasiP1Ctx;
use wasmtime_wasi::{FsPerms, ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_http::{WasiHttpCtx, WasiHttpCtxView, WasiHttpView};

use crate::error::internal;

/// Per-adapter atomic counter used to assign a fresh `store_id` to
/// each `AdapterHostState`. Ensures cross-store collision safety
/// for `Value::Resource { store_id, handle_id }` marshalling — a
/// resource handle carrying `store_id = N` marshalled into a
/// different store's call gets a clean store-id mismatch rather
/// than a use-after-free.
///
/// Starts at 0; the first store gets `store_id = 0`. Wraparound is
/// astronomical (2^64 stores per process); the counter is intentionally
/// not persisted across process restarts since a resource handle
/// crossing a process boundary is a bug anyway.
static NEXT_STORE_ID: AtomicU64 = AtomicU64::new(0);

/// The `T` in `wasmtime::Store<T>` for every instance this adapter
/// creates. Carries the WASI context + resource table + the
/// per-instance [`ExecutionLimits`] the caller declared on the
/// [`wasmos_runtime_api::ExecutionContext`].
///
/// This state implements [`wasmtime::ResourceLimiter`] so wasmtime's
/// engine consults `context.limits` at every memory/table growth
/// event. Without this impl (Phase 6 and earlier), the LTS adapter
/// declared `WASMOS_RESOURCE_LIMITS` in `default_capabilities()` but
/// never actually enforced any — a bug the ADR §12 capability model
/// specifically warns against.
pub(crate) struct AdapterHostState {
    pub(crate) wasi: WasiCtx,
    /// Phase 8a — wasi:http ctx. Present unconditionally on every
    /// instance because the wasi:http linker is wired at instantiate
    /// time whether or not the specific guest imports it (extra
    /// linker capacity is cheap; forcing consumers to opt in would
    /// be a Val-flag surface without an inventory-motivated need
    /// today).
    pub(crate) http: WasiHttpCtx,
    pub(crate) table: ResourceTable,
    pub(crate) limits: ExecutionLimits,

    // Phase 5.2 — resource-value round-trip state.
    /// Unique per-store identity, assigned from a monotonic atomic
    /// counter at build time. Every `Value::Resource { store_id,
    /// handle_id }` emitted by this store's marshal path carries
    /// this id; a `Value::Resource` marshalled INTO the store with
    /// a different `store_id` is rejected as a cross-store misuse.
    pub(crate) store_id: u64,
    /// Adapter-owned lookup for host-visible resources. Populated
    /// when a `wasmtime::component::Val::Resource(ResourceAny)` gets
    /// lifted to a portable `Value::Resource` in the marshal path;
    /// consumed (single-shot) when a `Value::Resource` is lowered
    /// back to a `Val::Resource`. Consuming removes the entry;
    /// re-consumption returns the missing-id error, giving
    /// clones-of-a-consumed-Value a clean rejection instead of a
    /// use-after-free.
    pub(crate) resources: HashMap<u64, ResourceAny>,
    /// Monotonic per-store counter feeding fresh `handle_id`s for
    /// entries pushed into `resources`.
    pub(crate) next_handle_id: u64,

    // Deferred-item tables — same id-mediated indirection as
    // `resources` above, one per opaque wasmtime Val flavour.
    // Storage type is `Val` (not the underlying `ErrorContextAny`
    // / `FutureAny` / `StreamAny`) because wasmtime keeps those
    // inner types behind a `mod values` boundary — the concrete
    // type name is unreachable from outside the wasmtime crate,
    // but the whole `Val` is public. Round-tripping through `Val`
    // storage is functionally equivalent: the marshal path
    // pattern-matches the outer variant on take/register.
    pub(crate) error_contexts: HashMap<u64, Val>,
    pub(crate) futures: HashMap<u64, Val>,
    pub(crate) streams: HashMap<u64, Val>,

    /// Phase 6.2.b.2 — map from (interface, resource_name) to the
    /// discriminant assigned to that resource type at
    /// `wire_host_imports` time. Populated once per instantiate
    /// (before Store::new), consulted by
    /// [`HostCallCtxAdapter::new_host_resource`] to allocate fresh
    /// wasmtime `ResourceAny`s against the correct type identity.
    ///
    /// Bounded — one entry per (interface, resource_name) pair the
    /// component's HostImports-registered interfaces declare. Not a
    /// hot path.
    pub(crate) host_resource_types: HashMap<(String, String), u32>,

    /// ADR-0029 Phase 6.5.e follow-up (2026-09-02) — set to
    /// `true` when this store's ResourceLimiter vetoes a
    /// `memory_growing` against [`ExecutionLimits::memory_bytes`].
    /// Read externally via [`crate::instance::WasmtimeInstance::
    /// memory_limit_tripped`] after a `call_export` returns Err
    /// so girder-style consumers can distinguish a memory-limit
    /// trap from a generic guest trap without pattern-matching
    /// the wasm backtrace for allocator symbols.
    pub(crate) memory_limit_tripped: bool,

    /// Slice 3j runtime follow-on (2026-09-29) — per-host-call
    /// stack of borrow handle_ids that need to be dropped when the
    /// enclosing host call returns. Populated by
    /// [`wasmtime_to_value`] on `Val::Resource(ra)` where
    /// `ra.owned() == false`; drained + resource_drop'd by the
    /// host-import linker closures in [`crate::host_imports`]
    /// after the host handler completes and its return values
    /// have been lowered.
    ///
    /// Wasmtime's canonical ABI increments a borrow_count on every
    /// `resource_lower_borrow` and validates the count is zero at
    /// scope exit; without an explicit resource_drop on each
    /// borrow the guest lent us, the closure fires wasmtime's
    /// "borrow handles still remain at the end of the call" error.
    ///
    /// Nested host calls (host callback → wasm → host) are
    /// supported via a save-length / truncate protocol: each
    /// closure captures `len` on entry, appends during arg
    /// lifting, then drains `[len..]` on exit.
    pub(crate) current_call_borrow_handles: Vec<u64>,

    /// ADR-0029 Phase 6.5.e Session 5 (2026-09-02) — consumer-
    /// supplied per-instance state, plumbed from
    /// [`ExecutionContext::consumer_state`] at instantiate time.
    /// Exposed to host-import handlers through
    /// [`crate::host_imports::HostCallCtxAdapter::consumer_state`]
    /// (which implements
    /// [`wasmos_runtime_api::HostCallCtxImpl::consumer_state`]).
    ///
    /// Same shape as the sqlink-pattern D2 Session 15b `consumer_state`
    /// fix on the external-Linker install path: handlers pull `&mut T`
    /// via `ctx.consumer_state::<T>()` (Any downcast), no matter
    /// whether the instance was created through
    /// `Runtime::instantiate` (this field) or through the external-
    /// Linker sync/async bridges (which project `store.data_mut()`
    /// directly). Both paths present the same handler API.
    pub(crate) consumer_state: Option<Box<dyn std::any::Any + Send + 'static>>,

    /// Phase 6.10 D1 Session 2 — cooperative-preemption handler
    /// cell. `Some(Mutex::new(None))` when
    /// `ExecutionContext::preemption_slot` was `Some` at
    /// instantiate time — the yield-import trampoline reads
    /// the mutex + calls into whatever handler
    /// [`crate::instance::WasmtimeInstance::install_preemption_handler`]
    /// most recently swapped in. `None` when preemption was
    /// not enabled on this instance — the two `Instance`
    /// preemption methods return `CapabilityUnavailable`.
    /// See `preemption.rs`.
    pub(crate) preemption_slot: Option<crate::preemption::PreemptionCell>,

    /// Per-instance outbound-HTTP allowlist plumbed from
    /// [`wasmos_runtime_api::ExecutionContext::http_allowlist`].
    /// `None` = no filter (adapter default WasiHttpHooks behaviour
    /// applies — all outbound HTTP passes). `Some(list)` should be
    /// consulted by a `WasiHttpHooks::send_request` override to
    /// reject non-allowed hosts before opening a socket; that
    /// override is a follow-up. The field lands now so consumers
    /// can pass the allowlist through `ExecutionContext` and
    /// adapters that implement the filter enforce it uniformly.
    #[allow(dead_code)]
    pub(crate) http_allowlist: Option<wasmos_runtime_api::HttpAllowlist>,

    /// Owned WasiHttpHooks instance returned from
    /// `WasiHttpView::http()`. Initialised from
    /// `http_allowlist` at build time; `None` inside the hook
    /// means pass-through (default behaviour), `Some(list)`
    /// means gate every outbound request against the list.
    pub(crate) http_hooks: crate::http_hooks::AllowlistHooks,

    /// ADR-0029 Phase 6.22 — the wasmtime `Instance` handle for
    /// the guest instance currently associated with this store.
    /// Populated by `Runtime::instantiate` after the raw
    /// `linker.instantiate_async` returns; consumed by the
    /// [`crate::host_imports::HostCallCtxAdapter`] host-callback
    /// reentry surface so a host handler can dispatch nested
    /// guest exports on the same instance that dispatched it.
    ///
    /// `None` during a brief window inside `Runtime::instantiate`
    /// (before the raw instance is built) and forever on stores
    /// created outside `Runtime::instantiate` (test harnesses that
    /// bypass instantiate never populate it — the reentry surface
    /// returns `CapabilityUnavailable` in that case).
    pub(crate) current_instance: Option<Instance>,
}

impl AdapterHostState {
    /// Build the host state from a portable [`WasiEnvironment`]
    /// description + per-instance limits. This is where the
    /// wasmtime-specific `WasiCtxBuilder` shape lives — the
    /// portable types stay in the api crate.
    pub(crate) fn build(
        env: Option<&WasiEnvironment>,
        limits: ExecutionLimits,
        consumer_state: Option<Box<dyn std::any::Any + Send + 'static>>,
        http_allowlist: Option<wasmos_runtime_api::HttpAllowlist>,
        socket_allowlist: Option<wasmos_runtime_api::SocketAllowlist>,
    ) -> RuntimeResult<Self> {
        let wasi = match env {
            None => WasiCtxBuilder::new().build(),
            Some(env) => build_wasi_ctx(env, socket_allowlist.as_ref())?,
        };
        Ok(Self {
            wasi,
            http: WasiHttpCtx::new(),
            table: ResourceTable::new(),
            limits,
            store_id: NEXT_STORE_ID.fetch_add(1, Ordering::Relaxed),
            resources: HashMap::new(),
            next_handle_id: 0,
            error_contexts: HashMap::new(),
            futures: HashMap::new(),
            streams: HashMap::new(),
            host_resource_types: HashMap::new(),
            preemption_slot: None,
            memory_limit_tripped: false,
            current_call_borrow_handles: Vec::new(),
            consumer_state,
            http_hooks: crate::http_hooks::AllowlistHooks::new(http_allowlist.clone()),
            http_allowlist,
            current_instance: None,
        })
    }

    /// Phase 5.2 — register a wasmtime resource handle in the
    /// per-store table and return the `(store_id, handle_id)` pair
    /// the marshal path emits as `Value::Resource`. Fresh id from
    /// the monotonic counter each call — no reuse until wraparound
    /// (2^64 handles per store lifetime, i.e. never in practice).
    pub(crate) fn register_resource(&mut self, ra: ResourceAny) -> (u64, u64) {
        let id = self.next_handle_id;
        self.next_handle_id += 1;
        let is_borrow = !ra.owned();
        self.resources.insert(id, ra);
        // Slice 3j runtime follow-on — a borrow resource lifted
        // from a Val::Resource arg needs to be resource_drop'd
        // before the enclosing host call returns to satisfy
        // wasmtime's `validate_scope_exit` borrow-count check.
        // Owned resources returned by the host go through
        // `take_resource` at return-lowering time; borrows the
        // host received but doesn't return need explicit
        // resource_drop.
        if is_borrow {
            self.current_call_borrow_handles.push(id);
        }
        (self.store_id, id)
    }

    /// Phase 5.2 — single-consume take of a resource by (store_id,
    /// handle_id). Returns `None` on either store-id mismatch or
    /// missing handle-id — the caller translates this into a clean
    /// `RuntimeError::Internal` naming the cross-store or double-
    /// consume error, not a UAF.
    pub(crate) fn take_resource(&mut self, store_id: u64, handle_id: u64) -> Option<ResourceAny> {
        if store_id != self.store_id {
            return None;
        }
        self.resources.remove(&handle_id)
    }

    /// Keep-alive peek: return a copy of the `ResourceAny` for
    /// (store_id, handle_id) WITHOUT removing the store entry. Used
    /// when the target WIT param is `borrow<T>` — the guest gets a
    /// transient borrow, wasmtime's canonical ABI does not invalidate
    /// the host handle (see `ResourceAny::lower_to_index` -> the
    /// `InterfaceType::Borrow` arm calls `host_resource_lift_borrow`),
    /// and subsequent borrow-lowers of the same `Value::Resource`
    /// succeed. `ResourceAny` is `Copy`, so this is a plain lookup.
    pub(crate) fn peek_resource(&self, store_id: u64, handle_id: u64) -> Option<ResourceAny> {
        if store_id != self.store_id {
            return None;
        }
        self.resources.get(&handle_id).copied()
    }

    // ── ErrorContext / Future / Stream ─────────────────────────────
    //
    // Each opaque handle is stored as a whole `Val` (see the field
    // comment above for the reason wasmtime's inner type name is
    // unreachable). The register fns take a full `Val` — the caller
    // is responsible for handing in the right variant. The take fns
    // return `Option<Val>` — cross-store or double-consume returns
    // None, marshal-path caller translates to a clean
    // RuntimeError::msg.

    pub(crate) fn register_error_context(&mut self, ec: Val) -> (u64, u64) {
        let id = self.next_handle_id;
        self.next_handle_id += 1;
        self.error_contexts.insert(id, ec);
        (self.store_id, id)
    }

    pub(crate) fn take_error_context(&mut self, store_id: u64, handle_id: u64) -> Option<Val> {
        if store_id != self.store_id {
            return None;
        }
        self.error_contexts.remove(&handle_id)
    }

    pub(crate) fn register_future(&mut self, f: Val) -> (u64, u64) {
        let id = self.next_handle_id;
        self.next_handle_id += 1;
        self.futures.insert(id, f);
        (self.store_id, id)
    }

    pub(crate) fn take_future(&mut self, store_id: u64, handle_id: u64) -> Option<Val> {
        if store_id != self.store_id {
            return None;
        }
        self.futures.remove(&handle_id)
    }

    pub(crate) fn register_stream(&mut self, s: Val) -> (u64, u64) {
        let id = self.next_handle_id;
        self.next_handle_id += 1;
        self.streams.insert(id, s);
        (self.store_id, id)
    }

    pub(crate) fn take_stream(&mut self, store_id: u64, handle_id: u64) -> Option<Val> {
        if store_id != self.store_id {
            return None;
        }
        self.streams.remove(&handle_id)
    }
}

/// Satisfies the wasi:http host trait impls. Together with the
/// `wasmtime_wasi_http::p2::add_only_http_to_linker_async` call in
/// `runtime.rs::instantiate`, this satisfies a guest's
/// `wasi:http/outgoing-handler` imports.
impl WasiHttpView for AdapterHostState {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: &mut self.http_hooks,
        }
    }
}

/// Enforce [`ExecutionLimits::memory_bytes`] and [`ExecutionLimits::table_elements`]
/// at every growth event. Wasmtime consults this when the guest calls
/// `memory.grow` / `table.grow` — returning `Ok(false)` from either
/// method aborts the growth and surfaces to the guest as the
/// respective grow-failure signal.
///
/// `context.limits.fuel` and `execution_deadline` are NOT enforced
/// via this trait — those are separate wasmtime knobs
/// (`Store::set_fuel` + `Store::set_epoch_deadline`) applied at
/// instantiate time in `runtime.rs`.
impl wasmtime::ResourceLimiter for AdapterHostState {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if let Some(cap) = self.limits.memory_bytes {
            let cap = cap as usize;
            if desired > cap {
                // Return Ok(false) rather than Err — Ok(false) is
                // the wasmtime idiom for "growth denied"; the guest
                // sees a well-defined grow failure. Err would surface
                // as an internal trap, which is a worse UX for a
                // configured limit.
                //
                // ADR-0029 Phase 6.5.e follow-up: also stamp the
                // memory_limit_tripped flag so external consumers
                // can observe the veto without walking the guest's
                // backtrace for allocator symbols.
                self.memory_limit_tripped = true;
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if let Some(cap) = self.limits.table_elements {
            if desired > cap as usize {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl WasiView for AdapterHostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Build a WASI-p1 (`wasi_snapshot_preview1`) context from a
/// portable [`WasiEnvironment`], for consumers that instantiate
/// wasi-sdk PIC modules directly (see
/// [`crate::runtime::WasmtimeV48Runtime::instantiate_dylink_pair`]).
///
/// Shares the [`configure_wasi_builder`] setup with the WASI-p2
/// path so a `WasiEnvironment` maps to the same knobs regardless
/// of which WASI generation the guest imports. `socket_allowlist`
/// is not accepted here — WASI-p1's networking surface is
/// vestigial and the allowlist type is a p2 concept.
///
/// Defaults (`env = None`) produce a fully-sandboxed p1 context,
/// suitable for a wasi-sdk `libc.so` whose `_initialize` only
/// touches environ / random / clock metadata.
pub(crate) fn build_wasi_p1_ctx(
    env: Option<&WasiEnvironment>,
) -> RuntimeResult<WasiP1Ctx> {
    let mut builder = WasiCtxBuilder::new();
    if let Some(env) = env {
        configure_wasi_builder(env, None, &mut builder)?;
    }
    Ok(builder.build_p1())
}

/// The one place [`WasiCtxBuilder`] is exercised. Every knob mapping
/// here is deliberate — a wasmtime-wasi API change (see the 47→48
/// `FsPerms` collapse) lands as an edit to this fn body only.
fn build_wasi_ctx(
    env: &WasiEnvironment,
    socket_allowlist: Option<&wasmos_runtime_api::SocketAllowlist>,
) -> RuntimeResult<WasiCtx> {
    let mut builder = WasiCtxBuilder::new();
    configure_wasi_builder(env, socket_allowlist, &mut builder)?;
    Ok(builder.build())
}

/// Escape-hatch wrapper hook — build a `WasiCtx` from an optional
/// portable [`WasiEnvironment`] with no socket allowlist. Used by
/// [`crate::sync_store_state::SyncStoreState::new`] to satisfy its
/// wasi context without exposing `WasiCtxBuilder` outside this
/// crate. `None` produces the fully-sandboxed default (matches
/// [`AdapterHostState::build`]'s `None` branch).
pub(crate) fn build_wasi_ctx_for_wrapper(
    env: Option<&WasiEnvironment>,
) -> RuntimeResult<WasiCtx> {
    match env {
        None => Ok(WasiCtxBuilder::new().build()),
        Some(env) => build_wasi_ctx(env, None),
    }
}

/// Apply a portable [`WasiEnvironment`] onto a
/// [`WasiCtxBuilder`]. Terminal `.build()` (p2) or `.build_p1()`
/// (p1) is the caller's responsibility. Extracted so the two
/// WASI generations share one knob-mapping site.
fn configure_wasi_builder(
    env: &WasiEnvironment,
    socket_allowlist: Option<&wasmos_runtime_api::SocketAllowlist>,
    builder: &mut WasiCtxBuilder,
) -> RuntimeResult<()> {

    // Per-instance socket allowlist (THWSP N3). When `Some(list)`,
    // wire the check into the builder so wasi:sockets connect/bind
    // consults it before the syscall. The closure holds an
    // Arc-clone of the allowlist so it can outlive the builder
    // context. Empty list = deny-all (default of `allows(_)` is
    // false when `addrs` is empty).
    if let Some(list) = socket_allowlist {
        let list = list.clone();
        builder.socket_addr_check(move |addr, _use| {
            let allowed = list.allows(addr);
            Box::pin(async move { allowed })
        });
    }

    // Args + env. The wasmtime-wasi builder accepts iterators.
    if !env.args.is_empty() {
        builder.args(&env.args);
    }
    for (k, v) in &env.env {
        builder.env(k, v);
    }

    // Stdio inheritance. Wasmtime-wasi's WasiCtxBuilder has separate
    // `inherit_stdin/stdout/stderr` toggles; the portable API's
    // three booleans map directly. `env.stdin` (a WasiStdinPipe)
    // wins over `inherit_stdin` when both are set — matches the
    // capture_stdout vs inherit_stdout precedence rule.
    if env.stdin.is_some() {
        builder.stdin(PipedStdin {
            pipe: env.stdin.clone().unwrap(),
        });
    } else if env.inherit_stdin {
        builder.inherit_stdin();
    }
    if env.inherit_stdout {
        builder.inherit_stdout();
    }
    if env.inherit_stderr {
        builder.inherit_stderr();
    }

    // Phase 6.2.b.4 — stdout/stderr capture. If capture buffers are
    // provided on the portable env, install adapter-owned
    // OutputStream shims that push guest writes into the shared
    // Arc<Mutex<Vec<u8>>>. D-97 additionally routes each write
    // through `env.stdio_sink` when set, in the same OutputStream
    // hook so stream ordering across stdout/stderr matches guest
    // arrival. Precedence over inherit_stdout / inherit_stderr:
    // capture / sink wins.
    if env.capture_stdout.is_some() || env.stdio_sink.is_some() {
        builder.stdout(SharedBufStdout {
            buffer: env.capture_stdout.clone(),
            sink: env.stdio_sink.clone(),
            stream: wasmos_runtime_api::WasiStdioStream::Stdout,
        });
    }
    if env.capture_stderr.is_some() || env.stdio_sink.is_some() {
        builder.stderr(SharedBufStdout {
            buffer: env.capture_stderr.clone(),
            sink: env.stdio_sink.clone(),
            stream: wasmos_runtime_api::WasiStdioStream::Stderr,
        });
    }

    // Preopens. Read/write mode maps to the collapsed FsPerms
    // (which was introduced in wasmtime-wasi 48 — see
    // docs/design/runtime-abstraction/inventory-datalink.md for the
    // migration).
    for preopen in &env.preopens {
        let perms = if preopen.read_only {
            FsPerms::ReadOnly
        } else {
            FsPerms::ReadWrite
        };
        builder
            .preopened_dir(&preopen.host_path, &preopen.guest_path, perms)
            .map_err(|e| internal(e, Some("preopen")))?;
    }

    // Network. Wasmtime-wasi 48 splits the network permission
    // model into orthogonal knobs:
    //   * `inherit_network()` — grant the guest the host's
    //     network view (i.e. WHICH addresses it can reach).
    //   * `allow_tcp(bool)` / `allow_udp(bool)` — gate whether
    //     the guest may create TCP/UDP sockets at all. Default
    //     is DENY, independent of `inherit_network`.
    //   * `allow_ip_name_lookup(bool)` — gate DNS.
    //
    // The portable API's `allow_network` is documented as granting
    // "access to `wasi:sockets`, `wasi:http`" — i.e. the whole
    // network stack, not just the address filter. Honour that: flip
    // both the address inheritance AND the socket-creation gates on
    // together. Finer-grained separation (allow_tcp without
    // inherit_network, or vice versa) lands at Phase 3 when a
    // workload asks — see orthanc-wasm testing, which needed a
    // wasmos-instantiated DIMSE SCP to bind and accept TCP.
    if env.allow_network {
        builder.inherit_network();
        builder.allow_tcp(true);
        builder.allow_udp(true);
    }
    if env.allow_ip_name_lookup {
        builder.allow_ip_name_lookup(true);
    }

    Ok(())
}

/// Wasmtime `component::HasData` impl for the adapter host state.
/// Required by wasmtime's bindgen surface so `add_to_linker_async`
/// can attach generated Host impls that borrow from `&mut AdapterHostState`.
impl wasmtime::component::HasData for AdapterHostState {
    type Data<'a> = &'a mut AdapterHostState;
}

/// Phase 6.2.b.4 — adapter-owned OutputStream + AsyncWrite +
/// StdoutStream that pushes guest writes into the portable api's
/// `Arc<Mutex<Vec<u8>>>` capture buffer.
///
/// Wasmtime-wasi expects `impl StdoutStream` (from the `cli` module)
/// for [`WasiCtxBuilder::stdout`] / `.stderr`. StdoutStream requires
/// `p2_stream() -> Box<dyn OutputStream>` (the sync-facing wasi-p2
/// write path) and `async_stream() -> Box<dyn AsyncWrite + Send +
/// Sync>` (the tokio-facing async write path). Both delegate to
/// this type's OutputStream / AsyncWrite impls; we clone the Arc so
/// the shared buffer stays reachable across both variants.
/// D-97: also carries an optional [`WasiStdioSink`] so consumers
/// can observe per-write boundaries + interleaved ordering
/// across stdout/stderr — see the trait's docs.
#[derive(Clone)]
struct SharedBufStdout {
    buffer: Option<std::sync::Arc<std::sync::Mutex<Vec<u8>>>>,
    sink: Option<std::sync::Arc<dyn wasmos_runtime_api::WasiStdioSink>>,
    stream: wasmos_runtime_api::WasiStdioStream,
}

impl SharedBufStdout {
    fn record(&self, bytes: &[u8]) {
        if let Some(buf) = &self.buffer {
            buf.lock().unwrap().extend_from_slice(bytes);
        }
        if let Some(sink) = &self.sink {
            sink.on_write(self.stream, bytes);
        }
    }
}

#[async_trait::async_trait]
impl wasmtime_wasi::p2::OutputStream for SharedBufStdout {
    fn write(&mut self, bytes: bytes::Bytes) -> Result<(), wasmtime_wasi::p2::StreamError> {
        self.record(bytes.as_ref());
        Ok(())
    }
    fn flush(&mut self) -> Result<(), wasmtime_wasi::p2::StreamError> {
        // No backing io; always flushed.
        Ok(())
    }
    fn check_write(&mut self) -> Result<usize, wasmtime_wasi::p2::StreamError> {
        // Unbounded — the wasi::Poll gives us a large "space
        // available" so the guest keeps writing.
        Ok(usize::MAX)
    }
}

#[async_trait::async_trait]
impl wasmtime_wasi::p2::Pollable for SharedBufStdout {
    async fn ready(&mut self) {
        // Always ready — no blocking, no io.
    }
}

impl tokio::io::AsyncWrite for SharedBufStdout {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.record(buf);
        std::task::Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

impl wasmtime_wasi::cli::IsTerminal for SharedBufStdout {
    fn is_terminal(&self) -> bool {
        // A captured pipe is never a terminal.
        false
    }
}

impl wasmtime_wasi::cli::StdoutStream for SharedBufStdout {
    fn p2_stream(&self) -> Box<dyn wasmtime_wasi::p2::OutputStream> {
        Box::new(self.clone())
    }
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(self.clone())
    }
}

// ─── Piped stdin (2026-09-16) ────────────────────────────────────

/// Wasmtime-wasi stdin shim that pulls bytes from a
/// [`WasiStdinPipe`]. Producers push into the pipe (via
/// `WasiStdinPipe::push`) and the guest's stdin reads consume
/// them; on close, subsequent reads return EOF.
///
/// Implements the same three traits `SharedBufStdout` covers on
/// the output side — `p2::InputStream` (wasi-p2 sync path),
/// `tokio::io::AsyncRead` (async path), plus
/// `wasmtime_wasi::cli::StdinStream` (the wasmtime-wasi entry
/// point).
#[derive(Clone)]
struct PipedStdin {
    pipe: std::sync::Arc<wasmos_runtime_api::WasiStdinPipe>,
}

#[async_trait::async_trait]
impl wasmtime_wasi::p2::InputStream for PipedStdin {
    fn read(&mut self, size: usize) -> Result<bytes::Bytes, wasmtime_wasi::p2::StreamError> {
        match self.pipe.try_pop(size) {
            Ok(bytes) if bytes.is_empty() => {
                // Empty + closed → wasi:io stream-closed shape.
                Err(wasmtime_wasi::p2::StreamError::Closed)
            }
            Ok(bytes) => Ok(bytes),
            Err(wasmos_runtime_api::StdinReadError::WouldBlock) => {
                // No data yet. wasi:io reads that can't produce
                // bytes return an empty Bytes and rely on the
                // guest to `poll` first — matches wasmtime-wasi's
                // pipe-backed stdin shape.
                Ok(bytes::Bytes::new())
            }
        }
    }
}

#[async_trait::async_trait]
impl wasmtime_wasi::p2::Pollable for PipedStdin {
    async fn ready(&mut self) {
        self.pipe.ready().await;
    }
}

impl tokio::io::AsyncRead for PipedStdin {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let remaining = buf.remaining();
        match this.pipe.try_pop(remaining) {
            Ok(bytes) if bytes.is_empty() => {
                // Closed + drained → 0-byte read = EOF.
                std::task::Poll::Ready(Ok(()))
            }
            Ok(bytes) => {
                buf.put_slice(&bytes);
                std::task::Poll::Ready(Ok(()))
            }
            Err(wasmos_runtime_api::StdinReadError::WouldBlock) => {
                // Register a waker and wait for the pipe to
                // signal readiness. The pipe's `ready()` uses
                // `tokio::sync::Notify` under the hood, which
                // integrates cleanly with tokio's waker.
                let pipe = this.pipe.clone();
                let waker = cx.waker().clone();
                tokio::spawn(async move {
                    pipe.ready().await;
                    waker.wake();
                });
                std::task::Poll::Pending
            }
        }
    }
}

impl wasmtime_wasi::cli::IsTerminal for PipedStdin {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl wasmtime_wasi::cli::StdinStream for PipedStdin {
    fn p2_stream(&self) -> Box<dyn wasmtime_wasi::p2::InputStream> {
        Box::new(self.clone())
    }
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncRead + Send + Sync> {
        Box::new(self.clone())
    }
}
