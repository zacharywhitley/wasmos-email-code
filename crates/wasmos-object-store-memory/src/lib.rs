//! In-memory implementation of the `zerofs:component/object-store@0.1.0`
//! WIT interface, exposed as a
//! [`wasmos_runtime_api::HostCall`].
//!
//! # Purpose
//!
//! `zerofs-wasm/guest/` is a wasm component that exports
//! `wasi:filesystem/{types,preopens}@0.2.12` backed by an
//! imported `zerofs:component/object-store@0.1.0` interface.
//! Wasmos-compose (`crates/wasmos-compose/`) can compose that
//! guest with a wasip2 consumer (e.g. `wasm-machine`'s
//! `v86-component`) so the consumer's wasi:filesystem imports
//! resolve to zerofs-wasm/guest's exports; the composed
//! component's only remaining outward import is the object
//! store itself, which a wasmos consumer registers via
//! [`wasmos_runtime_api::HostImports`].
//!
//! This crate is the seed implementation of that host handler.
//! In-memory + single-process; useful for tests, fixtures, and
//! any environment where an object store isn't otherwise
//! available. Production consumers replace it with an S3 /
//! GCS / disk / Continuity backend behind the same trait
//! shape.
//!
//! # Coverage
//!
//! All 14 methods of `zerofs:component/object-store@0.1.0`
//! dispatch through `#[host_iface]` against the in-memory
//! `BTreeMap` backing. Semantics honour the WIT-doc comments
//! verbatim — in particular `delete-many` returns `Ok(())`
//! for absent paths even though `delete` on the same absent
//! path returns `not-found`.

#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use wasmos_runtime_api::{
    HostCall, HostCallContext, HostImports, RuntimeResult, WitRecord, WitVariant, host_iface,
};

/// Canonical WIT interface name — the same string a wasmos
/// consumer passes to [`HostImports::register`].
pub const INTERFACE_NAME: &str = "zerofs:component/object-store@0.1.0";

// ─── WIT types ───────────────────────────────────────────────────

/// Mirror of `zerofs:component/object-store.store-error`. The
/// `WitVariant` derive generates `WitBridge::{to_value,from_value}`,
/// wiring each Rust case to its kebab-cased WIT counterpart.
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
    /// Any other failure.
    Other(String),
}

/// Mirror of the WIT `put-mode` variant. Cases the memory
/// backing honours: `overwrite` (default) and `create` (fail
/// if the path already exists). `update` carries the two
/// conditional-write payloads for interop but isn't enforced
/// by the memory backing — treated as `overwrite` for now.
#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum PutMode {
    /// Unconditional overwrite.
    Overwrite,
    /// Fail with `already-exists` if the path exists.
    Create,
    /// Conditional overwrite predicated on the current row's
    /// e-tag/version. Payload accepted for wire compatibility;
    /// the memory backing does not evaluate the predicate.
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
    /// write.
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

/// Element of the `put-many` batch request.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct PutReq {
    /// Destination path.
    pub path: String,
    /// Bytes to write.
    pub data: Bytes,
    /// Write mode; see [`PutMode`].
    pub mode: PutMode,
}

/// Element of the `get-range-many` batch request.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct GetRangeReq {
    /// Source path.
    pub path: String,
    /// Offset within the row.
    pub offset: u64,
    /// Number of bytes to read; clamped to the row's end.
    pub length: u64,
}

// ─── The stored object ─────────────────────────────────────────────

#[derive(Clone, Debug)]
struct Row {
    bytes: Bytes,
    e_tag: String,
    version: String,
    last_modified_ns: i64,
}

impl Row {
    fn new(bytes: Bytes, seq: u64, now_ns: i64) -> Self {
        let tag = seq.to_string();
        Self {
            bytes,
            e_tag: tag.clone(),
            version: tag,
            last_modified_ns: now_ns,
        }
    }

