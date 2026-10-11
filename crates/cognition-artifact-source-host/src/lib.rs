//! Native wasmtime satisfier for
//! `cognition:artifact-source@1.0.0` — §32/§33 of
//! `docs/spec/cognition-llm-runtime.md`.
//!
//! Bridges `cognition_llm::LazyArtifact` (Rust trait) into the
//! WIT `artifact-source` resource so guest components (LLM
//! engines, image runners) can consume model artifacts lazily
//! via the WIT shape — the missing piece §32 asked for.
//!
//! # Wiring
//!
//! ```no_run
//! use cognition_artifact_source_host::{
//!     add_artifact_source_to_linker, ArtifactSourceEntry, register_artifact,
//! };
//! use cognition_llm::{FileArtifact, LazyArtifact};
//! use wasmtime::component::{Linker, ResourceTable};
//!
//! struct AppState { table: ResourceTable /* + other fields */ }
//!
//! let mut linker: Linker<AppState> = Linker::new(todo!("engine"));
//! add_artifact_source_to_linker(&mut linker, |s: &mut AppState| &mut s.table)?;
//!
//! // Ahead of guest instantiation, insert a LazyArtifact and get
//! // a Resource handle to hand across the guest boundary:
//! let mut app_state = AppState { table: ResourceTable::new() };
//! let src: Box<dyn LazyArtifact> = Box::new(
//!     FileArtifact::open("/models/qwen2.5.gguf", "sha256:abc")?,
//! );
//! let handle = register_artifact(&mut app_state.table, src)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Layering
//!
//! Impls for the generated `Host` / `HostArtifactSource` traits
//! sit directly on `wasmtime::component::ResourceTable`, matching
//! the sibling `cognition-llama-runtime-host` shape.  Any consumer
//! that owns a `ResourceTable` (or maps its state to one via the
//! getter closure) can wire this bridge in one call.
//!
//! # Concurrency
//!
//! The WIT contract says "concurrent reads on the same resource
//! are host-defined."  This bridge takes the permissive path: no
//! internal locking on `read_range` / `read_all` — each
//! `LazyArtifact` impl decides.  `FileArtifact` opens per call
//! (thread-safe), `MmapArtifact` reads from an immutable
//! mapping (thread-safe), `InMemoryArtifact` slices out of an
//! `Arc<Vec<u8>>` (thread-safe).  A caller shipping a bespoke
//! `LazyArtifact` that isn't `Send + Sync` won't even compile
//! against `Box<dyn LazyArtifact>`.

use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

use cognition_llm::{LazyArtifact, LazyArtifactError};

// `interfaces:` mode generates just the interface's Rust surface
// (types, `Host` + `HostArtifactSource` traits, per-interface
// `add_to_linker` fn) — no world type is emitted.  Consumers keep
// their own world bindgen and use `with:` to substitute this
// crate's `types` module for a re-generated copy.
//
// `imports: { default: trappable }` matches wasmtime 48's
// replacement for the older `trappable_imports: true` short-hand.
// Interface functions return `wasmtime::Result<_>` so a host impl
// can trap.
//
// The `with:` clause substitutes the imported `artifact-source`
// resource with our own carrier so the generated trait methods
// take / return `Resource<ArtifactSourceEntry>` directly.
wasmtime::component::bindgen!({
    path: "../../wit",
    interfaces: "import cognition:artifact-source/types@1.0.0;",
    with: {
        "cognition:artifact-source/types.artifact-source": crate::ArtifactSourceEntry,
    },
    imports: { default: trappable },
});

pub use cognition::artifact_source::types;

/// Backing carrier for one imported
/// `cognition:artifact-source/types.artifact-source` resource.
///
/// The bridge owns the boxed `dyn LazyArtifact` for the
/// resource's lifetime.  Dropping the guest handle removes this
/// entry from the resource table, which drops the boxed source
/// (which drops the underlying mmap / file handle / in-memory
/// vec).
pub struct ArtifactSourceEntry {
    inner: Box<dyn LazyArtifact>,
}

impl ArtifactSourceEntry {
    pub fn new(inner: Box<dyn LazyArtifact>) -> Self {
        Self { inner }
    }
}

impl std::fmt::Debug for ArtifactSourceEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArtifactSourceEntry")
            .field("len", &self.inner.len())
            .field("identity", &self.inner.identity())
            .finish()
    }
}

