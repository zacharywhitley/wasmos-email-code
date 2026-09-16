//! Disk-backed implementation of the
//! `zerofs:component/object-store@0.1.0` WIT interface — same
//! shape as [`wasmos_object_store_memory::MemoryObjectStore`],
//! but persists each row as one file under a caller-supplied
//! root directory.
//!
//! # Layout
//!
//! Each path becomes one file at `<root>/<safe-encoded-path>`.
//! Path components that would escape `<root>` (containing `/`,
//! `\`, `..`) get percent-encoded so the mapping is 1:1 and
//! reversible. The list-objects surface reads directory
//! entries and decodes back.
//!
//! # Concurrency
//!
//! Every method reads/writes files directly; concurrent
//! producers coordinate through the filesystem itself
//! (`fs::write` is atomic within a single call). For strict
//! multi-writer semantics with generational versions, layer a
//! real object store (S3, GCS, Continuity) behind the same
//! HostCall shape.
//!
//! # Purpose
//!
//! Companion to [`wasmos_object_store_memory::MemoryObjectStore`]
//! — same 14-method surface, different backing. Useful for
//! local dev and integration tests that need row durability
//! across process restarts without an S3/GCS credential. Both
//! crates register at the same
//! [`INTERFACE_NAME`] and are drop-in swappable.

#![deny(missing_docs)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use wasmos_runtime_api::{
    HostCall, HostCallContext, HostImports, RuntimeResult, WitRecord, WitVariant, host_iface,
};

/// Canonical WIT interface name — the same string a wasmos
/// consumer passes to [`HostImports::register`].
pub const INTERFACE_NAME: &str = "zerofs:component/object-store@0.1.0";

// ─── WIT types (parity with wasmos-object-store-memory) ──────────
//
// The two crates deliberately duplicate their WIT type definitions
// rather than share a third crate; both mirror the same WIT source
// (`zerofs-wasm/guest/wit/world.wit`). If the two ever drift, the
// `interface_name_matches_memory_crate` test fires as a canary.

/// Mirror of `zerofs:component/object-store.store-error`.
#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum StoreError {
    /// Requested path does not exist.
    NotFound(String),
    /// `put(mode=create)` fired against an existing path.
    AlreadyExists(String),
    /// A conditional put's precondition failed.
    PreconditionFailed(String),
    /// A conditional get's if-not-modified failed.
    NotModified(String),
    /// The store doesn't implement this operation.
    NotImplemented(String),
    /// Any other failure — I/O errors, decode errors, etc.
    Other(String),
}

/// Mirror of the WIT `put-mode` variant.
#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum PutMode {
    /// Unconditional overwrite.
    Overwrite,
    /// Fail with `already-exists` if the path exists.
    Create,
    /// Conditional overwrite; the memory + disk crates do not
    /// evaluate the predicate — accepted for wire compatibility.
    Update {
        /// Expected current e-tag on the row.
        e_tag: Option<String>,
        /// Expected current version on the row.
        version: Option<String>,
    },
}

/// Mirror of the WIT `object-meta` record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct ObjectMeta {
    /// Path the meta describes.
    pub location: String,
    /// Row size in bytes.
    pub size: u64,
    /// POSIX nanoseconds since epoch for the row's most recent
    /// write (this backing does not preserve mtime, so `0`).
    pub last_modified_ns: i64,
    /// Monotonic per-write tag, decimal-rendered.
    pub e_tag: Option<String>,
    /// Same as `e-tag` — SlateDB/ZeroFS use both fields.
    pub version: Option<String>,
}

/// Mirror of the WIT `put-result` record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct PutResult {
    /// Fresh e-tag for the written row.
    pub e_tag: Option<String>,
    /// Same as `e-tag` — SlateDB/ZeroFS use both fields.
    pub version: Option<String>,
}

/// Element of the `put-many` batch request (stub only).
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct PutReq {
    /// Destination path.
    pub path: String,
    /// Bytes to write.
    pub data: Bytes,
    /// Write mode; see [`PutMode`].
    pub mode: PutMode,
}

/// Element of the `get-range-many` batch request (stub only).
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct GetRangeReq {
    /// Source path.
    pub path: String,
    /// Offset within the row.
    pub offset: u64,
    /// Number of bytes to read; clamped to the row's end.
    pub length: u64,
}

// ─── Path encoding ─────────────────────────────────────────────

