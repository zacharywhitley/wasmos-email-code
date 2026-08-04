//! `WriteTrappingObjectStore` -- a newtype wrapper that trap-errors every
//! mutating `ObjectStore` method with `Error::NotSupported`, while
//! transparently forwarding every read (get / head / list). Backs the
//! `ReadOnlyObjectStore` [`Backend`](super::Backend) variant.
//!
//! The write-trap is enforced at the ObjectStore trait boundary, one layer
//! below where the guest sits, so ANY caller that only holds an
//! `Arc<dyn ObjectStore>` inherits the read-only guarantee for free.
//!
//! [`Backend`]: super::Backend

use std::sync::Arc;

use async_trait::async_trait;
use futures::stream::{BoxStream, StreamExt};
use object_store::path::Path;
use object_store::{
    CopyOptions, Error as OsError, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta,
    ObjectStore, PutMultipartOptions, PutOptions, PutPayload, PutResult, RenameOptions,
};

/// Marker error type for tests / diagnostics -- callers usually just observe
/// `object_store::Error::NotSupported` at the trait boundary.
#[derive(Debug)]
pub struct ReadOnlyError {
    pub op: &'static str,
}

impl std::fmt::Display for ReadOnlyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "write to read-only backend rejected: {}", self.op)
    }
}

impl std::error::Error for ReadOnlyError {}

/// Adapter: wraps an underlying `ObjectStore` and rejects every write op with
/// `object_store::Error::NotSupported`. Read ops pass straight through.
///
/// Intended for read-only backends where the source of truth lives elsewhere
/// (a public S3 bucket, a versioned artifact prefix, a snapshot). Attempted
/// writes surface as an error to the caller rather than silently succeeding
/// -- important given that the ObjectStore trait does not itself expose a
/// "read-only" mode.
#[derive(Debug)]
pub struct WriteTrappingObjectStore {
    inner: Arc<dyn ObjectStore>,
}

impl WriteTrappingObjectStore {
    pub fn new(inner: Arc<dyn ObjectStore>) -> Self {
        Self { inner }
    }

    /// The underlying store; useful for tests that want to prove a write
    /// never reached the inner backend.
    pub fn inner(&self) -> &Arc<dyn ObjectStore> {
        &self.inner
    }

    fn deny(op: &'static str) -> OsError {
        OsError::NotSupported {
            source: Box::new(ReadOnlyError { op }),
        }
    }
}

impl std::fmt::Display for WriteTrappingObjectStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WriteTrappingObjectStore({})", self.inner)
    }
}

#[async_trait]
impl ObjectStore for WriteTrappingObjectStore {
    // ---- Writes: trap ------------------------------------------------------

    async fn put_opts(
        &self,
        _location: &Path,
        _payload: PutPayload,
        _opts: PutOptions,
    ) -> Result<PutResult, OsError> {
        Err(Self::deny("put"))
    }

    async fn put_multipart_opts(
        &self,
        _location: &Path,
        _opts: PutMultipartOptions,
    ) -> Result<Box<dyn MultipartUpload>, OsError> {
        Err(Self::deny("put_multipart"))
    }

    async fn copy_opts(
        &self,
        _from: &Path,
        _to: &Path,
        _options: CopyOptions,
    ) -> Result<(), OsError> {
        Err(Self::deny("copy"))
    }

    async fn rename_opts(
        &self,
        _from: &Path,
        _to: &Path,
        _options: RenameOptions,
    ) -> Result<(), OsError> {
        Err(Self::deny("rename"))
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, Result<Path, OsError>>,
    ) -> BoxStream<'static, Result<Path, OsError>> {
        // Map each incoming path to a deny error; no work is dispatched.
        locations.map(|_| Err(Self::deny("delete"))).boxed()
    }

    // ---- Reads: pass through ----------------------------------------------

    async fn get_opts(
        &self,
        location: &Path,
        options: GetOptions,
    ) -> Result<GetResult, OsError> {
        self.inner.get_opts(location, options).await
    }

    async fn list_with_delimiter(&self, prefix: Option<&Path>) -> Result<ListResult, OsError> {
        self.inner.list_with_delimiter(prefix).await
    }

    fn list(
        &self,
        prefix: Option<&Path>,
    ) -> BoxStream<'static, Result<ObjectMeta, OsError>> {
        self.inner.list(prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object_store::memory::InMemory;
    use object_store::ObjectStoreExt;

    fn ro() -> WriteTrappingObjectStore {
        let inner: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        WriteTrappingObjectStore::new(inner)
    }

    async fn ro_with_seed() -> WriteTrappingObjectStore {
        let inner: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        inner
            .put(&Path::from("a"), PutPayload::from_static(b"hello"))
            .await
            .expect("seed put on unwrapped inner");
        WriteTrappingObjectStore::new(inner)
    }

    fn is_denied(e: &OsError) -> bool {
        matches!(e, OsError::NotSupported { .. })
    }

    #[tokio::test]
    async fn put_is_denied() {
        let s = ro();
        let e = s
            .put(&Path::from("a"), PutPayload::from_static(b"x"))
            .await
            .expect_err("put must trap");
        assert!(is_denied(&e), "expected NotSupported, got {e:?}");
    }

    #[tokio::test]
    async fn delete_is_denied() {
        let s = ro();
        let e = s
            .delete(&Path::from("a"))
            .await
            .expect_err("delete must trap");
        assert!(is_denied(&e), "expected NotSupported, got {e:?}");
    }

    #[tokio::test]
    async fn copy_is_denied() {
        let s = ro();
        let e = s
            .copy(&Path::from("a"), &Path::from("b"))
            .await
            .expect_err("copy must trap");
        assert!(is_denied(&e), "expected NotSupported, got {e:?}");
    }

    #[tokio::test]
    async fn rename_is_denied() {
        let s = ro();
        let e = s
            .rename(&Path::from("a"), &Path::from("b"))
            .await
            .expect_err("rename must trap");
        assert!(is_denied(&e), "expected NotSupported, got {e:?}");
    }

    #[tokio::test]
    async fn get_passes_through() {
        let s = ro_with_seed().await;
        let got = s.get(&Path::from("a")).await.expect("get should pass through");
        let bytes = got.bytes().await.expect("collect bytes");
        assert_eq!(&bytes[..], b"hello");
    }

    #[tokio::test]
    async fn list_passes_through() {
        let s = ro_with_seed().await;
        let mut metas: Vec<ObjectMeta> = s
            .list(None)
            .filter_map(|r| async move { r.ok() })
            .collect()
            .await;
        assert_eq!(metas.len(), 1);
        let m = metas.pop().unwrap();
        assert_eq!(m.location.as_ref(), "a");
    }

    #[tokio::test]
    async fn delete_stream_maps_each_to_deny() {
        let s = ro();
        use futures::stream;
        let inputs = stream::iter(vec![Ok(Path::from("a")), Ok(Path::from("b"))]).boxed();
        let out: Vec<_> = s.delete_stream(inputs).collect().await;
        assert_eq!(out.len(), 2);
        assert!(out
            .iter()
            .all(|r| matches!(r, Err(OsError::NotSupported { .. }))));
    }
}
