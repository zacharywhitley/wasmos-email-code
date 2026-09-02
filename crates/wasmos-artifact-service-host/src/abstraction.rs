//! ADR-0029 abstraction-side satisfier for
//! `host:artifact-service/service@0.2.1`.
//!
//! Sibling to the wasmtime-bindgen path in [`crate`]. Wraps the same
//! [`crate::HostArtifactServiceBackend`] trait but exposes it as a
//! [`wasmos_runtime_api::SyncHostCall`] handler installed on the
//! consumer's [`HostImports`] rather than on a raw wasmtime
//! [`Linker`](wasmtime::component::Linker). Consumers on the
//! abstraction path (e.g. cognition's `-wasmos-linked` crates
//! post-port) reach for [`HostArtifactServiceHost::install_on`] where
//! they would previously have called
//! [`crate::add_to_linker`](crate::add_to_linker).
//!
//! ## Wire shape
//!
//! The WIT interface is unchanged (`wit/deps/host-artifact-service/
//! service.wit`, ADR-0028 @0.2.1). This module ships wasmos-native
//! mirror types [`ArtifactError`] + [`ArtifactManifest`] carrying the
//! `#[derive(WitVariant/WitRecord)]` derives the abstraction dispatch
//! needs; `From` impls convert to/from the wasmtime-bindgen types in
//! the parent module so backend impls stay portable across both
//! paths.
//!
//! ## Resource lifecycle
//!
//! Each `lookup()` allocates a fresh 32-bit `rep`, stores the
//! resolved [`ArtifactState`] in a per-instance side table (keyed by
//! `rep`), and hands the guest a [`Resource<ArtifactResource>`].
//! Guests call `manifest()` / `read()` on that handle; the dispatch
//! extracts the `rep` via [`Resource::handle`] and looks the state
//! back up in the side table. Explicit `[resource-drop]` fires when
//! the guest releases the handle — the side-table entry is removed.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitRecord, WitVariant,
};

use crate::HostArtifactServiceBackend;

/// Canonical interface name the guest imports and this handler
/// registers under. Exposed so callers building bespoke
/// [`HostImports`] compositions can reference the same string
/// [`HostArtifactServiceHost::install_on`] uses internally.
pub const INTERFACE_NAME: &str = "host:artifact-service/service@0.2.1";

// ── WIT mirror types ────────────────────────────────────────────────

/// Mirror of the WIT `host:artifact-service/service.artifact-error`
/// variant. Kept parallel to the wasmtime-bindgen
/// [`crate::ArtifactError`] so `#[derive(WitVariant)]` can apply
/// (the bindgen-generated type is opaque generated code and can't be
/// annotated). `From` impls in both directions keep backend code
/// portable across the two paths.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum ArtifactError {
    /// No source known to the host serves this name.
    NotFound,
    /// Bytes were retrieved but integrity check rejected them.
    Integrity(String),
    /// Host-side transport failure (network, disk, permission).
    Io(String),
    /// Artifact exists but exceeds a host-configured size limit.
    ResourceExhausted,
    /// Anything the host cannot classify.
    Internal(String),
}

impl From<crate::ArtifactError> for ArtifactError {
    fn from(e: crate::ArtifactError) -> Self {
        match e {
            crate::ArtifactError::NotFound => ArtifactError::NotFound,
            crate::ArtifactError::Integrity(s) => ArtifactError::Integrity(s),
            crate::ArtifactError::Io(s) => ArtifactError::Io(s),
            crate::ArtifactError::ResourceExhausted => ArtifactError::ResourceExhausted,
            crate::ArtifactError::Internal(s) => ArtifactError::Internal(s),
        }
    }
}

impl From<ArtifactError> for crate::ArtifactError {
    fn from(e: ArtifactError) -> Self {
        match e {
            ArtifactError::NotFound => crate::ArtifactError::NotFound,
            ArtifactError::Integrity(s) => crate::ArtifactError::Integrity(s),
            ArtifactError::Io(s) => crate::ArtifactError::Io(s),
            ArtifactError::ResourceExhausted => crate::ArtifactError::ResourceExhausted,
            ArtifactError::Internal(s) => crate::ArtifactError::Internal(s),
        }
    }
}

