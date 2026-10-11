//! `tegmentum:cognition-model-store@0.1.0` — linker satisfier stub.
//!
//! Composed embed lanes (e.g. `wasi-nn-embed-smoke` composed with
//! `wasi-nn-ort-component` under the WIT tree at
//! `wit/deps/tegmentum-cognition-model-store/store.wit`) grew a
//! `tegmentum:cognition-model-store/store@0.1.0` import when the smoke
//! was rebuilt with model:// resolver support. The native lane bench
//! does not exercise model:// paths — the guest hands the ORT/LiteRT
//! runtime a preopened file path directly — but the import must still
//! resolve at linker time or `Linker::instantiate_pre` errors before
//! the runtime code ever gets a chance to run.
//!
//! This module registers a minimal error-returning satisfier so
//! `linker.instantiate_pre(component)` succeeds. Any actual call from
//! the guest into `resolve` / `register-manifest` / `pin` / `evict`
//! returns [`types::Error::NotMaterialized`] — the native bench never
//! triggers those paths, so a live call would indicate a lane
//! configuration bug the caller should see loudly.
//!
//! When a future embed lane needs REAL model:// resolution, promote
//! the free-function stubs to bridges against
//! [`cognition_store`] + [`cognition_manifest`] (both already path-
//! depped on this crate) — same seam design as the browser lane's
//! `web/src/adopt/xet-model-fetch.js`.

use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

wasmtime::component::bindgen!({
    path: "../../wit",
    interfaces: "
        import tegmentum:cognition-model-store/types@0.1.0;
        import tegmentum:cognition-model-store/store@0.1.0;
    ",
    with: {
        "tegmentum:cognition-model-store/store.artifact": crate::model_store_stub::ArtifactStub,
    },
    imports: { default: trappable },
});

pub use tegmentum::cognition_model_store::{store, types};

/// Backing carrier for a resolved `artifact` resource. The stub never
/// hands one of these out (every `resolve` call fails) so the struct
/// is inhabited only to satisfy `bindgen!`'s `with:` mapping — the
/// generated `HostArtifact` trait methods still need a concrete Rust
/// type to name.
pub struct ArtifactStub {
    _private: (),
}

/// Private marker plumbs `&mut ResourceTable` through `bindgen!`'s
/// [`HasData`] layer. Same shape as `cognition-openvino-adapter-host`.
struct ModelStoreStubData;

impl HasData for ModelStoreStubData {
    type Data<'a> = &'a mut ResourceTable;
}

/// Register the model-store stub satisfier onto `linker`.  `get`
/// returns the [`ResourceTable`] the caller's `HostState` holds
/// (shared with wasi:* + other primitives — resource types are
/// disjoint by `Resource<T>` witness so they coexist).
pub fn add_to_linker<T: 'static>(
    linker: &mut Linker<T>,
    get: fn(&mut T) -> &mut ResourceTable,
) -> wasmtime::Result<()> {
    types::add_to_linker::<T, ModelStoreStubData>(linker, get)?;
    store::add_to_linker::<T, ModelStoreStubData>(linker, get)?;
    Ok(())
}

// ── generated-trait impls ────────────────────────────────────────
//
// The generated `types::Host` trait has no methods (the interface
// only exports records + a variant), so an empty impl is enough.

impl types::Host for ResourceTable {}

impl store::Host for ResourceTable {
    fn register_manifest(
        &mut self,
        _cbor: Vec<u8>,
    ) -> wasmtime::Result<Result<(), types::Error>> {
        // A live call would mean a composed lane is actually
        // registering a manifest — the native bench never does.
        // Prefer a loud error over a silent success: the caller learns
        // immediately that model-store is a stub.
        Ok(Err(types::Error::Internal(
            "wasi-nn-native-host: model-store is a linker stub — \
             register_manifest is unsupported (see model_store_stub.rs)"
                .into(),
        )))
    }

    fn resolve(
        &mut self,
        model: types::ModelRef,
        _constraints: types::Constraints,
    ) -> wasmtime::Result<Result<Resource<ArtifactStub>, types::Error>> {
        // NotMaterialized is the WIT-blessed way to say "the store
        // does not have this artifact locally". Composed embed lanes
        // that fall through to disk on this error stay on the golden
        // path; lanes that HARD-REQUIRE model:// resolution surface
        // the error at their own call site.
        Ok(Err(types::Error::NotMaterialized(format!(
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
        &mut self,
        _model: types::ModelRef,
    ) -> wasmtime::Result<Result<(), types::Error>> {
        Ok(Err(types::Error::Internal(
            "wasi-nn-native-host: model-store stub — pin is unsupported".into(),
        )))
    }

    fn evict(
        &mut self,
        _model: types::ModelRef,
    ) -> wasmtime::Result<Result<(), types::Error>> {
        Ok(Err(types::Error::Internal(
            "wasi-nn-native-host: model-store stub — evict is unsupported".into(),
        )))
    }
}

impl store::HostArtifact for ResourceTable {
    fn digest(
        &mut self,
        _resource: Resource<ArtifactStub>,
    ) -> wasmtime::Result<String> {
        // `resolve` never returns a live handle so this branch is
        // unreachable through the WIT. Trapping communicates "should
        // not happen" instead of returning a fabricated digest a
        // caller might rely on.
        Err(wasmtime::Error::msg(
            "wasi-nn-native-host: model-store stub — artifact.digest \
             called on a stub handle (impossible; resolve never returns Ok)",
        ))
    }

    fn size(
        &mut self,
        _resource: Resource<ArtifactStub>,
    ) -> wasmtime::Result<u64> {
        Err(wasmtime::Error::msg(
            "wasi-nn-native-host: model-store stub — artifact.size on stub handle",
        ))
    }

    fn read(
        &mut self,
        _resource: Resource<ArtifactStub>,
        _offset: u64,
        _length: u64,
    ) -> wasmtime::Result<Result<Vec<u8>, types::Error>> {
        Ok(Err(types::Error::Internal(
            "wasi-nn-native-host: model-store stub — read on stub handle".into(),
        )))
    }

    fn drop(&mut self, resource: Resource<ArtifactStub>) -> wasmtime::Result<()> {
        // Safe drop — the resource table can hold a `ArtifactStub` if
        // a future non-stub path pushes one. Today `resolve` never
        // pushes so this branch is inert.
        let _ = ResourceTable::delete(self, resource)?;
        Ok(())
    }
}
