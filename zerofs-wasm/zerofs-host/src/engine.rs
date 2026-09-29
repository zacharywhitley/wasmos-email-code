//! Wasmos runtime + `HostImports` construction. Replaces the pre-migration
//! `Engine` + `Linker` builders with a runtime handle + host-imports set
//! consumers hand to `Runtime::instantiate` via
//! `ExecutionContext::with_host_imports`.
//!
//! Migrated 2026-09-28 per docs/design/runtime-abstraction/wasmos-bindgen-arc.md
//! Slice 7.

use std::sync::Arc;

use anyhow::{Context, Result};
use wasmos_runtime_api::HostImports;
use wasmos_runtime_select::{RuntimeConfig, SelectedRuntime};

use crate::aead_host::AeadProvider;
use crate::backends::wasi_fs_ro::{self, WasiFsRoProvider};
use crate::bindings::tegmentum::aead_algorithm::cipher_provider as aead_iface;
use crate::bindings::tegmentum::compression_algorithm::compression_provider as compression_iface;
use crate::bindings::zerofs::component::object_store as object_store_iface;
use crate::compression_host::CompressionProvider;
use crate::object_store_impl::ObjectStoreProvider;
use crate::stats::ObjectStoreObserver;

/// Build the standard wasmos runtime for driving the ZeroFS guest.
///
/// Replaces the pre-migration `build_engine`. Consumers get the runtime
/// handle back and use it for both `compile_component` and `instantiate`.
pub fn build_runtime() -> Result<SelectedRuntime> {
    SelectedRuntime::new(RuntimeConfig::default())
        .map_err(anyhow::Error::from)
        .context("SelectedRuntime::new")
}

/// Assemble a `HostImports` set with the three ZeroFS host-import
/// providers registered: object-store (backed by `object_store`), AEAD
/// (XChaCha20-Poly1305), and compression (lz4_flex).
///
/// Consumers combine this with `ExecutionContext::with_host_imports`
/// and a `HostState<O>` in `ExecutionContext::with_consumer_state`.
pub fn build_host_imports<O: ObjectStoreObserver + 'static>() -> HostImports {
    let mut imports = HostImports::new();
    imports = object_store_iface::add_to_host_imports(
        imports,
        Arc::new(ObjectStoreProvider::<O>::new()),
    );
    imports = aead_iface::add_to_host_imports(imports, Arc::new(AeadProvider));
    imports = compression_iface::add_to_host_imports(
        imports,
        Arc::new(CompressionProvider::<O>::new()),
    );
    imports
}

/// Same as [`build_host_imports`] but also registers the read-only
/// wasi:filesystem provider on top. Under the wasmos adapter's silent-
/// last-wins WASI override semantics this replaces the default
/// wasi:filesystem host set — use only when the caller has at least one
/// `--preopen s3ro:*` mount in `HostState.ro_fs`.
pub fn build_host_imports_with_ro<O: ObjectStoreObserver + 'static>() -> HostImports {
    let imports = build_host_imports::<O>();
    wasi_fs_ro::add_to_host_imports::<O>(imports, Arc::new(WasiFsRoProvider::<O>::new()))
}
