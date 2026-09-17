//! `SyncStoreState<T>` — public store-data wrapper for consumers on
//! the escape-hatch bridges (`sync_bridge`, `sync_bridge_resource`,
//! `sync_export_bridge`).
//!
//! ## Why this exists
//!
//! wasmtime-wasi's `WasiView` trait mandates every store data type
//! carry a `wasmtime_wasi::WasiCtx` + `wasmtime::component::ResourceTable`;
//! wasmtime-wasi-http's `WasiHttpView` adds a `WasiHttpCtx` on top.
//! Consumers who use `wasi_p2::add_to_linker_sync(...)` on their own
//! `wasmtime::Linker<S>` therefore have to expose all three fields on
//! `S` and hand-write the `impl WasiView` / `impl WasiHttpView`
//! boilerplate — direct wasmtime imports that pierce the wasmos
//! abstraction.
//!
//! `SyncStoreState<T>` owns those three fields internally alongside
//! the consumer's own `T`, and provides the `WasiView` / `WasiHttpView`
//! trait impls itself. Consumers keep their `T` free of wasi glue,
//! wrap in `SyncStoreState<T>` at store-build time, and reach the
//! inner `T` from host handlers via
//! [`SyncStoreState::consumer_from_ctx`].
//!
//! ## What this does NOT close
//!
//! Consumers still name `wasmtime::Store`, `wasmtime::Engine`,
//! `wasmtime::component::{Component, Linker, Instance}` — the escape-
//! hatch bridges require the caller-owned linker + store shape. The
//! full elimination of `use wasmtime::…` from consumer code needs
//! the wasmos-native `Runtime::instantiate` + async cascade (see
//! blocker (3) in `~/git/ducklink/docs/wasmos-migration-recipe.md`).
//!
//! This wrapper closes the WasiView/WasiHttpView boilerplate slice
//! only — a real forward step, not the whole path.
//!
//! ## Wasmos public-API rule
//!
//! Per the crate-level "No wasmtime-owned type in the public API"
//! rule, `SyncStoreState<T>`'s constructor takes a portable
//! [`WasiEnvironment`] (not `WasiCtxBuilder`) and its public methods
//! return `RuntimeResult<T>` (not `wasmtime::Error`). The inner
//! wasmtime types are `pub(crate)` for the bridge modules that reach
//! into them, never surfacing on the consumer-facing signature.

use wasmos_runtime_api::HostCallContext;
use wasmos_runtime_api::RuntimeResult;
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_http::{WasiHttpCtx, WasiHttpCtxView, WasiHttpView};

/// Store-data wrapper that owns the wasmtime-wasi + wasmtime-wasi-http
/// glue so consumer state types don't have to. Use as
/// `wasmtime::Store<SyncStoreState<MyState>>` on the escape-hatch
/// bridge path.
///
/// See the module docs for design notes and what this does not close.
pub struct SyncStoreState<T> {
    pub(crate) wasi: WasiCtx,
    pub(crate) http: WasiHttpCtx,
    pub(crate) wasi_table: ResourceTable,
    pub(crate) http_hooks: crate::http_hooks::AllowlistHooks,
    /// The consumer's own state — reached from host handlers via
    /// [`Self::consumer_from_ctx`].
    pub consumer: T,
}

impl<T> SyncStoreState<T> {
    /// Build a `SyncStoreState<T>` from a portable [`WasiEnvironment`]
    /// description plus the consumer's own state. The wasi + wasi-http
    /// contexts are constructed internally from the description; the
    /// consumer never touches `WasiCtx` or `WasiCtxBuilder`.
    ///
    /// Pass `env = None` for a fully-sandboxed WASI environment
    /// (default of [`WasiEnvironment`]).
    pub fn new(env: Option<&WasiEnvironment>, consumer: T) -> RuntimeResult<Self> {
        let wasi = crate::host_state::build_wasi_ctx_for_wrapper(env)?;
        Ok(Self {
            wasi,
            http: WasiHttpCtx::new(),
            wasi_table: ResourceTable::new(),
            http_hooks: crate::http_hooks::AllowlistHooks::new(None),
            consumer,
        })
    }

    /// Reach the inner consumer `T` from a host-call context. Returns
    /// `None` when the store data is not `SyncStoreState<T>` (either
    /// the wrapper carries a different inner type, or the escape-hatch
    /// bridge stashed a non-wrapper directly).
    ///
    /// The bridge modules stash `store.data_mut()` as the ctx's
    /// consumer_state; when the store data is `SyncStoreState<T>`,
    /// the downcast unwraps to that and this helper returns `&mut T`.
    pub fn consumer_from_ctx<'a>(ctx: &'a mut HostCallContext<'_>) -> Option<&'a mut T>
    where
        T: Send + 'static,
    {
        ctx.consumer_state::<SyncStoreState<T>>()
            .map(|s| &mut s.consumer)
    }

    /// Consume the wrapper, returning the inner consumer `T`. Escape
    /// hatch for tests that want to inspect the consumer state after
    /// the store is torn down.
    pub fn into_consumer(self) -> T {
        self.consumer
    }
}

impl<T: Send> WasiView for SyncStoreState<T> {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.wasi_table,
        }
    }
}

impl<T: Send> WasiHttpView for SyncStoreState<T> {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.wasi_table,
            hooks: &mut self.http_hooks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Fake {
        counter: u32,
    }

    #[test]
    fn new_default_env_wraps_consumer() {
        let s: SyncStoreState<Fake> = SyncStoreState::new(None, Fake { counter: 7 }).unwrap();
        assert_eq!(s.consumer, Fake { counter: 7 });
    }

    #[test]
    fn new_with_wasi_env_carries_it() {
        let env = WasiEnvironment {
            inherit_stderr: true,
            ..WasiEnvironment::default()
        };
        let s: SyncStoreState<Fake> = SyncStoreState::new(Some(&env), Fake { counter: 1 }).unwrap();
        // We can't peek inside WasiCtx (opaque), but constructing
        // via the env path exercises the same code path as
        // AdapterHostState::build.
        assert_eq!(s.consumer.counter, 1);
    }

    #[test]
    fn into_consumer_returns_inner_state() {
        let s: SyncStoreState<Fake> = SyncStoreState::new(None, Fake { counter: 99 }).unwrap();
        let inner = s.into_consumer();
        assert_eq!(inner, Fake { counter: 99 });
    }

    #[test]
    fn wasi_view_and_http_view_project_disjoint_from_consumer() {
        // WasiView and WasiHttpView both hand out a &mut ResourceTable
        // (the wasi_table field). Consumer state is a separate field —
        // borrowing wasi view state should not touch consumer.
        let mut s: SyncStoreState<Fake> = SyncStoreState::new(None, Fake { counter: 3 }).unwrap();
        {
            let wasi_view = s.ctx();
            // Prove the projection compiles + returns a live
            // reference; we don't peek inside the opaque table.
            let _table: &mut wasmtime_wasi::ResourceTable = wasi_view.table;
        }
        // consumer mutation still works after the borrow drops.
        s.consumer.counter += 1;
        assert_eq!(s.consumer.counter, 4);
    }
}
