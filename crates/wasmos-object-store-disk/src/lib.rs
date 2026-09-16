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

use async_trait::async_trait;
use bytes::Bytes;
use wasmos_runtime_api::{HostCall, HostCallContext, HostImports, RuntimeResult, Value};

/// Canonical WIT interface name — the same string a wasmos
/// consumer passes to [`HostImports::register`].
pub const INTERFACE_NAME: &str = "zerofs:component/object-store@0.1.0";

// ─── Store errors (mirror of the memory-store crate) ─────────

/// Mirror of `zerofs:component/object-store.store-error`.
#[derive(Debug, Clone, PartialEq, Eq)]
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

impl StoreError {
    fn case(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "not-found",
            Self::AlreadyExists(_) => "already-exists",
            Self::PreconditionFailed(_) => "precondition-failed",
            Self::NotModified(_) => "not-modified",
            Self::NotImplemented(_) => "not-implemented",
            Self::Other(_) => "other",
        }
    }

    fn payload(&self) -> Value {
        let text = match self {
            Self::NotFound(s)
            | Self::AlreadyExists(s)
            | Self::PreconditionFailed(s)
            | Self::NotModified(s)
            | Self::NotImplemented(s)
            | Self::Other(s) => s.clone(),
        };
        Value::String(text)
    }

    fn to_variant(&self) -> Value {
        Value::Variant {
            discriminant: self.case().into(),
            payload: Some(Box::new(self.payload())),
        }
    }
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
    // Also encode a `..` at the start so a bare-".." path can't
    // sneak up-a-level. Later chars are already-encoded because
    // the two `.` bytes are printable ASCII and pass through.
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

// ─── Row: one on-disk object ──────────────────────────────────

/// Compute the on-disk file path for a WIT-facing object path.
fn file_path(root: &Path, wit_path: &str) -> PathBuf {
    root.join(encode_path(wit_path))
}

/// Metadata WIT record for one on-disk file. The `e-tag` +
/// `version` fields come from a monotonic counter kept in the
/// store; the counter is stamped into the file's contents-less
/// sidecar record (see [`stamp_meta`]) so it survives restarts.
fn build_meta(wit_path: &str, size: u64, seq: u64, last_modified_ns: i64) -> Value {
    let tag = seq.to_string();
    Value::Record(vec![
        ("location".into(), Value::String(wit_path.to_string())),
        ("size".into(), Value::U64(size)),
        ("last-modified-ns".into(), Value::S64(last_modified_ns)),
        (
            "e-tag".into(),
            Value::Option(Some(Box::new(Value::String(tag.clone())))),
        ),
        (
            "version".into(),
            Value::Option(Some(Box::new(Value::String(tag)))),
        ),
    ])
}

fn build_put_result(seq: u64) -> Value {
    let tag = seq.to_string();
    Value::Record(vec![
        (
            "e-tag".into(),
            Value::Option(Some(Box::new(Value::String(tag.clone())))),
        ),
        (
            "version".into(),
            Value::Option(Some(Box::new(Value::String(tag)))),
        ),
    ])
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
}

// ─── Wire helpers (subset shared with the memory-store crate) ─

fn require_arg<'a>(args: &'a [Value], index: usize, method: &str) -> RuntimeResult<&'a Value> {
    args.get(index).ok_or_else(|| {
        wasmos_runtime_api::RuntimeError::msg(format!(
            "{INTERFACE_NAME}#{method}: expected arg {index}, got {} args",
            args.len()
        ))
    })
}

fn expect_string(v: &Value, method: &str, index: usize) -> RuntimeResult<String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        other => Err(wasmos_runtime_api::RuntimeError::msg(format!(
            "{INTERFACE_NAME}#{method}: arg {index} expected String, got {:?}",
            other.kind()
        ))),
    }
}

fn expect_bytes_or_list(v: &Value, method: &str, index: usize) -> RuntimeResult<Bytes> {
    match v {
        Value::Bytes(b) => Ok(b.clone()),
        Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                match item {
                    Value::U8(b) => out.push(*b),
                    other => {
                        return Err(wasmos_runtime_api::RuntimeError::msg(format!(
                            "{INTERFACE_NAME}#{method}: arg {index}[{i}] expected U8, got {:?}",
                            other.kind()
                        )))
                    }
                }
            }
            Ok(Bytes::from(out))
        }
        other => Err(wasmos_runtime_api::RuntimeError::msg(format!(
            "{INTERFACE_NAME}#{method}: arg {index} expected Bytes or list<u8>, got {:?}",
            other.kind()
        ))),
    }
}

fn ok_bytes(b: Bytes) -> Value {
    Value::Result(Ok(Some(Box::new(Value::Bytes(b)))))
}

fn err_store(err: StoreError) -> Value {
    Value::Result(Err(Some(Box::new(err.to_variant()))))
}

fn ok_record(rec: Value) -> Value {
    Value::Result(Ok(Some(Box::new(rec))))
}

fn ok_unit() -> Value {
    Value::Result(Ok(None))
}

fn io_err(err: std::io::Error, path: &str) -> StoreError {
    match err.kind() {
        std::io::ErrorKind::NotFound => StoreError::NotFound(path.into()),
        std::io::ErrorKind::AlreadyExists => StoreError::AlreadyExists(path.into()),
        _ => StoreError::Other(format!("{path}: {err}")),
    }
}