/// Mirror of the WIT `host:artifact-service/service.artifact-manifest`
/// record. Same shape as the wasmtime-bindgen [`crate::ArtifactManifest`].
///
/// Field names are the Rust-idiomatic snake_case forms; the
/// `#[derive(WitRecord)]` macro auto-kebabs them
/// (`content_type` → `content-type`) at wire time.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ArtifactManifest {
    pub name: String,
    pub digest: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub role: Option<String>,
    pub source: Option<String>,
}

impl From<crate::ArtifactManifest> for ArtifactManifest {
    fn from(m: crate::ArtifactManifest) -> Self {
        Self {
            name: m.name,
            digest: m.digest,
            size: m.size,
            content_type: m.content_type,
            role: m.role,
            source: m.source,
        }
    }
}

impl From<ArtifactManifest> for crate::ArtifactManifest {
    fn from(m: ArtifactManifest) -> Self {
        Self {
            name: m.name,
            digest: m.digest,
            size: m.size,
            content_type: m.content_type,
            role: m.role,
            source: m.source,
        }
    }
}

// ── Resource marker + side-table state ─────────────────────────────

/// `HostResourceType` marker for the WIT `artifact` resource.
/// Consumers accept `Resource<ArtifactResource>` in handler
/// signatures; the `#[host_iface]` classifier routes the
/// `ArtifactResource` through the `HostCallContext` typed-resource
/// helpers.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "host:artifact-service/service", name = "artifact")]
pub struct ArtifactResource;

/// Per-rep side-table state. Owned by the [`HostArtifactServiceHost`]
/// via `Arc<Mutex<HostArtifactServiceInner>>`.
struct ArtifactState {
    manifest: ArtifactManifest,
    /// Opaque hint the guest passed at `lookup()`. Retained so the
    /// backend can re-consult it during a lazy `read()`.
    hint: String,
    /// Populated on first `read()`. Held in the state so a second
    /// `read()` on the same handle is a memcpy, not another
    /// backend hit.
    bytes: Option<Vec<u8>>,
}

struct HostArtifactServiceInner {
    backend: Arc<dyn HostArtifactServiceBackend + Send + Sync>,
    /// Monotonic rep allocator. Starts at 1 so a rep of 0 stays
    /// available as a sentinel for callers that need one.
    next_rep: u32,
    artifacts: HashMap<u32, ArtifactState>,
}

// ── Handler ────────────────────────────────────────────────────────

/// The abstraction-side host that satisfies
/// [`INTERFACE_NAME`](`INTERFACE_NAME`). Owns the backend + the
/// per-instance side table of resolved artifacts. `Send + Sync`
/// because [`wasmos_runtime_api::SyncHostCall`] requires it.
///
/// Construct via [`Self::new`], then wire onto a
/// [`HostImports`](wasmos_runtime_api::HostImports) via
/// [`Self::install_on`].
///
/// Consumer example (mirrors what a cognition `-wasmos-linked`
/// crate does after the ADR-0029 port lands):
///
/// ```ignore
/// use wasmos_artifact_service_host::{FsRootBackend, abstraction::HostArtifactServiceHost};
/// use wasmos_runtime_api::HostImports;
///
/// let backend = FsRootBackend::new(model_dir.clone());
/// let handler = HostArtifactServiceHost::new(backend);
/// let imports = handler.install_on(HostImports::new());
/// // then attach `imports` to the ExecutionContext at instantiate time
/// ```
pub struct HostArtifactServiceHost {
    inner: Mutex<HostArtifactServiceInner>,
}

