//! Native async host impl of the guest's `zerofs:component/object-store`
//! WIT import, backed by the `object_store` crate.
//!
//! Migrated 2026-09-28 from wasmtime's `#[async_trait]`-emitted `Host`
//! trait on `HostState<O>` (`&mut self` receiver) to the wasmos-bindgen
//! `Host` trait (`&self` + `HostCallContext` first arg). Per-call state
//! (`store: Arc<dyn ObjectStore>`, `observer: Arc<O>`) lives in
//! `ExecutionContext.consumer_state::<HostState<O>>()` and is snapshotted
//! into Arc clones at entry so batch ops can `join_all` across await
//! points without an outstanding borrow.

use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt;
use object_store::path::Path as OsPath;
use object_store::{CopyMode, CopyOptions, GetOptions, GetRange, ObjectStore, PutPayload};
use wasmos_runtime_api::{HostCallContext, RuntimeError, RuntimeResult};

use crate::bindings::{GetRangeReq, ObjectMeta, PutMode, PutReq, PutResult, StoreError};
use crate::bindings::zerofs::component::object_store::Host;
use crate::state::HostState;
use crate::stats::{ObjectStoreObserver, OpKind};

/// Object-store provider bound to a specific observer type `O`.
/// Registered via `object_store::add_to_host_imports(HostImports, Arc<Self>)`
/// on the wasmos side.
pub struct ObjectStoreProvider<O: ObjectStoreObserver> {
    _marker: std::marker::PhantomData<fn() -> O>,
}

impl<O: ObjectStoreObserver> ObjectStoreProvider<O> {
    pub fn new() -> Self {
        Self { _marker: std::marker::PhantomData }
    }
}

impl<O: ObjectStoreObserver> Default for ObjectStoreProvider<O> {
    fn default() -> Self {
        Self::new()
    }
}

/// Map an `object_store::Error` into the WIT `StoreError` variant the guest
/// sees. Kinds without a direct WIT variant collapse into `Other(msg)`.
pub(crate) fn oe(e: object_store::Error) -> StoreError {
    match e {
        object_store::Error::NotFound { path, .. } => StoreError::NotFound(path),
        object_store::Error::AlreadyExists { path, .. } => StoreError::AlreadyExists(path),
        object_store::Error::Precondition { path, .. } => StoreError::PreconditionFailed(path),
        object_store::Error::NotModified { path, .. } => StoreError::NotModified(path),
        other => StoreError::Other(other.to_string()),
    }
}

pub(crate) fn to_meta(m: object_store::ObjectMeta) -> ObjectMeta {
    ObjectMeta {
        location: m.location.to_string(),
        size: m.size,
        last_modified_ns: m.last_modified.timestamp_nanos_opt().unwrap_or(0),
        e_tag: m.e_tag,
        version: m.version,
    }
}

fn wit_put_mode_to_native(mode: PutMode) -> object_store::PutMode {
    use object_store::{PutMode as OsMode, UpdateVersion};
    match mode {
        PutMode::Overwrite => OsMode::Overwrite,
        PutMode::Create => OsMode::Create,
        PutMode::Update(p) => OsMode::Update(UpdateVersion {
            e_tag: p.e_tag,
            version: p.version,
        }),
    }
}

fn snapshot<O: ObjectStoreObserver + 'static>(
    ctx: &mut HostCallContext<'_>,
) -> RuntimeResult<(Arc<dyn ObjectStore>, Arc<O>)> {
    let st = ctx
        .consumer_state::<HostState<O>>()
        .ok_or_else(|| RuntimeError::msg("object-store: consumer_state missing HostState<O>"))?;
    Ok((st.store.clone(), st.observer.clone()))
}

// ---- Per-op helpers, observer-instrumented ---------------------------------
//
// Each helper owns its inputs so it can be spawned into `join_all` for the
// batch endpoints.

async fn do_get<O: ObjectStoreObserver>(
    store: Arc<dyn ObjectStore>,
    obs: Arc<O>,
    path: String,
) -> Result<Vec<u8>, StoreError> {
    obs.enter(OpKind::Get);
    let t = Instant::now();
    let res = async {
        let r = store
            .get_opts(&OsPath::from(path), GetOptions::default())
            .await
            .map_err(oe)?;
        Ok(r.bytes().await.map_err(oe)?.to_vec())
    }
    .await;
    let bytes_get = res.as_ref().map(|v: &Vec<u8>| v.len() as u64).unwrap_or(0);
    obs.leave(OpKind::Get, t.elapsed().as_nanos() as u64, bytes_get, 0);
    res
}

