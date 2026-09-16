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
//! # Scope of this cut (2026-09-16)
//!
//! The five load-bearing methods land end-to-end:
//! `get` / `put` / `delete` / `head` / `list-objects`.
//! The nine batch and copy variants
//! (`get-range` / `copy` / `copy-if-not-exists` /
//! `get-many` / `get-range-many` / `head-many` /
//! `put-many` / `delete-many` / `list-many`) stub out with
//! `StoreError::NotImplemented` — enough for the composition
//! pattern to run against slatedb workloads that don't reach
//! the batch surface; the fill-in per method is mechanical
//! when a workload asks.

#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use wasmos_runtime_api::{HostCall, HostCallContext, HostImports, RuntimeResult, Value};

/// Canonical WIT interface name — the same string a wasmos
/// consumer passes to [`HostImports::register`].
pub const INTERFACE_NAME: &str = "zerofs:component/object-store@0.1.0";

// ─── Store errors ─────────────────────────────────────────────────

/// Mirror of `zerofs:component/object-store.store-error`. Kept
/// as a plain enum here (the WIT-derive path lands with the
/// full 14-method surface); for the initial cut every method
/// hand-lowers its outcome into a WIT variant.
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
    /// Any other failure.
    Other(String),
}

impl StoreError {
    /// Discriminant case name matching the WIT `store-error`
    /// variant. The `#[host_iface]` macro will do this
    /// derivation automatically once the full surface lands;
    /// hand-rolled here because this cut goes through
    /// `Value::Variant` construction directly.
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

// ─── The stored object ─────────────────────────────────────────────

/// One row in the memory store: the bytes plus the derived
/// metadata. `e_tag` is a monotonically-increasing counter
/// rendered as a decimal string; `version` mirrors it (SlateDB
/// / ZeroFS treat the two as interchangeable in the batch API).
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

    fn meta(&self, path: &str) -> Value {
        Value::Record(vec![
            ("location".into(), Value::String(path.to_string())),
            ("size".into(), Value::U64(self.bytes.len() as u64)),
            (
                "last-modified-ns".into(),
                Value::S64(self.last_modified_ns),
            ),
            (
                "e-tag".into(),
                Value::Option(Some(Box::new(Value::String(self.e_tag.clone())))),
            ),
            (
                "version".into(),
                Value::Option(Some(Box::new(Value::String(self.version.clone())))),
            ),
        ])
    }

    fn put_result(&self) -> Value {
        Value::Record(vec![
            (
                "e-tag".into(),
                Value::Option(Some(Box::new(Value::String(self.e_tag.clone())))),
            ),
            (
                "version".into(),
                Value::Option(Some(Box::new(Value::String(self.version.clone())))),
            ),
        ])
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
        inner.rows.insert(path.into(), Row::new(bytes.into(), seq, 0));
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
}

// ─── Wire helpers ─────────────────────────────────────────────────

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

// ─── HostCall dispatcher ─────────────────────────────────────────

#[async_trait]
impl HostCall for MemoryObjectStore {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let result = match method {
            "get" => {
                let path = expect_string(require_arg(&args, 0, method)?, method, 0)?;
                let inner = self.inner.lock().unwrap();
                match inner.rows.get(&path) {
                    Some(row) => ok_bytes(row.bytes.clone()),
                    None => err_store(StoreError::NotFound(path)),
                }
            }
            "put" => {
                let path = expect_string(require_arg(&args, 0, method)?, method, 0)?;
                let data = expect_bytes_or_list(require_arg(&args, 1, method)?, method, 1)?;
                // arg 2 is `put-mode` — we honour "create" (fail
                // if exists) and treat every other variant as
                // unconditional overwrite for this cut. Update-
                // preconditions with e-tag/version land alongside
                // the batch surface.
                let mut inner = self.inner.lock().unwrap();
                let mode_is_create = matches!(
                    args.get(2),
                    Some(Value::Variant { discriminant, .. }) if discriminant == "create"
                );
                if mode_is_create && inner.rows.contains_key(&path) {
                    err_store(StoreError::AlreadyExists(path))
                } else {
                    let seq = inner.next_seq;
                    inner.next_seq += 1;
                    let row = Row::new(data, seq, 0);
                    let out = row.put_result();
                    inner.rows.insert(path, row);
                    ok_record(out)
                }
            }
            "delete" => {
                let path = expect_string(require_arg(&args, 0, method)?, method, 0)?;
                let mut inner = self.inner.lock().unwrap();
                if inner.rows.remove(&path).is_some() {
                    ok_unit()
                } else {
                    err_store(StoreError::NotFound(path))
                }
            }
            "head" => {
                let path = expect_string(require_arg(&args, 0, method)?, method, 0)?;
                let inner = self.inner.lock().unwrap();
                match inner.rows.get(&path) {
                    Some(row) => ok_record(row.meta(&path)),
                    None => err_store(StoreError::NotFound(path)),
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
                let inner = self.inner.lock().unwrap();
                let metas: Vec<Value> = inner
                    .rows
                    .iter()
                    .filter(|(p, _)| {
                        prefix
                            .as_ref()
                            .map(|pref| p.starts_with(pref))
                            .unwrap_or(true)
                    })
                    .map(|(p, r)| r.meta(p))
                    .collect();
                Value::Result(Ok(Some(Box::new(Value::List(metas)))))
            }
            // Batch + copy variants stub out for this cut. Every
            // caller reaches `not-implemented` once — enough to
            // prove the wiring; per-method fill-in when a workload
            // asks.
            "get-range" | "copy" | "copy-if-not-exists" | "get-many" | "get-range-many"
            | "head-many" | "put-many" | "delete-many" | "list-many" => err_store(
                StoreError::NotImplemented(format!("{method} — see wasmos-object-store-memory")),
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

    fn ok(val: Value) -> Value {
        Value::Result(Ok(Some(Box::new(val))))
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
    async fn stubs_return_not_implemented() {
        let s = MemoryObjectStore::default();
        for method in [
            "get-range",
            "copy",
            "copy-if-not-exists",
            "get-many",
            "get-range-many",
            "head-many",
            "put-many",
            "delete-many",
            "list-many",
        ] {
            // Args don't matter for the stub path.
            let out = call(&s, method, vec![]).await;
            match out {
                Value::Result(Err(Some(payload))) => {
                    if let Value::Variant { discriminant, .. } = *payload {
                        assert_eq!(discriminant, "not-implemented");
                    }
                }
                other => panic!("{method}: expected not-implemented, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn unknown_method_returns_runtime_error() {
        let s = MemoryObjectStore::default();
        let mut fake = FakeCtx;
        let mut ctx = HostCallContext::new(&mut fake);
        let err = s.call(&mut ctx, "bogus", vec![]).await.unwrap_err();
        assert!(err.to_string().contains("unknown method"));
    }

    #[tokio::test]
    async fn install_on_registers_at_expected_interface() {
        let s = MemoryObjectStore::new();
        let _imports = s.install_on(HostImports::new());
        // HostImports is opaque; the register call succeeding is
        // the observable contract.
    }

    // Silence unused-import lint on `ok`.
    #[allow(dead_code)]
    fn _keep_ok() {
        let _ = ok(Value::Bool(true));
    }
}