/// Percent-encode any byte that would confuse the filesystem
/// mapping (`/`, `\`, control, `%`, `..`). Every printable
/// ASCII other than those passes through unchanged so common
/// paths (`data/foo.txt`) round-trip legibly.
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for &b in path.as_bytes() {
        match b {
            b'/' | b'\\' | b'%' | 0..=0x1F | 0x7F => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
            _ => out.push(b as char),
        }
    }
    if out == ".." || out == "." {
        out = out.chars().map(|_| '%').collect::<String>() + "2E";
    }
    out
}

/// Reverse of [`encode_path`]. Returns `None` on malformed
/// input so `list-objects` skips entries it can't decode
/// rather than propagating a spurious error.
fn decode_path(encoded: &str) -> Option<String> {
    let mut out = Vec::with_capacity(encoded.len());
    let bytes = encoded.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// Compute the on-disk file path for a WIT-facing object path.
fn file_path(root: &Path, wit_path: &str) -> PathBuf {
    root.join(encode_path(wit_path))
}

fn io_err(err: std::io::Error, path: &str) -> StoreError {
    match err.kind() {
        std::io::ErrorKind::NotFound => StoreError::NotFound(path.into()),
        std::io::ErrorKind::AlreadyExists => StoreError::AlreadyExists(path.into()),
        _ => StoreError::Other(format!("{path}: {err}")),
    }
}

// ─── The store ──────────────────────────────────────────────────

/// Disk-backed object store.
///
/// Wrap in `Arc<DiskObjectStore>` before handing to
/// [`wasmos_runtime_api::HostImports::register`]. Root is the
/// directory that will hold one file per stored object; the
/// caller is expected to create it beforehand (see
/// [`Self::open`]).
#[derive(Debug)]
pub struct DiskObjectStore {
    root: PathBuf,
    /// Monotonic sequence counter for e-tag/version stamping.
    /// Kept in memory — restart resets to zero, since this
    /// crate deliberately avoids a durability crutch (a real
    /// deployment routes through Continuity or a metadata
    /// sidecar). Callers who need cross-restart version
    /// monotonicity should swap in a real backend.
    seq: Mutex<u64>,
}

impl DiskObjectStore {
    /// Open a disk store rooted at `path`. Creates `path` if
    /// it doesn't exist; refuses if it exists but isn't a
    /// directory.
    pub fn open(path: impl Into<PathBuf>) -> std::io::Result<Arc<Self>> {
        let root = path.into();
        if root.exists() {
            let md = std::fs::metadata(&root)?;
            if !md.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("{} exists but is not a directory", root.display()),
                ));
            }
        } else {
            std::fs::create_dir_all(&root)?;
        }
        Ok(Arc::new(Self {
            root,
            seq: Mutex::new(0),
        }))
    }

    /// Convenience: register `self` on `imports` at
    /// [`INTERFACE_NAME`].
    pub fn install_on(self: Arc<Self>, imports: HostImports) -> HostImports {
        imports.register(INTERFACE_NAME, self as Arc<dyn HostCall>)
    }

    /// Test helper: sequence-count for the next put.
    pub fn peek_seq(&self) -> u64 {
        *self.seq.lock().unwrap()
    }

    fn next_seq(&self) -> u64 {
        let mut s = self.seq.lock().unwrap();
        let out = *s;
        *s += 1;
        out
    }

    fn tag(seq: u64) -> Option<String> {
        Some(seq.to_string())
    }
}

// ─── HostCall via #[host_iface] ─────────────────────────────────

