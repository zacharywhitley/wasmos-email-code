//! ADR-0029 abstraction-side satisfier for
//! `cognition:artifact-source@1.0.0` — §32/§33 of
//! `docs/spec/cognition-llm-runtime.md`.
//!
//! Bridges `cognition_llm::LazyArtifact` (Rust trait) into the
//! WIT `artifact-source` resource so guest components (LLM
//! engines, image runners) can consume model artifacts lazily
//! via the WIT shape.
//!
//! ## Wiring
//!
//! Embedders register a backend ([`ArtifactSourceBackend`]) with
//! the handler, then install the handler onto a
//! [`wasmos_runtime_api::HostImports`]:
//!
//! ```ignore
//! use cognition_artifact_source_host::{
//!     ArtifactSourceBackend, ArtifactSourceError, ArtifactSourceHost,
//! };
//! use cognition_llm::{FileArtifact, LazyArtifact};
//! use wasmos_runtime_api::HostImports;
//!
//! struct DiskBackend { /* catalog of name → path */ }
//! impl ArtifactSourceBackend for DiskBackend {
//!     fn lookup(
//!         &self,
//!         name: &str,
//!         _hint: &str,
//!     ) -> Result<Box<dyn LazyArtifact>, ArtifactSourceError> {
//!         // resolve `name` from the catalog, open as FileArtifact
//!         todo!()
//!     }
//! }
//!
//! let imports = ArtifactSourceHost::new(DiskBackend {})
//!     .install_on(HostImports::new());
//! // then attach `imports` to the ExecutionContext at instantiate time
//! ```
//!
//! ## Resource lifecycle
//!
//! `lookup()` allocates a fresh 32-bit `rep`, stores the resolved
//! `Box<dyn LazyArtifact>` in a per-handler side table (keyed by
//! `rep`), and hands the guest a `Resource<ArtifactSourceEntry>`.
//! Guests call `len() / read-range() / read-all() / identity()`
//! on that handle; the dispatch extracts the `rep` via
//! `Resource::handle()` and looks the entry back up in the side
//! table. Explicit `[resource-drop]` fires when the guest
//! releases the handle — the side-table entry is removed, which
//! drops the boxed `LazyArtifact` (which drops the underlying
//! mmap / file handle / in-memory vec).
//!
//! ## Concurrency
//!
//! The WIT contract says "concurrent reads on the same resource
//! are host-defined." This bridge takes the permissive path: no
//! internal locking on `read_range` / `read_all` — each
//! `LazyArtifact` impl decides. `FileArtifact` opens per call
//! (thread-safe), `MmapArtifact` reads from an immutable mapping
//! (thread-safe), `InMemoryArtifact` slices out of an
//! `Arc<Vec<u8>>` (thread-safe). A caller shipping a bespoke
//! `LazyArtifact` that isn't `Send + Sync` won't even compile
//! against `Box<dyn LazyArtifact>`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitRecord, WitVariant,
};

use cognition_llm::{LazyArtifact, LazyArtifactError};

/// Canonical interface name the guest imports and this handler
/// registers under.
pub const INTERFACE_NAME: &str = "cognition:artifact-source/types@1.0.0";

// ── WIT mirror types ───────────────────────────────────────────

