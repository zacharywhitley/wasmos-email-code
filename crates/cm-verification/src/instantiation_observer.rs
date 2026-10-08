//! Phase 2.5 observed instantiation — real-runtime per-phase
//! observations without touching `wasmcm_runtime` internals.
//!
//! The real `Runtime::instantiate` is atomic from the caller's
//! point of view: component bytes in, Ready/Rejected out. The
//! TLA+ model, by contrast, splits that atomic call into eight
//! transitions (DeclareInstance, DeclareImport, DeclareExport,
//! BeginInstantiate, AllocateInstance, InitializeInstance,
//! PublishExport, CompleteInstantiate / FailInstantiate).
//!
//! Rather than instrument the runtime's internals, this module
//! wraps the atomic call with a pre-pass + post-pass that
//! inspects the component value directly and emits one observer
//! event per TLA+ transition the real runtime would walk through.
//! The pre-pass reads `Component::imports` to synthesize
//! per-import observations; the post-pass reads
//! `RuntimeInstance::export_names()` to synthesize per-export
//! observations. The result is a stream of observations that
//! directly maps onto the TLA+ transition sequence — not a
//! projection of an atomic outcome.
//!
//! This observer is dev-time only. It consumes production API
//! surfaces (`parse`, `Runtime::instantiate`, `export_names`)
//! that already exist; no production-code change is required.

use std::sync::{Arc, Mutex};

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_parser::parse;
use wasmcm_runtime::verification_hooks::{InstalledHook, Phase as RuntimePhase};
use wasmcm_runtime::{Runtime, RuntimeError};

/// One observation emitted during an observed instantiate call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstantiateEvent {
    /// The component value was parsed from bytes successfully.
    Parsed {
        /// Count of declared imports in the component.
        import_count: usize,
        /// Count of declared exports.
        export_count: usize,
    },
    /// One declared import name observed in the component. Fired
    /// in the order they appear in `Component::imports`. Maps 1:1
    /// to the TLA+ `DeclareImport` transition.
    DeclareImport {
        /// The import's wire name.
        name: String,
    },
    /// One declared export name observed in the component. Fired
    /// before `instantiate` is called by inspecting the component
    /// value directly. Maps 1:1 to the TLA+ `DeclareExport`
    /// transition.
    DeclareExport {
        /// The export's wire name.
        name: String,
    },
    /// Pre-call event: the real runtime is about to drive
    /// `Runtime::instantiate`.  Maps 1:1 to `BeginInstantiate`.
    BeginInstantiate,
    /// Fired by `wasmcm_runtime` from inside
    /// `instantiate_with_ref_imports` after `validate_ref_imports`
    /// returns Ok. Direct observation (not synthesized).
    RuntimeImportsResolved,
    /// Fired by `wasmcm_runtime` after every embedded core module
    /// has been compiled via the host engine. `count` is the number
    /// compiled in this frame. Nested-component instantiate re-fires.
    RuntimeCoreModulesCompiled {
        /// Core modules compiled in this frame.
        count: usize,
    },
    /// Fired by `wasmcm_runtime` after owner mint + resource-table
    /// scaffolding. Maps 1:1 to the TLA+ `AllocateInstance`
    /// transition. Direct observation.
    RuntimeInstanceAllocated,
    /// Fired by `wasmcm_runtime` after every component-level export
    /// has been bound. `count` is the bound-export cardinality.
    /// Fires once per outer instantiate before `InstanceInitialized`.
    RuntimeExportsBound {
        /// Bound-export count.
        count: usize,
    },
    /// Fired by `wasmcm_runtime` just before returning the finished
    /// `RuntimeInstance`. Maps 1:1 to the TLA+
    /// `InitializeInstance` transition. Direct observation.
    RuntimeInstanceInitialized,
    /// Post-call event, success path.  The real `Ready` outcome's
    /// export names are copied into this event verbatim and the
    /// enclosing driver fires `PublishExport` per name followed by
    /// `CompleteInstantiate`. Maps to the model's success-path
    /// terminal.
    PublishedExport {
        /// Name of a published export, as the real runtime
        /// enumerated it.
        name: String,
    },
    /// Post-call event, success path, after every PublishedExport.
    /// Maps to `CompleteInstantiate`.
    CompleteInstantiate,
    /// Post-call event, failure path. Carries the mapped trap
    /// label (same labels the simple
    /// `replay_instantiation_real::InstantiateOutcome::Rejected`
    /// uses).
    FailInstantiate {
        /// Trap label.
        trap: &'static str,
        /// Human-readable detail.
        detail: String,
    },
}

/// Observer trait — receives one call per [`InstantiateEvent`].
///
/// Implement this to record a trace from the real runtime, assert
/// invariants per event, or feed the event stream into the abstract
/// [`crate::replay_instantiation::InstantiationWorld`].
pub trait InstantiationObserver {
    /// Called once per observation.
    fn observe(&mut self, event: InstantiateEvent);
}

