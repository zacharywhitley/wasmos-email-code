//! `wamr-cm-sdk` feature module — Slice 3 real wiring via
//! `WamrPortableRuntime`.
//!
//! ## Architecture
//!
//! Mirrors `runtime/wamr/src/sdk.rs`'s worker-thread pattern (recon
//! `phase-6-11-wamr-adapter-cm-recon.md` §"Async model answer"):
//! `WamrPortableRuntime` owns `WamrEngine` transitively, and those
//! types inherit wamrx-side `!Send + !Sync` semantics through
//! `wamr-rust-sdk`. So each [`WorkerHandle`] spawns a dedicated OS
//! thread that owns the runtime and services async trait methods via
//! `std::sync::mpsc` (send) + `tokio::sync::oneshot` (receive).
//!
//! Same net effect as `spawn_blocking` — one thread hop per call —
//! but avoids the `Send`-closure requirement.
//!
//! ## Slice 3 scope
//!
//! * `compile_component` — reads bytes/path, sends `Cmd::Compile`,
//!   returns a `Send + Sync` id-carrying `WamrCmCompiledComponent`.
//! * `instantiate` — with empty `ImportBag` only (recon Risk #1:
//!   `wasmcm_runtime_api::ComponentRuntime::instantiate` refuses
//!   non-empty bags; Slice 3 fixture is import-free). Non-empty
//!   `host_imports` on the ExecutionContext returns
//!   `CapabilityUnavailable`.
//! * `call_export` — lowers `&[Value]` → `Vec<ComponentValue>`,
//!   sends `Cmd::CallExport`, lifts the result back.
//! * Everything else (`create_shared_memory`, `instantiate_module`,
//!   consumer state, engine extension) stays default per the
//!   skeleton.

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;

use async_trait::async_trait;
use tokio::sync::oneshot;

use wasmcm_cm_host_wamr::WamrPortableRuntime;
use wasmcm_runtime::RuntimeError as WasmcmRuntimeError;
use wasmcm_runtime_api::{ComponentRuntime, ImportBag};
use wasmos_runtime_api::error::{CapabilityError, CompilationError, MissingImportError};
use wasmos_runtime_api::component::CompiledComponentImpl;
use wasmos_runtime_api::{
    CompiledComponent, ComponentSource, ExecutionContext, Instance, InstanceImpl, RuntimeError,
    RuntimeResult, Value,
};

use crate::marshal::{component_to_value, value_to_component};

/// Classification of a wasmcm-side failure the worker returns.
/// Preserves the variant across the mpsc channel so the caller can
/// map to the correct `wasmos_runtime_api::RuntimeError` shape —
/// stringifying at the worker boundary would collapse all failures
/// to `Internal`, defeating pattern-matching consumers (second-adapter
/// arc Slice 4 friction-ledger entries closed here).
#[derive(Debug)]
pub(crate) enum SdkError {
    /// Parse / validate failure from `wasmcm_parser`. Maps to
    /// `RuntimeError::Compilation`.
    Compilation(String),
    /// `RuntimeError::MissingExport` from `wasmcm-runtime` — the
    /// requested export name wasn't found on the component's export
    /// list, or wasn't a func. Maps to
    /// `wasmos_runtime_api::RuntimeError::MissingImport`.
    MissingExport(String),
    /// `RuntimeError::UnsatisfiedImport` from `wasmcm-runtime` — a
    /// component-level import wasn't in the caller's ImportBag.
    /// Maps to `wasmos_runtime_api::RuntimeError::MissingImport`.
    UnsatisfiedImport(String),
    /// Any other wasmcm failure — engine, canonical-ABI, resource
    /// errors, or non-parse `Unsupported` messages. Maps to
    /// `RuntimeError::Internal`.
    Other(String),
}

impl SdkError {
    /// Classify a `wasmcm_runtime::RuntimeError` at the wasmcm →
    /// wasmos boundary, preserving the variant. The `Unsupported`
    /// arm needs prefix inspection because wasmcm-runtime's
    /// `Runtime::compile` (provider.rs:96-98) wraps parse failures
    /// as `Unsupported("component parse failed: …")` — treating
    /// those as `Internal` on the wasmos side collapses a legitimate
    /// Compilation into a runtime failure.
    fn from_wasmcm(err: WasmcmRuntimeError) -> Self {
        match err {
            WasmcmRuntimeError::MissingExport(name) => SdkError::MissingExport(name),
            WasmcmRuntimeError::UnsatisfiedImport { name } => {
                SdkError::UnsatisfiedImport(name)
            }
            WasmcmRuntimeError::Unsupported(msg)
                if msg.starts_with("component parse failed") =>
            {
                // The provider.rs:96-98 wrap point. Peel the prefix
                // so the compilation-error message reads like a
                // wasmtime-style Compilation error rather than an
                // Unsupported-wrapped one.
                let stripped = msg
                    .strip_prefix("component parse failed: ")
                    .unwrap_or(&msg)
                    .to_string();
                SdkError::Compilation(stripped)
            }
            other => SdkError::Other(other.to_string()),
        }
    }