/// Mirror of `cognition:artifact-source/types.artifact-source-error`.
/// Four arms — one `not-found` for lookup misses, two with a detail
/// record, one carrying a host-defined string.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum ArtifactSourceError {
    /// `lookup()` did not resolve the given `(name, hint)` pair.
    NotFound,
    /// Range exceeded the artifact's length.
    OutOfRange(OutOfRangeDetail),
    /// Underlying store is unavailable (network / disk / permission).
    IoError(String),
    /// Verification failed — digest mismatch between what the source
    /// served and what was expected.
    DigestMismatch(DigestMismatchDetail),
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct OutOfRangeDetail {
    pub offset: u64,
    pub length: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct DigestMismatchDetail {
    pub expected: String,
    pub actual: String,
}

// ── Backend trait + Resource marker ────────────────────────────

/// The embedder-supplied name resolver. Given a `name` and an
/// opaque `hint`, return either a boxed `LazyArtifact` (the host
/// will own + lifecycle it under a resource handle) or an
/// `ArtifactSourceError` classification.
///
/// Implementations run on the dispatch thread; they MAY block on
/// I/O (the dispatcher runs the backend outside the handler's own
/// mutex — see `lookup()` below).
pub trait ArtifactSourceBackend: Send + Sync {
    fn lookup(
        &self,
        name: &str,
        hint: &str,
    ) -> Result<Box<dyn LazyArtifact>, ArtifactSourceError>;
}

/// `HostResourceType` marker for the WIT `artifact-source`
/// resource. The `#[host_iface]` classifier routes
/// `Resource<ArtifactSourceEntry>` through the `HostCallContext`
/// typed-resource helpers.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "cognition:artifact-source/types", name = "artifact-source")]
pub struct ArtifactSourceEntry;

// ── Handler ────────────────────────────────────────────────────

struct Inner {
    backend: Arc<dyn ArtifactSourceBackend>,
    /// Monotonic rep allocator. Starts at 1 so rep 0 stays
    /// available as a sentinel.
    next_rep: u32,
    artifacts: HashMap<u32, Box<dyn LazyArtifact>>,
}

/// The abstraction-side host that satisfies
/// [`INTERFACE_NAME`]. Owns the backend + the per-instance side
/// table of resolved artifacts. `Send + Sync` because
/// [`wasmos_runtime_api::SyncHostCall`] requires it.
///
/// Construct via [`Self::new`], then wire onto a
/// [`HostImports`](wasmos_runtime_api::HostImports) via
/// [`Self::install_on`].
pub struct ArtifactSourceHost {
    inner: Mutex<Inner>,
}

impl ArtifactSourceHost {
    /// Wrap `backend` in a fresh handler. Each handler owns its
    /// own side table — one per instantiation.
    pub fn new(backend: impl ArtifactSourceBackend + 'static) -> Self {
        Self {
            inner: Mutex::new(Inner {
                backend: Arc::new(backend),
                next_rep: 1,
                artifacts: HashMap::new(),
            }),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    /// Returns the updated `HostImports` for chained-registration
    /// style.
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

/// `#[host_iface(sync)]` classifies each fn into a
/// `SyncMethodHandler`, generates `SyncHostCall::call` dispatch
/// keyed on the WIT method name, and routes
/// `[resource-drop]artifact-source` to the drop handler.
#[host_iface(sync)]
impl ArtifactSourceHost {
    /// `lookup(name, hint) -> result<artifact-source, artifact-source-error>`
    /// — resolve `name` through the backend, allocate a fresh
    /// [`ArtifactSourceEntry`] rep, stash the boxed artifact,
    /// hand the guest a handle.
    fn lookup(
        &self,
        _ctx: &mut HostCallContext<'_>,
        name: String,
        hint: String,
    ) -> RuntimeResult<Result<Resource<ArtifactSourceEntry>, ArtifactSourceError>> {
        // Clone the Arc under a short lock, then invoke the backend
        // without the mutex held — backends may block on I/O.
        let backend = {
            let g = self.inner.lock().unwrap();
            Arc::clone(&g.backend)
        };
        match backend.lookup(&name, &hint) {
            Ok(artifact) => {
                let mut g = self.inner.lock().unwrap();
                let rep = g.next_rep;
                g.next_rep = g.next_rep.wrapping_add(1);
                g.artifacts.insert(rep, artifact);
                Ok(Ok(Resource::<ArtifactSourceEntry>::from_raw(rep, true)))
            }
            Err(e) => Ok(Err(e)),
        }
    }

    /// `[method]artifact-source.len(self: artifact-source) -> u64`.
    #[method("[method]artifact-source.len")]
    fn artifact_source_len(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ArtifactSourceEntry>,
    ) -> RuntimeResult<u64> {
        let g = self.inner.lock().unwrap();
        g.artifacts
            .get(&self_.handle())
            .map(|a| a.len())
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "artifact-source: len() on unknown rep {}",
                    self_.handle()
                ))
            })
    }

    /// `[method]artifact-source.read-range(self, offset, length)
    ///   -> result<list<u8>, artifact-source-error>`.
    #[method("[method]artifact-source.read-range")]
    fn artifact_source_read_range(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ArtifactSourceEntry>,
        offset: u64,
        length: u64,
    ) -> RuntimeResult<Result<Vec<u8>, ArtifactSourceError>> {
        let rep = self_.handle();
        let g = self.inner.lock().unwrap();
        let artifact = g.artifacts.get(&rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "artifact-source: read-range() on unknown rep {rep}"
            ))
        })?;
        match artifact.read_range(offset, length) {
            Ok(bytes) => Ok(Ok(bytes)),
            Err(e) => Ok(Err(convert_error(&e))),
        }
    }

    /// `[method]artifact-source.read-all(self)
    ///   -> result<list<u8>, artifact-source-error>`.
    #[method("[method]artifact-source.read-all")]
    fn artifact_source_read_all(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ArtifactSourceEntry>,
    ) -> RuntimeResult<Result<Vec<u8>, ArtifactSourceError>> {
        let rep = self_.handle();
        let g = self.inner.lock().unwrap();
        let artifact = g.artifacts.get(&rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "artifact-source: read-all() on unknown rep {rep}"
            ))
        })?;
        match artifact.read_all() {
            Ok(bytes) => Ok(Ok(bytes)),
            Err(e) => Ok(Err(convert_error(&e))),
        }
    }

    /// `[method]artifact-source.identity(self) -> string`.
    #[method("[method]artifact-source.identity")]
    fn artifact_source_identity(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ArtifactSourceEntry>,
    ) -> RuntimeResult<String> {
        let g = self.inner.lock().unwrap();
        g.artifacts
            .get(&self_.handle())
            .map(|a| a.identity())
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "artifact-source: identity() on unknown rep {}",
                    self_.handle()
                ))
            })
    }

    /// `[resource-drop]artifact-source(rep)` — release the
    /// side-table entry when the guest gives up the handle. A
    /// missing entry is a no-op.
    #[method("[resource-drop]artifact-source")]
    fn artifact_source_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<ArtifactSourceEntry>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().unwrap();
        g.artifacts.remove(&rep.handle());
        Ok(())
    }
}

