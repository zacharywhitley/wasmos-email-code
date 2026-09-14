//! The 47 `host_*` primitives satisfying `env.host_*` imports of
//! `wasmcm_runtime_guest.wasm`. Installed onto a
//! `wasmtime::Linker<HostState>` by [`install_primitives`].
//!
//! # Navigation — parallel wires (raw-extern + WIT-wire)
//!
//! Many host primitives exist as TWO bindings on the linker: a raw-
//! extern `env.<name>` variant AND a WIT-wire dual under
//! `wasmos:host/transport@0.1.0::<name-with-dashes>` or
//! `wasmos:host/embedder-callbacks@0.1.0::<name>`. The two paths were
//! introduced in parallel during the ADR-008 raw-C-ABI + WIT-canonical
//! split; the runtime-guest picks which to call based on generated
//! wit-bindings vs `--features trampoline-inline`.
//!
//! **This file holds only the functional wire.** All raw-extern
//! stubs + the always-error WIT-wire `host-call` handler moved to
//! [`crate::stubs`] on 2026-08-15 per rec #6 of the structural
//! review — see that module's docstring for the split rationale.
//! If you're diagnosing a callback that trips `HOST_ERR_UNSUPPORTED`
//! or "no HostCallbackDispatcher registered", check
//! `crate::stubs` for the trap-shaped shim and shadow it with
//! `hosts/rust-cm::install_host_provider_dispatcher` for the real
//! body.
//!
//! | Primitive | raw-extern (env.*) — see [`crate::stubs`] | WIT-wire dual (this file) |
//! |---|---|---|
//! | Callback mint (sync) | `host_create_host_func` STUB | `WIT_TRANSPORT_MODULE::host-create-host-func` **functional** |
//! | Callback mint (suspending) | `host_create_host_func_suspending` STUB | `WIT_TRANSPORT_MODULE::host-create-host-func-suspending` **functional** |
//! | Instantiate w/ imports | `host_instantiate_with_imports` STUB for non-empty | `WIT_TRANSPORT_MODULE::host-instantiate-with-imports` **functional** (`dispatch_m12c_callback` body) |
//! | Host-provider callback dispatch | `env.wasmcm_host_call_v2` — bound elsewhere (`hosts/rust-cm::CmHostedLinker`); this crate does NOT provide it | `WIT_EMBEDDER_CALLBACKS_MODULE::host-call` — always-error stub in [`crate::stubs`]; CmHostedLinker shadows both |
//!
//! See ADR-017 (`docs/decisions/ADR-017-trampoline-inline-per-import-seam.md`)
//! for the raw-extern-vs-WIT-wire rationale and the
//! `trampoline-inline` feature. See
//! `docs/reviews/2026-08-15-structural-review.md` §1-2 for the
//! motivation behind this NAV block and rec #6 for the stubs
//! extraction.
//!
//! # Pattern
//!
//! Each closure receives `Caller<'_, HostState>`. We reach the caller's
//! linear memory via `caller.get_export("memory")` and the shared host
//! state via `caller.data_mut()`. Memory bytes and the store data are
//! split via `Memory::data_and_store_mut` so both can be mutably
//! borrowed at once — the wasmtime-safe alternative to holding two
//! `&mut store` borrows.
//!
//! Wire layouts (error slot, args/results frames, module import
//! layout) are load-bearing: rename or shape drift breaks the guest.

use wasmtime::Linker;

mod callback;
mod canonical;
mod core_ops;
mod global_ops;
mod memory_ops;
mod module_introspection;
mod release_ops;
mod table_ops;
mod transport;
mod types;
mod wire;

use core_ops::install_core_ops;
use global_ops::install_global_ops;
use memory_ops::install_memory_ops;
use module_introspection::install_module_introspection;
use release_ops::install_release_ops;
use table_ops::install_table_ops;
use transport::install_wit_transport;

pub(crate) use canonical::guest_cabi_realloc;
pub use canonical::WIT_EMBEDDER_CALLBACKS_MODULE;
pub use types::{
    FuncRec, HostState, ModuleRec, ProviderEntry, ProviderMemoryContext, StringEncoding,
};
pub(crate) use wire::{caller_memory, write_err};

/// Install every `env.host_*` closure onto `linker`.
///
/// Thin orchestrator — each sub-installer lives in a sibling module.
/// See the per-module docstrings for the individual primitive shapes.
///
/// # Errors
/// Returns any wasmtime linker error (e.g. name collision).
pub fn install_primitives(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    // --- Core: engine caps / modules / instances / func-reflect / call
    install_core_ops(linker)?;

    // --- host_create_host_func + host_instantiate_with_imports ------
    // Non-functional raw-extern stubs, extracted to `stubs.rs` per
    // rec #6. See that module's docstring for why they still ship.
    crate::stubs::install_raw_extern_callback_stubs(linker)?;

    // --- Memory / table / global / release / module-introspection ---
    install_memory_ops(linker)?;
    install_table_ops(linker)?;
    install_global_ops(linker)?;
    install_release_ops(linker)?;
    install_module_introspection(linker)?;

    // --- ADR-010 Phase 2A WIT handlers ------------------------------
    //
    // Post-Task-48 the runtime-guest binds the CM-native
    // `wasmos:host/transport@0.1.0` interface (12 primitives) plus
    // `wasmos:host/embedder-callbacks@0.1.0::host-call` at the
    // core-Wasm import boundary via wit-bindgen. Each handler decodes
    // Canonical-ABI-shaped arguments (list<u8> -> (ptr, len); u64
    // handles verbatim) and writes the `result<T, error>` return into
    // the caller-supplied ret area passed as the trailing i32 parameter.
    // See `adapters/endive/src/main/java/…/WasmcmRuntimeGuestLoader.java`
    // (Task 50, commit `b93b7c1`) for the JVM reference implementation.
    install_wit_transport(linker)?;
    crate::stubs::install_wit_embedder_callbacks(linker)?;

    Ok(())
}

/// Set of import names this shim understands. Diagnostic — surfaces
/// early if runtime-guest adds a new `env.host_*` we don't provide.
pub const KNOWN_HOST_IMPORTS: &[&str] = &[
    "host_engine_capabilities",
    "host_compile",
    "host_instantiate",
    "host_instantiate_with_imports",
    "host_create_host_func",
    "host_create_host_func_suspending",
    "host_instance_export_func",
    "host_instance_export_memory",
    "host_instance_export_table",
    "host_instance_export_global",
    "host_func_type_of",
    "host_func_type_size",
    "host_call",
    "host_memory_type_of",
    "host_memory_size_pages",
    "host_memory_grow",
    "host_memory_read",
    "host_memory_write",
    "host_memory_read_u8",
    "host_memory_read_u16",
    "host_memory_read_u32",
    "host_memory_read_u64",
    "host_memory_read_f32",
    "host_memory_read_f64",
    "host_memory_write_u8",
    "host_memory_write_u16",
    "host_memory_write_u32",
    "host_memory_write_u64",
    "host_memory_write_f32",
    "host_memory_write_f64",
    "host_table_type_of",
    "host_table_size",
    "host_table_grow",
    "host_table_get",
    "host_table_set",
    "host_global_type_of",
    "host_global_get",
    "host_global_set",
    "host_release_module",
    "host_release_instance",
    "host_release_func",
    "host_release_memory",
    "host_release_table",
    "host_release_global",
    "host_module_imports_count",
    "host_module_exports_count",
    "host_module_import_at",
    "host_module_export_at",
    "wasmcm_host_call",
];
