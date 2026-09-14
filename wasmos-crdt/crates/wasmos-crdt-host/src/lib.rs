//! wasmtime host-side WIT bindings for the `wasmos:crdt@0.1.0`
//! capability.
//!
//! This crate is the bridge between a running wasmtime component and
//! the [`CrdtRegistry`] host-side provider surface. A runtime embedder
//! constructs a [`HostCrdt`], calls [`add_to_linker`] once against a
//! [`Linker`](wasmtime::component::Linker), and every guest call into
//! `wasmos:crdt/doc + map-ops + array-ops + text-ops + counter-ops +
//! set-ops` is dispatched to the registered provider.
//!
//! Scope: targets the `crdt-consumer` world only. The `crdt-consumer-
//! full` world (which adds `tree-ops` / `movable-list-ops` /
//! `awareness-ops`) and the provider-side `crdt-provider` world are
//! future work — the trait surface already exists in
//! `wasmos-crdt-provider`.
//!
//! # Shape
//!
//! ```no_run
//! use std::sync::Arc;
//! use wasmtime::{Config, Engine, Store};
//! use wasmtime::component::{Component, Linker};
//! use wasmos_crdt_host::HostCrdt;
//! use wasmos_crdt_registry::CrdtRegistry;
//!
//! # fn example(component_bytes: &[u8]) -> wasmtime::Result<()> {
//! let mut cfg = Config::new();
//! cfg.wasm_component_model(true);
//! let engine = Engine::new(&cfg)?;
//!
//! let registry = Arc::new(CrdtRegistry::new());
//! // ... register providers via `Arc::get_mut` (or build the registry
//! // before wrapping in Arc) ...
//!
//! let mut linker: Linker<HostCrdt> = Linker::new(&engine);
//! wasmos_crdt_host::add_to_linker(&mut linker)?;
//!
//! let mut store = Store::new(&engine, HostCrdt::new(Arc::clone(&registry)));
//! let component = Component::from_binary(&engine, component_bytes)?;
//! let _instance = linker.instantiate(&mut store, &component)?;
//! # Ok(())
//! # }
//! ```
//!
//! # Resource-table layout
//!
//! Every WIT resource is stored in wasmtime's [`ResourceTable`]:
//!
//! * `document` → [`DocEntry`] holding the boxed
//!   [`CrdtDocument`](wasmos_crdt_provider::CrdtDocument) plus the
//!   config-time identity strings needed to answer the infallible
//!   accessors even if `open()` failed.
//! * `map-handle` / `array-handle` / `text-handle` / `counter-handle`
//!   / `set-handle` → [`HandleEntry`] carrying the parent doc's
//!   resource rep and the path the handle was opened at. Handles are
//!   ephemeral by design: every guest call re-opens the container
//!   through the provider trait, which returns the same live handle
//!   in provider-native storage. Storing the boxed trait object would
//!   otherwise conflict with the `&mut self` borrow on
//!   [`CrdtDocument::open_map`](wasmos_crdt_provider::CrdtDocument::open_map)
//!   and friends (`Box<dyn CrdtMap + '_>` borrows the document for
//!   the handle's lifetime).
//!
//! The bindgen macro emits marker enums (`Document`, `MapHandle`, …)
//! for its `Resource<T>` typedefs; those types are unconstructible.
//! We store `DocEntry` / `HandleEntry` in the table under their own
//! Rust type, and cast the [`Resource<T>`](wasmtime::component::Resource)
//! by rep at the ABI boundary — the underlying `u32` id is the shared
//! identity.
//!
//! # Constructor error handling
//!
//! The WIT `document` resource declares `constructor(config)` — no
//! return type — so a failed [`CrdtRegistry::open`] cannot surface as
//! an error to the guest at construction time. We store the error
//! inside the resource and surface it on the first fallible method
//! call (`apply-delta`, `map-handle::open`, …). The infallible
//! accessors (`document-id` / `provider-id` / `peer-id`) return the
//! constructor-supplied strings and an empty peer-id when the doc is
//! poisoned, matching the "handle exists but is inert" contract a
//! constructor-only resource can offer.

