//! `HostObjectStore` — an `object_store::ObjectStore` implementation backed by
//! the component's `object-store` WIT import. ZeroFS and slatedb are handed one
//! of these; every read/write becomes a synchronous host call. The host (or,
//! later, an s3-wasm adapter) does the actual storage.
//!
//! The imported functions are synchronous from the guest's perspective (the host
//! performs the I/O and returns), so the async `ObjectStore` methods simply call
//! them inline and wrap the result.

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::stream::{self, BoxStream};
use futures::StreamExt;
use object_store::path::Path;
use object_store::{
    Attributes, CopyOptions, GetOptions, GetRange, GetResult, GetResultPayload, ListResult,
    MultipartUpload, ObjectMeta, ObjectStore, PutMode, PutMultipartOptions, PutOptions, PutPayload,
    PutResult, UploadPart,
};
use std::fmt::{self, Debug, Formatter};
use std::ops::Range;

use crate::bindings::zerofs::component::object_store as imp;

use slatedb::batch_reader::{BatchGetRangeReq, BatchObjectStore};

#[derive(Debug)]
pub struct HostObjectStore;

impl HostObjectStore {
    pub fn new() -> Self {
        Self
    }
}

impl fmt::Display for HostObjectStore {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "HostObjectStore")
    }
}

/// Map a WIT `store-error` to an `object_store::Error` for a known path.
fn map_err(path: &str, e: imp::StoreError) -> object_store::Error {
    let path = || Path::from(path.to_string());
    match e {
        imp::StoreError::NotFound(msg) => object_store::Error::NotFound {
            path: path().to_string(),
            source: msg.into(),
        },
        imp::StoreError::AlreadyExists(msg) => object_store::Error::AlreadyExists {
            path: path().to_string(),
            source: msg.into(),
        },
        imp::StoreError::PreconditionFailed(msg) => object_store::Error::Precondition {
            path: path().to_string(),
            source: msg.into(),
        },
        imp::StoreError::NotModified(msg) => object_store::Error::NotModified {
            path: path().to_string(),
            source: msg.into(),
        },
        imp::StoreError::NotImplemented(msg) => object_store::Error::Generic {
            store: "HostObjectStore",
            source: format!("not implemented: {msg}").into(),
        },
        imp::StoreError::Other(msg) => object_store::Error::Generic {
            store: "HostObjectStore",
            source: msg.into(),
        },
    }
}

/// Convert a WIT `object-meta` to `object_store::ObjectMeta`.
fn to_object_meta(m: imp::ObjectMeta) -> ObjectMeta {
    ObjectMeta {
        location: Path::from(m.location),
        last_modified: nanos_to_datetime(m.last_modified_ns),
        size: m.size,
        e_tag: m.e_tag,
        version: m.version,
    }
}

fn nanos_to_datetime(ns: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_nanos(ns)
}

/// Flatten an `object_store::PutPayload` into a contiguous byte vec for the WIT
/// import (which takes `list<u8>`).
fn payload_bytes(payload: &PutPayload) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.content_length());
    for chunk in payload.iter() {
        out.extend_from_slice(chunk.as_ref());
    }
    out
}

fn to_wit_put_mode(mode: &PutMode) -> imp::PutMode {
    match mode {
        PutMode::Overwrite => imp::PutMode::Overwrite,
        PutMode::Create => imp::PutMode::Create,
        PutMode::Update(v) => imp::PutMode::Update(imp::Precondition {
            e_tag: v.e_tag.clone(),
            version: v.version.clone(),
        }),
    }
}

/// Build a `GetResult` that yields `bytes` for the range `[start, start+len)`.
/// The total object size lives in `meta.size`.
fn get_result(bytes: Bytes, start: u64, meta: ObjectMeta) -> GetResult {
    let end = start + bytes.len() as u64;
    GetResult {
        payload: GetResultPayload::Stream(stream::once(async move { Ok(bytes) }).boxed()),
        meta,
        range: start..end,
        attributes: Attributes::default(),
        extensions: Default::default(),
    }
}

