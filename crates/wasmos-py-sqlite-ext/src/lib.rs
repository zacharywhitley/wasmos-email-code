//! Host-side glue for the `wasmos.sqlite` Python capability component.
//!
//! Loads a wasm component that imports `wasmos:sqlite/session@1.0.0`
//! and `wasmos:data/result-set@1.0.0` and dispatches its exported
//! functions against a native [`wasmos_sqlite::SqliteService`]
//! registered on the per-instance [`ExecutionContext`].
//!
//! # Architectural posture
//!
//! * **Execution.** All host-side plumbing goes through
//!   [`wasmos_runtime_api`] + [`wasmos_runtime_select`]'s
//!   `SelectedRuntime`. No raw wasmtime handles cross this crate's
//!   public surface. See [[runtime-abstraction-adr-0029]].
//! * **Authority.** The host authorizes guest calls via
//!   [`ExecutionContext::with_authority`] — the same mechanism
//!   [[mohabi-wasmos-sqlite-integration]] uses. The Python surface in
//!   `wasmos.sqlite` surfaces policy denials as idiomatic Python
//!   exceptions.
//! * **No driver.** Unlike Mohabi (which runs JavaScript inside
//!   SpiderMonkey and needs a per-call base64 host-callback bridge),
//!   Sapera's CPython is itself a wasip2 component. Its WIT imports
//!   resolve directly through WasmOS's component-model linker — no
//!   stdio bridge, no base64, no native_driver.
//!
//! # Public surface
//!
//! ```ignore
//! use wasmos_py_sqlite_ext::{PySqliteHost, PySqliteHostConfig};
//! use wasmos_sqlite::{SqliteConfig, SqliteService};
//!
//! # async fn demo() -> anyhow::Result<()> {
//! let service = SqliteService::open(&SqliteConfig::in_memory())?;
//! let host = PySqliteHost::new(service).await?;
//! let mut inst = host
//!     .instantiate_from_path("~/git/sapera/build/pylon.wasm")
//!     .await?;
//! let rv = inst.call_export("run", &[]).await?;
//! # Ok(()) }
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Context};
use bytes::Bytes;
use wasmos_runtime_api::{
    policy::CapabilityPolicy, CompiledComponent, ComponentSource, ExecutionContext, Instance,
    Runtime, RuntimeConfig, ServiceRegistry, Value, WasiEnvironment,
};
use wasmos_runtime_select::SelectedRuntime;
use wasmos_sqlite::SqliteService;

/// How WIT imports needed only on wasip2 components are supplied.
///
/// `WasiEnvironment::sandboxed()` is the default and gives the guest
/// a hermetic WASI: no filesystem preopens, no env vars, no sockets.
/// A richer environment can be supplied by extending this enum in a
/// later slice.
#[derive(Default)]
pub struct PySqliteHostConfig {
    runtime: RuntimeConfig,
    authority: Vec<AuthorityBinding>,
}

struct AuthorityBinding {
    iface: &'static str,
    policy: Arc<dyn CapabilityPolicy>,
}

impl PySqliteHostConfig {
    /// Replace the default [`RuntimeConfig`] (e.g. to raise the max
    /// linear-memory bound or enable a specific engine feature).
    pub fn with_runtime_config(mut self, cfg: RuntimeConfig) -> Self {
        self.runtime = cfg;
        self
    }

    /// Attach a [`CapabilityPolicy`] to one interface. Fires via
    /// [`ExecutionContext::with_authority`] before dispatch, so a
    /// denied call never reaches the SqliteService. Multiple
    /// interfaces can be guarded with repeated calls.
    pub fn with_authority(
        mut self,
        iface: &'static str,
        policy: Arc<dyn CapabilityPolicy>,
    ) -> Self {
        self.authority.push(AuthorityBinding { iface, policy });
        self
    }
}

/// Shared host state. One host serves many guest instances; each
/// instance gets its own [`ExecutionContext`] bound to the same
/// [`SqliteService`] — so `connection`s, `database`s, `result-set`s
/// minted via instance A cannot be observed from instance B (the
/// component-model's per-instance resource table enforces this).
pub struct PySqliteHost {
    runtime: SelectedRuntime,
    registry: ServiceRegistry,
    authority: Vec<AuthorityBinding>,
}

impl PySqliteHost {
    /// Build a host around a prepared [`SqliteService`]. The service
    /// can be in-memory, file-backed, or any other
    /// [`wasmos_sqlite::SqliteConfig`] variant.
    pub async fn new(service: SqliteService) -> anyhow::Result<Self> {
        Self::with_config(service, PySqliteHostConfig::default()).await
    }

    /// Build a host with a non-default [`PySqliteHostConfig`].
    pub async fn with_config(
        service: SqliteService,
        config: PySqliteHostConfig,
    ) -> anyhow::Result<Self> {
        let runtime = SelectedRuntime::new(config.runtime).context("select runtime")?;
        let registry = ServiceRegistry::new().register(service);
        Ok(Self {
            runtime,
            registry,
            authority: config.authority,
        })
    }