#![forbid(unsafe_code)]
// The bindgen macro emits significant amounts of code; suppressing
// pedantic lints inside the generated module is not possible from the
// call site of the macro, so we allow them at the crate level. Our
// hand-written modules are held to the workspace's pedantic bar.
#![allow(
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    clippy::must_use_candidate,
    // `doc_rep` (u32) and `doc_res` (Resource<DocEntry>) share a
    // syntactic prefix but describe different things — the rep vs.
    // the reconstructed resource handle. Renaming either sacrifices
    // the "look for `_rep` / `_res` at a glance" convention that
    // makes the resource-table plumbing readable.
    clippy::similar_names
)]

use std::sync::Arc;

use wasmos_crdt_provider::{CrdtDocument, SubCap};
use wasmos_crdt_registry::{CrdtRegistry, OpenError};
use wasmos_crdt_types::{CrdtError, Path};
use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

/// Host bindings module. Kept in its own submodule so pedantic lint
/// suppressions on generated code do not leak to our hand-written
/// code.
///
/// The `crdt-consumer` world imports six sub-interfaces:
/// `types + doc + map-ops + array-ops + text-ops + counter-ops +
/// set-ops`. The three extension interfaces (`tree-ops`,
/// `movable-list-ops`, `awareness-ops`) are excluded from the 0.1
/// binding surface; the `crdt-consumer-full` world covers them and
/// can be added in a follow-up.
#[allow(
    clippy::pedantic,
    clippy::style,
    clippy::complexity,
    clippy::perf,
    clippy::nursery,
    clippy::restriction,
    dead_code,
    unused_imports,
    unused_qualifications,
    unused_variables
)]
pub mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "crdt-consumer",
    });
}

mod convert;

use bindings::wasmos::crdt::array_ops::{ArrayHandle, HostArrayHandle};
use bindings::wasmos::crdt::counter_ops::{CounterHandle, HostCounterHandle};
use bindings::wasmos::crdt::doc::{ChangeEvent as WitChangeEvent, Document, HostDocument};
use bindings::wasmos::crdt::map_ops::{HostMapHandle, MapHandle};
use bindings::wasmos::crdt::set_ops::{HostSetHandle, SetHandle};
use bindings::wasmos::crdt::text_ops::{HostTextHandle, TextHandle};
use bindings::wasmos::crdt::types::{
    CrdtError as WitCrdtError, DocConfig as WitDocConfig, Value as WitValue,
};

use convert::{
    change_event_to_wit, doc_config_from_wit, error_to_wit, value_from_wit, value_to_wit,
};

// --- Requested sub-caps -------------------------------------------

/// The sub-caps a component importing the `crdt-consumer` world can
/// exercise. Passed to [`CrdtRegistry::open`] so provider coverage is
/// verified at document-open time rather than lazily on the first
/// `open_<container>` call.
///
/// Extending this crate to the `crdt-consumer-full` world means
/// widening this constant to include `Tree` / `MovableList` /
/// `Awareness`.
pub const CONSUMER_SUB_CAPS: &[SubCap] = &[
    SubCap::Doc,
    SubCap::Map,
    SubCap::Array,
    SubCap::Text,
    SubCap::Counter,
    SubCap::Set,
];

// --- Host state ---------------------------------------------------

/// Host-side state for the wasmos-crdt capability. One instance per
/// wasmtime [`Store`](wasmtime::Store); its [`ResourceTable`] owns
/// every live document handle and container-handle the guest holds.
pub struct HostCrdt {
    /// Registered providers plus the pick-and-open resolver.
    pub registry: Arc<CrdtRegistry>,
    /// wasmtime's canonical resource storage. Every guest-visible
    /// resource — `document`, `map-handle`, `array-handle`,
    /// `text-handle`, `counter-handle`, `set-handle` — lives here.
    pub table: ResourceTable,
}

impl HostCrdt {
    /// Fresh host state bound to `registry`. The [`ResourceTable`] is
    /// initialised empty; every guest instantiation gets its own
    /// `HostCrdt` and therefore its own resource-id namespace.
    pub fn new(registry: Arc<CrdtRegistry>) -> Self {
        Self {
            registry,
            table: ResourceTable::new(),
        }
    }
}