    /// Map back to the wasmos-runtime-api error taxonomy. Called on
    /// the caller side (post-mpsc), where we own `wasmos_runtime_api`
    /// visibility.
    fn into_runtime_error(self) -> RuntimeError {
        match self {
            SdkError::Compilation(msg) => {
                RuntimeError::Compilation(CompilationError::new(msg))
            }
            // wasmcm's "MissingExport" and wasmos's "MissingImport"
            // aren't identical taxonomy-wise (one is guest-side, the
            // other host-side), but the conformance suite's
            // `call_export_missing_name_yields_missing_import` check
            // asks the *runtime* for MissingImport on an unknown
            // export name — the semantic overlap is "the name you
            // asked for isn't wired". Match the suite's expectation.
            SdkError::MissingExport(name) => {
                RuntimeError::MissingImport(MissingImportError::interface(name))
            }
            SdkError::UnsatisfiedImport(name) => {
                RuntimeError::MissingImport(MissingImportError::interface(name))
            }
            SdkError::Other(msg) => RuntimeError::msg(msg),
        }
    }
}

/// Worker-owned id counter. Per-runtime, so `store_id`-style
/// semantics on Value::Resource stay unambiguous once handles land
/// (Slice 3 doesn't need them; kept centralised so the eventual
/// resource wiring reuses the same counter).
type Id = u64;

/// Session-3 command surface. One variant per gated Runtime method
/// the SDK path implements.
///
/// Response types carry [`SdkError`] rather than `String` — the
/// wasmcm error variant survives the channel so `into_runtime_error`
/// on the caller side can produce the correct
/// `wasmos_runtime_api::RuntimeError` shape (Compilation / MissingImport
/// / Internal). Second-adapter arc Slice 4 friction-ledger entries
/// closed here.
enum Cmd {
    Compile {
        bytes: Vec<u8>,
        resp: oneshot::Sender<Result<CompiledEntry, SdkError>>,
    },
    Instantiate {
        component_id: Id,
        resp: oneshot::Sender<Result<Id, SdkError>>,
    },
    CallExport {
        instance_id: Id,
        export: String,
        args: Vec<wasmcm_runtime_api::ComponentValue>,
        resp: oneshot::Sender<Result<Vec<wasmcm_runtime_api::ComponentValue>, SdkError>>,
    },
    DropComponent(Id),
    DropInstance(Id),
    Shutdown,
}

/// What the worker returns from a successful `Cmd::Compile`: the
/// id it registered plus the imported instance names it walked out
/// of the parsed component. `imported_instance_names` conformance
/// (`component_metadata.imported_instance_names_returns_wit_canonical_names`)
/// requires the list — recon Risk #3.
///
/// Names are the wasmcm-runtime component's declared `imports` walk;
/// wasmcm-ir gives them in WIT-canonical form (e.g.
/// `"example:host/echo"`) which matches how v48 emits them
/// (`runtime/wasmtime/v48/src/component.rs` uses the same shape).
pub(crate) struct CompiledEntry {
    pub(crate) id: Id,
    pub(crate) imported_instance_names: Vec<String>,
}

/// Cheap-to-clone worker handle (`Arc<WorkerInner>`).
///
/// Sent from every async Runtime method. `WamrPortableRuntime`
/// itself never escapes the worker.
#[derive(Clone)]
pub(crate) struct WorkerHandle {
    inner: Arc<WorkerInner>,
}

impl std::fmt::Debug for WorkerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerHandle").finish_non_exhaustive()
    }
}

struct WorkerInner {
    tx: mpsc::Sender<Cmd>,
}

impl Drop for WorkerInner {
    fn drop(&mut self) {
        // Last handle drop → tell the worker to exit cleanly. If it
        // already exited the send fails silently; harmless.
        let _ = self.tx.send(Cmd::Shutdown);
    }
}

