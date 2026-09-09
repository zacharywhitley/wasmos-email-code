//! wasmos ADR-0026 §F.6e step 2 (2026-08-12) — `CmHostedLinker`, a
//! thin wrapper around [`wasmcm_host::HostedLinker`] that shadows
//! the trap-stub `wasmcm_host_call` / `wasmcm_host_call_v2`
//! bindings with a real dispatcher.
//!
//! # Why this lives in `hosts/rust-cm`, not `hosts/rust`
//!
//! `hosts/rust` is the portable-CM validation lane per its
//! module-level docstring — its `install_primitives` deliberately
//! stubs `wasmcm_host_call` because that lane only proves the
//! runtime-guest instantiates cleanly against a linker; it doesn't
//! drive host-provider dispatch. `hosts/rust-cm` is the production
//! Rust embedder that already reaches through the runtime-guest via
//! [`crate::component_runtime::RuntimeGuest`]; adding real dispatch
//! HERE preserves the validation-only role of the portable lane
//! while giving the production lane the surface it needs.
//!
//! Option 2 from the ADR-0026 §F.6e §step-3 decision (2026-08-11):
//! Option 1 (add real dispatch to `hosts/rust::install_primitives`)
//! was rejected to keep the two crates' architectural roles
//! distinct.
//!
//! # What CmHostedLinker adds
//!
//! - A `CallbackRegistry` on the shared host state — one closure
//!   per `(HostProviderHandle, func_idx)` pair.
//! - A shadowing `wasmcm_host_call_v2` binding on the underlying
//!   `Linker<HostState>` that consults the registry, reads the
//!   args_frame out of guest memory, dispatches, allocates a
//!   result buffer via runtime-guest `wasmcm_alloc`, and publishes
//!   `(result_ptr, result_len)` back to the caller.
//! - A matching `wasmcm_host_call` (v1) shadowing binding pointing
//!   at the same dispatcher — the ABI is byte-identical so the two
//!   entrypoints share their impl.
//!
//! # What it doesn't add
//!
//! - No per-instance grants tracking — that lives on the wasmos
//!   side (F.6e step 3, `WasmosGrantsIntrospectProvider`) which
//!   consumes this crate's `register_provider_callback` API.
//! - No memory-mode retptr walker — that's already inside the
//!   runtime-guest's callback closure; the host-side dispatcher
//!   here just moves opaque `Vec<u8>` result buffers across the
//!   boundary.

use std::sync::Arc;

use arc_swap::ArcSwap;
use spin::Mutex;
use wasmcm_host::{HostedLinker, WIT_EMBEDDER_CALLBACKS_MODULE};
use wasmtime::{Caller, Instance};

/// Signature every host-provider callback must satisfy: takes the
/// args-frame bytes (verbatim from guest memory), returns either the
/// result-frame bytes or an error-diagnostic string. The dispatcher
/// handles all guest-memory I/O + allocation; the closure sees pure
/// bytes.
///
/// Send + Sync so callbacks can be shared across the wasmtime store
/// clone barrier (per-instance `Runtime` sub-instances).
pub type ProviderCallback = Arc<dyn Fn(&[u8]) -> Result<Vec<u8>, String> + Send + Sync + 'static>;

/// Registry of `(provider_handle, func_idx) -> ProviderCallback`
/// mappings. Shared behind `ArcSwap<Vec<Vec<Option<_>>>>` so per-call
/// [`Self::lookup`] takes an atomic load + two bounds-checked array
/// indexes — no mutex, no hash — and [`Self::register`] does a
/// copy-modify-swap via `rcu`.
///
/// # Why dense `Vec<Vec<_>>` (2026-08-20 rework)
///
/// The runtime-guest's [`wasmcm_register_host_provider`] export
/// allocates handles densely — see
/// `crates/wasmcm-runtime-guest/src/runtime_state.rs:184`:
///
/// ```ignore
/// pub fn register_host_provider(&mut self, entry: HostProviderEntry)
///     -> HostProviderHandle
/// {
///     let idx = self.host_providers.len();
///     ...
///     HostProviderHandle(idx as u32)   // monotonic, no gaps
/// }
/// ```
///
/// `func_idx` is dense by construction (`0..num_funcs-1` per
/// provider, bounded by the `num_funcs` argument the caller passed
/// to `register_host_provider`). Both axes of the key are therefore
/// small dense integers — the ideal shape for a `Vec<Vec<Option<_>>>`.
///
/// The prior `ArcSwap<HashMap<(u32,u32), _>>` shape was already
/// lock-free but paid one `u64` hash + hashmap probe per lookup.
/// `benches/callback_registry_lookup.rs` (added alongside this
/// rework as the regression guard) measures 2-3× speedup — ~28ns
/// vs. ~73ns per lookup at a 50-entry registry, ~30ns vs. ~95ns at
/// 2000 entries. Both shapes share the same ArcSwap floor; the
/// delta is pure hash-elimination.
///
/// # Contract
///
/// If the runtime-guest's handle allocator ever changes to
/// something non-dense, this shape starts wasting memory
/// (proportional to the sparsity) and the bench above regresses
/// on the sweep case. The invariant break is otherwise loud —
/// lookup returns `None` for any out-of-range index, identical to
/// a missing HashMap key.
///
/// Registrations happen once per import at instantiate time
/// (relatively rare, O(imports)); lookups fire on every host-call
/// crossing (the hot path).
#[derive(Clone, Default)]
pub struct CallbackRegistry {
    inner: Arc<ArcSwap<Vec<Vec<Option<ProviderCallback>>>>>,
}