    fn meta(&self, path: &str) -> ObjectMeta {
        ObjectMeta {
            location: path.to_string(),
            size: self.bytes.len() as u64,
            last_modified_ns: self.last_modified_ns,
            e_tag: Some(self.e_tag.clone()),
            version: Some(self.version.clone()),
        }
    }

    fn put_result(&self) -> PutResult {
        PutResult {
            e_tag: Some(self.e_tag.clone()),
            version: Some(self.version.clone()),
        }
    }
}

// ─── The store itself ──────────────────────────────────────────────

/// In-memory backing for the object-store WIT interface.
///
/// Wrap in `Arc<MemoryObjectStore>` before handing to
/// [`wasmos_runtime_api::HostImports::register`] — the trait
/// requires `Arc<dyn HostCall>`.
#[derive(Debug, Default)]
pub struct MemoryObjectStore {
    inner: Mutex<StoreState>,
}

#[derive(Debug, Default)]
struct StoreState {
    rows: BTreeMap<String, Row>,
    next_seq: u64,
}

impl MemoryObjectStore {
    /// Empty store, no preloaded rows.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Convenience: register `self` on `imports` at
    /// [`INTERFACE_NAME`]. Chains: `imports = imports
    /// .register(...)`, so callers keep the builder-y feel.
    pub fn install_on(self: Arc<Self>, imports: HostImports) -> HostImports {
        imports.register(INTERFACE_NAME, self as Arc<dyn HostCall>)
    }

    /// Test helper: pre-seed a path. Returns `Self` so tests
    /// can chain seed()s before wrapping in Arc.
    pub fn seed(&self, path: impl Into<String>, bytes: impl Into<Bytes>) {
        let mut inner = self.inner.lock().unwrap();
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner
            .rows
            .insert(path.into(), Row::new(bytes.into(), seq, 0));
    }

    /// Test helper: peek at a row's bytes.
    pub fn peek(&self, path: &str) -> Option<Vec<u8>> {
        self.inner
            .lock()
            .unwrap()
            .rows
            .get(path)
            .map(|r| r.bytes.to_vec())
    }

    /// Test helper: how many rows the store holds.
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().rows.len()
    }

    /// True iff the store holds zero rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn write_row(
        &self,
        path: String,
        data: Bytes,
        mode: &PutMode,
    ) -> Result<PutResult, StoreError> {
        let mut inner = self.inner.lock().unwrap();
        if matches!(mode, PutMode::Create) && inner.rows.contains_key(&path) {
            return Err(StoreError::AlreadyExists(path));
        }
        let seq = inner.next_seq;
        inner.next_seq += 1;
        let row = Row::new(data, seq, 0);
        let out = row.put_result();
        inner.rows.insert(path, row);
        Ok(out)
    }

    fn copy_impl(
        &self,
        source: String,
        dest: String,
        if_not_exists: bool,
    ) -> Result<(), StoreError> {
        let mut inner = self.inner.lock().unwrap();
        let src_bytes = inner
            .rows
            .get(&source)
            .map(|r| r.bytes.clone())
            .ok_or_else(|| StoreError::NotFound(source))?;
        if if_not_exists && inner.rows.contains_key(&dest) {
            return Err(StoreError::AlreadyExists(dest));
        }
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.rows.insert(dest, Row::new(src_bytes, seq, 0));
        Ok(())
    }

    fn list_prefix(&self, prefix: Option<String>) -> Vec<ObjectMeta> {
        let inner = self.inner.lock().unwrap();
        inner
            .rows
            .iter()
            .filter(|(p, _)| prefix.as_ref().is_none_or(|pref| p.starts_with(pref)))
            .map(|(p, r)| r.meta(p))
            .collect()
    }
}

fn slice_range(bytes: &Bytes, offset: u64, length: u64) -> Bytes {
    let total = bytes.len() as u64;
    let start = offset.min(total) as usize;
    let end = (offset.saturating_add(length)).min(total) as usize;
    bytes.slice(start..end)
}

