//! Host impl for `webmachine:duckdb/extension-loader@0.1.0` — Phase 2
//! of Option B (fold the ducklink LOAD dispatch into the embedded
//! `webmachine-runtime`).
//!
//! # What this module ships
//!
//! * A second `bindgen!` invocation, scoped to a throwaway
//!   `duck-loader-pathfinder` world (see
//!   `wit/duck-loader-pathfinder/`), whose only import is
//!   `extension-loader`.  The interface itself is defined in the
//!   authoritative `wit/duck-extension-loader.wit` under
//!   `package webmachine:duckdb@0.1.0`; the pathfinder subdirectory
//!   symlinks that file in as its dep.
//! * `pub(crate) fn add_to_linker(linker)` — registers the loader
//!   Host impl.  Called from `crate::host::add_to_linker` alongside
//!   `wasip2` and the webauthn broker.
//! * `impl Host` on `HostCtx` — dispatches through the vendored
//!   `webmachine-duck-extensions` contract crate:
//!     1. Look up `name` in `HostCtx.extension_catalog`.
//!     2. Fetch bytes via `HostCtx.extension_content_store`.
//!     3. `Component::from_binary(engine, bytes)`.
//!     4. `verify_contract(engine, component, "duckdb:extension", 2, 0, name)`.
//!     5. Insert a [`LoadedExtensionState`] into
//!        `HostCtx.loaded_extensions` under a fresh u32 rep, return
//!        `Resource::<LoadedExtension>::new_own(rep)` to the guest.
//! * `impl HostLoadedExtension` — the resource methods.  Every
//!   method uses `self_.rep()` to fetch the concrete state from
//!   `HostCtx.loaded_extensions` — the generated `LoadedExtension`
//!   marker is an uninhabited enum, so the ResourceTable can't
//!   store it directly; we keep the state in a parallel `HashMap`
//!   whose lifetime is tied to the resource's WIT `drop()` call.
//!     * `name()` / `digest()` — read from the stored state.
//!     * `dispatch(callback, args)` — echoes `args` back for now
//!       (see `Deviation` below).
//!     * `drop()` — removes the entry from `loaded_extensions`.
//! * `impl Host::list_names()` — returns catalog keys (empty when
//!   no catalog is wired).  Named `list_names` not `list`; `list`
//!   is a reserved WIT keyword.
//!
//! # Deviation from the design source
//!
//! The design's `wit_interface_shape` says resource handles "wrap a
//! nested `Store<InnerCtx>` (in the same wasmtime Engine, own Store)
//! — drop-on-error tears down the inner instance."  Phase 2 stops
//! short of the nested-Store dispatch: we compile the component
//! (proving the extension is well-formed and contract-compatible)
//! and we hold the compiled `Component` in the resource state, but
//! we do NOT instantiate a nested store yet.  `dispatch()` is a
//! documented echo — it returns the `args` buffer verbatim.
//! Rationale:
//!
//! * Phase 2's ship goal is to prove the LOAD path end-to-end —
//!   guest -> WIT -> host -> catalog -> content store -> bytes back
//!   through the resource handle.  The echo `dispatch()` proves the
//!   round-trip on the last leg without pulling nested-Store
//!   lifecycle in.
//! * Nested-Store dispatch requires wiring the `register-*` /
//!   `callback` interfaces from `datalink-contract@2`, which the
//!   ducklink external binary implements out-of-tree.  Phase 3 (wire
//!   loader into `EmbeddedBackend`) is the natural home for that,
//!   once the shape of the `EmbeddedBackend`-side plumbing is settled.
//! * Drop-on-error still holds: `load()` only inserts into
//!   `loaded_extensions` AFTER `verify_contract` succeeds.  A
//!   failing contract check never creates a resource, so nothing
//!   needs tearing down.  A dropped handle removes the state (and
//!   the `Arc<Component>`) from the map.
//!
//! # Also-a-deviation: the `list` function was renamed to
//! `list-names`
//!
//! `list` is a reserved keyword in the WIT grammar (the built-in
//! list type constructor).  The design source spells the function
//! as `list: func() -> list<string>`; that fails to parse.  We
//! renamed to `list-names` (WIT-side) / `list_names` (Rust-side)
//! and left a doc-comment in `wit/duck-extension-loader.wit`
//! explaining the collision.
//!
//! # Phase 3 notes
//!
//! Phase 3 will:
//!
//! * Replace the echo `dispatch()` with real `register-*` / callback
//!   translation.
//! * Store a nested `Store<InnerCtx>` in `LoadedExtensionState` and
//!   drive its `run` export from `dispatch()`.
//! * Plumb `BatchInvocation.extension_catalog` /
//!   `.extension_content_store` through `EmbeddedBackend` — see the
//!   final-report notes emitted by this task.