/// A stored document resource. Carries either the live provider
/// document or the [`CrdtError`] that scuttled its `open`. The
/// identity strings are copied off the config so the infallible
/// accessors can respond even when the doc is poisoned.
struct DocEntry {
    /// Result of `CrdtRegistry::open`. Poisoned entries surface their
    /// error the first time the guest calls a fallible method.
    inner: Result<Box<dyn CrdtDocument>, CrdtError>,
    /// Config-side document id, retained so `document-id` returns a
    /// meaningful string even when the doc is poisoned.
    fallback_document_id: String,
    /// Config-supplied provider pin, retained so `provider-id`
    /// returns the caller's request rather than an empty string when
    /// the doc is poisoned.
    fallback_provider_id: String,
}

impl DocEntry {
    fn document_id(&self) -> String {
        match &self.inner {
            Ok(doc) => doc.document_id().to_string(),
            Err(_) => self.fallback_document_id.clone(),
        }
    }
    fn provider_id(&self) -> String {
        match &self.inner {
            Ok(doc) => doc.provider_id().to_string(),
            Err(_) => self.fallback_provider_id.clone(),
        }
    }
    fn peer_id(&self) -> Vec<u8> {
        match &self.inner {
            Ok(doc) => doc.peer_id().to_vec(),
            Err(_) => Vec::new(),
        }
    }
    fn doc_mut(&mut self) -> Result<&mut dyn CrdtDocument, CrdtError> {
        match &mut self.inner {
            Ok(doc) => Ok(doc.as_mut()),
            Err(e) => Err(e.clone()),
        }
    }
    fn doc_ref(&self) -> Result<&dyn CrdtDocument, CrdtError> {
        match &self.inner {
            Ok(doc) => Ok(doc.as_ref()),
            Err(e) => Err(e.clone()),
        }
    }
}

/// A container-handle resource. Ephemeral: the actual container
/// state lives inside the parent document; every guest call re-opens
/// the container via [`CrdtDocument::open_map`] and friends.
///
/// This shape sidesteps the `Box<dyn CrdtMap + '_>` borrow lifetime
/// that would otherwise make it impossible to hand the guest a
/// long-lived resource — the trait objects returned by `open_*`
/// borrow the document, so they can only live as long as the current
/// `&mut` on it.
#[derive(Clone)]
struct HandleEntry {
    /// Rep (`u32`) of the parent `document` resource. Reconstructed
    /// into a [`Resource<DocEntry>`] on every access via
    /// [`Resource::new_own`].
    doc_rep: u32,
    /// Path this handle was opened at.
    path: Path,
}

// --- HasData glue -------------------------------------------------

/// [`HasData`] marker so the bindgen `add_to_linker` invocations can
/// project `&mut HostCrdt` out of the store data. Runtime embedders
/// typically use `HostCrdt` directly as `Store<HostCrdt>`; if they
/// need a richer state type they can write their own `HasData`
/// implementation and call the interface-level `add_to_linker`
/// helpers under `bindings::wasmos::crdt::*::add_to_linker`.
pub enum HostCrdtData {}

impl HasData for HostCrdtData {
    type Data<'a> = &'a mut HostCrdt;
}

// --- Linker wiring -------------------------------------------------

/// Wire every `wasmos:crdt` sub-interface the `crdt-consumer` world
/// imports into the linker. Call once per [`Linker`]; subsequent
/// instantiations against the same linker see every host trait.
///
/// # Errors
///
/// Propagates the underlying wasmtime error if any interface
/// registration fails (e.g. duplicate registration).
pub fn add_to_linker(linker: &mut Linker<HostCrdt>) -> wasmtime::Result<()> {
    bindings::CrdtConsumer::add_to_linker::<HostCrdt, HostCrdtData>(linker, |t| t)
}

// --- Small helpers ------------------------------------------------

/// [`ResourceTable`] stores values by their concrete Rust type; the
/// WIT-level resource shape (e.g. `document`, `map-handle`) is only
/// a marker enum emitted by bindgen. To store [`DocEntry`] under a
/// `Resource<Document>` handle we cast the resource by rep — the
/// underlying `u32` is the shared identity.
fn as_doc<T: 'static>(r: &Resource<T>) -> Resource<DocEntry> {
    Resource::new_own(r.rep())
}

/// Cast for a stored [`HandleEntry`] resource. Handle types
/// (`MapHandle`, `ArrayHandle`, …) are all bindgen marker enums; the
/// stored value is uniform.
fn as_handle<T: 'static>(r: &Resource<T>) -> Resource<HandleEntry> {
    Resource::new_own(r.rep())
}

