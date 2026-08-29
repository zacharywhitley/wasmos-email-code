//! Internal per-store host state for the LTS adapter.
//!
//! Owns the [`wasmtime_wasi::WasiCtx`] + [`wasmtime::component::ResourceTable`]
//! that the wasip2 host trait impls read from. Implements
//! [`wasmtime_wasi::WasiView`] so `wasmtime_wasi::p2::add_to_linker_async`
//! can wire the generated Host impls in.
//!
//! This type is `pub(crate)` — it never leaves the adapter.

use wasmos_runtime_api::RuntimeResult;
use wasmos_runtime_api::config::ExecutionLimits;
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmtime_wasi::{FsPerms, ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_http::{WasiHttpCtx, WasiHttpCtxView, WasiHttpView};

use crate::error::internal;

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
}

impl AdapterHostState {
    /// Build the host state from a portable [`WasiEnvironment`]
    /// description + per-instance limits. This is where the
    /// wasmtime-specific `WasiCtxBuilder` shape lives — the
    /// portable types stay in the api crate.
    pub(crate) fn build(
        env: Option<&WasiEnvironment>,
        limits: ExecutionLimits,
    ) -> RuntimeResult<Self> {
        let wasi = match env {
            None => WasiCtxBuilder::new().build(),
            Some(env) => build_wasi_ctx(env)?,
        };
        Ok(Self {
            wasi,
            http: WasiHttpCtx::new(),
            table: ResourceTable::new(),
            limits,
        })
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
            hooks: Default::default(),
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
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

/// The one place [`WasiCtxBuilder`] is exercised. Every knob mapping
/// here is deliberate — a wasmtime-wasi API change (see the 47→48
/// `FsPerms` collapse) lands as an edit to this fn body only.
fn build_wasi_ctx(env: &WasiEnvironment) -> RuntimeResult<WasiCtx> {
    let mut builder = WasiCtxBuilder::new();

    // Args + env. The wasmtime-wasi builder accepts iterators.
    if !env.args.is_empty() {
        builder.args(&env.args);
    }
    for (k, v) in &env.env {
        builder.env(k, v);
    }

    // Stdio inheritance. Wasmtime-wasi's WasiCtxBuilder has separate
    // `inherit_stdin/stdout/stderr` toggles; the portable API's
    // three booleans map directly.
    if env.inherit_stdin {
        builder.inherit_stdin();
    }
    if env.inherit_stdout {
        builder.inherit_stdout();
    }
    if env.inherit_stderr {
        builder.inherit_stderr();
    }

    // Preopens. Read/write mode maps to the collapsed FsPerms
    // (which was introduced in wasmtime-wasi 48 — see
    // docs/design/runtime-abstraction/inventory-datalink.md for the
    // migration).
    for preopen in &env.preopens {
        let perms = if preopen.read_only { FsPerms::ReadOnly } else { FsPerms::ReadWrite };
        builder
            .preopened_dir(&preopen.host_path, &preopen.guest_path, perms)
            .map_err(|e| internal(e, Some("preopen")))?;
    }

    // Network. Wasmtime-wasi 48 exposes `inherit_network` +
    // `allow_ip_name_lookup` + `socket_addr_check` for the network
    // permission model. The portable API's two booleans map to the
    // common case (inherit + name-lookup); finer-grained policies
    // land at Phase 3 when a workload asks.
    if env.allow_network {
        builder.inherit_network();
    }
    if env.allow_ip_name_lookup {
        builder.allow_ip_name_lookup(true);
    }

    Ok(builder.build())
}

/// Wasmtime `component::HasData` impl for the adapter host state.
/// Required by wasmtime's bindgen surface so `add_to_linker_async`
/// can attach generated Host impls that borrow from `&mut AdapterHostState`.
impl wasmtime::component::HasData for AdapterHostState {
    type Data<'a> = &'a mut AdapterHostState;
}