use std::sync::Arc;

use wasmtime::component::{Component, Linker, Resource};

use webmachine_duck_extensions::{
    ContentStore, ExtensionCatalog, LoaderError as InnerLoaderError,
    DUCKDB_EXTENSION_MAJOR, DUCKDB_EXTENSION_PACKAGE, verify_contract,
};

use crate::host::HostCtx;

// pathfinder-shape bindgen — scoped to the duck-loader-pathfinder
// throwaway world whose only import is extension-loader.
//
// `imports: { default: async | trappable }` — matches the shape used
// by the webauthn-broker host impl in `host.rs`.  Async because the
// content store is async (via `webmachine-duck-extensions`'s
// `ContentStore::get_bytes`); trappable so `wasmtime::Result<
// Result<T, LoaderError>>` gives us both the trap channel and the
// WIT-level `result<T, loader-error>`.
//
// Note: no `with:` clause.  Attempts to map the generated
// `LoadedExtension` marker to our concrete `LoadedExtensionState`
// via `with: { "…/loaded-extension": LoadedExtensionState }` fail
// with `interfaces were specified in the with config option but are
// not referenced in the target world` under wasmtime 45's bindgen —
// the with-path grammar accepted here is narrower than what a
// resource type would need.  Instead we let bindgen generate its
// default uninhabited-enum marker (`pub enum LoadedExtension {}`)
// and store state ourselves in `HostCtx.loaded_extensions` keyed by
// `Resource::rep()`; the resource-table lifecycle is preserved
// because wasmtime still calls our `drop()` when the guest drops
// the handle.
wasmtime::component::bindgen!({
    path: "../../wit/duck-loader-pathfinder",
    world: "duck-loader-pathfinder",
    imports: { default: async | trappable },
});

use webmachine::duckdb::extension_loader as loader_iface;

// Re-export the generated marker so the parent module can name the
// type in `HostCtx.loaded_extensions`'s value type without pulling
// the whole `webmachine::duckdb::extension_loader` path in.
pub use loader_iface::LoadedExtension;

/// The per-resource state a `loaded-extension` handle carries.
///
/// Held on `HostCtx.loaded_extensions` — a plain `HashMap<u32,
/// LoadedExtensionState>` keyed by the u32 rep of the corresponding
/// `Resource<LoadedExtension>` handle.  See the module doc-comment's
/// discussion of why we do not use `ResourceTable` for this.
///
/// The `component` field is held so a future phase can instantiate a
/// nested store off it without re-fetching bytes; Phase 2 does not
/// touch it after `load()` returns.  Kept `Arc` so the state is
/// cheaply cloneable if a future dispatch impl wants to hand a
/// short-lived copy to a task.
pub struct LoadedExtensionState {
    /// The extension name (argument to `LOAD <name>`).
    pub name: String,
    /// The `sha256:<hex>` digest, as it appears in the catalog and
    /// the audit trail.
    pub digest: String,
    /// The compiled component — held for future nested-Store
    /// dispatch.  Wrapped in Arc so a Phase 3 impl can share it
    /// across concurrent dispatch calls without recompiling.
    pub component: Arc<Component>,
}

/// Wire the `webmachine:duckdb/extension-loader@0.1.0` interface into
/// `linker`.  Called once from `crate::host::add_to_linker`.
pub(crate) fn add_to_linker(linker: &mut Linker<HostCtx>) -> anyhow::Result<()> {
    loader_iface::add_to_linker::<HostCtx, HasHost>(linker, |ctx: &mut HostCtx| ctx)?;
    Ok(())
}