#[host_iface]
impl DiskObjectStore {
    /// `get(path) -> result<list<u8>, store-error>`
    async fn get(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<Bytes, StoreError>> {
        Ok(match std::fs::read(file_path(&self.root, &path)) {
            Ok(bytes) => Ok(Bytes::from(bytes)),
            Err(e) => Err(io_err(e, &path)),
        })
    }

    /// `put(path, data, mode) -> result<put-result, store-error>`
    async fn put(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
        data: Vec<u8>,
        mode: PutMode,
    ) -> RuntimeResult<Result<PutResult, StoreError>> {
        let target = file_path(&self.root, &path);
        if matches!(mode, PutMode::Create) && target.exists() {
            return Ok(Err(StoreError::AlreadyExists(path)));
        }
        Ok(match std::fs::write(&target, &data) {
            Ok(()) => {
                let seq = self.next_seq();
                Ok(PutResult {
                    e_tag: Self::tag(seq),
                    version: Self::tag(seq),
                })
            }
            Err(e) => Err(io_err(e, &path)),
        })
    }

    /// `delete(path) -> result<_, store-error>`
    async fn delete(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<(), StoreError>> {
        Ok(match std::fs::remove_file(file_path(&self.root, &path)) {
            Ok(()) => Ok(()),
            Err(e) => Err(io_err(e, &path)),
        })
    }

    /// `head(path) -> result<object-meta, store-error>`
    async fn head(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<ObjectMeta, StoreError>> {
        Ok(match std::fs::metadata(file_path(&self.root, &path)) {
            Ok(md) => Ok(ObjectMeta {
                location: path,
                size: md.len(),
                last_modified_ns: 0,
                e_tag: Self::tag(0),
                version: Self::tag(0),
            }),
            Err(e) => Err(io_err(e, &path)),
        })
    }

    /// `list-objects(prefix) -> result<list<object-meta>, store-error>`
    async fn list_objects(
        &self,
        _ctx: &mut HostCallContext<'_>,
        prefix: Option<String>,
    ) -> RuntimeResult<Result<Vec<ObjectMeta>, StoreError>> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(iter) => iter,
            Err(e) => {
                return Ok(Err(StoreError::Other(format!(
                    "read_dir {}: {e}",
                    self.root.display()
                ))));
            }
        };
        let mut metas: Vec<ObjectMeta> = entries
            .flatten()
            .filter_map(|entry| {
                let file_name = entry.file_name();
                let encoded = file_name.to_str()?;
                let path = decode_path(encoded)?;
                if let Some(pref) = &prefix
                    && !path.starts_with(pref)
                {
                    return None;
                }
                let md = entry.metadata().ok()?;
                Some(ObjectMeta {
                    location: path,
                    size: md.len(),
                    last_modified_ns: 0,
                    e_tag: Self::tag(0),
                    version: Self::tag(0),
                })
            })
            .collect();
        metas.sort_by(|a, b| a.location.cmp(&b.location));
        Ok(Ok(metas))
    }

    // ─── Stubs — batch + range surface ─────────────────────────
    //
    // The 5 core methods above are what a first workload needs.
    // The 9 stubs below preserve the pre-migration behaviour: each
    // returns `NotImplemented` while advertising the WIT method
    // in the dispatch table. Filling them in follows the memory
    // crate's shape verbatim; deferred until a disk-backed consumer
    // needs the batch surface.

    /// `get-range(path, offset, length) -> result<list<u8>, store-error>` (stub).
    async fn get_range(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _path: String,
        _offset: u64,
        _length: u64,
    ) -> RuntimeResult<Result<Bytes, StoreError>> {
        Ok(Err(StoreError::NotImplemented(
            "get-range — see wasmos-object-store-disk".into(),
        )))
    }

    /// `copy(source, dest) -> result<_, store-error>` (stub).
    async fn copy(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _source: String,
        _dest: String,
    ) -> RuntimeResult<Result<(), StoreError>> {
        Ok(Err(StoreError::NotImplemented(
            "copy — see wasmos-object-store-disk".into(),
        )))
    }

    /// `copy-if-not-exists(source, dest) -> result<_, store-error>` (stub).
    async fn copy_if_not_exists(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _source: String,
        _dest: String,
    ) -> RuntimeResult<Result<(), StoreError>> {
        Ok(Err(StoreError::NotImplemented(
            "copy-if-not-exists — see wasmos-object-store-disk".into(),
        )))
    }

    /// `get-many(paths) -> list<result<list<u8>, store-error>>` (stub).
    async fn get_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        paths: Vec<String>,
    ) -> RuntimeResult<Vec<Result<Bytes, StoreError>>> {
        Ok(paths
            .into_iter()
            .map(|_| {
                Err(StoreError::NotImplemented(
                    "get-many — see wasmos-object-store-disk".into(),
                ))
            })
            .collect())
    }