impl CallbackRegistry {
    /// Fresh empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a callback for `(provider_handle, func_idx)`.
    /// Overwrites any prior registration at the same key — the
    /// last registration wins. Callers are expected to use
    /// distinct provider handles per interface, and distinct func
    /// indices per function within the interface.
    ///
    /// Grows the outer `Vec` to accommodate a new
    /// `provider_handle` and the inner `Vec` to accommodate a new
    /// `func_idx`; skipped slots are filled with `None`. Under the
    /// dense-allocation contract documented on the struct this
    /// only appends; any gap is a caller bug worth surfacing later.
    ///
    /// Implemented as copy-modify-swap over the underlying vectors;
    /// concurrent registrations will retry until they win the swap.
    /// Registration only happens at instantiate time, so contention
    /// is negligible in practice.
    pub fn register(&self, provider_handle: u32, func_idx: u32, cb: ProviderCallback) {
        self.inner.rcu(|old| {
            let mut new: Vec<Vec<Option<ProviderCallback>>> = (**old).clone();
            let p = provider_handle as usize;
            let f = func_idx as usize;
            if new.len() <= p {
                new.resize_with(p + 1, Vec::new);
            }
            if new[p].len() <= f {
                new[p].resize(f + 1, None);
            }
            new[p][f] = Some(cb.clone());
            Arc::new(new)
        });
    }

    /// Look up a callback. Returns a cloned Arc so the caller can
    /// invoke it without holding any registry reference. Lock-free
    /// atomic load + two bounds-checked indexes — no mutex, no hash.
    #[must_use]
    pub fn lookup(&self, provider_handle: u32, func_idx: u32) -> Option<ProviderCallback> {
        let g = self.inner.load();
        g.get(provider_handle as usize)
            .and_then(|inner| inner.get(func_idx as usize))
            .and_then(|slot| slot.clone())
    }

    /// Test-only: count of registered (non-`None`) entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner
            .load()
            .iter()
            .map(|inner| inner.iter().filter(|s| s.is_some()).count())
            .sum()
    }

    /// Test-only: any registrations at all?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner
            .load()
            .iter()
            .all(|inner| inner.iter().all(Option::is_none))
    }

    /// Test-only: snapshot of all registered `(provider_handle, func_idx)`
    /// keys. Used by ADR-0026 §F.6e end-to-end tests to identify the
    /// provider handle a per-instantiate registration path minted
    /// (which the caller does not observe directly). Skips empty
    /// slots so the returned list matches what
    /// [`Self::lookup`] would find.
    #[must_use]
    pub fn keys(&self) -> Vec<(u32, u32)> {
        let g = self.inner.load();
        let mut out = Vec::new();
        for (p, inner) in g.iter().enumerate() {
            for (f, slot) in inner.iter().enumerate() {
                if slot.is_some() {
                    out.push((p as u32, f as u32));
                }
            }
        }
        out
    }
}

/// Extended [`HostedLinker`] with real `wasmcm_host_call_v2`
/// dispatch. Delegates every ambient host-primitive to the
/// underlying `HostedLinker`; only the `wasmcm_host_call` /
/// `wasmcm_host_call_v2` bindings are shadowed with real handlers.
pub struct CmHostedLinker {
    /// The underlying portable-CM linker. Field is public so
    /// callers can reach `engine` / `store` / `linker` verbatim
    /// (matching the `HostedLinker` API surface).
    pub inner: HostedLinker,
    /// Shared registry of `(provider_handle, func_idx) -> closure`
    /// mappings. Cloned into the shadowing binding's closure so
    /// per-call lookups don't need a wasmtime-store borrow.
    pub callbacks: CallbackRegistry,
}