/// Cast a stored resource back to its bindgen ABI type for the return
/// path.
fn as_wit<U: 'static>(r: &Resource<HandleEntry>) -> Resource<U> {
    Resource::new_own(r.rep())
}

/// Resolve the doc rep stored in a handle, borrow the doc entry
/// mutably, and hand back the live `&mut dyn CrdtDocument` — or the
/// poisoned document's stored error.
///
/// Extracts the common "look up the parent, unwrap the poison"
/// prelude from every sub-cap method.
fn with_doc_mut<T>(
    table: &mut ResourceTable,
    doc_rep: u32,
    at: Path,
    f: impl FnOnce(&mut dyn CrdtDocument, Path) -> Result<T, CrdtError>,
) -> Result<T, CrdtError> {
    let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
    let entry: &mut DocEntry = table
        .get_mut(&doc_res)
        .map_err(|e| CrdtError::Io(format!("resource-table lookup for document: {e}")))?;
    let doc = entry.doc_mut()?;
    f(doc, at)
}

/// Fetch a stored handle entry by cloning it out of the table.
/// Returns `None` if the handle is not present (guest passed a stale
/// or unknown resource).
fn handle_entry<T: 'static>(table: &ResourceTable, r: &Resource<T>) -> Option<HandleEntry> {
    let stored: Resource<HandleEntry> = Resource::new_own(r.rep());
    table.get::<HandleEntry>(&stored).ok().cloned()
}

// --- Host trait impls: doc ----------------------------------------

impl HostDocument for &mut HostCrdt {
    fn new(&mut self, config: WitDocConfig) -> Resource<Document> {
        let fallback_document_id = config.document_id.clone();
        let fallback_provider_id = config.provider_id.clone().unwrap_or_default();
        let rust_config = doc_config_from_wit(config);
        let inner = self
            .registry
            .open(rust_config, CONSUMER_SUB_CAPS)
            .map_err(open_error_to_crdt_error);
        let entry = DocEntry {
            inner,
            fallback_document_id,
            fallback_provider_id,
        };
        // ResourceTable::push cannot realistically exhaust the u32 id
        // budget in any guest workload; surface the impossible case
        // as a panic rather than silently mismatching the ABI.
        let stored: Resource<DocEntry> = self
            .table
            .push(entry)
            .expect("resource-table push should not exhaust u32 id space");
        Resource::new_own(stored.rep())
    }

    fn document_id(&mut self, self_: Resource<Document>) -> String {
        self.table
            .get::<DocEntry>(&as_doc(&self_))
            .map(DocEntry::document_id)
            .unwrap_or_default()
    }

    fn provider_id(&mut self, self_: Resource<Document>) -> String {
        self.table
            .get::<DocEntry>(&as_doc(&self_))
            .map(DocEntry::provider_id)
            .unwrap_or_default()
    }

    fn peer_id(&mut self, self_: Resource<Document>) -> Vec<u8> {
        self.table
            .get::<DocEntry>(&as_doc(&self_))
            .map(DocEntry::peer_id)
            .unwrap_or_default()
    }

    fn apply_delta(
        &mut self,
        self_: Resource<Document>,
        bytes: Vec<u8>,
    ) -> Result<(), WitCrdtError> {
        let entry = self
            .table
            .get_mut::<DocEntry>(&as_doc(&self_))
            .map_err(|e| error_to_wit(CrdtError::Io(format!("resource-table lookup: {e}"))))?;
        let doc = entry.doc_mut().map_err(error_to_wit)?;
        doc.apply_delta(&bytes).map_err(error_to_wit)
    }

    fn export_state(&mut self, self_: Resource<Document>) -> Vec<u8> {
        let Ok(entry) = self.table.get::<DocEntry>(&as_doc(&self_)) else {
            return Vec::new();
        };
        entry
            .doc_ref()
            .map(CrdtDocument::export_state)
            .unwrap_or_default()
    }

    fn export_delta_since(&mut self, self_: Resource<Document>, state_vector: Vec<u8>) -> Vec<u8> {
        let Ok(entry) = self.table.get::<DocEntry>(&as_doc(&self_)) else {
            return Vec::new();
        };
        entry
            .doc_ref()
            .map(|d| d.export_delta_since(&state_vector))
            .unwrap_or_default()
    }

