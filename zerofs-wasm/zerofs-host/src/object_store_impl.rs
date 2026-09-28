//! The async `ObjectStoreHost` impl for `HostState<O>`, backed by the native
//! `object_store` crate. Under wasmtime's `async_support`, the guest fiber
//! suspends here while these futures await real (possibly network) I/O.
//!
//! Consolidated from three identical copies in the pre-refactor host binaries.
//! The observer trait lets `bench` plug in per-call instrumentation without a
//! duplicate impl -- for the default (`NoopObserver`), every `enter`/`leave`
//! call inlines to nothing.
//!
//! Batch ops (`*-many`) fan out to `futures::future::join_all` and call
//! `enter`/`leave` per sub-request, so a batch of N properly reports
//! `max-in-flight = N` in `AtomicStatsObserver` instead of the serialized 1
//! every single-op call is forced into by the single-fiber guest.

use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt;
use object_store::path::Path as OsPath;
use object_store::{CopyMode, CopyOptions, GetOptions, GetRange, ObjectStore, PutPayload};

use crate::bindings::zerofs::component::object_store::{
    GetRangeReq, Host as ObjectStoreHost, ObjectMeta, PutMode, PutReq, PutResult, StoreError,
};
use crate::state::HostState;
use crate::stats::{ObjectStoreObserver, OpKind};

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

// ---- Per-op helpers, observer-instrumented ---------------------------------
//
// Each helper owns its inputs so it can be spawned into `join_all` for the
// batch endpoints. Both the single-op WIT methods and the `*-many` methods
// delegate here, keeping observer bookkeeping in one place.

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
        let r = store
            .get_opts(&OsPath::from(path), opts)
            .await
            .map_err(oe)?;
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
    let opts = GetOptions {
        head: true,
        ..Default::default()
    };
    let res = async {
        let r = store
            .get_opts(&OsPath::from(path), opts)
            .await
            .map_err(oe)?;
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
    // `delete` (single) is a non-dyn-safe extension method; use the
    // object-safe `delete_stream` with one path and drain it.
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

// ---- ObjectStoreHost impl --------------------------------------------------

impl<O: ObjectStoreObserver> ObjectStoreHost for HostState<O> {
    async fn get(&mut self, path: String) -> Result<Vec<u8>, StoreError> {
        do_get(self.store.clone(), self.observer.clone(), path).await
    }

    async fn get_range(
        &mut self,
        path: String,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, StoreError> {
        do_get_range(self.store.clone(), self.observer.clone(), path, offset, length).await
    }

    async fn head(&mut self, path: String) -> Result<ObjectMeta, StoreError> {
        do_head(self.store.clone(), self.observer.clone(), path).await
    }

    async fn put(
        &mut self,
        path: String,
        data: Vec<u8>,
        mode: PutMode,
    ) -> Result<PutResult, StoreError> {
        do_put(self.store.clone(), self.observer.clone(), path, data, mode).await
    }

    async fn delete(&mut self, path: String) -> Result<(), StoreError> {
        do_delete(self.store.clone(), self.observer.clone(), path).await
    }

    async fn list_objects(
        &mut self,
        prefix: Option<String>,
    ) -> Result<Vec<ObjectMeta>, StoreError> {
        self.observer.enter(OpKind::List);
        let t = Instant::now();
        let store = self.store.clone();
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
        self.observer
            .leave(OpKind::List, t.elapsed().as_nanos() as u64, 0, 0);
        res
    }

    async fn copy(&mut self, source: String, dest: String) -> Result<(), StoreError> {
        self.observer.enter(OpKind::Copy);
        let t = Instant::now();
        let store = self.store.clone();
        let res = store
            .copy_opts(
                &OsPath::from(source),
                &OsPath::from(dest),
                CopyOptions::default(),
            )
            .await
            .map_err(oe);
        self.observer
            .leave(OpKind::Copy, t.elapsed().as_nanos() as u64, 0, 0);
        res
    }

    async fn copy_if_not_exists(&mut self, source: String, dest: String) -> Result<(), StoreError> {
        self.observer.enter(OpKind::Copy);
        let t = Instant::now();
        let store = self.store.clone();
        let opts = CopyOptions {
            mode: CopyMode::Create,
            ..Default::default()
        };
        let res = store
            .copy_opts(&OsPath::from(source), &OsPath::from(dest), opts)
            .await
            .map_err(oe);
        self.observer
            .leave(OpKind::Copy, t.elapsed().as_nanos() as u64, 0, 0);
        res
    }

    // ---- Batch endpoints --------------------------------------------------
    //
    // Each fan out to `join_all` so the underlying `object_store` futures run
    // concurrently on the host runtime. From the guest's perspective the whole
    // batch is one WIT call (one fiber suspension); from the host's, the
    // observer sees N `enter/leave` pairs and reports honest max-in-flight.

    async fn get_many(
        &mut self,
        paths: Vec<String>,
    ) -> Vec<Result<Vec<u8>, StoreError>> {
        self.observer.batch_call(OpKind::Get, paths.len());
        let store = self.store.clone();
        let obs = self.observer.clone();
        let futs = paths
            .into_iter()
            .map(|p| do_get(store.clone(), obs.clone(), p));
        futures::future::join_all(futs).await
    }

    async fn get_range_many(
        &mut self,
        reqs: Vec<GetRangeReq>,
    ) -> Vec<Result<Vec<u8>, StoreError>> {
        self.observer.batch_call(OpKind::GetRange, reqs.len());
        let store = self.store.clone();
        let obs = self.observer.clone();
        let futs = reqs.into_iter().map(|r| {
            do_get_range(store.clone(), obs.clone(), r.path, r.offset, r.length)
        });
        futures::future::join_all(futs).await
    }

    async fn head_many(
        &mut self,
        paths: Vec<String>,
    ) -> Vec<Result<ObjectMeta, StoreError>> {
        self.observer.batch_call(OpKind::Head, paths.len());
        let store = self.store.clone();
        let obs = self.observer.clone();
        let futs = paths
            .into_iter()
            .map(|p| do_head(store.clone(), obs.clone(), p));
        futures::future::join_all(futs).await
    }

    async fn put_many(
        &mut self,
        reqs: Vec<PutReq>,
    ) -> Vec<Result<PutResult, StoreError>> {
        self.observer.batch_call(OpKind::Put, reqs.len());
        let store = self.store.clone();
        let obs = self.observer.clone();
        let futs = reqs
            .into_iter()
            .map(|r| do_put(store.clone(), obs.clone(), r.path, r.data, r.mode));
        futures::future::join_all(futs).await
    }

    async fn delete_many(&mut self, paths: Vec<String>) -> Vec<Result<(), StoreError>> {
        self.observer.batch_call(OpKind::Delete, paths.len());
        let store = self.store.clone();
        let obs = self.observer.clone();
        let futs = paths
            .into_iter()
            .map(|p| do_delete(store.clone(), obs.clone(), p));
        futures::future::join_all(futs).await
    }

    async fn list_many(
        &mut self,
        prefixes: Vec<Option<String>>,
    ) -> Vec<Result<Vec<ObjectMeta>, StoreError>> {
        self.observer.batch_call(OpKind::List, prefixes.len());
        let store = self.store.clone();
        let obs = self.observer.clone();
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
        futures::future::join_all(futs).await
    }
}
