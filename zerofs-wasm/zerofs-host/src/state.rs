//! `HostState<O>` -- the store data type wasmtime holds -- plus a builder that
//! owns the divergences between the current three binaries (only `stdfs_runner`
//! inherits stdin/env and sets argv).
//!
//! `O: ObjectStoreObserver` defaults to `NoopObserver` so most call sites need
//! no explicit type parameter; `bench` chooses `AtomicStatsObserver`.

use std::sync::Arc;

use object_store::ObjectStore;
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::stats::{NoopObserver, ObjectStoreObserver};

/// Store data held per wasmtime `Store` instance.
pub struct HostState<O: ObjectStoreObserver = NoopObserver> {
    pub wasi: WasiCtx,
    pub table: ResourceTable,
    pub store: Arc<dyn ObjectStore>,
    pub observer: Arc<O>,
    /// Read-only s3ro preopen mounts. Empty when no `--preopen s3ro:...`
    /// is registered; each entry becomes one wasi preopened directory when
    /// the linker is built via
    /// [`crate::engine::build_linker_with_ro_preopens`]. See
    /// [`crate::backends::wasi_fs_ro`].
    pub ro_fs: crate::backends::wasi_fs_ro::RoFsRegistry,
}

impl<O: ObjectStoreObserver> WasiView for HostState<O> {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl<O: ObjectStoreObserver> wasmtime_wasi_io::IoView for HostState<O> {
    fn table(&mut self) -> &mut ResourceTable {
        &mut self.table
    }
}

/// Fluent builder for `HostState`. Defaults to inherit-stdout+stderr (matches
/// `host` and `bench`); `stdfs_runner` uses `.inherit_stdin(true).inherit_env(true).args(...)`.
pub struct StateBuilder {
    inherit_stdout: bool,
    inherit_stderr: bool,
    inherit_stdin: bool,
    inherit_env: bool,
    argv: Vec<String>,
}

impl Default for StateBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl StateBuilder {
    pub fn new() -> Self {
        Self {
            inherit_stdout: true,
            inherit_stderr: true,
            inherit_stdin: false,
            inherit_env: false,
            argv: Vec::new(),
        }
    }

    pub fn inherit_stdin(mut self, on: bool) -> Self {
        self.inherit_stdin = on;
        self
    }

    pub fn inherit_env(mut self, on: bool) -> Self {
        self.inherit_env = on;
        self
    }

    pub fn args(mut self, argv: &[&str]) -> Self {
        self.argv = argv.iter().map(|s| (*s).to_string()).collect();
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
        let mut b = WasiCtxBuilder::new();
        if self.inherit_stdout {
            b.inherit_stdout();
        }
        if self.inherit_stderr {
            b.inherit_stderr();
        }
        if self.inherit_stdin {
            b.inherit_stdin();
        }
        if self.inherit_env {
            b.inherit_env();
        }
        if !self.argv.is_empty() {
            let argv_refs: Vec<&str> = self.argv.iter().map(|s| s.as_str()).collect();
            b.args(&argv_refs);
        }
        HostState {
            wasi: b.build(),
            table: ResourceTable::new(),
            store,
            observer,
            ro_fs: crate::backends::wasi_fs_ro::RoFsRegistry::new(),
        }
    }
}
