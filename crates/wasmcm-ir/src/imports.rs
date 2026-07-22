//! Import / export / extern-name / extern-type surface.
//!
//! Externally-facing names carry attribute structure (semver /
//! `implements` / `external-id`) that matters to composition and
//! host-side lookup, so [`ExternName`] keeps owned `Box<str>` rather
//! than interning into the label vocabulary [`crate::StringTable`].

use alloc::boxed::Box;

use crate::index::{
    ComponentIdx, CoreFuncIdx, CoreGlobalIdx, CoreInstanceIdx, CoreMemIdx, CoreModuleIdx,
    CoreTableIdx, CoreTagIdx, CoreTypeIdx, FuncIdx, InstanceIdx, TypeIdx, ValueIdx,
};
use crate::types::{TypeBound, ValueBound};

/// A resolved `sortidx` — the sort tag plus the concrete typed index.
///
/// Every import / export / alias target resolves to one of these; the
/// wire format writes the sort byte separately, we merge them here so
/// callers can never mix, say, a core-func index into a
/// component-func slot.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum SortIdx {
    /// Core `func` at the given [`CoreFuncIdx`].
    CoreFunc(CoreFuncIdx),
    /// Core `table`.
    CoreTable(CoreTableIdx),
    /// Core `memory`.
    CoreMem(CoreMemIdx),
    /// Core `global`.
    CoreGlobal(CoreGlobalIdx),
    /// Core `tag`.
    CoreTag(CoreTagIdx),
    /// Core `type`.
    CoreType(CoreTypeIdx),
    /// Core `module`.
    CoreModule(CoreModuleIdx),
    /// Core `instance`.
    CoreInstance(CoreInstanceIdx),
    /// Component-level `func`.
    Func(FuncIdx),
    /// Component-level `value` (🪙).
    Value(ValueIdx),
    /// Component-level `type`.
    Type(TypeIdx),
    /// Component-level `component`.
    Component(ComponentIdx),
    /// Component-level `instance`.
    Instance(InstanceIdx),
}

/// One attribute on an attributed extern-name (`nameattributes` prefix
/// `0x02` in `research-cm-binary.md` §Import Section).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ExternAttribute {
    /// `implements <interface-name>` (🏷️).
    Implements(Box<str>),
    /// `versionsuffix <semver>` (🔗).
    VersionSuffix(Box<str>),
    /// `external-id <name>` (🏷️).
    ExternalId(Box<str>),
}

/// A component import / export name plus its (possibly empty)
/// attribute list.
///
/// The name itself is a `Box<str>` — see the module docs.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ExternName {
    /// The plain / attributed name text.
    pub name: Box<str>,
    /// Zero or more attributes (`implements`, `versionsuffix`,
    /// `external-id`). Each kind may appear at most once per the wire
    /// grammar; the parser enforces uniqueness.
    pub attrs: Box<[ExternAttribute]>,
}

/// The extern-type of an import or export.
///
/// One of six wire cases (`research-cm-binary.md` §Import Section —
/// `externtype`). The sort of the introduced index is inferred from
/// the discriminant.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ExternType {
    /// `0x00 0x11 core:typeidx` — core module type.
    CoreModule(CoreTypeIdx),
    /// `0x01 typeidx` — component func.
    Func(TypeIdx),
    /// `0x02 valuebound` — value (🪙, deferred).
    Value(ValueBound),
    /// `0x03 typebound` — type bound.
    Type(TypeBound),
    /// `0x04 typeidx` — component.
    Component(TypeIdx),
    /// `0x05 typeidx` — instance.
    Instance(TypeIdx),
}

/// An entry in the component's `import` section.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Import {
    /// Import name (plus attributes).
    pub name: ExternName,
    /// Extern-type of the imported item.
    pub ty: ExternType,
}

/// An entry in the component's `export` section.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Export {
    /// Export name (plus attributes).
    pub name: ExternName,
    /// The item being exported.
    pub target: SortIdx,
    /// Optional ascribed / narrower extern-type. Purely a
    /// validator-visible artifact — the runtime uses `target`. Kept
    /// here (rather than in `ValidationReport`) so `wasmcm inspect
    /// --verbose` can print it without asking the validator.
    pub ascribed: Option<ExternType>,
}