/// Insert a `LazyArtifact` into a `ResourceTable` and return
/// a WIT `Resource` the caller can hand to a guest.  Fails
/// only if the resource table itself refuses insertion (today
/// only on catastrophic OOM).
pub fn register_artifact(
    table: &mut ResourceTable,
    artifact: Box<dyn LazyArtifact>,
) -> anyhow::Result<Resource<ArtifactSourceEntry>> {
    let entry = ArtifactSourceEntry::new(artifact);
    Ok(table.push(entry)?)
}

// ── generated-trait impls ────────────────────────────────────
//
// The impls sit directly on `ResourceTable` so any consumer that
// owns one (or maps its state to one via the linker getter) is
// covered.  Matches `cognition-llama-runtime-host`'s pattern.

impl types::Host for ResourceTable {}

impl types::HostArtifactSource for ResourceTable {
    fn len(
        &mut self,
        resource: Resource<ArtifactSourceEntry>,
    ) -> wasmtime::Result<u64> {
        let entry: &ArtifactSourceEntry = self.get(&resource)?;
        Ok(entry.inner.len())
    }

    fn read_range(
        &mut self,
        resource: Resource<ArtifactSourceEntry>,
        offset: u64,
        length: u64,
    ) -> wasmtime::Result<Result<Vec<u8>, types::ArtifactSourceError>> {
        let entry: &ArtifactSourceEntry = self.get(&resource)?;
        match entry.inner.read_range(offset, length) {
            Ok(bytes) => Ok(Ok(bytes)),
            Err(e) => Ok(Err(convert_error(&e))),
        }
    }

    fn read_all(
        &mut self,
        resource: Resource<ArtifactSourceEntry>,
    ) -> wasmtime::Result<Result<Vec<u8>, types::ArtifactSourceError>> {
        let entry: &ArtifactSourceEntry = self.get(&resource)?;
        match entry.inner.read_all() {
            Ok(bytes) => Ok(Ok(bytes)),
            Err(e) => Ok(Err(convert_error(&e))),
        }
    }

    fn identity(
        &mut self,
        resource: Resource<ArtifactSourceEntry>,
    ) -> wasmtime::Result<String> {
        let entry: &ArtifactSourceEntry = self.get(&resource)?;
        Ok(entry.inner.identity())
    }

    fn drop(&mut self, resource: Resource<ArtifactSourceEntry>) -> wasmtime::Result<()> {
        let _entry: ArtifactSourceEntry = self.delete(resource)?;
        Ok(())
    }
}

// ── Public linker helper ─────────────────────────────────────

/// Private marker used to plumb `&mut ResourceTable` through
/// `bindgen!`'s [`HasData`] layer.  Not exposed to consumers —
/// they call [`add_artifact_source_to_linker`] which hides it.
struct ArtifactSourceData;

impl HasData for ArtifactSourceData {
    type Data<'a> = &'a mut ResourceTable;
}

/// Register `cognition:artifact-source/types@1.0.0` on `linker`.
/// `getter` returns the [`ResourceTable`] `artifact-source`
/// handles live in; consumers usually hand back a
/// `&mut s.table` field.  Any wasmtime resource type coexists
/// with [`ArtifactSourceEntry`] in the same table, so a
/// consumer that already runs another bridge (llama-runtime,
/// openvino-runtime) can share one table across all bridges.
pub fn add_artifact_source_to_linker<T: 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut ResourceTable,
) -> wasmtime::Result<()> {
    types::add_to_linker::<T, ArtifactSourceData>(linker, getter)
}

// ── helpers ──────────────────────────────────────────────────