#[async_trait]
impl ObjectStore for HostObjectStore {
    async fn get_opts(
        &self,
        location: &Path,
        options: GetOptions,
    ) -> object_store::Result<GetResult> {
        let path = location.as_ref();

        // HEAD: metadata only, empty body.
        if options.head {
            let m = imp::head(path).map_err(|e| map_err(path, e))?;
            let meta = to_object_meta(m);
            return Ok(get_result(Bytes::new(), 0, meta));
        }

        match options.range {
            None => {
                let data = imp::get(path).map_err(|e| map_err(path, e))?;
                let size = data.len() as u64;
                let meta = synth_meta(location, size);
                Ok(get_result(Bytes::from(data), 0, meta))
            }
            // A Bounded range is fully specified by the caller (start..end): the
            // host's native object_store serves it directly (clamping to the true
            // size on its side), and the hot read paths that use Bounded ranges
            // (slatedb SST block reads, ZeroFS segment `read_run`) consume only
            // the returned BYTES -- never `meta.size`/`e_tag`/`version`. So skip
            // the size-resolving HEAD: it doubles round-trips on the read path for
            // metadata nobody reads. Meta is synthesized best-effort from the
            // range end. Offset/Suffix DO need the object size, so they keep the
            // HEAD (they are not on the hot per-read path).
            Some(GetRange::Bounded(Range { start, end })) => {
                let len = end.saturating_sub(start);
                let data = imp::get_range(path, start, len).map_err(|e| map_err(path, e))?;
                // The object is at least `start + data.len()` bytes; use that as a
                // best-effort size for the synthesized meta.
                let meta = synth_meta(location, start + data.len() as u64);
                Ok(get_result(Bytes::from(data), start, meta))
            }
            Some(range @ (GetRange::Offset(_) | GetRange::Suffix(_))) => {
                // These are relative to the object end, so the true size is needed.
                let head = imp::head(path).map_err(|e| map_err(path, e))?;
                let size = head.size;
                let (start, len) = match range {
                    GetRange::Offset(o) => (o, size.saturating_sub(o)),
                    GetRange::Suffix(n) => (size.saturating_sub(n), n.min(size)),
                    GetRange::Bounded(_) => unreachable!("handled above"),
                };
                let data = imp::get_range(path, start, len).map_err(|e| map_err(path, e))?;
                Ok(get_result(Bytes::from(data), start, to_object_meta(head)))
            }
        }
    }

    async fn put_opts(
        &self,
        location: &Path,
        payload: PutPayload,
        opts: PutOptions,
    ) -> object_store::Result<PutResult> {
        let path = location.as_ref();
        let data = payload_bytes(&payload);
        let r =
            imp::put(path, &data, &to_wit_put_mode(&opts.mode)).map_err(|e| map_err(path, e))?;
        Ok(PutResult {
            e_tag: r.e_tag,
            version: r.version,
            extensions: Default::default(),
        })
    }

    async fn put_multipart_opts(
        &self,
        location: &Path,
        _opts: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        // Buffer parts in the guest and flush with a single put on completion.
        Ok(Box::new(HostMultipart {
            path: location.as_ref().to_string(),
            buf: Vec::new(),
        }))
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, object_store::Result<Path>>,
    ) -> BoxStream<'static, object_store::Result<Path>> {
        locations
            .map(|res| {
                let path = res?;
                imp::delete(path.as_ref()).map_err(|e| map_err(path.as_ref(), e))?;
                Ok(path)
            })
            .boxed()
    }

    fn list(&self, prefix: Option<&Path>) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        let prefix = prefix.map(|p| p.as_ref().to_string());
        match imp::list_objects(prefix.as_deref()) {
            Ok(metas) => {
                let items: Vec<_> = metas.into_iter().map(|m| Ok(to_object_meta(m))).collect();
                stream::iter(items).boxed()
            }
            Err(e) => {
                let err = map_err(prefix.as_deref().unwrap_or(""), e);
                stream::once(async move { Err(err) }).boxed()
            }
        }
    }

    async fn list_with_delimiter(&self, prefix: Option<&Path>) -> object_store::Result<ListResult> {
        let prefix_str = prefix.map(|p| p.as_ref().to_string());
        let metas = imp::list_objects(prefix_str.as_deref())
            .map_err(|e| map_err(prefix_str.as_deref().unwrap_or(""), e))?;
        Ok(ListResult {
            common_prefixes: Vec::new(),
            objects: metas.into_iter().map(to_object_meta).collect(),
            extensions: Default::default(),
        })
    }

    async fn copy_opts(
        &self,
        from: &Path,
        to: &Path,
        _options: CopyOptions,
    ) -> object_store::Result<()> {
        imp::copy(from.as_ref(), to.as_ref()).map_err(|e| map_err(from.as_ref(), e))
    }
}