impl HostArtifactServiceHost {
    /// Wrap `backend` in a fresh handler. Each handler owns its own
    /// side table — one per instantiation, matching the per-instance
    /// [`crate::HostArtifactServiceCtx`] pattern on the wasmtime path.
    pub fn new(backend: impl HostArtifactServiceBackend + Send + Sync + 'static) -> Self {
        Self {
            inner: Mutex::new(HostArtifactServiceInner {
                backend: Arc::new(backend),
                next_rep: 1,
                artifacts: HashMap::new(),
            }),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    /// Returns the updated `HostImports` for the standard chained-
    /// registration style ducklink + girder use for their own
    /// wasmos-native handlers. Consumers build one handler per
    /// instantiation (matching the per-instance
    /// [`crate::HostArtifactServiceCtx`] pattern on the wasmtime path)
    /// and hand it here.
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

/// Wasmos-native handler impl. The `#[host_iface(sync)]` macro
/// classifies each fn into a `SyncMethodHandler`, generates
/// `SyncHostCall::call` dispatch keyed on the WIT method name,
/// and routes `[resource-drop]artifact` to the drop handler.
#[host_iface(sync)]
impl HostArtifactServiceHost {
    /// `lookup(name, hint) -> result<artifact, artifact-error>` —
    /// resolve `name` through the backend, allocate a fresh
    /// [`ArtifactResource`] rep, stash the resolved manifest, hand
    /// the guest a handle. Bytes stay unfetched until `read()`.
    fn lookup(
        &self,
        _ctx: &mut HostCallContext<'_>,
        name: String,
        hint: String,
    ) -> RuntimeResult<Result<Resource<ArtifactResource>, ArtifactError>> {
        // Backend calls happen OUTSIDE the mutex — backends may
        // block on I/O, and holding the mutex across I/O would
        // stall unrelated `manifest()`/`read()`/`list-artifacts()`
        // calls. Backend is an Arc<dyn ...>, cheap to clone under
        // a short lock.
        let backend = {
            let g = self.inner.lock().unwrap();
            Arc::clone(&g.backend)
        };
        match backend.lookup(&name, &hint) {
            Ok(bindgen_manifest) => {
                let manifest: ArtifactManifest = bindgen_manifest.into();
                let mut g = self.inner.lock().unwrap();
                let rep = g.next_rep;
                g.next_rep = g.next_rep.wrapping_add(1);
                g.artifacts.insert(
                    rep,
                    ArtifactState {
                        manifest,
                        hint,
                        bytes: None,
                    },
                );
                Ok(Ok(Resource::<ArtifactResource>::from_raw(rep, true)))
            }
            Err(e) => Ok(Err(e.into())),
        }
    }

    /// `list-artifacts() -> list<artifact-manifest>` — snapshot of
    /// what the backend is willing to resolve right now. Not a
    /// discovery API; see the WIT for the semantics.
    #[method("list-artifacts")]
    fn list_artifacts(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Vec<ArtifactManifest>> {
        let backend = {
            let g = self.inner.lock().unwrap();
            Arc::clone(&g.backend)
        };
        Ok(backend.list_artifacts().into_iter().map(Into::into).collect())
    }

    /// `[method]artifact.manifest(self: artifact) -> artifact-manifest`
    /// — cheap side-table lookup; hosts MUST NOT do I/O per the WIT.
    /// A rep the side table doesn't know about surfaces as a
    /// `RuntimeError` (guest-visible trap), because the guest can
    /// only get here holding a handle we minted — a missing entry
    /// is a bookkeeping bug on our side, not a guest-observable
    /// error variant.
    #[method("[method]artifact.manifest")]
    fn artifact_manifest(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ArtifactResource>,
    ) -> RuntimeResult<ArtifactManifest> {
        let g = self.inner.lock().unwrap();
        g.artifacts
            .get(&self_.handle())
            .map(|s| s.manifest.clone())
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "artifact-service: manifest() on unknown resource rep {}",
                    self_.handle()
                ))
            })
    }

    /// `[method]artifact.read(self: artifact) -> result<list<u8>,
    /// artifact-error>` — buffered read. First hit fetches through
    /// the backend and caches the bytes in the side-table entry;
    /// subsequent hits are a memcpy.
    ///
    /// The backend call happens outside the mutex (same reason as
    /// `lookup`). Missing side-table entry surfaces as
    /// `Internal(...)` on the WIT error side so a guest sees a
    /// classified error rather than a trap — the WIT already has
    /// the `internal(string)` arm for cases the host can't attribute
    /// to any other bucket.
    #[method("[method]artifact.read")]
    fn artifact_read(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ArtifactResource>,
    ) -> RuntimeResult<Result<Vec<u8>, ArtifactError>> {
        let rep = self_.handle();
        // Fast path: cached hit under a short lock.
        {
            let g = self.inner.lock().unwrap();
            match g.artifacts.get(&rep) {
                Some(state) => {
                    if let Some(bytes) = &state.bytes {
                        return Ok(Ok(bytes.clone()));
                    }
                }
                None => {
                    return Ok(Err(ArtifactError::Internal(format!(
                        "artifact-service: read() on unknown resource rep {rep}"
                    ))));
                }
            }
        }
        // Slow path: fetch through backend. Grab name+hint+backend
        // under a short lock, release, hit the backend.
        let (backend, name, hint) = {
            let g = self.inner.lock().unwrap();
            let state = g.artifacts.get(&rep).ok_or_else(|| {
                RuntimeError::msg(format!(
                    "artifact-service: read() rep {rep} vanished mid-call"
                ))
            })?;
            (
                Arc::clone(&g.backend),
                state.manifest.name.clone(),
                state.hint.clone(),
            )
        };
        match backend.read(&name, &hint) {
            Ok(bytes) => {
                // Cache under a short lock — the entry may have been
                // dropped concurrently by [resource-drop]; that's fine,
                // just skip caching and return the bytes.
                let mut g = self.inner.lock().unwrap();
                if let Some(state) = g.artifacts.get_mut(&rep) {
                    state.bytes = Some(bytes.clone());
                }
                Ok(Ok(bytes))
            }
            Err(e) => Ok(Err(e.into())),
        }
    }