// ─── HostCall via #[host_iface] ─────────────────────────────────

#[host_iface]
impl MemoryObjectStore {
    /// `get(path) -> result<list<u8>, store-error>`
    async fn get(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<Bytes, StoreError>> {
        let inner = self.inner.lock().unwrap();
        Ok(match inner.rows.get(&path) {
            Some(row) => Ok(row.bytes.clone()),
            None => Err(StoreError::NotFound(path)),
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
        Ok(self.write_row(path, Bytes::from(data), &mode))
    }

    /// `delete(path) -> result<_, store-error>`
    async fn delete(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<(), StoreError>> {
        let mut inner = self.inner.lock().unwrap();
        Ok(if inner.rows.remove(&path).is_some() {
            Ok(())
        } else {
            Err(StoreError::NotFound(path))
        })
    }

    /// `head(path) -> result<object-meta, store-error>`
    async fn head(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<ObjectMeta, StoreError>> {
        let inner = self.inner.lock().unwrap();
        Ok(match inner.rows.get(&path) {
            Some(row) => Ok(row.meta(&path)),
            None => Err(StoreError::NotFound(path)),
        })
    }

    /// `list-objects(prefix) -> result<list<object-meta>, store-error>`
    async fn list_objects(
        &self,
        _ctx: &mut HostCallContext<'_>,
        prefix: Option<String>,
    ) -> RuntimeResult<Result<Vec<ObjectMeta>, StoreError>> {
        Ok(Ok(self.list_prefix(prefix)))
    }

    /// `get-range(path, offset, length) -> result<list<u8>, store-error>`
    async fn get_range(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
        offset: u64,
        length: u64,
    ) -> RuntimeResult<Result<Bytes, StoreError>> {
        let inner = self.inner.lock().unwrap();
        Ok(match inner.rows.get(&path) {
            Some(row) => Ok(slice_range(&row.bytes, offset, length)),
            None => Err(StoreError::NotFound(path)),
        })
    }

    /// `copy(source, dest) -> result<_, store-error>`
    async fn copy(
        &self,
        _ctx: &mut HostCallContext<'_>,
        source: String,
        dest: String,
    ) -> RuntimeResult<Result<(), StoreError>> {
        Ok(self.copy_impl(source, dest, false))
    }

    /// `copy-if-not-exists(source, dest) -> result<_, store-error>`
    async fn copy_if_not_exists(
        &self,
        _ctx: &mut HostCallContext<'_>,
        source: String,
        dest: String,
    ) -> RuntimeResult<Result<(), StoreError>> {
        Ok(self.copy_impl(source, dest, true))
    }

    /// `get-many(paths) -> list<result<list<u8>, store-error>>`
    async fn get_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        paths: Vec<String>,
    ) -> RuntimeResult<Vec<Result<Bytes, StoreError>>> {
        let inner = self.inner.lock().unwrap();
        Ok(paths
            .into_iter()
            .map(|p| match inner.rows.get(&p) {
                Some(row) => Ok(row.bytes.clone()),
                None => Err(StoreError::NotFound(p)),
            })
            .collect())
    }

    /// `get-range-many(reqs) -> list<result<list<u8>, store-error>>`
    async fn get_range_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        reqs: Vec<GetRangeReq>,
    ) -> RuntimeResult<Vec<Result<Bytes, StoreError>>> {
        let inner = self.inner.lock().unwrap();
        Ok(reqs
            .into_iter()
            .map(|r| match inner.rows.get(&r.path) {
                Some(row) => Ok(slice_range(&row.bytes, r.offset, r.length)),
                None => Err(StoreError::NotFound(r.path)),
            })
            .collect())
    }

    /// `head-many(paths) -> list<result<object-meta, store-error>>`
    async fn head_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        paths: Vec<String>,
    ) -> RuntimeResult<Vec<Result<ObjectMeta, StoreError>>> {
        let inner = self.inner.lock().unwrap();
        Ok(paths
            .into_iter()
            .map(|p| match inner.rows.get(&p) {
                Some(row) => Ok(row.meta(&p)),
                None => Err(StoreError::NotFound(p)),
            })
            .collect())
    }

    /// `put-many(reqs) -> list<result<put-result, store-error>>`
    async fn put_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        reqs: Vec<PutReq>,
    ) -> RuntimeResult<Vec<Result<PutResult, StoreError>>> {
        Ok(reqs
            .into_iter()
            .map(|r| self.write_row(r.path, r.data, &r.mode))
            .collect())
    }

    /// `delete-many(paths) -> list<result<_, store-error>>`
    ///
    /// WIT-doc: "Absent items succeed (matches `delete`)." That
    /// comment overrides the per-op `delete`'s not-found semantics.
    async fn delete_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        paths: Vec<String>,
    ) -> RuntimeResult<Vec<Result<(), StoreError>>> {
        let mut inner = self.inner.lock().unwrap();
        Ok(paths
            .into_iter()
            .map(|p| {
                inner.rows.remove(&p);
                Ok(())
            })
            .collect())
    }