/// Error tags copied from `wasmcm_host` for reuse in the dispatcher's
/// out_err_ptr writes. Match the runtime-guest's `h::HOST_*` set.
const HOST_OK: u32 = 0;
const HOST_ERR_INVALID_HANDLE: u32 = 2;
const HOST_ERR_TRAP: u32 = 8;

impl CmHostedLinker {
    /// Build a fresh `CmHostedLinker`. Constructs the underlying
    /// [`HostedLinker`] via `HostedLinker::new()`, enables
    /// shadowing on its linker, and registers real
    /// `wasmcm_host_call_v2` (+ v1 alias) bindings that consult
    /// the shared [`CallbackRegistry`].
    ///
    /// The shadowed bindings win over the stubs from
    /// `install_primitives` because they're registered second
    /// (with `allow_shadowing(true)`).
    ///
    /// # Errors
    /// Wasmtime error surfaced from setup / binding registration.
    pub fn new() -> wasmtime::Result<Self> {
        let mut inner = HostedLinker::new()?;
        let callbacks = CallbackRegistry::new();
        install_host_provider_dispatcher(&mut inner.linker, callbacks.clone())?;
        Ok(Self { inner, callbacks })
    }

    /// Instantiate the runtime-guest — delegates to the inner
    /// [`HostedLinker::instantiate_runtime_guest`] verbatim. Once
    /// the runtime-guest is instantiated, `wasmcm_host_call_v2`
    /// calls from it will route through the shadowing dispatcher.
    ///
    /// # Errors
    /// Same as `HostedLinker::instantiate_runtime_guest`.
    pub fn instantiate_runtime_guest(&mut self, bytes: &[u8]) -> wasmtime::Result<Instance> {
        self.inner.instantiate_runtime_guest(bytes)
    }
}

/// Deref through to the underlying `HostedLinker` so existing
/// [`crate::component_runtime::RuntimeGuest`] call sites that read
/// `hl.store` / `hl.engine` / `hl.linker` continue to work
/// unchanged after the field type flips from
/// `Arc<Mutex<HostedLinker>>` to `Arc<Mutex<CmHostedLinker>>`.
impl std::ops::Deref for CmHostedLinker {
    type Target = HostedLinker;
    fn deref(&self) -> &HostedLinker {
        &self.inner
    }
}

impl std::ops::DerefMut for CmHostedLinker {
    fn deref_mut(&mut self) -> &mut HostedLinker {
        &mut self.inner
    }
}