// wasmtime 45's per-interface `add_to_linker` takes a `HasData` type
// parameter that names the concrete `Data<'a>` fed to the closure.
// For a plain `&mut HostCtx` view this is the trivial impl.  (Same
// shape as `host.rs::HasHost` — kept separate so a future refactor
// can specialize one without touching the other.)
struct HasHost;

impl wasmtime::component::HasData for HasHost {
    type Data<'a> = &'a mut HostCtx;
}

// -----------------------------------------------------------------
// Host trait impl for the interface-level functions
// (`load`, `list-names`).
// -----------------------------------------------------------------

impl loader_iface::Host for HostCtx {
    async fn load(
        &mut self,
        name: String,
    ) -> wasmtime::Result<Result<Resource<LoadedExtension>, loader_iface::LoaderError>> {
        // Belt-and-suspenders default: if either the catalog or the
        // content store is missing, the loader is unwired for this
        // cell — refuse every load with `policy-denied` per the WIT
        // enum semantics.  Explicit: no ambient config, no ambient
        // extensions; a subsequent phase turns this into an execd-
        // side capability advertisement.
        let (catalog, store): (Arc<ExtensionCatalog>, Arc<dyn ContentStore>) =
            match (&self.extension_catalog, &self.extension_content_store) {
                (Some(cat), Some(st)) => (cat.clone(), st.clone()),
                _ => return Ok(Err(loader_iface::LoaderError::PolicyDenied)),
            };

        // 1. Catalog lookup → digest.
        let entry = match catalog.lookup(&name) {
            Ok(e) => e.clone(),
            Err(InnerLoaderError::UnknownExtension { .. }) => {
                return Ok(Err(loader_iface::LoaderError::UnknownExtension));
            }
            Err(_) => {
                // The catalog's `lookup` currently only returns
                // `UnknownExtension`, but the taxonomy is a superset
                // — any other flavor gets bucketed into
                // `policy-denied` so the guest sees a stable enum.
                return Ok(Err(loader_iface::LoaderError::PolicyDenied));
            }
        };

        // 2. Content-store fetch → bytes.
        let bytes = match store.get_bytes(&entry.digest).await {
            Ok(b) => b,
            Err(_) => {
                return Ok(Err(loader_iface::LoaderError::BlobNotCached));
            }
        };

        // 3. Compile the component.
        //
        // `Component::from_binary` fails on malformed / non-component
        // wasm — reflect that as `instantiate-failed`.  We do NOT
        // instantiate here (see the module doc-comment's Deviation
        // section); Phase 3 instantiates when it wires the nested
        // Store.
        //
        // Note: `Component::from_binary` needs `&Engine`; we stash
        // one on `HostCtx.engine` at construction time — a small
        // Arc-inside `Engine` clone.  See `host.rs::HostCtx::new`.
        let component = match Component::from_binary(&self.engine, &bytes) {
            Ok(c) => c,
            Err(_e) => {
                return Ok(Err(loader_iface::LoaderError::InstantiateFailed));
            }
        };

        // 4. Contract verify.
        //
        // The vendored `webmachine-duck-extensions::verify_contract`
        // introspects the imported `duckdb:extension` package version
        // and rejects mismatched majors or too-high minors.  A
        // mismatch surfaces as `contract-mismatch`; the actionable
        // string payload is dropped at the WIT boundary but the
        // wasmtime-side tracing keeps it.
        //
        // Phase 2 pins host to `(2, 0)` — the same numbers the four
        // scalar extensions in
        // `examples/tools/duckdb-extensions.catalog.json` declare.
        // Phase 5 can promote these to per-cell config if a mixed
        // catalog ever needs to run.
        if let Err(_e) = verify_contract(
            &self.engine,
            &component,
            DUCKDB_EXTENSION_PACKAGE,
            DUCKDB_EXTENSION_MAJOR,
            0,
            &name,
        ) {
            // Drop-on-error: the `component` local goes out of scope
            // here; nothing was inserted into `loaded_extensions`,
            // so there is no handle to tear down.  Matches the
            // design's "drop-on-error tears down the inner instance"
            // for the pre-instantiation stage.
            return Ok(Err(loader_iface::LoaderError::ContractMismatch));
        }

        // 5. Allocate a rep and insert the state.  See the module
        // doc-comment for why we don't use `ResourceTable`.
        let rep = self.next_ext_rep;
        // Bump before insertion so a wrap-around (u32::MAX loads in
        // one cell) collides with an existing entry rather than
        // silently reusing a rep — the check below returns
        // `PolicyDenied` in the collision case.
        self.next_ext_rep = self.next_ext_rep.wrapping_add(1);
        if self.loaded_extensions.contains_key(&rep) {
            return Ok(Err(loader_iface::LoaderError::PolicyDenied));
        }
        let state = LoadedExtensionState {
            name: name.clone(),
            digest: entry.digest.as_str().to_owned(),
            component: Arc::new(component),
        };
        self.loaded_extensions.insert(rep, state);

        // `Resource::<LoadedExtension>::new_own(rep)` constructs a
        // fresh owned handle with the given rep.  wasmtime treats
        // this as "the host owns this resource" and will call our
        // `HostLoadedExtension::drop` when the guest drops it.
        Ok(Ok(Resource::new_own(rep)))
    }