    /// `list-many(prefixes) -> list<result<list<object-meta>, store-error>>`
    async fn list_many(
        &self,
        _ctx: &mut HostCallContext<'_>,
        prefixes: Vec<Option<String>>,
    ) -> RuntimeResult<Vec<Result<Vec<ObjectMeta>, StoreError>>> {
        Ok(prefixes
            .into_iter()
            .map(|p| Ok(self.list_prefix(p)))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_runtime_api::{HostCallCtxImpl, Value};

    // FakeCtx does nothing — MemoryObjectStore doesn't touch ctx.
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

    async fn call(store: &MemoryObjectStore, method: &str, args: Vec<Value>) -> Value {
        let mut fake = FakeCtx;
        let mut ctx = HostCallContext::new(&mut fake);
        let mut results = store.call(&mut ctx, method, args).await.unwrap();
        assert_eq!(results.len(), 1);
        results.remove(0)
    }

    #[test]
    fn interface_name_matches_wit() {
        assert_eq!(INTERFACE_NAME, "zerofs:component/object-store@0.1.0");
    }

    #[tokio::test]
    async fn get_missing_returns_not_found() {
        let s = MemoryObjectStore::default();
        let out = call(&s, "get", vec![Value::String("nope".into())]).await;
        match out {
            Value::Result(Err(Some(payload))) => {
                if let Value::Variant { discriminant, .. } = *payload {
                    assert_eq!(discriminant, "not-found");
                } else {
                    panic!("expected variant, got {payload:?}");
                }
            }
            other => panic!("expected Result(Err), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn put_then_get_round_trips() {
        let s = MemoryObjectStore::default();
        let put = call(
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
        assert!(matches!(put, Value::Result(Ok(_))));

        let got = call(&s, "get", vec![Value::String("hello".into())]).await;
        match got {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Bytes(b) => assert_eq!(&*b, b"world"),
                other => panic!("expected Bytes, got {other:?}"),
            },
            other => panic!("expected Result(Ok(Some)), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn put_create_mode_rejects_existing_path() {
        let s = MemoryObjectStore::default();
        s.seed("k", &b"v"[..]);
        let put = call(
            &s,
            "put",
            vec![
                Value::String("k".into()),
                Value::Bytes(b"v2".to_vec().into()),
                Value::Variant {
                    discriminant: "create".into(),
                    payload: None,
                },
            ],
        )
        .await;
        match put {
            Value::Result(Err(Some(payload))) => {
                if let Value::Variant { discriminant, .. } = *payload {
                    assert_eq!(discriminant, "already-exists");
                }
            }
            other => panic!("expected already-exists, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn delete_missing_returns_not_found() {
        let s = MemoryObjectStore::default();
        let out = call(&s, "delete", vec![Value::String("nope".into())]).await;
        match out {
            Value::Result(Err(Some(payload))) => {
                if let Value::Variant { discriminant, .. } = *payload {
                    assert_eq!(discriminant, "not-found");
                }
            }
            other => panic!("expected not-found, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn delete_removes_seeded_row() {
        let s = MemoryObjectStore::default();
        s.seed("k", &b"v"[..]);
        assert_eq!(s.len(), 1);
        let out = call(&s, "delete", vec![Value::String("k".into())]).await;
        assert!(matches!(out, Value::Result(Ok(_))));
        assert!(s.is_empty());
    }

    #[tokio::test]
    async fn head_returns_meta_record() {
        let s = MemoryObjectStore::default();
        s.seed("k", &b"vvv"[..]);
        let out = call(&s, "head", vec![Value::String("k".into())]).await;
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Record(fields) => {
                    let size = fields.iter().find(|(k, _)| k == "size").unwrap();
                    assert_eq!(size.1, Value::U64(3));
                    let loc = fields.iter().find(|(k, _)| k == "location").unwrap();
                    assert_eq!(loc.1, Value::String("k".into()));
                }
                other => panic!("expected Record, got {other:?}"),
            },
            other => panic!("expected Result(Ok(Some)), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn list_objects_filters_by_prefix() {
        let s = MemoryObjectStore::default();
        s.seed("a/1", &b"x"[..]);
        s.seed("a/2", &b"x"[..]);
        s.seed("b/1", &b"x"[..]);
        let out = call(
            &s,
            "list-objects",
            vec![Value::Option(Some(Box::new(Value::String("a/".into()))))],
        )
        .await;
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::List(items) => assert_eq!(items.len(), 2),
                other => panic!("expected List, got {other:?}"),
            },
            other => panic!("expected Result(Ok(Some(List))), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn list_objects_without_prefix_returns_all() {
        let s = MemoryObjectStore::default();
        s.seed("a", &b"x"[..]);
        s.seed("b", &b"x"[..]);
        s.seed("c", &b"x"[..]);
        let out = call(&s, "list-objects", vec![Value::Option(None)]).await;
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::List(items) => assert_eq!(items.len(), 3),
                other => panic!("expected List, got {other:?}"),
            },
            other => panic!("expected Result(Ok(Some(List))), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn get_range_slices_bytes() {
        let s = MemoryObjectStore::default();
        s.seed("k", &b"0123456789"[..]);
        let out = call(
            &s,
            "get-range",
            vec![Value::String("k".into()), Value::U64(2), Value::U64(5)],
        )
        .await;
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Bytes(b) => assert_eq!(&*b, b"23456"),
                other => panic!("expected Bytes, got {other:?}"),
            },
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn get_range_clamps_past_end() {
        let s = MemoryObjectStore::default();
        s.seed("k", &b"abc"[..]);
        let out = call(
            &s,
            "get-range",
            vec![Value::String("k".into()), Value::U64(1), Value::U64(100)],
        )
        .await;
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Bytes(b) => assert_eq!(&*b, b"bc"),
                other => panic!("got {other:?}"),
            },
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn get_range_missing_returns_not_found() {
        let s = MemoryObjectStore::default();
        let out = call(
            &s,
            "get-range",
            vec![Value::String("nope".into()), Value::U64(0), Value::U64(1)],
        )
        .await;
        match out {
            Value::Result(Err(Some(payload))) => {
                if let Value::Variant { discriminant, .. } = *payload {
                    assert_eq!(discriminant, "not-found");
                }
            }
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn copy_duplicates_row() {
        let s = MemoryObjectStore::default();
        s.seed("src", &b"payload"[..]);
        let out = call(
            &s,
            "copy",
            vec![Value::String("src".into()), Value::String("dst".into())],
        )
        .await;
        assert!(matches!(out, Value::Result(Ok(_))));
        assert_eq!(s.peek("dst").unwrap(), b"payload");
    }

    #[tokio::test]
    async fn copy_from_missing_returns_not_found() {
        let s = MemoryObjectStore::default();
        let out = call(
            &s,
            "copy",
            vec![Value::String("nope".into()), Value::String("dst".into())],
        )
        .await;
        match out {
            Value::Result(Err(Some(payload))) => {
                if let Value::Variant { discriminant, .. } = *payload {
                    assert_eq!(discriminant, "not-found");
                }
            }
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn copy_if_not_exists_refuses_existing_dest() {
        let s = MemoryObjectStore::default();
        s.seed("src", &b"a"[..]);
        s.seed("dst", &b"b"[..]);
        let out = call(
            &s,
            "copy-if-not-exists",
            vec![Value::String("src".into()), Value::String("dst".into())],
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
        assert_eq!(s.peek("dst").unwrap(), b"b");
    }

    #[tokio::test]
    async fn copy_if_not_exists_writes_when_dest_absent() {
        let s = MemoryObjectStore::default();
        s.seed("src", &b"a"[..]);
        let out = call(
            &s,
            "copy-if-not-exists",
            vec![Value::String("src".into()), Value::String("dst".into())],
        )
        .await;
        assert!(matches!(out, Value::Result(Ok(_))));
        assert_eq!(s.peek("dst").unwrap(), b"a");
    }

    #[tokio::test]
    async fn get_many_returns_per_path_results() {
        let s = MemoryObjectStore::default();
        s.seed("a", &b"1"[..]);
        s.seed("b", &b"2"[..]);
        let out = call(
            &s,
            "get-many",
            vec![Value::List(vec![
                Value::String("a".into()),
                Value::String("nope".into()),
                Value::String("b".into()),
            ])],
        )
        .await;
        match out {
            Value::List(items) => {
                assert_eq!(items.len(), 3);
                assert!(matches!(items[0], Value::Result(Ok(_))));
                assert!(matches!(items[1], Value::Result(Err(_))));
                assert!(matches!(items[2], Value::Result(Ok(_))));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn head_many_returns_meta_per_path() {
        let s = MemoryObjectStore::default();
        s.seed("a", &b"xxx"[..]);
        s.seed("b", &b"yy"[..]);
        let out = call(
            &s,
            "head-many",
            vec![Value::List(vec![
                Value::String("a".into()),
                Value::String("b".into()),
            ])],
        )
        .await;
        match out {
            Value::List(items) => assert_eq!(items.len(), 2),
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn delete_many_absent_paths_succeed() {
        let s = MemoryObjectStore::default();
        s.seed("a", &b"x"[..]);
        let out = call(
            &s,
            "delete-many",
            vec![Value::List(vec![
                Value::String("a".into()),
                Value::String("nope".into()),
            ])],
        )
        .await;
        match out {
            Value::List(items) => {
                assert!(matches!(items[0], Value::Result(Ok(_))));
                assert!(matches!(items[1], Value::Result(Ok(_))));
            }
            other => panic!("got {other:?}"),
        }
        assert!(s.is_empty());
    }

    #[tokio::test]
    async fn put_many_writes_all_and_returns_results() {
        let s = MemoryObjectStore::default();
        let req = |path: &str, data: &[u8]| {
            Value::Record(vec![
                ("path".into(), Value::String(path.into())),
                ("data".into(), Value::Bytes(data.to_vec().into())),
                (
                    "mode".into(),
                    Value::Variant {
                        discriminant: "overwrite".into(),
                        payload: None,
                    },
                ),
            ])
        };
        let out = call(
            &s,
            "put-many",
            vec![Value::List(vec![req("a", b"A"), req("b", b"B")])],
        )
        .await;
        match out {
            Value::List(items) => {
                assert_eq!(items.len(), 2);
                for item in &items {
                    assert!(matches!(item, Value::Result(Ok(_))));
                }
            }
            other => panic!("got {other:?}"),
        }
        assert_eq!(s.peek("a").unwrap(), b"A");
        assert_eq!(s.peek("b").unwrap(), b"B");
    }

    #[tokio::test]
    async fn put_many_create_mode_rejects_existing() {
        let s = MemoryObjectStore::default();
        s.seed("dup", &b"orig"[..]);
        let req = Value::Record(vec![
            ("path".into(), Value::String("dup".into())),
            ("data".into(), Value::Bytes(b"new".to_vec().into())),
            (
                "mode".into(),
                Value::Variant {
                    discriminant: "create".into(),
                    payload: None,
                },
            ),
        ]);
        let out = call(&s, "put-many", vec![Value::List(vec![req])]).await;
        match out {
            Value::List(items) => match &items[0] {
                Value::Result(Err(Some(payload))) => {
                    if let Value::Variant { discriminant, .. } = payload.as_ref() {
                        assert_eq!(discriminant, "already-exists");
                    }
                }
                other => panic!("got {other:?}"),
            },
            other => panic!("got {other:?}"),
        }
        assert_eq!(s.peek("dup").unwrap(), b"orig");
    }

    #[tokio::test]
    async fn get_range_many_returns_per_req_slice() {
        let s = MemoryObjectStore::default();
        s.seed("k", &b"0123456789"[..]);
        let req = |offset: u64, length: u64| {
            Value::Record(vec![
                ("path".into(), Value::String("k".into())),
                ("offset".into(), Value::U64(offset)),
                ("length".into(), Value::U64(length)),
            ])
        };
        let out = call(
            &s,
            "get-range-many",
            vec![Value::List(vec![req(0, 3), req(5, 5)])],
        )
        .await;
        match out {
            Value::List(items) => {
                assert_eq!(items.len(), 2);
                if let Value::Result(Ok(Some(payload))) = &items[0] {
                    if let Value::Bytes(b) = payload.as_ref() {
                        assert_eq!(&**b, b"012");
                    }
                }
                if let Value::Result(Ok(Some(payload))) = &items[1] {
                    if let Value::Bytes(b) = payload.as_ref() {
                        assert_eq!(&**b, b"56789");
                    }
                }
            }
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn list_many_returns_per_prefix_metas() {
        let s = MemoryObjectStore::default();
        s.seed("a/1", &b"x"[..]);
        s.seed("a/2", &b"x"[..]);
        s.seed("b/1", &b"x"[..]);
        let out = call(
            &s,
            "list-many",
            vec![Value::List(vec![
                Value::Option(Some(Box::new(Value::String("a/".into())))),
                Value::Option(Some(Box::new(Value::String("b/".into())))),
                Value::Option(None),
            ])],
        )
        .await;
        match out {
            Value::List(items) => {
                assert_eq!(items.len(), 3);
                if let Value::Result(Ok(Some(payload))) = &items[0] {
                    if let Value::List(metas) = payload.as_ref() {
                        assert_eq!(metas.len(), 2);
                    }
                }
                if let Value::Result(Ok(Some(payload))) = &items[1] {
                    if let Value::List(metas) = payload.as_ref() {
                        assert_eq!(metas.len(), 1);
                    }
                }
                if let Value::Result(Ok(Some(payload))) = &items[2] {
                    if let Value::List(metas) = payload.as_ref() {
                        assert_eq!(metas.len(), 3);
                    }
                }
            }
            other => panic!("got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unknown_method_returns_runtime_error() {
        let s = MemoryObjectStore::default();
        let mut fake = FakeCtx;
        let mut ctx = HostCallContext::new(&mut fake);
        let err = s.call(&mut ctx, "bogus", vec![]).await.unwrap_err();
        // The #[host_iface]-generated dispatcher produces its own
        // "unknown method" error message; check for the method name
        // to remain framing-agnostic.
        assert!(err.to_string().contains("bogus"));
    }

    #[tokio::test]
    async fn install_on_registers_at_expected_interface() {
        let s = MemoryObjectStore::new();
        let _imports = s.install_on(HostImports::new());
        // HostImports is opaque; the register call succeeding is
        // the observable contract.
    }
}