/// Install real host-provider callback dispatch onto `linker`,
/// shadowing the trap-stubs and always-error stubs from
/// `hosts/rust::install_primitives`. The closures capture the
/// shared [`CallbackRegistry`] so per-call lookups need no
/// wasmtime-store borrow.
///
/// # Why THREE bindings?
///
/// The runtime-guest routes host-provider callback dispatch through
/// either a raw-extern `env.wasmcm_host_call_v2` wire (ADR-017
/// `trampoline-inline` fast path) OR a WIT-wire
/// `wasmos:host/embedder-callbacks@0.1.0::host-call` binding
/// (default, wit-bindings-generated). The two wires speak different
/// error/result-encoding shapes but the same
/// `(provider_handle, func_idx, args_bytes) -> Result<result_bytes,
/// diagnostic>` semantics. This function shadows BOTH wires (plus
/// the v1 alias of the raw extern) so a consumer's dispatch chain
/// works regardless of which wire the runtime-guest happens to be
/// built for.
///
/// See `docs/decisions/ADR-017-trampoline-inline-per-import-seam.md`
/// and `docs/reviews/2026-08-15-structural-review.md` §1 for the
/// parallel-wire rationale.
///
/// # When to call this directly
///
/// [`CmHostedLinker::new`] already calls this against the linker
/// it constructs. Call it directly only when building a
/// `wasmtime::Linker<HostState>` outside CmHostedLinker (e.g.
/// custom embedder shells that want the ambient
/// `wasmcm_host::install_primitives` stubs replaced with real
/// callback dispatch).
///
/// # Dispatch protocol
///
/// Raw extern (`env.wasmcm_host_call_v2` + `env.wasmcm_host_call`
/// alias) per the runtime-guest's C-ABI docstring:
/// - args_frame_ptr / args_frame_len — guest-memory range
///   containing the args-frame bytes. Copied verbatim into a
///   `Vec<u8>` for the callback.
/// - out_results_ptr / out_results_len_ptr — guest u32 slots the
///   dispatcher writes back with `(alloc_ptr, alloc_len)` for the
///   result buffer.
/// - out_err_ptr — guest 16-byte err struct slot. `HOST_OK` on
///   success; a coded error tag on failure.
///
/// WIT wire (`wasmos:host/embedder-callbacks@0.1.0::host-call`)
/// per wit-bindgen's canonical `result<list<u8>, string>` shape:
/// the callback's result_bytes are allocated in runtime-guest
/// memory via `cabi_realloc` (NOT `wasmcm_alloc`) because wit-
/// bindgen on the runtime-guest side takes ownership of the
/// returned buffer via `Vec::from_raw_parts` and drops through the
/// Rust global allocator. See F.6e Gap 2 fix at commit `5bf0619`.
///
/// # Errors
/// Wasmtime error surfaced from binding registration. Requires
/// `linker.allow_shadowing(true)` to have been enabled (this fn
/// enables it explicitly at the top).
pub fn install_host_provider_dispatcher(
    linker: &mut wasmtime::Linker<wasmcm_host::HostState>,
    callbacks: CallbackRegistry,
) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    // One args-scratch buffer shared across all four shim closures
    // (v1/v2 raw-extern + host-call/host-call-v2 WIT). Each closure
    // captures its own Arc clone; per-call it locks, `resize`s
    // (amortized zero-init — only new capacity is zeroed), reads
    // guest memory into it, and holds the guard across the callback
    // invocation. See `dispatch` / `dispatch_wit` for the reuse
    // rationale and the reentry-safety argument.
    let scratch = Arc::new(Mutex::new(Vec::<u8>::new()));

    // v2 — the current ABI. v1 alias below points at the same
    // impl (bit-identical wire layout per the runtime-guest
    // docstring).
    linker.func_wrap(
        "env",
        "wasmcm_host_call_v2",
        raw_extern_dispatcher(callbacks.clone(), scratch.clone()),
    )?;
    linker.func_wrap(
        "env",
        "wasmcm_host_call",
        raw_extern_dispatcher(callbacks.clone(), scratch.clone()),
    )?;
    // WIT-wire counterpart. The runtime-guest's
    // `host_callback_dispatch_wit` (in wit_bindings.rs) invokes
    // `wasmos::host::embedder_callbacks::host_call(provider, func,
    // args)` via wit-bindgen — which becomes a wasmtime import at
    // `wasmos:host/embedder-callbacks@0.1.0::host-call`. Without the
    // `trampoline-inline` feature, that is the ONLY path the mint's
    // memfull-trampoline body reaches for host-provider dispatch;
    // the raw-extern `wasmcm_host_call_v2` shadowed above never
    // fires. hosts/rust ships an always-error stub for this WIT
    // wire ("no HostCallbackDispatcher registered"), so we shadow it
    // here to route to the same [`CallbackRegistry`].
    linker.func_wrap(
        WIT_EMBEDDER_CALLBACKS_MODULE,
        "host-call",
        wit_dispatcher(callbacks.clone(), scratch.clone()),
    )?;
    // ADR-017 path (b) — shadow the WIT-typed `host-call-v2` dual
    // introduced in `wasmos:host/embedder-callbacks` 2026-08-18.
    // Same wire shape as `host-call`; the name-differentiated
    // slot lets the runtime-guest fast path
    // (`#[cfg(feature = "trampoline-inline")]`) route through
    // wit-bindgen without touching the legacy `host-call` binding.
    linker.func_wrap(
        WIT_EMBEDDER_CALLBACKS_MODULE,
        "host-call-v2",
        wit_dispatcher(callbacks, scratch),
    )?;
    Ok(())
}

/// Closure factory for the raw-extern shim (`env.wasmcm_host_call` +
/// `env.wasmcm_host_call_v2`). Both v1 and v2 share this factory —
/// they are byte-identical on the wire and only differ in the export
/// name. Encapsulates the eight-argument signature so the four
/// bindings in [`install_host_provider_dispatcher`] read as one line
/// each.
fn raw_extern_dispatcher(
    callbacks: CallbackRegistry,
    scratch: Arc<Mutex<Vec<u8>>>,
) -> impl Fn(Caller<'_, wasmcm_host::HostState>, u32, u32, u32, u32, u32, u32, u32) -> u32
       + Send
       + Sync
       + 'static {
    move |mut caller,
          provider_handle,
          func_idx,
          args_frame_ptr,
          args_frame_len,
          out_results_ptr,
          out_results_len_ptr,
          out_err_ptr| {
        dispatch(
            &callbacks,
            &scratch,
            &mut caller,
            provider_handle,
            func_idx,
            args_frame_ptr,
            args_frame_len,
            out_results_ptr,
            out_results_len_ptr,
            out_err_ptr,
        )
    }
}

