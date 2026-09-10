//! ADR-0029 abstraction-side satisfier for
//! `host:artifact-service/service@0.2.1`.
//!
//! Wraps [`crate::HostArtifactServiceBackend`] and exposes it as a
//! [`wasmos_runtime_api::SyncHostCall`] handler installed on the
//! consumer's [`HostImports`]. Consumers on the abstraction path
//! (e.g. cognition's `-wasmos-linked` crates post-port) reach for
//! [`HostArtifactServiceHost::install_on`]; consumers on a raw
//! wasmtime linker can bridge the same handler via
//! `wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call`
//! (see cognition's `wasi-nn-native-host` for the shape).
//!
//! ## Wire shape
//!
//! The WIT interface is unchanged (`wit/deps/host-artifact-service/
//! service.wit`, ADR-0028 @0.2.1). Wire types
//! [`ArtifactError`](crate::ArtifactError) +
//! [`ArtifactManifest`](crate::ArtifactManifest) live at the crate
//! root and carry the `#[derive(WitVariant/WitRecord)]` derives the
//! abstraction dispatch needs; they are re-exported here for source
//! compatibility with v0.2.x callers that named them
//! `abstraction::ArtifactError` / `abstraction::ArtifactManifest`.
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
    RuntimeResult,
};

pub use crate::{ArtifactError, ArtifactManifest};

use crate::HostArtifactServiceBackend;

/// Canonical interface name the guest imports and this handler
/// registers under. Exposed so callers building bespoke
/// [`HostImports`] compositions can reference the same string
/// [`HostArtifactServiceHost::install_on`] uses internally.
pub const INTERFACE_NAME: &str = "host:artifact-service/service@0.2.1";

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

/// Report of what [`install_matching`] actually installed.
/// Carries the outcome so a caller can log, gate downstream
/// setup, or assert on whether the artifact-service handler
/// landed — useful when the component might import zero or one
/// copies of the interface and the caller wants to know.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArtifactServiceInstallation {
    /// Whether the caller's component imports
    /// [`INTERFACE_NAME`] and this call therefore installed
    /// [`HostArtifactServiceHost`].
    pub installed: bool,
}