async fn do_get_range<O: ObjectStoreObserver>(
    store: Arc<dyn ObjectStore>,
    obs: Arc<O>,
    path: String,
    offset: u64,
    length: u64,
) -> Result<Vec<u8>, StoreError> {
    obs.enter(OpKind::GetRange);
    let t = Instant::now();
    let opts = GetOptions {
        range: Some(GetRange::Bounded(offset..offset + length)),
        ..Default::default()
    };
    let res = async {
        let r = store.get_opts(&OsPath::from(path), opts).await.map_err(oe)?;
        Ok(r.bytes().await.map_err(oe)?.to_vec())
    }
    .await;
    let bytes_get = res.as_ref().map(|v: &Vec<u8>| v.len() as u64).unwrap_or(0);
    obs.leave(OpKind::GetRange, t.elapsed().as_nanos() as u64, bytes_get, 0);
    res
}

async fn do_head<O: ObjectStoreObserver>(
    store: Arc<dyn ObjectStore>,
    obs: Arc<O>,
    path: String,
) -> Result<ObjectMeta, StoreError> {
    obs.enter(OpKind::Head);
    let t = Instant::now();
    let opts = GetOptions { head: true, ..Default::default() };
    let res = async {
        let r = store.get_opts(&OsPath::from(path), opts).await.map_err(oe)?;
        Ok(to_meta(r.meta))
    }
    .await;
    obs.leave(OpKind::Head, t.elapsed().as_nanos() as u64, 0, 0);
    res
}

async fn do_put<O: ObjectStoreObserver>(
    store: Arc<dyn ObjectStore>,
    obs: Arc<O>,
    path: String,
    data: Vec<u8>,
    mode: PutMode,
) -> Result<PutResult, StoreError> {
    use object_store::PutOptions;
    let opts = PutOptions {
        mode: wit_put_mode_to_native(mode),
        ..Default::default()
    };
    let bytes_put = data.len() as u64;
    obs.enter(OpKind::Put);
    let t = Instant::now();
    let res = async {
        let r = store
            .put_opts(&OsPath::from(path), PutPayload::from(data), opts)
            .await
            .map_err(oe)?;
        Ok(PutResult {
            e_tag: r.e_tag,
            version: r.version,
        })
    }
    .await;
    obs.leave(OpKind::Put, t.elapsed().as_nanos() as u64, 0, bytes_put);
    res
}

async fn do_delete<O: ObjectStoreObserver>(
    store: Arc<dyn ObjectStore>,
    obs: Arc<O>,
    path: String,
) -> Result<(), StoreError> {
    obs.enter(OpKind::Delete);
    let t = Instant::now();
    let p = OsPath::from(path);
    let res = async {
        let mut s = store.delete_stream(futures::stream::once(async move { Ok(p) }).boxed());
        match s.next().await {
            None | Some(Ok(_)) | Some(Err(object_store::Error::NotFound { .. })) => Ok(()),
            Some(Err(e)) => Err(oe(e)),
        }
    }
    .await;
    obs.leave(OpKind::Delete, t.elapsed().as_nanos() as u64, 0, 0);
    res
}