    fn state_vector(&mut self, self_: Resource<Document>) -> Vec<u8> {
        let Ok(entry) = self.table.get::<DocEntry>(&as_doc(&self_)) else {
            return Vec::new();
        };
        entry
            .doc_ref()
            .map(CrdtDocument::state_vector)
            .unwrap_or_default()
    }

    fn take_pending_changes(&mut self, self_: Resource<Document>) -> Vec<WitChangeEvent> {
        let Ok(entry) = self.table.get_mut::<DocEntry>(&as_doc(&self_)) else {
            return Vec::new();
        };
        let Ok(doc) = entry.doc_mut() else {
            return Vec::new();
        };
        doc.take_pending_changes()
            .into_iter()
            .map(change_event_to_wit)
            .collect()
    }

    fn drop(&mut self, rep: Resource<Document>) -> wasmtime::Result<()> {
        // Dropping the DocEntry runs the CrdtDocument destructor,
        // which in turn drops the provider-native document. The
        // provider is responsible for releasing any open-registry
        // slot on that Drop.
        self.table.delete::<DocEntry>(as_doc(&rep))?;
        Ok(())
    }
}

impl bindings::wasmos::crdt::doc::Host for &mut HostCrdt {}
impl bindings::wasmos::crdt::types::Host for &mut HostCrdt {}

// --- Host trait impls: map ----------------------------------------

impl HostMapHandle for &mut HostCrdt {
    fn open(
        &mut self,
        d: Resource<Document>,
        at: Path,
    ) -> Result<Resource<MapHandle>, WitCrdtError> {
        let doc_rep = d.rep();
        // Verify the doc exists and is not poisoned; open_map fails
        // fast if the provider does not cover the sub-cap.
        with_doc_mut(&mut self.table, doc_rep, at.clone(), |doc, at| {
            let _ = doc.open_map(at)?;
            Ok(())
        })
        .map_err(error_to_wit)?;
        let stored = self
            .table
            .push(HandleEntry { doc_rep, path: at })
            .map_err(|e| error_to_wit(CrdtError::Io(format!("resource-table push: {e}"))))?;
        Ok(as_wit(&stored))
    }

    fn get(&mut self, self_: Resource<MapHandle>, key: String) -> Option<WitValue> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)?;
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let entry = self.table.get_mut::<DocEntry>(&doc_res).ok()?;
        let doc = entry.doc_mut().ok()?;
        let map = doc.open_map(path).ok()?;
        map.get(&key).map(value_to_wit)
    }

    fn set(
        &mut self,
        self_: Resource<MapHandle>,
        key: String,
        val: WitValue,
    ) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut map = doc.open_map(path)?;
            map.set(&key, value_from_wit(val))
        })
        .map_err(error_to_wit)
    }

    fn delete(&mut self, self_: Resource<MapHandle>, key: String) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut map = doc.open_map(path)?;
            map.delete(&key)
        })
        .map_err(error_to_wit)
    }

    fn keys(&mut self, self_: Resource<MapHandle>) -> Vec<String> {
        let Some(HandleEntry { doc_rep, path }) = handle_entry(&self.table, &self_) else {
            return Vec::new();
        };
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let Ok(entry) = self.table.get_mut::<DocEntry>(&doc_res) else {
            return Vec::new();
        };
        let Ok(doc) = entry.doc_mut() else {
            return Vec::new();
        };
        let Ok(map) = doc.open_map(path) else {
            return Vec::new();
        };
        map.keys()
    }

    fn len(&mut self, self_: Resource<MapHandle>) -> u32 {
        let Some(HandleEntry { doc_rep, path }) = handle_entry(&self.table, &self_) else {
            return 0;
        };
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let Ok(entry) = self.table.get_mut::<DocEntry>(&doc_res) else {
            return 0;
        };
        let Ok(doc) = entry.doc_mut() else {
            return 0;
        };
        let Ok(map) = doc.open_map(path) else {
            return 0;
        };
        map.len()
    }

    fn drop(&mut self, rep: Resource<MapHandle>) -> wasmtime::Result<()> {
        self.table.delete::<HandleEntry>(as_handle(&rep))?;
        Ok(())
    }
}

impl bindings::wasmos::crdt::map_ops::Host for &mut HostCrdt {}

// --- Host trait impls: array --------------------------------------