fn convert_error(e: &LazyArtifactError) -> types::ArtifactSourceError {
    match e {
        LazyArtifactError::OutOfRange { offset, length, total } => {
            types::ArtifactSourceError::OutOfRange(types::OutOfRangeDetail {
                offset: *offset,
                length: *length,
                total: *total,
            })
        }
        LazyArtifactError::IoError(msg) => {
            types::ArtifactSourceError::IoError(msg.clone())
        }
        LazyArtifactError::DigestMismatch { expected, actual } => {
            types::ArtifactSourceError::DigestMismatch(types::DigestMismatchDetail {
                expected: expected.clone(),
                actual: actual.clone(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_llm::InMemoryArtifact;

    #[test]
    fn register_returns_a_resource_for_lookup() {
        let mut table = ResourceTable::new();
        let src: Box<dyn LazyArtifact> = Box::new(
            InMemoryArtifact::new(vec![0u8, 1, 2, 3, 4], "sha256:abc"),
        );
        let resource = register_artifact(&mut table, src).expect("register");
        let entry: &ArtifactSourceEntry = table.get(&resource).unwrap();
        assert_eq!(entry.inner.len(), 5);
        assert_eq!(entry.inner.identity(), "sha256:abc");
    }

    #[test]
    fn host_len_reports_backing_size() {
        let mut table = ResourceTable::new();
        let src: Box<dyn LazyArtifact> = Box::new(
            InMemoryArtifact::new(vec![0u8; 42], ""),
        );
        let r = register_artifact(&mut table, src).unwrap();
        let len = <ResourceTable as types::HostArtifactSource>::len(&mut table, r).unwrap();
        assert_eq!(len, 42);
    }

    #[test]
    fn host_read_range_returns_expected_slice() {
        let mut table = ResourceTable::new();
        let src: Box<dyn LazyArtifact> = Box::new(
            InMemoryArtifact::new((0u8..100).collect(), ""),
        );
        let r = register_artifact(&mut table, src).unwrap();
        let ret = <ResourceTable as types::HostArtifactSource>::read_range(
            &mut table, r, 10, 5,
        )
        .unwrap();
        match ret {
            Ok(bytes) => assert_eq!(bytes, vec![10, 11, 12, 13, 14]),
            Err(e) => panic!("expected Ok, got {e:?}"),
        }
    }

    #[test]
    fn host_read_range_out_of_bounds_maps_to_wit_error() {
        let mut table = ResourceTable::new();
        let src: Box<dyn LazyArtifact> = Box::new(
            InMemoryArtifact::new(vec![0u8, 1, 2], ""),
        );
        let r = register_artifact(&mut table, src).unwrap();
        let ret = <ResourceTable as types::HostArtifactSource>::read_range(
            &mut table, r, 2, 5,
        )
        .unwrap();
        match ret {
            Err(types::ArtifactSourceError::OutOfRange(d)) => {
                assert_eq!(d.offset, 2);
                assert_eq!(d.length, 5);
                assert_eq!(d.total, 3);
            }
            other => panic!("expected OutOfRange, got {other:?}"),
        }
    }

    #[test]
    fn host_read_all_returns_whole_artifact() {
        let mut table = ResourceTable::new();
        let bytes: Vec<u8> = (0u8..16).collect();
        let src: Box<dyn LazyArtifact> = Box::new(
            InMemoryArtifact::new(bytes.clone(), ""),
        );
        let r = register_artifact(&mut table, src).unwrap();
        let ret = <ResourceTable as types::HostArtifactSource>::read_all(&mut table, r)
            .unwrap();
        match ret {
            Ok(b) => assert_eq!(b, bytes),
            Err(e) => panic!("expected Ok, got {e:?}"),
        }
    }

    #[test]
    fn host_identity_passes_through() {
        let mut table = ResourceTable::new();
        let src: Box<dyn LazyArtifact> =
            Box::new(InMemoryArtifact::new(vec![0], "sha256:xyz"));
        let r = register_artifact(&mut table, src).unwrap();
        let id = <ResourceTable as types::HostArtifactSource>::identity(&mut table, r)
            .unwrap();
        assert_eq!(id, "sha256:xyz");
    }

    #[test]
    fn host_drop_removes_from_table() {
        let mut table = ResourceTable::new();
        let src: Box<dyn LazyArtifact> = Box::new(InMemoryArtifact::new(vec![0], ""));
        let r = register_artifact(&mut table, src).unwrap();
        let rep = r.rep();
        <ResourceTable as types::HostArtifactSource>::drop(
            &mut table,
            Resource::new_own(rep),
        )
        .unwrap();
        let looked_up: Result<&ArtifactSourceEntry, _> =
            table.get(&Resource::<ArtifactSourceEntry>::new_own(rep));
        assert!(looked_up.is_err(), "entry should be gone after drop");
    }

    #[test]
    fn error_conversion_covers_every_variant() {
        // Exhaustive — every LazyArtifactError variant must map
        // cleanly to a WIT ArtifactSourceError variant so a
        // future error-kind widening never silently drops one.
        let oor = LazyArtifactError::OutOfRange { offset: 1, length: 2, total: 3 };
        assert!(matches!(
            convert_error(&oor),
            types::ArtifactSourceError::OutOfRange(_)
        ));
        let io = LazyArtifactError::IoError("net drop".into());
        match convert_error(&io) {
            types::ArtifactSourceError::IoError(m) => assert!(m.contains("net drop")),
            other => panic!("expected IoError, got {other:?}"),
        }
        let dm = LazyArtifactError::DigestMismatch {
            expected: "e".into(),
            actual: "a".into(),
        };
        assert!(matches!(
            convert_error(&dm),
            types::ArtifactSourceError::DigestMismatch(_)
        ));
    }
}