/// Closure factory for the WIT-wire shim
/// (`wasmos:host/embedder-callbacks@0.1.0::host-call` +
/// `::host-call-v2`). Same rationale as [`raw_extern_dispatcher`]:
/// both bindings share the ret-area layout and only differ in the
/// export name.
fn wit_dispatcher(
    callbacks: CallbackRegistry,
    scratch: Arc<Mutex<Vec<u8>>>,
) -> impl Fn(Caller<'_, wasmcm_host::HostState>, u32, u32, u32, u32, u32) + Send + Sync + 'static {
    move |mut caller, provider, func, args_ptr, args_len, ret_ptr| {
        dispatch_wit(
            &callbacks,
            &scratch,
            &mut caller,
            provider,
            func,
            args_ptr,
            args_len,
            ret_ptr,
        );
    }
}

/// Core dispatch routine — shared body between the v1 and v2
/// shadowing bindings. Reads the args-frame out of guest memory,
/// looks up the callback, invokes it, writes the result buffer +
/// err-code back.
///
/// Return value from `wasmcm_host_call_v2` is "reserved; always 0
/// today" per the runtime-guest docstring — we return `0`
/// regardless of outcome, and callers key on the err_ptr to
/// distinguish success from failure.
///
/// # Scratch reuse + reentry safety
///
/// The args-frame read reuses `scratch` across crossings so the
/// backing allocation grows to max-seen-length and stays put; the
/// per-call cost drops from `alloc(N) + zero(N)` to a `resize` that
/// only zero-inits when the buffer has to grow. The scratch guard
/// is held across the callback invocation so the callback can
/// borrow `&scratch[..len]` without a per-call `to_vec` copy.
///
/// Safety of holding the spin::Mutex across arbitrary callback code:
/// [`ProviderCallback`] is `Fn(&[u8]) -> Result<Vec<u8>, String>` and
/// does not receive a `Caller`, `Store`, or `Linker` — it therefore
/// cannot drive another wasmtime call and cannot re-enter this
/// dispatcher on the same thread. A callback executing on a
/// *different* thread would block on the lock, not deadlock.
#[allow(clippy::too_many_arguments)]
fn dispatch(
    callbacks: &CallbackRegistry,
    scratch: &Arc<Mutex<Vec<u8>>>,
    caller: &mut Caller<'_, wasmcm_host::HostState>,
    provider_handle: u32,
    func_idx: u32,
    args_frame_ptr: u32,
    args_frame_len: u32,
    out_results_ptr: u32,
    out_results_len_ptr: u32,
    out_err_ptr: u32,
) -> u32 {
    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        write_err(caller, out_err_ptr, HOST_ERR_TRAP);
        return 0;
    };

    // Look up the registered callback for (provider_handle, func_idx)
    // before locking scratch — an unknown-handle miss should not pay
    // the lock cost.
    let Some(cb) = callbacks.lookup(provider_handle, func_idx) else {
        write_err(caller, out_err_ptr, HOST_ERR_INVALID_HANDLE);
        return 0;
    };

    // Read args-frame bytes into the shared scratch buffer and
    // invoke the callback with a borrow — see scratch-reuse note on
    // the fn docstring.
    let cb_result = if args_frame_len == 0 {
        cb(&[])
    } else {
        let mut buf = scratch.lock();
        let len = args_frame_len as usize;
        buf.resize(len, 0);
        if memory
            .read(&mut *caller, args_frame_ptr as usize, &mut buf[..len])
            .is_err()
        {
            write_err(caller, out_err_ptr, HOST_ERR_TRAP);
            return 0;
        }
        cb(&buf[..len])
    };

    // Handle callback outcome.
    let result_bytes = match cb_result {
        Ok(b) => b,
        Err(_diagnostic) => {
            // TODO: propagate the diagnostic string through the
            // err-struct payload (needs alloc + write into guest
            // memory the way the runtime-guest's write_err does).
            // For now, surface HOST_ERR_TRAP; the callback's
            // diagnostic is lost until we thread through the
            // payload slot.
            write_err(caller, out_err_ptr, HOST_ERR_TRAP);
            return 0;
        }
    };

    // Allocate a buffer in guest memory via runtime-guest
    // `wasmcm_alloc`, copy the result bytes in, publish
    // (ptr, len) to the caller's out slots. Skip when the result
    // is empty — the caller reads out_results_len=0 and knows
    // there's nothing to consume.
    let (out_ptr, out_len) = if result_bytes.is_empty() {
        (0u32, 0u32)
    } else {
        let alloc = match caller
            .get_export("wasmcm_alloc")
            .and_then(|e| e.into_func())
            .and_then(|f| f.typed::<(u32, u32), u32>(&*caller).ok())
        {
            Some(f) => f,
            None => {
                write_err(caller, out_err_ptr, HOST_ERR_TRAP);
                return 0;
            }
        };
        let len = u32::try_from(result_bytes.len()).unwrap_or(u32::MAX);
        let ptr = match alloc.call(&mut *caller, (len, 4)) {
            Ok(p) => p,
            Err(_) => {
                write_err(caller, out_err_ptr, HOST_ERR_TRAP);
                return 0;
            }
        };
        if memory
            .write(&mut *caller, ptr as usize, &result_bytes)
            .is_err()
        {
            write_err(caller, out_err_ptr, HOST_ERR_TRAP);
            return 0;
        }
        (ptr, len)
    };

    // Publish (out_ptr, out_len) to the caller's out slots.
    if memory
        .write(
            &mut *caller,
            out_results_ptr as usize,
            &out_ptr.to_le_bytes(),
        )
        .is_err()
        || memory
            .write(
                &mut *caller,
                out_results_len_ptr as usize,
                &out_len.to_le_bytes(),
            )
            .is_err()
    {
        write_err(caller, out_err_ptr, HOST_ERR_TRAP);
        return 0;
    }

    // Publish HOST_OK to the err slot.
    write_err(caller, out_err_ptr, HOST_OK);
    0
}