impl HostArrayHandle for &mut HostCrdt {
    fn open(
        &mut self,
        d: Resource<Document>,
        at: Path,
    ) -> Result<Resource<ArrayHandle>, WitCrdtError> {
        let doc_rep = d.rep();
        with_doc_mut(&mut self.table, doc_rep, at.clone(), |doc, at| {
            let _ = doc.open_array(at)?;
            Ok(())
        })
        .map_err(error_to_wit)?;
        let stored = self
            .table
            .push(HandleEntry { doc_rep, path: at })
            .map_err(|e| error_to_wit(CrdtError::Io(format!("resource-table push: {e}"))))?;
        Ok(as_wit(&stored))
    }

    fn get(&mut self, self_: Resource<ArrayHandle>, index: u32) -> Option<WitValue> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)?;
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let entry = self.table.get_mut::<DocEntry>(&doc_res).ok()?;
        let doc = entry.doc_mut().ok()?;
        let array = doc.open_array(path).ok()?;
        array.get(index).map(value_to_wit)
    }

    fn insert(
        &mut self,
        self_: Resource<ArrayHandle>,
        index: u32,
        val: WitValue,
    ) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut array = doc.open_array(path)?;
            array.insert(index, value_from_wit(val))
        })
        .map_err(error_to_wit)
    }

    fn delete(&mut self, self_: Resource<ArrayHandle>, index: u32) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut array = doc.open_array(path)?;
            array.delete(index)
        })
        .map_err(error_to_wit)
    }

    fn push(&mut self, self_: Resource<ArrayHandle>, val: WitValue) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut array = doc.open_array(path)?;
            array.push(value_from_wit(val))
        })
        .map_err(error_to_wit)
    }

    fn len(&mut self, self_: Resource<ArrayHandle>) -> u32 {
        let Some(HandleEntry { doc_rep, path }) = handle_entry(&self.table, &self_) else {
            return 0;
        };
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let Ok(entry) = self.table.get_mut::<DocEntry>(&doc_res) else {
            return 0;
        };
        let Ok(doc) = entry.doc_mut() else {
            return 0;
        };
        let Ok(array) = doc.open_array(path) else {
            return 0;
        };
        array.len()
    }

    fn drop(&mut self, rep: Resource<ArrayHandle>) -> wasmtime::Result<()> {
        self.table.delete::<HandleEntry>(as_handle(&rep))?;
        Ok(())
    }
}

impl bindings::wasmos::crdt::array_ops::Host for &mut HostCrdt {}

// --- Host trait impls: text ---------------------------------------

impl HostTextHandle for &mut HostCrdt {
    fn open(
        &mut self,
        d: Resource<Document>,
        at: Path,
    ) -> Result<Resource<TextHandle>, WitCrdtError> {
        let doc_rep = d.rep();
        with_doc_mut(&mut self.table, doc_rep, at.clone(), |doc, at| {
            let _ = doc.open_text(at)?;
            Ok(())
        })
        .map_err(error_to_wit)?;
        let stored = self
            .table
            .push(HandleEntry { doc_rep, path: at })
            .map_err(|e| error_to_wit(CrdtError::Io(format!("resource-table push: {e}"))))?;
        Ok(as_wit(&stored))
    }

    fn insert(
        &mut self,
        self_: Resource<TextHandle>,
        at: u32,
        s: String,
    ) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut text = doc.open_text(path)?;
            text.insert(at, &s)
        })
        .map_err(error_to_wit)
    }

    fn delete(
        &mut self,
        self_: Resource<TextHandle>,
        at: u32,
        len: u32,
    ) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut text = doc.open_text(path)?;
            text.delete(at, len)
        })
        .map_err(error_to_wit)
    }

    fn to_string(&mut self, self_: Resource<TextHandle>) -> String {
        let Some(HandleEntry { doc_rep, path }) = handle_entry(&self.table, &self_) else {
            return String::new();
        };
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let Ok(entry) = self.table.get_mut::<DocEntry>(&doc_res) else {
            return String::new();
        };
        let Ok(doc) = entry.doc_mut() else {
            return String::new();
        };
        let Ok(text) = doc.open_text(path) else {
            return String::new();
        };
        text.to_string()
    }

    fn len(&mut self, self_: Resource<TextHandle>) -> u32 {
        let Some(HandleEntry { doc_rep, path }) = handle_entry(&self.table, &self_) else {
            return 0;
        };
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let Ok(entry) = self.table.get_mut::<DocEntry>(&doc_res) else {
            return 0;
        };
        let Ok(doc) = entry.doc_mut() else {
            return 0;
        };
        let Ok(text) = doc.open_text(path) else {
            return 0;
        };
        text.len()
    }

    fn drop(&mut self, rep: Resource<TextHandle>) -> wasmtime::Result<()> {
        self.table.delete::<HandleEntry>(as_handle(&rep))?;
        Ok(())
    }
}