/// Spawn-and-drive wrapper. Parses the component, emits the parsed +
/// per-import + per-export + begin events; invokes `Runtime::instantiate`;
/// emits the published-export + complete / fail events; returns the
/// observed outcome.
///
/// # Errors
///
/// Returns [`ObservedError::Parse`] on parse failure or
/// [`ObservedError::Engine`] on engine construction failure. Runtime
/// rejections surface as a `FailInstantiate` event, not as an `Err`.
pub fn instantiate_observed<O: InstantiationObserver>(
    bytes: &[u8],
    observer: &mut O,
) -> Result<ObservedOutcome, ObservedError> {
    let component = parse(bytes).map_err(|e| ObservedError::Parse(format!("{e:?}")))?;
    observer.observe(InstantiateEvent::Parsed {
        import_count: component.imports.len(),
        export_count: component.exports.len(),
    });
    for imp in &component.imports {
        observer.observe(InstantiateEvent::DeclareImport {
            name: imp.name.name.to_string(),
        });
    }
    for exp in &component.exports {
        observer.observe(InstantiateEvent::DeclareExport {
            name: exp.name.name.to_string(),
        });
    }
    observer.observe(InstantiateEvent::BeginInstantiate);
    let engine = WasmtimeCoreEngine::new().map_err(|e| ObservedError::Engine(format!("{e:?}")))?;
    let mut rt = Runtime::new(engine);

    // Install the wasmcm_runtime verification hook so the three
    // phase boundaries inside instantiate_with_ref_imports surface
    // as InstantiateEvent::Runtime*. The guard restores the previous
    // hook on scope exit.
    let bus: Arc<Mutex<Vec<InstantiateEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let bus_hook = Arc::clone(&bus);
    let _guard = InstalledHook::new(move |phase| {
        let ev = match phase {
            RuntimePhase::ImportsResolved => InstantiateEvent::RuntimeImportsResolved,
            RuntimePhase::CoreModulesCompiled { count } => {
                InstantiateEvent::RuntimeCoreModulesCompiled { count }
            }
            RuntimePhase::InstanceAllocated => InstantiateEvent::RuntimeInstanceAllocated,
            RuntimePhase::ExportsBound { count } => InstantiateEvent::RuntimeExportsBound { count },
            RuntimePhase::InstanceInitialized => InstantiateEvent::RuntimeInstanceInitialized,
        };
        bus_hook.lock().unwrap().push(ev);
    });

    let result = rt.instantiate(Arc::new(component));
    let runtime_events = std::mem::take(&mut *bus.lock().unwrap());
    drop(_guard);
    for ev in runtime_events {
        observer.observe(ev);
    }
    match result {
        Ok(inst) => {
            let export_names: Vec<String> = inst
                .export_names()
                .into_iter()
                .map(str::to_string)
                .collect();
            for n in &export_names {
                observer.observe(InstantiateEvent::PublishedExport { name: n.clone() });
            }
            observer.observe(InstantiateEvent::CompleteInstantiate);
            Ok(ObservedOutcome::Ready { export_names })
        }
        Err(e) => {
            let (trap, detail) = map_runtime_error(&e);
            observer.observe(InstantiateEvent::FailInstantiate {
                trap,
                detail: detail.clone(),
            });
            Ok(ObservedOutcome::Rejected { trap, detail })
        }
    }
}

/// Terminal outcome returned by [`instantiate_observed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservedOutcome {
    /// Instance reached Ready.
    Ready {
        /// Ordered export names.
        export_names: Vec<String>,
    },
    /// Runtime rejected the component.
    Rejected {
        /// Static trap label.
        trap: &'static str,
        /// Detail string.
        detail: String,
    },
}

/// Errors spawning the observed instantiator.
#[derive(Debug, thiserror::Error)]
pub enum ObservedError {
    /// `.wasm` bytes did not parse.
    #[error("parse failed: {0}")]
    Parse(String),
    /// The wasmtime-core engine could not be constructed.
    #[error("engine construction failed: {0}")]
    Engine(String),
}

fn map_runtime_error(e: &RuntimeError) -> (&'static str, String) {
    match e {
        RuntimeError::UnsatisfiedImport { name, .. } => {
            ("UnsatisfiedImport", format!("missing import `{name}`"))
        }
        RuntimeError::ImportedExportMissing {
            import_name,
            export_name,
        } => (
            "ImportedExportMissing",
            format!("import `{import_name}` missing export `{export_name}`"),
        ),
        RuntimeError::TypeMismatch { .. } => (
            "TypeMismatch",
            "declared type disagrees with supplied instance".to_string(),
        ),
        RuntimeError::Unsupported(what) => ("Unsupported", what.clone()),
        other => ("Engine", format!("{other:?}")),
    }
}

/// Observer that collects every event into a vector.  Used by the
/// bridge test as the source-of-truth stream the abstract adapter
/// is compared against.
#[derive(Debug, Default)]
pub struct RecordingObserver {
    /// Events observed, in the order they fired.
    pub events: Vec<InstantiateEvent>,
}

impl InstantiationObserver for RecordingObserver {
    fn observe(&mut self, event: InstantiateEvent) {
        self.events.push(event);
    }
}