impl WorkerHandle {
    pub(crate) fn spawn() -> RuntimeResult<Self> {
        let (tx, rx) = mpsc::channel::<Cmd>();
        // Rendezvous channel for init report — surfaces
        // WamrPortableRuntime::new failures synchronously rather than
        // dying silently on the worker.
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(0);
        thread::Builder::new()
            .name("wasmos-runtime-wamr-cm".to_string())
            .spawn(move || {
                let runtime = match WamrPortableRuntime::new() {
                    Ok(r) => {
                        let _ = init_tx.send(Ok(()));
                        r
                    }
                    Err(()) => {
                        // WamrPortableRuntime::new is documented as
                        // currently-infallible but returns Result for
                        // symmetry. If it ever fails we surface a
                        // generic message — the () error type carries
                        // no detail.
                        let _ = init_tx.send(Err(
                            "WamrPortableRuntime::new failed (no detail — wamr-cm-host's \
                             error type is `()` today)"
                                .to_string(),
                        ));
                        return;
                    }
                };
                worker_loop(runtime, rx);
            })
            .map_err(|e| RuntimeError::msg(format!("wamr-cm worker thread spawn: {e}")))?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                inner: Arc::new(WorkerInner { tx }),
            }),
            Ok(Err(e)) => Err(RuntimeError::msg(e)),
            Err(_) => Err(RuntimeError::msg(
                "wamr-cm worker thread died before reporting init",
            )),
        }
    }

    fn send(&self, cmd: Cmd) -> RuntimeResult<()> {
        self.inner
            .tx
            .send(cmd)
            .map_err(|_| RuntimeError::msg("wamr-cm worker thread has exited"))
    }
}

/// Worker event loop — owns the [`WamrPortableRuntime`] plus the id-
/// keyed handle maps for its compiled components + live instances.
///
/// Runs on the dedicated OS thread. `WamrPortableRuntime`'s methods
/// are all sync (per its `ComponentRuntime` impl), so this loop is
/// straight-line — no `Handle::block_on` needed here (unlike the
/// core-Wasm sibling in `runtime/wamr/src/sdk.rs` which drives async
/// import handlers).
fn worker_loop(mut runtime: WamrPortableRuntime, rx: mpsc::Receiver<Cmd>) {
    let mut components: BTreeMap<Id, wasmcm_runtime::provider::RuntimeComponentHandle> =
        BTreeMap::new();
    // Companion cache of parsed imported-instance names per component.
    // Populated at compile time (recon Risk #3 fix) so `imported_instance_names`
    // returns the same list v48 emits.
    let mut component_imports: BTreeMap<Id, Vec<String>> = BTreeMap::new();
    let mut instances: BTreeMap<Id, wasmcm_runtime::provider::RuntimeInstanceHandle> =
        BTreeMap::new();
    let mut next_component_id: Id = 1;
    let mut next_instance_id: Id = 1;

    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Compile { bytes, resp } => {
                // Two-step: (1) parse bytes ourselves to enumerate imports
                // for the metadata surface (`imported_instance_names`);
                // (2) hand to WamrPortableRuntime for the executable
                // build. If either side rejects the bytes, we classify
                // the error variant so the caller can produce the
                // correct RuntimeError shape.
                let import_names = match wasmcm_parser::parse(&bytes) {
                    Ok(ir) => walk_imported_instance_names(&ir),
                    Err(e) => {
                        // Parse failure on our side maps 1:1 to
                        // Compilation. Skip the WamrPortableRuntime call
                        // since it would fail the same way.
                        let _ = resp.send(Err(SdkError::Compilation(e.to_string())));
                        continue;
                    }
                };
                let out = runtime
                    .compile(&bytes)
                    .map(|handle| {
                        let id = next_component_id;
                        next_component_id += 1;
                        components.insert(id, handle);
                        component_imports.insert(id, import_names.clone());
                        CompiledEntry {
                            id,
                            imported_instance_names: import_names,
                        }
                    })
                    .map_err(SdkError::from_wasmcm);
                let _ = resp.send(out);
            }
            Cmd::Instantiate {
                component_id,
                resp,
            } => {
                let out: Result<Id, SdkError> = match components.get(&component_id) {
                    Some(component) => {
                        // Slice 3 fixture is import-free per recon
                        // Risk #1. Empty ImportBag is the only shape
                        // WamrPortableRuntime's provider trait
                        // accepts without hitting provider.rs:115's
                        // non-empty-bag refusal.
                        let empty = ImportBag::new();
                        runtime
                            .instantiate(component, &empty)
                            .map(|handle| {
                                let id = next_instance_id;
                                next_instance_id += 1;
                                instances.insert(id, handle);
                                id
                            })
                            .map_err(SdkError::from_wasmcm)
                    }
                    None => Err(SdkError::Other(format!(
                        "no such component id: {component_id}"
                    ))),
                };
                let _ = resp.send(out);
            }
            Cmd::CallExport {
                instance_id,
                export,
                args,
                resp,
            } => {
                let out = match instances.get(&instance_id) {
                    Some(instance) => match runtime.get_export(instance, &export) {
                        Ok(func) => runtime
                            .call(&func, &args)
                            .map_err(SdkError::from_wasmcm),
                        Err(e) => Err(SdkError::from_wasmcm(e)),
                    },
                    None => Err(SdkError::Other(format!(
                        "no such instance id: {instance_id}"
                    ))),
                };
                let _ = resp.send(out);
            }
            Cmd::DropComponent(id) => {
                components.remove(&id);
                component_imports.remove(&id);
            }
            Cmd::DropInstance(id) => {
                instances.remove(&id);
            }
            Cmd::Shutdown => break,
        }
    }
}