impl bindings::wasmos::crdt::text_ops::Host for &mut HostCrdt {}

// --- Host trait impls: counter ------------------------------------

impl HostCounterHandle for &mut HostCrdt {
    fn open(
        &mut self,
        d: Resource<Document>,
        at: Path,
    ) -> Result<Resource<CounterHandle>, WitCrdtError> {
        let doc_rep = d.rep();
        with_doc_mut(&mut self.table, doc_rep, at.clone(), |doc, at| {
            let _ = doc.open_counter(at)?;
            Ok(())
        })
        .map_err(error_to_wit)?;
        let stored = self
            .table
            .push(HandleEntry { doc_rep, path: at })
            .map_err(|e| error_to_wit(CrdtError::Io(format!("resource-table push: {e}"))))?;
        Ok(as_wit(&stored))
    }

    fn increment(&mut self, self_: Resource<CounterHandle>, by: i64) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut counter = doc.open_counter(path)?;
            counter.increment(by)
        })
        .map_err(error_to_wit)
    }

    fn decrement(&mut self, self_: Resource<CounterHandle>, by: i64) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut counter = doc.open_counter(path)?;
            counter.decrement(by)
        })
        .map_err(error_to_wit)
    }

    fn val(&mut self, self_: Resource<CounterHandle>) -> i64 {
        let Some(HandleEntry { doc_rep, path }) = handle_entry(&self.table, &self_) else {
            return 0;
        };
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let Ok(entry) = self.table.get_mut::<DocEntry>(&doc_res) else {
            return 0;
        };
        let Ok(doc) = entry.doc_mut() else {
            return 0;
        };
        let Ok(counter) = doc.open_counter(path) else {
            return 0;
        };
        counter.value()
    }

    fn drop(&mut self, rep: Resource<CounterHandle>) -> wasmtime::Result<()> {
        self.table.delete::<HandleEntry>(as_handle(&rep))?;
        Ok(())
    }
}

impl bindings::wasmos::crdt::counter_ops::Host for &mut HostCrdt {}

// --- Host trait impls: set ----------------------------------------

impl HostSetHandle for &mut HostCrdt {
    fn open(
        &mut self,
        d: Resource<Document>,
        at: Path,
    ) -> Result<Resource<SetHandle>, WitCrdtError> {
        let doc_rep = d.rep();
        with_doc_mut(&mut self.table, doc_rep, at.clone(), |doc, at| {
            let _ = doc.open_set(at)?;
            Ok(())
        })
        .map_err(error_to_wit)?;
        let stored = self
            .table
            .push(HandleEntry { doc_rep, path: at })
            .map_err(|e| error_to_wit(CrdtError::Io(format!("resource-table push: {e}"))))?;
        Ok(as_wit(&stored))
    }