    /// `[resource-drop]artifact(rep)` — release the side-table entry
    /// when the guest gives up the handle. A missing entry is a
    /// no-op — either the guest dropped a handle we never minted
    /// (shouldn't happen; would surface as a wasmtime bookkeeping
    /// bug) or the entry was already removed by an explicit release
    /// path (there is none today).
    #[method("[resource-drop]artifact")]
    fn artifact_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<ArtifactResource>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().unwrap();
        g.artifacts.remove(&rep.handle());
        Ok(())
    }
}

// ── Tests ──────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wasmos_runtime_api::{HostCallCtxImpl, SyncHostCall, Value};

    /// In-memory backend mirroring the `HostArtifactServiceBackend`
    /// trait's shape, with a counter so we can assert cache hits
    /// (`read()` only fires the backend once per rep).
    struct MockBackend {
        entries: HashMap<String, Vec<u8>>,
        read_calls: Arc<AtomicUsize>,
    }

    impl MockBackend {
        fn new() -> (Self, Arc<AtomicUsize>) {
            let counter = Arc::new(AtomicUsize::new(0));
            let entries: HashMap<String, Vec<u8>> = [
                ("model.onnx".to_string(), b"onnx bytes".to_vec()),
                ("tokenizer.json".to_string(), b"{\"vocab\":[]}".to_vec()),
            ]
            .into_iter()
            .collect();
            (
                Self {
                    entries,
                    read_calls: Arc::clone(&counter),
                },
                counter,
            )
        }
    }

    impl HostArtifactServiceBackend for MockBackend {
        fn lookup(
            &self,
            name: &str,
            _hint: &str,
        ) -> Result<crate::ArtifactManifest, crate::ArtifactError> {
            match self.entries.get(name) {
                Some(bytes) => Ok(crate::ArtifactManifest {
                    name: name.to_string(),
                    digest: String::new(),
                    size: bytes.len() as u64,
                    content_type: None,
                    role: None,
                    source: Some("cache".to_string()),
                }),
                None => Err(crate::ArtifactError::NotFound),
            }
        }
        fn read(&self, name: &str, _hint: &str) -> Result<Vec<u8>, crate::ArtifactError> {
            self.read_calls.fetch_add(1, Ordering::SeqCst);
            self.entries
                .get(name)
                .cloned()
                .ok_or(crate::ArtifactError::NotFound)
        }
        fn list_artifacts(&self) -> Vec<crate::ArtifactManifest> {
            let mut out: Vec<crate::ArtifactManifest> = self
                .entries
                .iter()
                .map(|(name, bytes)| crate::ArtifactManifest {
                    name: name.clone(),
                    digest: String::new(),
                    size: bytes.len() as u64,
                    content_type: None,
                    role: None,
                    source: None,
                })
                .collect();
            out.sort_by(|a, b| a.name.cmp(&b.name));
            out
        }
    }

    /// Ctx that mints synthetic (store_id, handle_id) → rep mappings —
    /// mirrors `runtime/api/tests/host_iface_resource.rs`. Enough
    /// resource-aware ctx to exercise `Resource<T>` lift/lower via
    /// the `#[host_iface]` classifier's ctx-mediated path.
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
            Ok(Value::Resource {
                store_id,
                handle_id,
            })
        }
        fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
            let Value::Resource {
                store_id,
                handle_id,
            } = value
            else {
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

    /// Build a fresh (`handler`, `ctx-state`, `read-counter`) triple.
    /// Wrap the handler in a `SyncHostCallAdapter` at each call site
    /// so `SyncHostCall::call` is the surface under test.
    fn setup() -> (HostArtifactServiceHost, Arc<Mutex<StubCtxState>>, Arc<AtomicUsize>) {
        let (backend, counter) = MockBackend::new();
        let handler = HostArtifactServiceHost::new(backend);
        (handler, Arc::new(Mutex::new(StubCtxState::default())), counter)
    }

    fn ctx_from<'a>(state: &Arc<Mutex<StubCtxState>>) -> HostCallContext<'a> {
        let boxed: &'a mut StubCtx = Box::leak(Box::new(StubCtx {
            state: Arc::clone(state),
        }));
        HostCallContext::new(boxed)
    }

    #[test]
    fn install_registers_the_interface() {
        let (backend, _) = MockBackend::new();
        let handler = HostArtifactServiceHost::new(backend);
        let imports = handler.install_on(HostImports::new());
        assert!(
            imports.get(INTERFACE_NAME).is_some(),
            "abstraction handler should register under {INTERFACE_NAME}"
        );
    }

    #[test]
    fn lookup_returns_resource_and_stashes_manifest() {
        let (handler, state, _) = setup();
        let mut ctx = ctx_from(&state);
        let out = handler
            .call(
                &mut ctx,
                "lookup",
                vec![Value::String("model.onnx".into()), Value::String(String::new())],
            )
            .expect("dispatch");
        // Return: Result<Resource<ArtifactResource>, ArtifactError>
        // → Value::Result(Ok(Some(Value::Resource { .. })))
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
        let (handler, state, _) = setup();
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
                Value::Variant {
                    discriminant,
                    payload: None,
                } => assert_eq!(discriminant, "not-found"),
                other => panic!("expected not-found variant, got {other:?}"),
            },
            other => panic!("expected Result(Err(Some(not-found))), got {other:?}"),
        }
    }

    #[test]
    fn manifest_returns_stashed_fields() {
        let (handler, state, _) = setup();
        let mut ctx = ctx_from(&state);
        // First: lookup to mint a resource handle.
        let lookup_out = handler
            .call(
                &mut ctx,
                "lookup",
                vec![
                    Value::String("tokenizer.json".into()),
                    Value::String("hint-x".into()),
                ],
            )
            .expect("lookup");
        let handle = match lookup_out.as_slice() {
            [Value::Result(Ok(Some(handle)))] => (**handle).clone(),
            other => panic!("unexpected lookup shape: {other:?}"),
        };
        // Now: manifest(handle).
        let m_out = handler
            .call(&mut ctx, "[method]artifact.manifest", vec![handle])
            .expect("manifest");
        // Return: ArtifactManifest → Value::Record with 6 fields.
        match m_out.as_slice() {
            [Value::Record(fields)] => {
                let name = fields.iter().find(|(k, _)| k == "name").expect("name field");
                assert!(matches!(&name.1, Value::String(s) if s == "tokenizer.json"));
                let size = fields.iter().find(|(k, _)| k == "size").expect("size field");
                assert!(matches!(&size.1, Value::U64(12)));
                let src = fields.iter().find(|(k, _)| k == "source").expect("source field");
                match &src.1 {
                    Value::Option(Some(payload)) => match payload.as_ref() {
                        Value::String(s) => assert_eq!(s, "cache"),
                        other => panic!("source inner: {other:?}"),
                    },
                    other => panic!("source: expected Option(Some(...)), got {other:?}"),
                }
            }
            other => panic!("expected Value::Record, got {other:?}"),
        }
    }

    #[test]
    fn read_returns_bytes_and_caches() {
        let (handler, state, read_counter) = setup();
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

        // First read: fetches from backend.
        let r1 = handler
            .call(&mut ctx, "[method]artifact.read", vec![handle.clone()])
            .expect("read#1");
        match r1.as_slice() {
            [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                Value::List(items) => {
                    let bytes: Vec<u8> = items
                        .iter()
                        .map(|v| match v {
                            Value::U8(b) => *b,
                            other => panic!("expected Value::U8 in list, got {other:?}"),
                        })
                        .collect();
                    assert_eq!(bytes, b"onnx bytes");
                }
                other => panic!("expected Value::List, got {other:?}"),
            },
            other => panic!("expected Result(Ok(list)), got {other:?}"),
        }
        assert_eq!(read_counter.load(Ordering::SeqCst), 1);

        // Second read: hits the cache (same handle).
        let _r2 = handler
            .call(&mut ctx, "[method]artifact.read", vec![handle])
            .expect("read#2");
        assert_eq!(
            read_counter.load(Ordering::SeqCst),
            1,
            "second read on the same handle should hit the cache, not the backend"
        );
    }

    #[test]
    fn list_artifacts_delegates_to_backend() {
        let (handler, state, _) = setup();
        let mut ctx = ctx_from(&state);
        let out = handler
            .call(&mut ctx, "list-artifacts", vec![])
            .expect("dispatch");
        match out.as_slice() {
            [Value::List(items)] => {
                assert_eq!(items.len(), 2);
                // MockBackend sorts alphabetically.
                for (item, expected_name) in items.iter().zip(["model.onnx", "tokenizer.json"]) {
                    match item {
                        Value::Record(fields) => {
                            let name = fields.iter().find(|(k, _)| k == "name").expect("name");
                            assert!(matches!(&name.1, Value::String(s) if s == expected_name));
                        }
                        other => panic!("expected Value::Record item, got {other:?}"),
                    }
                }
            }
            other => panic!("expected Value::List, got {other:?}"),
        }
    }

    #[test]
    fn on_resource_drop_removes_side_table_entry() {
        // Simulates what the wasmos adapter's `.resource_async(...)`
        // closure does when the guest's Resource<ArtifactResource>
        // falls out of scope: SyncHostCall::on_resource_drop fires
        // with (resource_name, rep). The `#[host_iface(sync)]`
        // macro's `#[method("[resource-drop]artifact")]` arm handles
        // dispatch; the arm removes the rep from the side table.
        let (handler, state, _) = setup();
        let mut ctx = ctx_from(&state);
        // Lookup mints a handle + a side-table entry.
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
        // Recover the rep we minted (side-table entry starts at rep=1).
        assert_eq!(handler.inner.lock().unwrap().artifacts.len(), 1);
        let rep = *handler
            .inner
            .lock()
            .unwrap()
            .artifacts
            .keys()
            .next()
            .expect("one entry");
        // Sanity-check that the handle round-trips too (proves the
        // guest-facing lower actually contained the resource).
        match lookup_out.as_slice() {
            [Value::Result(Ok(Some(_)))] => {}
            other => panic!("unexpected lookup shape: {other:?}"),
        }
        // Invoke the drop directly on the SyncHostCall trait — this
        // is the path the adapter's `resource_async` closure takes.
        handler
            .on_resource_drop(&mut ctx, "artifact", rep)
            .expect("drop");
        assert_eq!(
            handler.inner.lock().unwrap().artifacts.len(),
            0,
            "drop should evict the side-table entry"
        );
    }

    #[test]
    fn manifest_bindgen_mirror_round_trips() {
        let orig = crate::ArtifactManifest {
            name: "x".into(),
            digest: "sha256:deadbeef".into(),
            size: 42,
            content_type: Some("application/octet-stream".into()),
            role: None,
            source: Some("origin".into()),
        };
        let mirror: ArtifactManifest = orig.clone().into();
        let back: crate::ArtifactManifest = mirror.into();
        assert_eq!(back.name, orig.name);
        assert_eq!(back.digest, orig.digest);
        assert_eq!(back.size, orig.size);
        assert_eq!(back.content_type, orig.content_type);
        assert_eq!(back.role, orig.role);
        assert_eq!(back.source, orig.source);
    }

    #[test]
    fn error_bindgen_mirror_round_trips_all_arms() {
        for orig in [
            crate::ArtifactError::NotFound,
            crate::ArtifactError::Integrity("sha256 mismatch".into()),
            crate::ArtifactError::Io("EIO".into()),
            crate::ArtifactError::ResourceExhausted,
            crate::ArtifactError::Internal("boom".into()),
        ] {
            let mirror: ArtifactError = orig.clone().into();
            let back: crate::ArtifactError = mirror.into();
            // ArtifactError doesn't derive PartialEq (wasmtime-bindgen
            // generation doesn't emit it here), so compare via Debug
            // string — good enough for the round-trip assertion.
            assert_eq!(format!("{back:?}"), format!("{orig:?}"));
        }
    }
}