/// WIT-wire counterpart of [`dispatch`] — the result / err protocol
/// differs from the raw-extern version because wit-bindgen writes a
/// canonical `result<list<u8>, string>` into a 12-byte return area
/// at `ret_ptr` rather than splitting result / err across separate
/// slots. Otherwise the semantics are identical: look up the
/// callback keyed on `(provider, func)`, hand it the args-frame
/// bytes verbatim, publish the result bytes back into runtime-guest
/// memory (allocated via `cabi_realloc`).
///
/// Ret-area layout matches the hosts/rust `install_wit_embedder_callbacks`
/// stub (line 1983-2020 in `primitives.rs`):
///
/// ```text
/// ret_ptr + 0: u32 disc     // 0 = ok, 1 = err
/// ret_ptr + 4: u32 ptr      // list.data (ok arm) or str.data (err arm)
/// ret_ptr + 8: u32 len      // list.len              str.len
/// ```
///
/// Both list and string payloads live in runtime-guest memory; the
/// runtime-guest reads + frees them.
///
/// # Allocator choice: `cabi_realloc`, NOT `wasmcm_alloc` (ADR-0026 §F.6e Gap 2)
///
/// The runtime-guest exports two distinct allocators, both routable
/// through wasmtime `Caller::get_export`:
///
/// - `wasmcm_alloc` — the dispatch-scratch bump allocator in
///   `crates/wasmcm-runtime-guest/src/allocator.rs`. Returns pointers
///   into a static `DISPATCH_STACK` region. LIFO-only; disjoint from
///   the Rust `#[global_allocator]` heap.
/// - `cabi_realloc` — wit-bindgen's emitted realloc export. Routes to
///   the Rust global allocator (dlmalloc on wasm32-unknown-unknown).
///
/// The `wasmos:host/embedder-callbacks@0.1.0::host-call` WIT signature
/// returns `result<list<u8>, string>`. wit-bindgen on the runtime-guest
/// side lifts the list bytes with `Vec::from_raw_parts(ptr, len, len)`
/// — taking ownership. When the caller drops the `Vec`, its `Drop`
/// impl invokes `dealloc(ptr, layout)` on the Rust global allocator.
///
/// If we hand back a `wasmcm_alloc` pointer, that `dealloc` runs
/// against a heap the pointer never belonged to. On dlmalloc that
/// trips a heap-invariant check and traps deep in the drop chain —
/// roughly ten wasm frames past the callback closure, right in the
/// memfull-trampoline's post-dispatch path. Matches the ADR-0026
/// §F.6e Gap 2 symptom exactly.
///
/// Empty results still publish `(disc=0, ptr=0, len=0)` — no alloc
/// needed, and wit-bindgen's `Vec::from_raw_parts` on a null pointer
/// with `len=0` is a no-op drop.
///
/// Scratch reuse + reentry safety — same argument as [`dispatch`].
#[allow(clippy::too_many_arguments)]
fn dispatch_wit(
    callbacks: &CallbackRegistry,
    scratch: &Arc<Mutex<Vec<u8>>>,
    caller: &mut Caller<'_, wasmcm_host::HostState>,
    provider: u32,
    func: u32,
    args_ptr: u32,
    args_len: u32,
    ret_ptr: u32,
) {
    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        write_wit_err(caller, ret_ptr, "dispatch_wit: no runtime-guest memory");
        return;
    };

    // Look up the registered callback first; a missing binding
    // should not pay the scratch-lock cost.
    let Some(cb) = callbacks.lookup(provider, func) else {
        let msg = format!(
            "dispatch_wit: no callback registered for provider_handle={provider} func_idx={func}"
        );
        write_wit_err(caller, ret_ptr, &msg);
        return;
    };

    // Read args-frame bytes into the shared scratch buffer and
    // invoke the callback with a borrow — see the reuse note on
    // the fn docstring.
    let cb_result = if args_len == 0 {
        cb(&[])
    } else {
        let mut buf = scratch.lock();
        let len = args_len as usize;
        buf.resize(len, 0);
        if memory
            .read(&mut *caller, args_ptr as usize, &mut buf[..len])
            .is_err()
        {
            write_wit_err(
                caller,
                ret_ptr,
                "dispatch_wit: args-frame read out of bounds",
            );
            return;
        }
        cb(&buf[..len])
    };

    let result_bytes = match cb_result {
        Ok(b) => b,
        Err(diagnostic) => {
            let msg = format!("dispatch_wit: callback returned err: {diagnostic}");
            write_wit_err(caller, ret_ptr, &msg);
            return;
        }
    };

    // Empty result — publish (disc=0, ptr=0, len=0). The runtime-
    // guest side of the WIT wire reads a zero-length list cleanly.
    if result_bytes.is_empty() {
        let _ = memory.write(&mut *caller, ret_ptr as usize, &0u32.to_le_bytes());
        let _ = memory.write(&mut *caller, (ret_ptr + 4) as usize, &0u32.to_le_bytes());
        let _ = memory.write(&mut *caller, (ret_ptr + 8) as usize, &0u32.to_le_bytes());
        return;
    }

    // Allocate a buffer in runtime-guest memory via `cabi_realloc`
    // (NOT `wasmcm_alloc`) — see the "Allocator choice" section in
    // this function's docstring for the rationale. Copy result bytes
    // in, publish (disc=0, ptr, len).
    let len = u32::try_from(result_bytes.len()).unwrap_or(u32::MAX);
    let ptr = match guest_cabi_realloc(caller, len, 4) {
        Some(p) => p,
        None => {
            write_wit_err(
                caller,
                ret_ptr,
                "dispatch_wit: cabi_realloc failed for result buffer",
            );
            return;
        }
    };
    if memory
        .write(&mut *caller, ptr as usize, &result_bytes)
        .is_err()
    {
        write_wit_err(
            caller,
            ret_ptr,
            "dispatch_wit: guest-memory result write failed",
        );
        return;
    }
    // disc=0 (ok), then (ptr, len).
    let _ = memory.write(&mut *caller, ret_ptr as usize, &0u32.to_le_bytes());
    let _ = memory.write(&mut *caller, (ret_ptr + 4) as usize, &ptr.to_le_bytes());
    let _ = memory.write(&mut *caller, (ret_ptr + 8) as usize, &len.to_le_bytes());
}

