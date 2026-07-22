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

use crate::handle::{GlobalHandle, MemoryHandle, TableHandle};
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
    Func(FuncBinding),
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