    fn add(&mut self, self_: Resource<SetHandle>, element: String) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut set = doc.open_set(path)?;
            set.add(&element)
        })
        .map_err(error_to_wit)
    }

    fn remove(&mut self, self_: Resource<SetHandle>, element: String) -> Result<(), WitCrdtError> {
        let HandleEntry { doc_rep, path } = handle_entry(&self.table, &self_)
            .ok_or_else(|| error_to_wit(CrdtError::Io("handle lookup: missing".into())))?;
        with_doc_mut(&mut self.table, doc_rep, path, |doc, path| {
            let mut set = doc.open_set(path)?;
            set.remove(&element)
        })
        .map_err(error_to_wit)
    }

    fn contains(&mut self, self_: Resource<SetHandle>, element: String) -> bool {
        let Some(HandleEntry { doc_rep, path }) = handle_entry(&self.table, &self_) else {
            return false;
        };
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let Ok(entry) = self.table.get_mut::<DocEntry>(&doc_res) else {
            return false;
        };
        let Ok(doc) = entry.doc_mut() else {
            return false;
        };
        let Ok(set) = doc.open_set(path) else {
            return false;
        };
        set.contains(&element)
    }

    fn len(&mut self, self_: Resource<SetHandle>) -> u32 {
        let Some(HandleEntry { doc_rep, path }) = handle_entry(&self.table, &self_) else {
            return 0;
        };
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let Ok(entry) = self.table.get_mut::<DocEntry>(&doc_res) else {
            return 0;
        };
        let Ok(doc) = entry.doc_mut() else {
            return 0;
        };
        let Ok(set) = doc.open_set(path) else {
            return 0;
        };
        set.len()
    }

    fn elements(&mut self, self_: Resource<SetHandle>) -> Vec<String> {
        let Some(HandleEntry { doc_rep, path }) = handle_entry(&self.table, &self_) else {
            return Vec::new();
        };
        let doc_res: Resource<DocEntry> = Resource::new_own(doc_rep);
        let Ok(entry) = self.table.get_mut::<DocEntry>(&doc_res) else {
            return Vec::new();
        };
        let Ok(doc) = entry.doc_mut() else {
            return Vec::new();
        };
        let Ok(set) = doc.open_set(path) else {
            return Vec::new();
        };
        set.elements()
    }

    fn drop(&mut self, rep: Resource<SetHandle>) -> wasmtime::Result<()> {
        self.table.delete::<HandleEntry>(as_handle(&rep))?;
        Ok(())
    }
}

impl bindings::wasmos::crdt::set_ops::Host for &mut HostCrdt {}

// --- OpenError → CrdtError ----------------------------------------

/// Map a [`OpenError`] from the registry to the [`CrdtError`] shape
/// the WIT interface can surface. The registry's structured
/// "which sub-cap was uncovered" error becomes a plain
/// `MissingGrant`; the pick-failure explanation collapses into `Io`
/// because the WIT `crdt-error` variant has no "no provider" case.
fn open_error_to_crdt_error(e: OpenError) -> CrdtError {
    match e {
        OpenError::ProviderNotRegistered(id) => CrdtError::Io(format!(
            "provider {id:?} pinned by DocConfig but not registered"
        )),
        OpenError::PinnedProviderMissesSubCap { pinned, missing } => {
            CrdtError::MissingGrant(format!(
                "pinned provider {pinned:?} does not cover requested sub-cap {}",
                missing.qualified()
            ))
        }
        OpenError::PickFailed(f) => CrdtError::Io(f.explain()),
        OpenError::OpenFailed(inner) => inner,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_crdt_provider::{CrdtProvider, SubCap as ProviderSubCap};
    use wasmos_crdt_registry::{CrdtRegistry, RankHint};
    use wasmos_crdt_types::DocConfig;

    struct DocOnlyProvider;
    impl CrdtProvider for DocOnlyProvider {
        fn id(&self) -> &'static str {
            "doc-only"
        }
        fn version(&self) -> semver::Version {
            semver::Version::new(0, 1, 0)
        }
        fn implements(&self) -> &'static [ProviderSubCap] {
            &[ProviderSubCap::Doc]
        }
        fn open(&self, _config: DocConfig) -> Result<Box<dyn CrdtDocument>, CrdtError> {
            Err(CrdtError::Io("doc-only test provider".into()))
        }
    }

    #[test]
    fn open_error_provider_not_registered_becomes_io() {
        let err = open_error_to_crdt_error(OpenError::ProviderNotRegistered("nope".into()));
        match err {
            CrdtError::Io(msg) => assert!(msg.contains("nope")),
            other => panic!("expected Io, got {other:?}"),
        }
    }

    #[test]
    fn open_error_missing_sub_cap_becomes_missing_grant() {
        let err = open_error_to_crdt_error(OpenError::PinnedProviderMissesSubCap {
            pinned: "loro".into(),
            missing: SubCap::Awareness,
        });
        match err {
            CrdtError::MissingGrant(msg) => {
                assert!(msg.contains("loro"));
                assert!(msg.contains("awareness"));
            }
            other => panic!("expected MissingGrant, got {other:?}"),
        }
    }

    #[test]
    fn host_crdt_carries_registry() {
        let mut reg = CrdtRegistry::new();
        reg.register(Arc::new(DocOnlyProvider), RankHint::Neutral);
        let host = HostCrdt::new(Arc::new(reg));
        assert_eq!(host.registry.provider_ids(), vec!["doc-only".to_string()]);
    }
}