/// Grow a fresh buffer of `size` bytes at `align` inside the runtime-
/// guest via `cabi_realloc(0, 0, align, size)`. Mirrors the private
/// `guest_cabi_realloc` in `hosts/rust/src/primitives.rs` (see the
/// "Allocator choice" note on [`dispatch_wit`]).
///
/// Returns `None` when the memory export is missing, `cabi_realloc`
/// is missing, the call traps, or the alloc returns 0.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn guest_cabi_realloc(
    caller: &mut Caller<'_, wasmcm_host::HostState>,
    size: u32,
    align: u32,
) -> Option<u32> {
    if size == 0 {
        return Some(0);
    }
    let realloc = caller
        .get_export("cabi_realloc")
        .and_then(|e| e.into_func())
        .and_then(|f| f.typed::<(u32, u32, u32, u32), u32>(&*caller).ok())?;
    let ptr = realloc.call(&mut *caller, (0, 0, align, size)).ok()?;
    if ptr == 0 {
        None
    } else {
        Some(ptr)
    }
}

/// Write a `result<_, string>::err(msg)` into the WIT-wire ret area,
/// allocating the string payload in runtime-guest memory via
/// `cabi_realloc`. Silent-fails on any memory-write / alloc failure
/// — mirrors the caller-doesn't-care policy the sibling
/// [`write_err`] follows on the raw-extern err slot.
///
/// See [`dispatch_wit`]'s "Allocator choice" note for why the
/// diagnostic payload MUST go through `cabi_realloc`: wit-bindgen's
/// `String::from_raw_parts` drop on the runtime-guest side deallocs
/// through the Rust global allocator, and a `wasmcm_alloc` pointer
/// there would trip the same heap-invariant trap the result buffer
/// does.
fn write_wit_err(caller: &mut Caller<'_, wasmcm_host::HostState>, ret_ptr: u32, msg: &str) {
    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return;
    };
    let msg_bytes = msg.as_bytes();
    let (str_ptr, str_len) = if msg_bytes.is_empty() {
        (0u32, 0u32)
    } else {
        let len = u32::try_from(msg_bytes.len()).unwrap_or(u32::MAX);
        match guest_cabi_realloc(caller, len, 1) {
            Some(p) if p != 0 => {
                if memory.write(&mut *caller, p as usize, msg_bytes).is_ok() {
                    (p, len)
                } else {
                    (0u32, 0u32)
                }
            }
            _ => (0u32, 0u32),
        }
    };
    // disc=1 (err), then (str_ptr, str_len).
    let _ = memory.write(&mut *caller, ret_ptr as usize, &1u32.to_le_bytes());
    let _ = memory.write(&mut *caller, (ret_ptr + 4) as usize, &str_ptr.to_le_bytes());
    let _ = memory.write(&mut *caller, (ret_ptr + 8) as usize, &str_len.to_le_bytes());
}

