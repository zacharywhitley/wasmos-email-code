//! Types describing a set of imports at `instantiate` time.
//!
//! Mirrors the WIT `func-binding`, `extern-binding`, and
//! `extern-import` types.
//!
//! Function imports are supplied indirectly: a binding names a
//! numeric `callback_id` that the guest itself assigned. When the
//! module invokes the import, the adapter marshals args into guest
//! memory using the dispatcher frame (see [`crate::dispatcher`]) and
//! calls the registered guest dispatch export. This keeps the host
//! free of per-import native code and puts import bodies inside the
//! same guest that runs the CM logic.

use crate::handle::{FuncHandle, GlobalHandle, MemoryHandle, TableHandle};
use crate::value::{FuncType, ImportKey};

/// A function import whose body will be executed by the guest via
/// the dispatcher callback pattern.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FuncBinding {
    /// Signature the module declared for this import.
    pub ty: FuncType,
    /// Opaque id the guest will receive when the import is invoked.
    /// Ids are assigned by the guest; the host stores them verbatim.
    pub callback_id: u64,
}

/// The four kinds of extern that can satisfy an import.
///
/// Memory / table / global bindings carry a handle borrowed for the
/// duration of instantiation — the adapter is responsible for keeping
/// the referenced object alive until instantiation completes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExternBinding {
    /// Function import supplied via the dispatcher callback pattern.
    ///
    /// The adapter marshals args + results across a host-side round
    /// trip driven by `callback_id`. This is the general-purpose but
    /// slow path — every invocation crosses the host boundary.
    Func(FuncBinding),
    /// Function import satisfied directly by an already-exported core
    /// function of an instance living in the same engine. No host
    /// round trip: the underlying engine wires the target's compiled
    /// entry straight into the callee's import slot.
    ///
    /// Introduced for the Milestone 10 generated-adapter path — the
    /// runtime instantiates a tiny adapter module and needs its `f0`
    /// import to be the exported guest core func the canon-lift wraps.
    /// The routing is inside the engine (wasmtime cross-instance link,
    /// mock table lookup), so per-call cost stays engine-native.
    CoreFunc(FuncHandle),
    /// Memory import backed by an existing memory handle.
    Memory(MemoryHandle),
    /// Table import backed by an existing table handle.
    Table(TableHandle),
    /// Global import backed by an existing global handle.
    Global(GlobalHandle),
}

/// A single import definition passed to `HostEngine::instantiate`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExternImport {
    /// Module / name identifying the import in the target module.
    pub key: ImportKey,
    /// How the import is satisfied.
    pub binding: ExternBinding,
}