/// Walk a parsed `wasmcm_ir::Component`'s declared imports and
/// return the WIT-canonical names of instance-typed imports only.
/// Recon Risk #3 / Slice 4 friction-ledger entry #3 closed.
///
/// `imported_instance_names()` semantically asks for INSTANCE
/// names (an imported interface = one imported instance whose
/// exports are the interface's funcs) — not per-method names, not
/// core-module or func-typed imports. `wasmcm_ir::ExternType::Instance`
/// is the discriminant. The conformance suite check
/// `component_metadata.imported_instance_names_returns_wit_canonical_names`
/// uses a fixture with one instance-typed interface import and
/// expects a single name back.
///
/// Deduplication + sort: two imports could carry the same base name
/// with different attribute lists; the API asks for distinct
/// instance NAMES so we dedup by the wire name. Sorted for stable
/// output across boots.
fn walk_imported_instance_names(ir: &wasmcm_ir::Component) -> Vec<String> {
    let mut names: Vec<String> = ir
        .imports
        .iter()
        .filter(|imp| matches!(imp.ty, wasmcm_ir::ExternType::Instance(_)))
        .map(|imp| imp.name.name.to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

// ── wasmos-runtime-api CompiledComponent impl ────────────────────

/// `CompiledComponentImpl` for a wamr-cm-compiled component.
///
/// Carries the worker-side id plus a `WorkerHandle` clone so it can
/// send `DropComponent` on drop. Passed through `Runtime::instantiate`
/// as a `&CompiledComponent`; adapters recover their concrete type via
/// `.as_any().downcast_ref()`.
pub(crate) struct WamrCmCompiledComponent {
    pub(crate) id: Id,
    pub(crate) name: String,
    pub(crate) imported_instance_names: Vec<String>,
    pub(crate) worker: WorkerHandle,
}

impl CompiledComponentImpl for WamrCmCompiledComponent {
    fn name(&self) -> &str {
        &self.name
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn imported_instance_names(&self) -> Vec<String> {
        // Slice 4 friction-ledger entry #3 closed: worker walks the
        // parsed `wasmcm_ir::Component`'s imports at compile time
        // and caches the WIT-canonical names here.
        self.imported_instance_names.clone()
    }
}

impl Drop for WamrCmCompiledComponent {
    fn drop(&mut self) {
        let _ = self.worker.send(Cmd::DropComponent(self.id));
    }
}

// ── wasmos-runtime-api Instance impl ─────────────────────────────

/// `InstanceImpl` for a wamr-cm-instantiated component.
pub(crate) struct WamrCmInstance {
    pub(crate) id: Id,
    pub(crate) name: String,
    pub(crate) worker: WorkerHandle,
}

#[async_trait]
impl InstanceImpl for WamrCmInstance {
    fn name(&self) -> &str {
        &self.name
    }

    async fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>> {
        // WASI isn't wired on the wamr-cm path (wasmcm-runtime doesn't
        // ship a WASI implementation). Consumer that needs
        // wasi:cli/run should guard on adapter capability set.
        //
        // Slice 4 friction-ledger entry #5: the conformance suite
        // expects `MissingImport` on WASI-less guests, so this arm
        // was accepted as a semantic difference (adapter honestly
        // reports capability unavailability rather than
        // per-call MissingImport). The suite-side fix accepts either
        // shape; this arm stays as-is (`CapabilityUnavailable` is
        // the architecturally-honest choice per the redesign
        // proposal §3.1).
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            wasmos_runtime_api::CapabilityId::from("wasi:p2"),
            Vec::new(),
        )))
    }

    async fn call_export(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>> {
        // Lower on the caller side (no thread hop needed for lowering).
        let mut cvs = Vec::with_capacity(args.len());
        for a in args {
            cvs.push(value_to_component(a)?);
        }
        let (tx, rx) = oneshot::channel();
        self.worker.send(Cmd::CallExport {
            instance_id: self.id,
            export: name.to_string(),
            args: cvs,
            resp: tx,
        })?;
        let raw = rx
            .await
            .map_err(|_| RuntimeError::msg("wamr-cm worker dropped call_export response"))?
            .map_err(SdkError::into_runtime_error)?;
        // Lift on the caller side too.
        let mut out = Vec::with_capacity(raw.len());
        for cv in &raw {
            out.push(component_to_value(cv)?);
        }
        Ok(out)
    }
}

impl Drop for WamrCmInstance {
    fn drop(&mut self) {
        let _ = self.worker.send(Cmd::DropInstance(self.id));
    }
}

// ── Async entry points (called from the Runtime trait impl) ───────

/// SDK-side `compile_component`: read source, send `Cmd::Compile`,
/// wrap the returned id in a `WamrCmCompiledComponent`.
pub(crate) async fn compile_component(
    worker: &WorkerHandle,
    source: ComponentSource,
) -> RuntimeResult<CompiledComponent> {
    let (bytes, name) = match source {
        ComponentSource::Bytes { bytes, name } => (
            bytes.to_vec(),
            name.unwrap_or_else(|| "<unnamed>".to_string()),
        ),
        ComponentSource::Path { path, name } => {
            let name = name.unwrap_or_else(|| {
                path.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("<unnamed>")
                    .to_string()
            });
            let bytes = tokio::task::spawn_blocking(move || std::fs::read(path))
                .await
                .map_err(|e| RuntimeError::msg(format!("wamr-cm compile_component join: {e}")))?
                .map_err(|e| RuntimeError::msg(format!("wamr-cm compile_component read: {e}")))?;
            (bytes, name)
        }
        ComponentSource::Precompiled { .. } => {
            // Slice 4 friction-ledger entry #2 closed: consumers
            // pattern-match on the Compilation variant to distinguish
            // "these bytes can't compile" from "runtime crashed". The
            // pre-fix `Internal` shape mismatched wasmtime's
            // Compilation return for the same input.
            return Err(RuntimeError::Compilation(CompilationError::new(
                "wamr-cm adapter does not support Precompiled sources",
            )));
        }
    };
    let (tx, rx) = oneshot::channel();
    worker.send(Cmd::Compile { bytes, resp: tx })?;
    let entry = rx
        .await
        .map_err(|_| RuntimeError::msg("wamr-cm worker dropped compile response"))?
        .map_err(SdkError::into_runtime_error)?;
    let inner: Arc<dyn CompiledComponentImpl> = Arc::new(WamrCmCompiledComponent {
        id: entry.id,
        name,
        imported_instance_names: entry.imported_instance_names,
        worker: worker.clone(),
    });
    Ok(CompiledComponent::from_impl(inner))
}

/// SDK-side `instantiate`: recover the wamr-cm component id, send
/// `Cmd::Instantiate` with empty ImportBag (per recon Risk #1).
pub(crate) async fn instantiate(
    worker: &WorkerHandle,
    component: &CompiledComponent,
    context: ExecutionContext,
) -> RuntimeResult<Instance> {
    // Non-empty host_imports = a workload asking for HostImports
    // plumbing that Slice 3 explicitly punts (recon §"HostImports
    // plumbing answer"). Surface as CapabilityUnavailable so the
    // consumer's guard sees the miss rather than a silent no-op.
    if !context.host_imports.is_empty() {
        return Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            wasmos_runtime_api::capability::well_known::WASM_COMPONENT_MODEL,
            Vec::new(),
        )));
    }
    let component_impl = component.as_any().downcast_ref::<WamrCmCompiledComponent>();
    let wc = match component_impl {
        Some(wc) => wc,
        None => {
            return Err(RuntimeError::msg(
                "wamr-cm instantiate: CompiledComponent did not come from wamr-cm",
            ));
        }
    };
    let (tx, rx) = oneshot::channel();
    worker.send(Cmd::Instantiate {
        component_id: wc.id,
        resp: tx,
    })?;
    let id = rx
        .await
        .map_err(|_| RuntimeError::msg("wamr-cm worker dropped instantiate response"))?
        .map_err(SdkError::into_runtime_error)?;
    let inner: Box<dyn InstanceImpl> = Box::new(WamrCmInstance {
        id,
        name: wc.name.clone(),
        worker: worker.clone(),
    });
    Ok(Instance::from_impl(inner))
}