/// Synthesize metadata for a full-object GET, whose only known field is size.
fn synth_meta(location: &Path, size: u64) -> ObjectMeta {
    ObjectMeta {
        location: location.clone(),
        last_modified: DateTime::<Utc>::from_timestamp_nanos(0),
        size,
        e_tag: None,
        version: None,
    }
}

// slatedb's cold-block-read hot path calls this when registered on the
// DbBuilder. One WIT round-trip covers N ranges of the SAME object -- the host
// runs the underlying object-store futures concurrently on its runtime, so the
// single-fiber guest sees one suspension instead of N.
//
// The other batch WIT ops (get-many, head-many, put-many, delete-many) are
// present in the interface but have no consumer today; they will grow inherent
// wrappers here once a specific hot site wants them.
#[async_trait]
impl BatchObjectStore for HostObjectStore {
    async fn get_ranges(
        &self,
        reqs: &[BatchGetRangeReq],
    ) -> Vec<object_store::Result<Bytes>> {
        let wit_reqs: Vec<imp::GetRangeReq> = reqs
            .iter()
            .map(|r| imp::GetRangeReq {
                path: r.path.as_ref().to_string(),
                offset: r.range.start,
                length: r.range.end.saturating_sub(r.range.start),
            })
            .collect();
        imp::get_range_many(&wit_reqs)
            .into_iter()
            .zip(reqs.iter())
            .map(|(res, req)| res.map(Bytes::from).map_err(|e| map_err(req.path.as_ref(), e)))
            .collect()
    }

    async fn head_many(&self, paths: &[Path]) -> Vec<object_store::Result<ObjectMeta>> {
        let path_strs: Vec<String> = paths.iter().map(|p| p.as_ref().to_string()).collect();
        imp::head_many(&path_strs)
            .into_iter()
            .zip(paths.iter())
            .map(|(res, p)| res.map(to_object_meta).map_err(|e| map_err(p.as_ref(), e)))
            .collect()
    }

    async fn list_many(
        &self,
        prefixes: &[Option<Path>],
    ) -> Vec<object_store::Result<Vec<ObjectMeta>>> {
        // Pre-materialize both string-form (for the WIT call) and Path-form
        // (for the per-item error mapping) so ownership is straightforward.
        let prefix_strs: Vec<Option<String>> = prefixes
            .iter()
            .map(|p| p.as_ref().map(|p| p.as_ref().to_string()))
            .collect();
        imp::list_many(&prefix_strs)
            .into_iter()
            .zip(prefix_strs.iter())
            .map(|(res, prefix)| {
                res.map(|metas| metas.into_iter().map(to_object_meta).collect())
                    .map_err(|e| map_err(prefix.as_deref().unwrap_or(""), e))
            })
            .collect()
    }
}

/// Buffering multipart upload: accumulate parts, flush with one `put`.
#[derive(Debug)]
struct HostMultipart {
    path: String,
    buf: Vec<u8>,
}

#[async_trait]
impl MultipartUpload for HostMultipart {
    fn put_part(&mut self, data: PutPayload) -> UploadPart {
        for chunk in data.iter() {
            self.buf.extend_from_slice(chunk.as_ref());
        }
        Box::pin(async { Ok(()) })
    }

    async fn complete(&mut self) -> object_store::Result<PutResult> {
        let data = std::mem::take(&mut self.buf);
        let r = imp::put(&self.path, &data, &imp::PutMode::Overwrite)
            .map_err(|e| map_err(&self.path, e))?;
        Ok(PutResult {
            e_tag: r.e_tag,
            version: r.version,
            extensions: Default::default(),
        })
    }

    async fn abort(&mut self) -> object_store::Result<()> {
        self.buf.clear();
        Ok(())
    }
}
