//! Alias definitions (section id 6 — `docs/milestones/m1-artifacts/research-cm-binary.md`).
//!
//! Aliases introduce a new index in some sort's index space, sourced
//! from a sibling instance's export, a core-instance's export, or an
//! outer scope's index. `Outer` stays *symbolic* — critique #2 in
//! `critique-ir-own-types.md` — because pre-resolving outer aliases
//! against a parse-time scope stack breaks nested-component
//! `Arc<Component>` sharing across multiple parents.

use crate::string_table::StringId;

/// The sort of the item an alias introduces.
///
/// Kept separate from [`crate::imports::SortIdx`] because an alias
/// carries a sort *tag* (which index space to grow) rather than a
/// resolved `(sort, idx)` pair.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum SortTag {
    /// Core `func`.
    CoreFunc,
    /// Core `table`.
    CoreTable,
    /// Core `memory`.
    CoreMem,
    /// Core `global`.
    CoreGlobal,
    /// Core `tag`.
    CoreTag,
    /// Core `type`.
    CoreType,
    /// Core `module`.
    CoreModule,
    /// Core `instance`.
    CoreInstance,
    /// Component-level `func`.
    Func,
    /// Component-level `value` (🪙).
    Value,
    /// Component-level `type`.
    Type,
    /// Component-level `component`.
    Component,
    /// Component-level `instance`.
    Instance,
}

/// The `outeraliassort` subset — restricted set of sorts allowed for
/// an outer alias (core type, core module, type, component).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum OuterSortTag {
    /// Core `type`.
    CoreType,
    /// Core `module`.
    CoreModule,
    /// Component-level `type`.
    Type,
    /// Component-level `component`.
    Component,
}

/// A single alias entry.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum Alias {
    /// `alias export instance name` — project a named export of a
    /// component instance into the enclosing index space of `sort`.
    InstanceExport {
        /// Which sort the projected export must have.
        sort: SortTag,
        /// Instance we are aliasing an export of. Ordinal into the
        /// component-instance index space at the point of use.
        instance: u32,
        /// The export name, interned.
        name: StringId,
    },
    /// `alias core-export core-instance name` — project a named export
    /// of a *core* instance into the enclosing core index space of
    /// `sort`.
    CoreInstanceExport {
        /// Which core sort the projected export must have.
        sort: SortTag,
        /// Ordinal into the core-instance index space at the point of
        /// use.
        instance: u32,
        /// Export name, interned.
        name: StringId,
    },
    /// `alias outer ct idx` — reach up `ct` enclosing scopes and grab
    /// the item at `idx` in that scope's index space of `sort`.
    /// Stays *symbolic*; the runtime resolves against its scope stack
    /// at instantiation time.
    Outer {
        /// Which sort of item is being aliased. Restricted to
        /// [`OuterSortTag`].
        sort: OuterSortTag,
        /// How many enclosing scopes to step out (0 = current).
        count: u32,
        /// Ordinal in the target scope's index space.
        index: u32,
    },
}