// ── helpers ────────────────────────────────────────────────────

fn convert_error(e: &LazyArtifactError) -> ArtifactSourceError {
    match e {
        LazyArtifactError::OutOfRange {
            offset,
            length,
            total,
        } => ArtifactSourceError::OutOfRange(OutOfRangeDetail {
            offset: *offset,
            length: *length,
            total: *total,
        }),
        LazyArtifactError::IoError(msg) => ArtifactSourceError::IoError(msg.clone()),
        LazyArtifactError::DigestMismatch { expected, actual } => {
            ArtifactSourceError::DigestMismatch(DigestMismatchDetail {
                expected: expected.clone(),
                actual: actual.clone(),
            })
        }
    }
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_llm::InMemoryArtifact;
    use wasmos_runtime_api::{HostCallCtxImpl, SyncHostCall, Value};

    /// Backend built from an in-memory map: `name` → `bytes`,
    /// paired with the identity string a `lookup()` miss returns.
    struct MapBackend {
        entries: HashMap<String, (Vec<u8>, String)>,
    }

    impl MapBackend {
        fn new() -> Self {
            let entries: HashMap<String, (Vec<u8>, String)> = [
                (
                    "model.onnx".to_string(),
                    (b"onnx bytes".to_vec(), "sha256:onnx".to_string()),
                ),
                (
                    "tokenizer.json".to_string(),
                    (
                        b"{\"vocab\":[]}".to_vec(),
                        "sha256:tokenizer".to_string(),
                    ),
                ),
            ]
            .into_iter()
            .collect();
            Self { entries }
        }
    }

    impl ArtifactSourceBackend for MapBackend {
        fn lookup(
            &self,
            name: &str,
            _hint: &str,
        ) -> Result<Box<dyn LazyArtifact>, ArtifactSourceError> {
            match self.entries.get(name) {
                Some((bytes, identity)) => {
                    Ok(Box::new(InMemoryArtifact::new(bytes.clone(), identity.clone())))
                }
                None => Err(ArtifactSourceError::NotFound),
            }
        }
    }

    /// Ctx that mints synthetic `(store_id, handle_id) → rep`
    /// mappings — mirrors `runtime/api/tests/host_iface_resource.rs`
    /// and the test ctx in `wasmos-artifact-service-host`.
    #[derive(Default)]
    struct StubCtxState {
        reps: HashMap<(u64, u64), u32>,
        next_handle: u64,
    }

    struct StubCtx {
        state: Arc<Mutex<StubCtxState>>,
    }

    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            rep: u32,
        ) -> RuntimeResult<Value> {
            let mut s = self.state.lock().unwrap();
            let handle_id = s.next_handle;
            s.next_handle += 1;
            let store_id = 0xCAFEu64;
            s.reps.insert((store_id, handle_id), rep);
            Ok(Value::Resource { store_id, handle_id })
        }
        fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
            let Value::Resource { store_id, handle_id } = value else {
                return Err(RuntimeError::msg(format!(
                    "stub resource_rep: expected Value::Resource, got {value:?}"
                )));
            };
            let s = self.state.lock().unwrap();
            s.reps.get(&(*store_id, *handle_id)).copied().ok_or_else(|| {
                RuntimeError::msg(format!(
                    "stub resource_rep: no rep for (store_id={store_id}, handle_id={handle_id})"
                ))
            })
        }
    }

    fn setup() -> (ArtifactSourceHost, Arc<Mutex<StubCtxState>>) {
        let handler = ArtifactSourceHost::new(MapBackend::new());
        (handler, Arc::new(Mutex::new(StubCtxState::default())))
    }

    fn ctx_from<'a>(state: &Arc<Mutex<StubCtxState>>) -> HostCallContext<'a> {
        let boxed: &'a mut StubCtx =
            Box::leak(Box::new(StubCtx { state: Arc::clone(state) }));
        HostCallContext::new(boxed)
    }

    #[test]
    fn install_registers_the_interface() {
        let handler = ArtifactSourceHost::new(MapBackend::new());
        let imports = handler.install_on(HostImports::new());
        assert!(
            imports.get(INTERFACE_NAME).is_some(),
            "handler should register under {INTERFACE_NAME}"
        );
    }

    #[test]
    fn lookup_returns_resource_for_known_name() {
        let (handler, state) = setup();
        let mut ctx = ctx_from(&state);
        let out = handler
            .call(
                &mut ctx,
                "lookup",
                vec![
                    Value::String("model.onnx".into()),
                    Value::String(String::new()),
                ],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                Value::Resource { .. } => {}
                other => panic!("expected inner Value::Resource, got {other:?}"),
            },
            other => panic!("expected Result(Ok(Some(Resource))), got {other:?}"),
        }
    }

    #[test]
    fn lookup_missing_returns_not_found_variant() {
        let (handler, state) = setup();
        let mut ctx = ctx_from(&state);
        let out = handler
            .call(
                &mut ctx,
                "lookup",
                vec![
                    Value::String("nope.bin".into()),
                    Value::String(String::new()),
                ],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant { discriminant, payload: None } => {
                    assert_eq!(discriminant, "not-found")
                }
                other => panic!("expected not-found variant, got {other:?}"),
            },
            other => panic!("expected Result(Err(Some(not-found))), got {other:?}"),
        }
    }

    #[test]
    fn len_reports_backing_size() {
        let (handler, state) = setup();
        let mut ctx = ctx_from(&state);
        let lookup_out = handler
            .call(
                &mut ctx,
                "lookup",
                vec![
                    Value::String("model.onnx".into()),
                    Value::String(String::new()),
                ],
            )
            .expect("lookup");
        let handle = match lookup_out.as_slice() {
            [Value::Result(Ok(Some(h)))] => (**h).clone(),
            other => panic!("unexpected lookup shape: {other:?}"),
        };
        let out = handler
            .call(&mut ctx, "[method]artifact-source.len", vec![handle])
            .expect("len");
        match out.as_slice() {
            [Value::U64(n)] => assert_eq!(*n, b"onnx bytes".len() as u64),
            other => panic!("expected Value::U64, got {other:?}"),
        }
    }

    #[test]
    fn read_range_returns_slice() {
        let (handler, state) = setup();
        let mut ctx = ctx_from(&state);
        let lookup_out = handler
            .call(
                &mut ctx,
                "lookup",
                vec![
                    Value::String("tokenizer.json".into()),
                    Value::String(String::new()),
                ],
            )
            .expect("lookup");
        let handle = match lookup_out.as_slice() {
            [Value::Result(Ok(Some(h)))] => (**h).clone(),
            other => panic!("unexpected lookup shape: {other:?}"),
        };
        let out = handler
            .call(
                &mut ctx,
                "[method]artifact-source.read-range",
                vec![handle, Value::U64(2), Value::U64(5)],
            )
            .expect("read-range");
        match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                Value::List(items) => {
                    let bytes: Vec<u8> = items
                        .iter()
                        .map(|v| match v {
                            Value::U8(b) => *b,
                            other => panic!("expected Value::U8, got {other:?}"),
                        })
                        .collect();
                    // Offset 2, length 5 of `{"vocab":[]}` → `vocab`.
                    assert_eq!(bytes, b"vocab".to_vec());
                }
                other => panic!("expected Value::List, got {other:?}"),
            },
            other => panic!("expected Result(Ok(list)), got {other:?}"),
        }
    }

    #[test]
    fn read_range_out_of_bounds_maps_to_wit_variant() {
        let (handler, state) = setup();
        let mut ctx = ctx_from(&state);
        let lookup_out = handler
            .call(
                &mut ctx,
                "lookup",
                vec![
                    Value::String("model.onnx".into()),
                    Value::String(String::new()),
                ],
            )
            .expect("lookup");
        let handle = match lookup_out.as_slice() {
            [Value::Result(Ok(Some(h)))] => (**h).clone(),
            other => panic!("unexpected lookup shape: {other:?}"),
        };
        let out = handler
            .call(
                &mut ctx,
                "[method]artifact-source.read-range",
                vec![handle, Value::U64(5), Value::U64(100)],
            )
            .expect("read-range");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant { discriminant, payload: Some(_) } => {
                    assert_eq!(discriminant, "out-of-range");
                }
                other => panic!("expected out-of-range variant, got {other:?}"),
            },
            other => panic!("expected Result(Err(...)), got {other:?}"),
        }
    }

    #[test]
    fn read_all_returns_whole_artifact() {
        let (handler, state) = setup();
        let mut ctx = ctx_from(&state);
        let lookup_out = handler
            .call(
                &mut ctx,
                "lookup",
                vec![
                    Value::String("model.onnx".into()),
                    Value::String(String::new()),
                ],
            )
            .expect("lookup");
        let handle = match lookup_out.as_slice() {
            [Value::Result(Ok(Some(h)))] => (**h).clone(),
            other => panic!("unexpected lookup shape: {other:?}"),
        };
        let out = handler
            .call(&mut ctx, "[method]artifact-source.read-all", vec![handle])
            .expect("read-all");
        match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                Value::List(items) => {
                    let bytes: Vec<u8> = items
                        .iter()
                        .map(|v| match v {
                            Value::U8(b) => *b,
                            other => panic!("expected Value::U8, got {other:?}"),
                        })
                        .collect();
                    assert_eq!(bytes, b"onnx bytes".to_vec());
                }
                other => panic!("expected Value::List, got {other:?}"),
            },
            other => panic!("expected Result(Ok(list)), got {other:?}"),
        }
    }

    #[test]
    fn identity_passes_through() {
        let (handler, state) = setup();
        let mut ctx = ctx_from(&state);
        let lookup_out = handler
            .call(
                &mut ctx,
                "lookup",
                vec![
                    Value::String("tokenizer.json".into()),
                    Value::String(String::new()),
                ],
            )
            .expect("lookup");
        let handle = match lookup_out.as_slice() {
            [Value::Result(Ok(Some(h)))] => (**h).clone(),
            other => panic!("unexpected lookup shape: {other:?}"),
        };
        let out = handler
            .call(&mut ctx, "[method]artifact-source.identity", vec![handle])
            .expect("identity");
        match out.as_slice() {
            [Value::String(s)] => assert_eq!(s, "sha256:tokenizer"),
            other => panic!("expected Value::String, got {other:?}"),
        }
    }

    #[test]
    fn on_resource_drop_removes_side_table_entry() {
        let (handler, state) = setup();
        let mut ctx = ctx_from(&state);
        // Lookup mints a handle + a side-table entry.
        let _ = handler
            .call(
                &mut ctx,
                "lookup",
                vec![
                    Value::String("model.onnx".into()),
                    Value::String(String::new()),
                ],
            )
            .expect("lookup");
        assert_eq!(handler.inner.lock().unwrap().artifacts.len(), 1);
        let rep = *handler
            .inner
            .lock()
            .unwrap()
            .artifacts
            .keys()
            .next()
            .expect("one entry");
        handler
            .on_resource_drop(&mut ctx, "artifact-source", rep)
            .expect("drop");
        assert_eq!(
            handler.inner.lock().unwrap().artifacts.len(),
            0,
            "drop should evict the side-table entry"
        );
    }

    #[test]
    fn error_conversion_covers_every_variant() {
        let oor = LazyArtifactError::OutOfRange { offset: 1, length: 2, total: 3 };
        assert!(matches!(
            convert_error(&oor),
            ArtifactSourceError::OutOfRange(_)
        ));
        let io = LazyArtifactError::IoError("net drop".into());
        match convert_error(&io) {
            ArtifactSourceError::IoError(m) => assert!(m.contains("net drop")),
            other => panic!("expected IoError, got {other:?}"),
        }
        let dm = LazyArtifactError::DigestMismatch {
            expected: "e".into(),
            actual: "a".into(),
        };
        assert!(matches!(
            convert_error(&dm),
            ArtifactSourceError::DigestMismatch(_)
        ));
    }
}