#[wasmos_runtime_api::async_trait]
impl<O: ObjectStoreObserver + 'static> Host for ObjectStoreProvider<O> {
    async fn get(
        &self,
        ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<Vec<u8>, StoreError>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        Ok(do_get(store, obs, path).await)
    }

    async fn get_range(
        &self,
        ctx: &mut HostCallContext<'_>,
        path: String,
        offset: u64,
        length: u64,
    ) -> RuntimeResult<Result<Vec<u8>, StoreError>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        Ok(do_get_range(store, obs, path, offset, length).await)
    }

    async fn head(
        &self,
        ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<ObjectMeta, StoreError>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        Ok(do_head(store, obs, path).await)
    }

    async fn put(
        &self,
        ctx: &mut HostCallContext<'_>,
        path: String,
        data: Vec<u8>,
        mode: PutMode,
    ) -> RuntimeResult<Result<PutResult, StoreError>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        Ok(do_put(store, obs, path, data, mode).await)
    }

    async fn delete(
        &self,
        ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<(), StoreError>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        Ok(do_delete(store, obs, path).await)
    }

    async fn list_objects(
        &self,
        ctx: &mut HostCallContext<'_>,
        prefix: Option<String>,
    ) -> RuntimeResult<Result<Vec<ObjectMeta>, StoreError>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        obs.enter(OpKind::List);
        let t = Instant::now();
        let prefix = prefix.map(OsPath::from);
        let res = async {
            let mut stream = store.list(prefix.as_ref());
            let mut out = Vec::new();
            while let Some(m) = stream.next().await {
                out.push(to_meta(m.map_err(oe)?));
            }
            Ok(out)
        }
        .await;
        obs.leave(OpKind::List, t.elapsed().as_nanos() as u64, 0, 0);
        Ok(res)
    }

    async fn copy(
        &self,
        ctx: &mut HostCallContext<'_>,
        source: String,
        dest: String,
    ) -> RuntimeResult<Result<(), StoreError>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        obs.enter(OpKind::Copy);
        let t = Instant::now();
        let res = store
            .copy_opts(
                &OsPath::from(source),
                &OsPath::from(dest),
                CopyOptions::default(),
            )
            .await
            .map_err(oe);
        obs.leave(OpKind::Copy, t.elapsed().as_nanos() as u64, 0, 0);
        Ok(res)
    }

    async fn copy_if_not_exists(
        &self,
        ctx: &mut HostCallContext<'_>,
        source: String,
        dest: String,
    ) -> RuntimeResult<Result<(), StoreError>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        obs.enter(OpKind::Copy);
        let t = Instant::now();
        let opts = CopyOptions {
            mode: CopyMode::Create,
            ..Default::default()
        };
        let res = store
            .copy_opts(&OsPath::from(source), &OsPath::from(dest), opts)
            .await
            .map_err(oe);
        obs.leave(OpKind::Copy, t.elapsed().as_nanos() as u64, 0, 0);
        Ok(res)
    }

    async fn get_many(
        &self,
        ctx: &mut HostCallContext<'_>,
        paths: Vec<String>,
    ) -> RuntimeResult<Vec<Result<Vec<u8>, StoreError>>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        obs.batch_call(OpKind::Get, paths.len());
        let futs = paths
            .into_iter()
            .map(|p| do_get(store.clone(), obs.clone(), p));
        Ok(futures::future::join_all(futs).await)
    }

    async fn get_range_many(
        &self,
        ctx: &mut HostCallContext<'_>,
        reqs: Vec<GetRangeReq>,
    ) -> RuntimeResult<Vec<Result<Vec<u8>, StoreError>>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        obs.batch_call(OpKind::GetRange, reqs.len());
        let futs = reqs.into_iter().map(|r| {
            do_get_range(store.clone(), obs.clone(), r.path, r.offset, r.length)
        });
        Ok(futures::future::join_all(futs).await)
    }

    async fn head_many(
        &self,
        ctx: &mut HostCallContext<'_>,
        paths: Vec<String>,
    ) -> RuntimeResult<Vec<Result<ObjectMeta, StoreError>>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        obs.batch_call(OpKind::Head, paths.len());
        let futs = paths
            .into_iter()
            .map(|p| do_head(store.clone(), obs.clone(), p));
        Ok(futures::future::join_all(futs).await)
    }

    async fn put_many(
        &self,
        ctx: &mut HostCallContext<'_>,
        reqs: Vec<PutReq>,
    ) -> RuntimeResult<Vec<Result<PutResult, StoreError>>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        obs.batch_call(OpKind::Put, reqs.len());
        let futs = reqs
            .into_iter()
            .map(|r| do_put(store.clone(), obs.clone(), r.path, r.data, r.mode));
        Ok(futures::future::join_all(futs).await)
    }

    async fn delete_many(
        &self,
        ctx: &mut HostCallContext<'_>,
        paths: Vec<String>,
    ) -> RuntimeResult<Vec<Result<(), StoreError>>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        obs.batch_call(OpKind::Delete, paths.len());
        let futs = paths
            .into_iter()
            .map(|p| do_delete(store.clone(), obs.clone(), p));
        Ok(futures::future::join_all(futs).await)
    }

    async fn list_many(
        &self,
        ctx: &mut HostCallContext<'_>,
        prefixes: Vec<Option<String>>,
    ) -> RuntimeResult<Vec<Result<Vec<ObjectMeta>, StoreError>>> {
        let (store, obs) = snapshot::<O>(ctx)?;
        obs.batch_call(OpKind::List, prefixes.len());
        let futs = prefixes.into_iter().map(|p| {
            let store = store.clone();
            let obs = obs.clone();
            async move {
                obs.enter(OpKind::List);
                let t = Instant::now();
                let prefix = p.map(OsPath::from);
                let res = async {
                    let mut stream = store.list(prefix.as_ref());
                    let mut out = Vec::new();
                    while let Some(m) = stream.next().await {
                        out.push(to_meta(m.map_err(oe)?));
                    }
                    Ok(out)
                }
                .await;
                obs.leave(OpKind::List, t.elapsed().as_nanos() as u64, 0, 0);
                res
            }
        });
        Ok(futures::future::join_all(futs).await)
    }
}