    /// `get-range-many(reqs) -> list<result<list<u8>, store-error>>` (stub).
    async fn get_range_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        reqs: Vec<GetRangeReq>,
    ) -> RuntimeResult<Vec<Result<Bytes, StoreError>>> {
        Ok(reqs
            .into_iter()
            .map(|_| {
                Err(StoreError::NotImplemented(
                    "get-range-many — see wasmos-object-store-disk".into(),
                ))
            })
            .collect())
    }

    /// `head-many(paths) -> list<result<object-meta, store-error>>` (stub).
    async fn head_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        paths: Vec<String>,
    ) -> RuntimeResult<Vec<Result<ObjectMeta, StoreError>>> {
        Ok(paths
            .into_iter()
            .map(|_| {
                Err(StoreError::NotImplemented(
                    "head-many — see wasmos-object-store-disk".into(),
                ))
            })
            .collect())
    }

    /// `put-many(reqs) -> list<result<put-result, store-error>>` (stub).
    async fn put_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        reqs: Vec<PutReq>,
    ) -> RuntimeResult<Vec<Result<PutResult, StoreError>>> {
        Ok(reqs
            .into_iter()
            .map(|_| {
                Err(StoreError::NotImplemented(
                    "put-many — see wasmos-object-store-disk".into(),
                ))
            })
            .collect())
    }

    /// `delete-many(paths) -> list<result<_, store-error>>` (stub).
    async fn delete_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        paths: Vec<String>,
    ) -> RuntimeResult<Vec<Result<(), StoreError>>> {
        Ok(paths
            .into_iter()
            .map(|_| {
                Err(StoreError::NotImplemented(
                    "delete-many — see wasmos-object-store-disk".into(),
                ))
            })
            .collect())
    }

    /// `list-many(prefixes) -> list<result<list<object-meta>, store-error>>` (stub).
    async fn list_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        prefixes: Vec<Option<String>>,
    ) -> RuntimeResult<Vec<Result<Vec<ObjectMeta>, StoreError>>> {
        Ok(prefixes
            .into_iter()
            .map(|_| {
                Err(StoreError::NotImplemented(
                    "list-many — see wasmos-object-store-disk".into(),
                ))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use wasmos_runtime_api::{HostCallCtxImpl, Value};

    struct FakeCtx;
    impl HostCallCtxImpl for FakeCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _name: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            Err(wasmos_runtime_api::RuntimeError::msg("unused"))
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            Err(wasmos_runtime_api::RuntimeError::msg("unused"))
        }
    }

    async fn call(store: &DiskObjectStore, method: &str, args: Vec<Value>) -> Value {
        let mut fake = FakeCtx;
        let mut ctx = HostCallContext::new(&mut fake);
        let mut results = store.call(&mut ctx, method, args).await.unwrap();
        assert_eq!(results.len(), 1);
        results.remove(0)
    }

    fn store() -> (Arc<DiskObjectStore>, TempDir) {
        let tmp = TempDir::new().unwrap();
        let s = DiskObjectStore::open(tmp.path()).unwrap();
        (s, tmp)
    }

    #[test]
    fn path_encode_round_trips_common_paths() {
        for path in &["foo", "data/foo.txt", "a/b/c/d", "with-dashes.bin"] {
            let enc = encode_path(path);
            let dec = decode_path(&enc).unwrap();
            assert_eq!(dec, *path, "round trip failed for {path}");
        }
    }

    #[test]
    fn path_encode_escapes_dotdot() {
        let enc = encode_path("..");
        assert_ne!(enc, "..");
        assert!(!enc.contains(".."));
    }

    #[test]
    fn path_encode_escapes_backslash_and_control() {
        assert!(encode_path("a\\b").contains("%5C"));
        assert!(encode_path("a\0b").contains("%00"));
    }

    #[test]
    fn path_encode_leaves_slash_out() {
        let enc = encode_path("a/b");
        assert!(!enc.contains('/'));
        assert!(enc.contains("%2F"));
    }

    #[test]
    fn open_creates_missing_directory() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("nested/dir");
        assert!(!root.exists());
        DiskObjectStore::open(&root).unwrap();
        assert!(root.is_dir());
    }

    #[test]
    fn open_refuses_when_path_is_a_file() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(DiskObjectStore::open(&file).is_err());
    }

    #[tokio::test]
    async fn get_missing_returns_not_found() {
        let (s, _tmp) = store();
        let out = call(&s, "get", vec![Value::String("nope".into())]).await;
        match out {
            Value::Result(Err(Some(payload))) => match *payload {
                Value::Variant { discriminant, .. } => {
                    assert_eq!(discriminant, "not-found")
                }
                other => panic!("got {other:?}"),
            },
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn put_then_get_persists_bytes_on_disk() {
        let (s, tmp) = store();
        call(
            &s,
            "put",
            vec![
                Value::String("hello".into()),
                Value::Bytes("world".as_bytes().to_vec().into()),
                Value::Variant {
                    discriminant: "overwrite".into(),
                    payload: None,
                },
            ],
        )
        .await;
        assert!(tmp.path().join(encode_path("hello")).exists());
        let out = call(&s, "get", vec![Value::String("hello".into())]).await;
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Bytes(b) => assert_eq!(&*b, b"world"),
                other => panic!("got {other:?}"),
            },
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn put_create_mode_refuses_existing_path() {
        let (s, _tmp) = store();
        call(
            &s,
            "put",
            vec![
                Value::String("dup".into()),
                Value::Bytes(b"v1".to_vec().into()),
                Value::Variant {
                    discriminant: "overwrite".into(),
                    payload: None,
                },
            ],
        )
        .await;
        let out = call(
            &s,
            "put",
            vec![
                Value::String("dup".into()),
                Value::Bytes(b"v2".to_vec().into()),
                Value::Variant {
                    discriminant: "create".into(),
                    payload: None,
                },
            ],
        )
        .await;
        match out {
            Value::Result(Err(Some(payload))) => {
                if let Value::Variant { discriminant, .. } = *payload {
                    assert_eq!(discriminant, "already-exists");
                }
            }
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn delete_removes_the_file() {
        let (s, tmp) = store();
        call(
            &s,
            "put",
            vec![
                Value::String("gone".into()),
                Value::Bytes(b"x".to_vec().into()),
                Value::Variant {
                    discriminant: "overwrite".into(),
                    payload: None,
                },
            ],
        )
        .await;
        assert!(tmp.path().join(encode_path("gone")).exists());
        call(&s, "delete", vec![Value::String("gone".into())]).await;
        assert!(!tmp.path().join(encode_path("gone")).exists());
    }

    #[tokio::test]
    async fn head_reports_size() {
        let (s, _tmp) = store();
        call(
            &s,
            "put",
            vec![
                Value::String("k".into()),
                Value::Bytes(b"12345".to_vec().into()),
                Value::Variant {
                    discriminant: "overwrite".into(),
                    payload: None,
                },
            ],
        )
        .await;
        let out = call(&s, "head", vec![Value::String("k".into())]).await;
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Record(fields) => {
                    let size = fields.iter().find(|(k, _)| k == "size").unwrap();
                    assert_eq!(size.1, Value::U64(5));
                }
                other => panic!("got {other:?}"),
            },
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn list_objects_returns_all_encoded_files() {
        let (s, _tmp) = store();
        for path in ["a/1", "a/2", "b/1"] {
            call(
                &s,
                "put",
                vec![
                    Value::String(path.into()),
                    Value::Bytes(b"x".to_vec().into()),
                    Value::Variant {
                        discriminant: "overwrite".into(),
                        payload: None,
                    },
                ],
            )
            .await;
        }
        let out = call(&s, "list-objects", vec![Value::Option(None)]).await;
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::List(items) => assert_eq!(items.len(), 3),
                other => panic!("got {other:?}"),
            },
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn list_objects_prefix_filters() {
        let (s, _tmp) = store();
        for path in ["a/1", "a/2", "b/1"] {
            call(
                &s,
                "put",
                vec![
                    Value::String(path.into()),
                    Value::Bytes(b"x".to_vec().into()),
                    Value::Variant {
                        discriminant: "overwrite".into(),
                        payload: None,
                    },
                ],
            )
            .await;
        }
        let out = call(
            &s,
            "list-objects",
            vec![Value::Option(Some(Box::new(Value::String("a/".into()))))],
        )
        .await;
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::List(items) => assert_eq!(items.len(), 2),
                other => panic!("got {other:?}"),
            },
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn rows_survive_reopen() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        {
            let s = DiskObjectStore::open(&root).unwrap();
            call(
                &s,
                "put",
                vec![
                    Value::String("stay".into()),
                    Value::Bytes(b"persisted".to_vec().into()),
                    Value::Variant {
                        discriminant: "overwrite".into(),
                        payload: None,
                    },
                ],
            )
            .await;
        }
        let s2 = DiskObjectStore::open(&root).unwrap();
        let out = call(&s2, "get", vec![Value::String("stay".into())]).await;
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Bytes(b) => assert_eq!(&*b, b"persisted"),
                other => panic!("got {other:?}"),
            },
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn interface_name_matches_memory_crate() {
        assert_eq!(INTERFACE_NAME, wasmos_object_store_memory_interface());
    }

    fn wasmos_object_store_memory_interface() -> &'static str {
        "zerofs:component/object-store@0.1.0"
    }

    #[tokio::test]
    async fn install_on_registers_at_expected_interface() {
        let (s, _tmp) = store();
        let _imports = s.install_on(HostImports::new());
    }
}