    async fn list_names(&mut self) -> wasmtime::Result<Vec<String>> {
        // Empty when no catalog is wired — matches the WIT doc-
        // comment "returns the empty list when no catalog is wired".
        let names = match &self.extension_catalog {
            Some(cat) => cat.entries.keys().cloned().collect(),
            None => Vec::new(),
        };
        Ok(names)
    }
}

// -----------------------------------------------------------------
// Resource impl for `loaded-extension`.
// -----------------------------------------------------------------

impl loader_iface::HostLoadedExtension for HostCtx {
    async fn name(
        &mut self,
        self_: Resource<LoadedExtension>,
    ) -> wasmtime::Result<String> {
        // A missing rep is a host-side bug (guest cannot fabricate a
        // handle we did not hand it), so surface it as a trap by
        // returning `wasmtime::Error`.  The wasmtime side turns the
        // trap into a wasm-side unrecoverable error, which is the
        // right behavior for a shape mismatch on a resource handle.
        match self.loaded_extensions.get(&self_.rep()) {
            Some(state) => Ok(state.name.clone()),
            None => Err(wasmtime::Error::msg(format!(
                "loaded-extension handle {} not in HostCtx.loaded_extensions",
                self_.rep()
            ))),
        }
    }

    async fn digest(
        &mut self,
        self_: Resource<LoadedExtension>,
    ) -> wasmtime::Result<String> {
        match self.loaded_extensions.get(&self_.rep()) {
            Some(state) => Ok(state.digest.clone()),
            None => Err(wasmtime::Error::msg(format!(
                "loaded-extension handle {} not in HostCtx.loaded_extensions",
                self_.rep()
            ))),
        }
    }

    async fn dispatch(
        &mut self,
        self_: Resource<LoadedExtension>,
        _callback_name: String,
        args: Vec<u8>,
    ) -> wasmtime::Result<Result<Vec<u8>, loader_iface::LoaderError>> {
        // See the module doc-comment's Deviation section: Phase 2
        // echoes `args` back so the guest can observe the round
        // trip.  Confirm the handle is live (a lookup that fails is
        // a host bug) then hand `args` back unchanged.
        //
        // Phase 3 will translate `callback_name` through the
        // `register-*` metadata harvested from the stored component
        // and drive the actual callback on a nested Store.
        if !self.loaded_extensions.contains_key(&self_.rep()) {
            return Err(wasmtime::Error::msg(format!(
                "dispatch on unknown loaded-extension handle {}",
                self_.rep()
            )));
        }
        Ok(Ok(args))
    }

    async fn drop(&mut self, self_: Resource<LoadedExtension>) -> wasmtime::Result<()> {
        // Remove the state from the map.  The `Arc<Component>`
        // inside it drops with it, releasing any wasmtime-side
        // memory.  Since Phase 2 does not create a nested Store,
        // there is no separate instance to tear down — see the
        // Deviation section in the module doc-comment.
        //
        // A drop() on a rep that isn't in the map is a wasmtime-side
        // programming error (only load() ever hands out a rep, and
        // wasmtime enforces one-drop-per-handle), so we treat it as
        // a silent no-op rather than a trap: the invariant is
        // documented but not load-bearing on correctness — the
        // dropped rep just isn't allocated to anyone.
        self.loaded_extensions.remove(&self_.rep());
        Ok(())
    }
}