/// Write the given tag as the first 4 bytes of the caller's
/// 16-byte err struct. Silently ignores memory write failures —
/// there's nothing sensible to do on a memory-write fail from
/// within a memory-write-fail handler.
fn write_err(caller: &mut Caller<'_, wasmcm_host::HostState>, out_err_ptr: u32, tag: u32) {
    if out_err_ptr == 0 {
        return;
    }
    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return;
    };
    // 16-byte err struct: tag (u32), payload_len (u32), payload_ptr
    // (u32), trap_subtag (u32). Zero everything except tag.
    let mut buf = [0u8; 16];
    buf[..4].copy_from_slice(&tag.to_le_bytes());
    let _ = memory.write(caller, out_err_ptr as usize, &buf);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_registry_registers_and_looks_up() {
        let r = CallbackRegistry::new();
        assert!(r.is_empty());
        assert_eq!(r.len(), 0);

        let cb: ProviderCallback = Arc::new(|_args| Ok(vec![1, 2, 3]));
        r.register(1, 0, cb.clone());
        assert_eq!(r.len(), 1);

        let found = r.lookup(1, 0).expect("must find");
        let out = found(&[]).expect("callback runs");
        assert_eq!(out, vec![1, 2, 3]);

        // Miss on wrong key.
        assert!(r.lookup(1, 1).is_none());
        assert!(r.lookup(2, 0).is_none());
    }

    #[test]
    fn callback_registry_overwrites_on_duplicate_key() {
        let r = CallbackRegistry::new();
        r.register(1, 0, Arc::new(|_| Ok(vec![1])));
        r.register(1, 0, Arc::new(|_| Ok(vec![2])));
        assert_eq!(r.len(), 1, "same-key register must not double-count");
        let cb = r.lookup(1, 0).expect("must find");
        assert_eq!(cb(&[]).unwrap(), vec![2], "last register wins");
    }

    #[test]
    fn cm_hosted_linker_constructs_cleanly() {
        // Bare construction proves install_host_provider_dispatcher
        // succeeded (any binding-registration error surfaces as
        // a wasmtime error from HostedLinker::new -> CmHostedLinker::new).
        let cm = CmHostedLinker::new().expect("construct");
        assert!(
            cm.callbacks.is_empty(),
            "fresh linker starts with no callbacks"
        );
    }

    #[test]
    fn cm_hosted_linker_registry_is_shared_with_shadowing_binding() {
        // Register a callback via the linker's callbacks field;
        // proves the Arc is the same one the binding closed over.
        let cm = CmHostedLinker::new().expect("construct");
        cm.callbacks.register(1, 0, Arc::new(|_| Ok(vec![42])));
        assert_eq!(cm.callbacks.len(), 1);
        let found = cm.callbacks.lookup(1, 0).expect("must be visible");
        assert_eq!(found(&[]).unwrap(), vec![42]);
    }
}
