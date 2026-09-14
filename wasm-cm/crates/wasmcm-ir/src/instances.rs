//! Core-module bodies plus core-instance and component-instance
//! definitions.
//!
//! Core-module bytes are held as `Arc<[u8]>` — sharable, immutable,
//! `Send + Sync`. The IR does not decode into core-wasm structure;
//! that lives one layer up (per `research-wasmparser.md` §7, wasmparser
//! handles it inside the parser crate).

use alloc::boxed::Box;
use alloc::sync::Arc;

use crate::imports::{ExternName, SortIdx};
use crate::index::{ComponentIdx, CoreInstanceIdx, CoreModuleIdx, InstanceIdx};
use crate::string_table::StringId;

/// A single embedded core module. Kept opaque; the runtime hands the
/// bytes to the core engine for compilation.
#[derive(Clone, Debug)]
pub struct CoreModule {
    /// Raw core-module bytes as they appeared in the enclosing
    /// component. `Arc` for cheap sharing across composition sites.
    pub bytes: Arc<[u8]>,
}

/// A single arg passed to a core-instance's `instantiate`.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct CoreInstantiateArg {
    /// Argument name in the target module's two-level import
    /// namespace.
    pub name: StringId,
    /// Which core instance provides this arg.
    pub instance: CoreInstanceIdx,
}

/// A synthesised "inline export" for a core-instance bag-of-exports.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct CoreInlineExport {
    /// Exported name.
    pub name: StringId,
    /// The exported item.
    pub target: SortIdx,
}

/// A core-instance definition (section id 2).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum CoreInstance {
    /// `0x00 moduleidx vec(core:instantiatearg)` — instantiate a core
    /// module.
    Instantiate {
        /// The core module being instantiated.
        module: CoreModuleIdx,
        /// Import-arg list.
        args: Box<[CoreInstantiateArg]>,
    },
    /// `0x01 vec(core:inlineexport)` — bag-of-exports.
    InlineExports(Box<[CoreInlineExport]>),
}

/// A single arg passed to a component-instance's `instantiate`.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ComponentInstantiateArg {
    /// Argument name (the enclosing import name in the target
    /// component). Owned rather than interned because it appears in
    /// diagnostics and semver-attributed form on the wire.
    pub name: ExternName,
    /// The item being passed in.
    pub target: SortIdx,
}

/// A synthesised "inline export" for a component-instance
/// bag-of-exports.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ComponentInlineExport {
    /// Exported name.
    pub name: ExternName,
    /// The exported item.
    pub target: SortIdx,
}

/// A component-instance definition (section id 5).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ComponentInstance {
    /// `0x00 componentidx vec(instantiatearg)` — instantiate a nested
    /// component.
    Instantiate {
        /// The nested component being instantiated.
        component: ComponentIdx,
        /// Import-arg list.
        args: Box<[ComponentInstantiateArg]>,
    },
    /// `0x01 vec(inlineexport)` — bag-of-exports.
    InlineExports(Box<[ComponentInlineExport]>),
}

/// The three "origins" a resolved-index-space entry can have.
///
/// Populated at parse time so downstream code dereferences
/// `FuncIdx(N)` (or any sort's index) via O(1) table lookup rather
/// than by re-scanning the producer vectors. See critique #1 in
/// `docs/milestones/m1-artifacts/critique-ir-own-types.md`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Origin {
    /// Introduced by `Component::imports[i]`.
    Import(u32),
    /// Introduced by `Component::aliases[i]`.
    Alias(u32),
    /// Introduced by `Component::canon[i]` (only valid for func-space
    /// entries produced by `canon lift`).
    Canon(u32),
    /// Introduced by `Component::core_modules[i]` (module-space) /
    /// `Component::core_instances[i]` / `Component::components[i]` /
    /// `Component::component_instances[i]` / `Component::types[i]` —
    /// i.e. a direct definition in this component.
    Definition(u32),
    /// Introduced by `Component::instances[i]` (instance-space).
    Instance(InstanceIdx),
    /// Introduced by `Component::core_instances[i]` (core-instance
    /// space).
    CoreInstance(CoreInstanceIdx),
}

/// A resolved entry in one of the sort-specific index spaces.
///
/// The parser fills these in wire order so `funcs[5]` (etc.) is what
/// `FuncIdx(5)` refers to.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ResolvedRef {
    /// How this entry was introduced.
    pub origin: Origin,
}

impl ResolvedRef {
    /// Construct a `ResolvedRef` from an origin.
    #[must_use]
    pub const fn new(origin: Origin) -> Self {
        Self { origin }
    }
}