/// Install the [`HostArtifactServiceHost`] handler only when
/// the caller's [`CompiledComponent`] actually imports
/// [`INTERFACE_NAME`] — reading the component's import
/// declarations and installing the handler only when it appears.
///
/// Same adapter-level boot-hook shape
/// `wasmos_compose_host::install_sys_compose_matching` applies
/// for the compose surface: rather than blindly attaching the
/// handler via [`HostArtifactServiceHost::install_on`], the
/// caller passes the compiled component and gets back an
/// [`HostImports`] carrying the handler only when required —
/// plus an [`ArtifactServiceInstallation`] summary bit-flagging
/// the outcome.
///
/// A component that does NOT import [`INTERFACE_NAME`] sees
/// `HostImports` returned unchanged (`installed == false`);
/// callers can skip building the backend entirely for that
/// path.
///
/// # Use
///
/// ```ignore
/// use wasmos_artifact_service_host::{FsRootBackend, abstraction::install_matching};
/// use wasmos_runtime_api::HostImports;
/// use std::path::PathBuf;
///
/// # let component = todo!("compile a component");
/// let backend = FsRootBackend::new(PathBuf::from("/var/lib/models"));
/// let (imports, report) = install_matching(HostImports::new(), &component, backend);
/// if !report.installed {
///     // Component won't ever fetch artifacts — the backend
///     // never gets a chance to do work.
/// }
/// ```
///
/// # Reading component imports
///
/// This function calls
/// [`CompiledComponent::imported_instance_names`] once and
/// matches against the exact [`INTERFACE_NAME`] string. No
/// wildcard matching, no version fuzzing — a component
/// importing a different-version interface (e.g.
/// `host:artifact-service/service@0.2.0`) is treated as
/// NOT importing this one and gets the no-install path. The
/// abstraction layer's linker will then surface a clean
/// "matching implementation not found" error at instantiate,
/// which is the correct signal (the caller declared an
/// interface this handler crate doesn't implement).
#[must_use]
pub fn install_matching(
    imports: HostImports,
    component: &wasmos_runtime_api::CompiledComponent,
    backend: impl HostArtifactServiceBackend + Send + Sync + 'static,
) -> (HostImports, ArtifactServiceInstallation) {
    let names = component.imported_instance_names();
    let needed = names.iter().any(|n| n == INTERFACE_NAME);
    if needed {
        let handler = HostArtifactServiceHost::new(backend);
        (
            handler.install_on(imports),
            ArtifactServiceInstallation { installed: true },
        )
    } else {
        (imports, ArtifactServiceInstallation { installed: false })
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
            Ok(manifest) => {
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
            Err(e) => Ok(Err(e)),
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
        Ok(backend.list_artifacts())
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
            Err(e) => Ok(Err(e)),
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
            s.reps
                .get(&(*store_id, *handle_id))
                .copied()
                .ok_or_else(|| {
                    RuntimeError::msg(format!(
                    "stub resource_rep: no rep for (store_id={store_id}, handle_id={handle_id})"
                ))
                })
        }
    }

    /// Build a fresh (`handler`, `ctx-state`, `read-counter`) triple.
    /// Wrap the handler in a `SyncHostCallAdapter` at each call site
    /// so `SyncHostCall::call` is the surface under test.
    fn setup() -> (
        HostArtifactServiceHost,
        Arc<Mutex<StubCtxState>>,
        Arc<AtomicUsize>,
    ) {
        let (backend, counter) = MockBackend::new();
        let handler = HostArtifactServiceHost::new(backend);
        (
            handler,
            Arc::new(Mutex::new(StubCtxState::default())),
            counter,
        )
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

    // ── install_matching contract ────────────────────────────

    /// Mock `CompiledComponentImpl` — just enough surface to
    /// exercise `install_matching` without dragging in a real
    /// runtime adapter. Carries a caller-supplied list of
    /// imported instance names + a fixed diagnostic label.
    struct MockCompiledComponent {
        name: &'static str,
        imports: Vec<String>,
    }
    impl wasmos_runtime_api::component::CompiledComponentImpl for MockCompiledComponent {
        fn name(&self) -> &str {
            self.name
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn imported_instance_names(&self) -> Vec<String> {
            self.imports.clone()
        }
    }

    fn compiled_with_imports(imports: &[&str]) -> wasmos_runtime_api::CompiledComponent {
        wasmos_runtime_api::CompiledComponent::from_impl(std::sync::Arc::new(
            MockCompiledComponent {
                name: "mock",
                imports: imports.iter().map(|s| (*s).to_string()).collect(),
            },
        ))
    }

    #[test]
    fn install_matching_installs_when_component_imports_the_interface() {
        let component = compiled_with_imports(&[INTERFACE_NAME]);
        let (backend, _) = MockBackend::new();
        let (imports, report) = super::install_matching(HostImports::new(), &component, backend);
        assert!(
            report.installed,
            "component names {INTERFACE_NAME} in its imports — handler must install"
        );
        assert!(
            imports.get(INTERFACE_NAME).is_some(),
            "returned HostImports should carry a handler under {INTERFACE_NAME}"
        );
        assert_eq!(imports.len(), 1);
    }

    #[test]
    fn install_matching_skips_when_component_imports_something_else() {
        // A component importing an unrelated interface — matcher
        // MUST NOT install anything, MUST return the caller's
        // HostImports untouched.
        let component = compiled_with_imports(&["wasi:cli/environment@0.2.6"]);
        let (backend, _) = MockBackend::new();
        let (imports, report) = super::install_matching(HostImports::new(), &component, backend);
        assert!(
            !report.installed,
            "component doesn't import {INTERFACE_NAME} — handler must NOT install"
        );
        assert_eq!(
            imports.len(),
            0,
            "HostImports must be returned untouched when nothing matches"
        );
    }

    #[test]
    fn install_matching_skips_on_version_mismatch() {
        // A different-version interface identity (`@0.2.0` when
        // the handler is @0.2.1) matches NEITHER — matcher takes
        // the no-install path. The linker will surface a clean
        // "matching implementation not found" at instantiate,
        // which is the right signal for a version-drift caller.
        let component = compiled_with_imports(&["host:artifact-service/service@0.2.0"]);
        let (backend, _) = MockBackend::new();
        let (_imports, report) = super::install_matching(HostImports::new(), &component, backend);
        assert!(
            !report.installed,
            "version-drift imports must NOT match — matcher skips, linker surfaces the mismatch"
        );
    }

    #[test]
    fn install_matching_preserves_pre_existing_registrations() {
        // Matcher must chain onto the caller's HostImports rather
        // than clobber it. Register a marker under an unrelated
        // interface name first, then run the matcher, and assert
        // the marker survives.
        struct Marker;
        impl wasmos_runtime_api::SyncHostCall for Marker {
            fn call(
                &self,
                _ctx: &mut HostCallContext<'_>,
                _method: &str,
                _args: Vec<Value>,
            ) -> wasmos_runtime_api::RuntimeResult<Vec<Value>> {
                Ok(vec![])
            }
        }
        let base = HostImports::new().register_sync("example:marker/iface", Marker);
        let component = compiled_with_imports(&[INTERFACE_NAME]);
        let (backend, _) = MockBackend::new();
        let (imports, report) = super::install_matching(base, &component, backend);
        assert!(report.installed);
        assert!(imports.get("example:marker/iface").is_some());
        assert!(imports.get(INTERFACE_NAME).is_some());
        assert_eq!(imports.len(), 2);
    }

    #[test]
    fn lookup_returns_resource_and_stashes_manifest() {
        let (handler, state, _) = setup();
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
                let name = fields
                    .iter()
                    .find(|(k, _)| k == "name")
                    .expect("name field");
                assert!(matches!(&name.1, Value::String(s) if s == "tokenizer.json"));
                let size = fields
                    .iter()
                    .find(|(k, _)| k == "size")
                    .expect("size field");
                assert!(matches!(&size.1, Value::U64(12)));
                let src = fields
                    .iter()
                    .find(|(k, _)| k == "source")
                    .expect("source field");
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
}