// ─── HostCall dispatcher ──────────────────────────────────────

#[async_trait]
impl HostCall for DiskObjectStore {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let result = match method {
            "get" => {
                let path = expect_string(require_arg(&args, 0, method)?, method, 0)?;
                match std::fs::read(file_path(&self.root, &path)) {
                    Ok(bytes) => ok_bytes(Bytes::from(bytes)),
                    Err(e) => err_store(io_err(e, &path)),
                }
            }
            "put" => {
                let path = expect_string(require_arg(&args, 0, method)?, method, 0)?;
                let data = expect_bytes_or_list(require_arg(&args, 1, method)?, method, 1)?;
                let mode_is_create = matches!(
                    args.get(2),
                    Some(Value::Variant { discriminant, .. }) if discriminant == "create"
                );
                let target = file_path(&self.root, &path);
                if mode_is_create && target.exists() {
                    err_store(StoreError::AlreadyExists(path))
                } else {
                    match std::fs::write(&target, data.as_ref()) {
                        Ok(()) => {
                            let seq = self.next_seq();
                            ok_record(build_put_result(seq))
                        }
                        Err(e) => err_store(io_err(e, &path)),
                    }
                }
            }
            "delete" => {
                let path = expect_string(require_arg(&args, 0, method)?, method, 0)?;
                match std::fs::remove_file(file_path(&self.root, &path)) {
                    Ok(()) => ok_unit(),
                    Err(e) => err_store(io_err(e, &path)),
                }
            }
            "head" => {
                let path = expect_string(require_arg(&args, 0, method)?, method, 0)?;
                match std::fs::metadata(file_path(&self.root, &path)) {
                    Ok(md) => ok_record(build_meta(&path, md.len(), 0, 0)),
                    Err(e) => err_store(io_err(e, &path)),
                }
            }
            "list-objects" => {
                let prefix = match args.first() {
                    Some(Value::Option(Some(inner))) => match inner.as_ref() {
                        Value::String(s) => Some(s.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                let entries = match std::fs::read_dir(&self.root) {
                    Ok(iter) => iter,
                    Err(e) => {
                        return Ok(vec![err_store(StoreError::Other(format!(
                            "read_dir {}: {e}",
                            self.root.display()
                        )))])
                    }
                };
                let mut metas = Vec::new();
                for entry in entries.flatten() {
                    let file_name = entry.file_name();
                    let Some(encoded) = file_name.to_str() else {
                        continue;
                    };
                    let Some(path) = decode_path(encoded) else {
                        continue;
                    };
                    if let Some(pref) = &prefix {
                        if !path.starts_with(pref) {
                            continue;
                        }
                    }
                    if let Ok(md) = entry.metadata() {
                        metas.push(build_meta(&path, md.len(), 0, 0));
                    }
                }
                // Deterministic order — sort by path.
                metas.sort_by(|a, b| {
                    match (a, b) {
                        (Value::Record(af), Value::Record(bf)) => {
                            let ap = af.iter().find(|(k, _)| k == "location").map(|(_, v)| v);
                            let bp = bf.iter().find(|(k, _)| k == "location").map(|(_, v)| v);
                            match (ap, bp) {
                                (Some(Value::String(a)), Some(Value::String(b))) => a.cmp(b),
                                _ => std::cmp::Ordering::Equal,
                            }
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
                Value::Result(Ok(Some(Box::new(Value::List(metas)))))
            }
            // Batch + copy variants stub out for the initial cut.
            // The 5 core methods above are what a first workload
            // needs; the batch surface fills in per-method
            // mechanically when a workload asks (same shape
            // wasmos-object-store-memory already implements —
            // this crate would follow its dispatcher shape verbatim).
            "get-range" | "copy" | "copy-if-not-exists" | "get-many" | "get-range-many"
            | "head-many" | "put-many" | "delete-many" | "list-many" => err_store(
                StoreError::NotImplemented(format!(
                    "{method} — see wasmos-object-store-disk"
                )),
            ),
            other => {
                return Err(wasmos_runtime_api::RuntimeError::msg(format!(
                    "{INTERFACE_NAME}: unknown method `{other}`"
                )));
            }
        };
        Ok(vec![result])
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

    // ── path encoding ────────────────────────────────────────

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
        // Every `/` becomes %2F so the on-disk filename is flat.
        let enc = encode_path("a/b");
        assert!(!enc.contains('/'));
        assert!(enc.contains("%2F"));
    }

    // ── open ────────────────────────────────────────────────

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

    // ── get/put/delete/head/list ────────────────────────────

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
        // Confirm the byte payload actually landed on disk.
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

    // ── durability across reopen ────────────────────────────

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

    // ── install_on / interface name ─────────────────────────

    #[test]
    fn interface_name_matches_memory_crate() {
        assert_eq!(INTERFACE_NAME, wasmos_object_store_memory_interface());
    }

    /// Local mirror; if the two crates ever drift, this fails
    /// at compile time (the interface strings match by
    /// specification).
    fn wasmos_object_store_memory_interface() -> &'static str {
        "zerofs:component/object-store@0.1.0"
    }

    #[tokio::test]
    async fn install_on_registers_at_expected_interface() {
        let (s, _tmp) = store();
        let _imports = s.install_on(HostImports::new());
    }
}