    /// Clone-share the registry so other hosts in the same process
    /// (e.g. the cross-language gate 7 harness) can bind the SAME
    /// SqliteService to a different runtime surface.
    pub fn registry(&self) -> &ServiceRegistry {
        &self.registry
    }

    /// Load + compile a wasm component from disk. The returned
    /// handle is cheap to clone-share across instantiations.
    pub async fn compile_from_path(
        &self,
        path: impl AsRef<Path>,
    ) -> anyhow::Result<CompiledComponentHandle> {
        let path = path.as_ref();
        let bytes = Bytes::from(
            std::fs::read(path).with_context(|| format!("read component {}", path.display()))?,
        );
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("py-sqlite-component")
            .to_string();
        self.compile_bytes(bytes, Some(name)).await
    }

    /// Compile a wasm component from an in-memory byte slice.
    pub async fn compile_bytes(
        &self,
        bytes: Bytes,
        name: Option<String>,
    ) -> anyhow::Result<CompiledComponentHandle> {
        let component = self
            .runtime
            .compile_component(ComponentSource::Bytes { bytes, name }, Default::default())
            .await
            .context("compile component")?;
        Ok(CompiledComponentHandle { component })
    }

    /// Instantiate a compiled component against this host's
    /// [`SqliteService`] + registered authority. Each call returns a
    /// FRESH [`Instance`] with its own guest-side resource table —
    /// handles minted here are visible only to this instance.
    pub async fn instantiate(
        &self,
        component: &CompiledComponentHandle,
    ) -> anyhow::Result<PySqliteInstance> {
        self.instantiate_with_wasi(component, WasiEnvironment::sandboxed())
            .await
    }

    /// Instantiate with a caller-provided [`WasiEnvironment`]. Required
    /// when the guest is a full CPython component (e.g. Sapera's
    /// pylon.wasm) that needs preopens for its stdlib, env vars for
    /// PYTHONPATH, and argv passed through `wasi:cli/environment`.
    pub async fn instantiate_with_wasi(
        &self,
        component: &CompiledComponentHandle,
        wasi: WasiEnvironment,
    ) -> anyhow::Result<PySqliteInstance> {
        let mut ctx = ExecutionContext::new()
            .with_wasi(wasi)
            .with_services(&self.registry)
            .context("bind services")?;
        for a in &self.authority {
            ctx = ctx
                .with_authority(a.iface, a.policy.clone())
                .with_context(|| format!("install authority on {}", a.iface))?;
        }
        let instance = self
            .runtime
            .instantiate(&component.component, ctx)
            .await
            .context("instantiate")?;
        Ok(PySqliteInstance { instance })
    }

    /// Convenience: compile + instantiate in one call.
    pub async fn instantiate_from_path(
        &self,
        path: impl AsRef<Path>,
    ) -> anyhow::Result<PySqliteInstance> {
        let component = self.compile_from_path(path).await?;
        self.instantiate(&component).await
    }
}

/// Opaque handle to a compiled component (reusable across many
/// `instantiate(...)` calls).
pub struct CompiledComponentHandle {
    component: CompiledComponent,
}

/// One guest instance. Dispatch exports via [`Self::call_export`].
pub struct PySqliteInstance {
    instance: Instance,
}

impl PySqliteInstance {
    /// Call an export by its WIT-level name (e.g. `"run"` for a
    /// `world { export run: func(); }` style component, or
    /// `"iface#method"` for an interface member).
    pub async fn call_export(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> anyhow::Result<Vec<Value>> {
        self.instance
            .call_export(name, args)
            .await
            .map_err(|e| anyhow!("call_export({name}): {e}"))
    }

    /// Expose the underlying wasmos-runtime-api Instance for callers
    /// that need lifecycle control (e.g. the cross-language gate 7
    /// harness that shares an [`ExecutionContext`] across runtimes).
    pub fn instance_mut(&mut self) -> &mut Instance {
        &mut self.instance
    }
}

/// Default path to the Sapera-rebuilt pylon.wasm — the full CPython
/// 3.14 component with `_wasmos_sqlite_cap` statically linked.
///
/// Returned as `Option` since the fixture is only present after
/// Sapera's `make python-composed` runs against this cap's sources.
pub fn default_sapera_pylon_wasm() -> Option<PathBuf> {
    let candidate = PathBuf::from(std::env::var_os("WASMOS_PY_SQLITE_PYLON_WASM").or_else(
        || Some(std::ffi::OsString::from("/Users/zacharywhitley/git/sapera/build/pylon.wasm")),
    )?);
    if candidate.exists() {
        Some(candidate)
    } else {
        None
    }
}
