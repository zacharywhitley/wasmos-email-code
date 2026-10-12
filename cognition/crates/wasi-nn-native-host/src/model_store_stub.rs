//! `tegmentum:cognition-model-store@0.1.0` — ADR-0029 abstraction-side
//! linker satisfier stub.
//!
//! Composed embed lanes (e.g. `wasi-nn-embed-smoke` composed with
//! `wasi-nn-ort-component` under the WIT tree at
//! `wit/deps/tegmentum-cognition-model-store/store.wit`) grew a
//! `tegmentum:cognition-model-store/store@0.1.0` import when the smoke
//! was rebuilt with model:// resolver support. The native lane bench
//! does not exercise model:// paths — the guest hands the ORT/LiteRT
//! runtime a preopened file path directly — but the import must still
//! resolve at linker time or the component instantiation errors before
//! the runtime code ever gets a chance to run.
//!
//! Migrated 2026-10-11 from `wasmtime::component::bindgen!` to
//! `wasmos-runtime-api`'s `#[host_iface(sync)]` seam, installed on
//! the raw wasmtime Linker via `wasmos_runtime_select::sync_bridge_
//! resource::install_host_call`. Every host-call still returns
//! `NotMaterialized` / `Internal` per the pre-migration stub shape.

use std::sync::Arc;

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource,
    RuntimeResult, WitRecord, WitVariant,
};
use wasmtime::component::Component;
use wasmtime::component::Linker;
use wasmtime::Engine;

const STORE_IFACE: &str = "tegmentum:cognition-model-store/store@0.1.0";

// ── WIT mirror types ───────────────────────────────────────────

/// Mirror of `tegmentum:cognition-model-store/types.model-ref`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ModelRef {
    pub namespace: String,
    pub name: String,
    pub revision: Option<String>,
}

/// Mirror of `tegmentum:cognition-model-store/types.constraints`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Constraints {
    pub max_bytes: Option<u64>,
    pub prefer_local: bool,
}

/// Mirror of `tegmentum:cognition-model-store/types.error`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum StoreError {
    NotMaterialized(String),
    Internal(String),
}

/// `HostResourceType` marker for the WIT `artifact` resource. The
/// stub never hands one of these out (every `resolve` call fails)
/// so the type is inhabited only for the HostResourceType derive.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "tegmentum:cognition-model-store/store", name = "artifact")]
pub struct ArtifactStub;

// ── Handler ────────────────────────────────────────────────────

/// Stub satisfier for `tegmentum:cognition-model-store/store`. All
/// methods return a WIT error — the native lane bench never
/// exercises these paths.
pub struct ModelStoreStub;

#[host_iface(sync)]
impl ModelStoreStub {
    #[method("register-manifest")]
    fn register_manifest(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _cbor: Vec<u8>,
    ) -> RuntimeResult<Result<(), StoreError>> {
        Ok(Err(StoreError::Internal(
            "wasi-nn-native-host: model-store is a linker stub — \
             register_manifest is unsupported (see model_store_stub.rs)"
                .into(),
        )))
    }

    fn resolve(
        &self,
        _ctx: &mut HostCallContext<'_>,
        model: ModelRef,
        _constraints: Constraints,
    ) -> RuntimeResult<Result<Resource<ArtifactStub>, StoreError>> {
        Ok(Err(StoreError::NotMaterialized(format!(
            "wasi-nn-native-host stub: model://{}/{}{} not resolvable — \
             wire a real cognition-store bridge to satisfy this call",
            model.namespace,
            model.name,
            model
                .revision
                .as_ref()
                .map(|r| format!("@{r}"))
                .unwrap_or_default(),
        ))))
    }

    fn pin(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _model: ModelRef,
    ) -> RuntimeResult<Result<(), StoreError>> {
        Ok(Err(StoreError::Internal(
            "wasi-nn-native-host: model-store stub — pin is unsupported".into(),
        )))
    }

    fn evict(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _model: ModelRef,
    ) -> RuntimeResult<Result<(), StoreError>> {
        Ok(Err(StoreError::Internal(
            "wasi-nn-native-host: model-store stub — evict is unsupported".into(),
        )))
    }

    #[method("[method]artifact.digest")]
    fn artifact_digest(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<ArtifactStub>,
    ) -> RuntimeResult<String> {
        // `resolve` never returns a live handle so this branch is
        // unreachable through the WIT.
        Err(wasmos_runtime_api::RuntimeError::msg(
            "wasi-nn-native-host: model-store stub — artifact.digest \
             called on a stub handle (impossible; resolve never returns Ok)",
        ))
    }

    #[method("[method]artifact.size")]
    fn artifact_size(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<ArtifactStub>,
    ) -> RuntimeResult<u64> {
        Err(wasmos_runtime_api::RuntimeError::msg(
            "wasi-nn-native-host: model-store stub — artifact.size on stub handle",
        ))
    }

    #[method("[method]artifact.read")]
    fn artifact_read(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<ArtifactStub>,
        _offset: u64,
        _length: u64,
    ) -> RuntimeResult<Result<Vec<u8>, StoreError>> {
        Ok(Err(StoreError::Internal(
            "wasi-nn-native-host: model-store stub — read on stub handle".into(),
        )))
    }

    #[method("[resource-drop]artifact")]
    fn artifact_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _resource: Resource<ArtifactStub>,
    ) -> RuntimeResult<()> {
        Ok(())
    }
}

/// Install the ADR-0029 stub handler on a raw wasmtime `Linker<S>`
/// via `wasmos_runtime_select::sync_bridge_resource::install_host_
/// call`. Preserves the pre-migration call shape from the caller's
/// perspective — `add_to_linker(linker, engine, component)` wires
/// the one interface the stub satisfies.
pub fn add_to_linker<T: Send + 'static>(
    engine: &Engine,
    linker: &mut Linker<T>,
    component: &Component,
) -> wasmtime::Result<()> {
    let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
        Arc::new(ModelStoreStub);
    wasmos_runtime_select::sync_bridge_resource::install_host_call::<T>(
        engine,
        linker,
        component,
        STORE_IFACE,
        handler,
    )
    .map(|_| ())
    .map_err(|e| wasmtime::Error::msg(format!("install model-store stub: {e}")))
}

/// Convenience helper for `#[host_iface(sync)]`-native consumers
/// that build their own `HostImports`.
pub fn install_on(imports: HostImports) -> HostImports {
    imports.register_sync(STORE_IFACE, ModelStoreStub)
}
