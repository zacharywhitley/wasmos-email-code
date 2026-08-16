//! Component-model byte walker.
//!
//! Walks a composed `.wasm` component and collects the concrete
//! artefacts the canonical-ABI transpiler (Option E) will later emit
//! for: every core module (with byte range + SHA-like hash), every
//! core / component instance, every alias, and every component-level
//! import / export. Emission itself is intentionally not part of this
//! module — Phase 2b landing is data-collection only. See
//! `docs/wasmcm-interpreter-replacement-option-e-phase2a.md` §6 for
//! the boundary vs Phase 2c.
//!
//! # Reference
//!
//! Modelled on `wasm-cm/crates/wasmcm-decompose/src/lib.rs` L340-429
//! (Parser::new(0).parse_all -> match Payload::…), extended to also
//! consume:
//!
//! - `Payload::InstanceSection` — core-instance records.
//! - `Payload::ComponentInstanceSection` — component-instance records
//!   (Instantiate / FromExports).
//! - `Payload::ComponentAliasSection` — alias projections
//!   (InstanceExport / CoreInstanceExport / Outer).
//! - `Payload::ComponentImportSection` / `ComponentExportSection` —
//!   the top-level component's WIT surface.
//!
//! # Nested-component tracking
//!
//! `component_path` is a stack of child ordinals from the root
//! component. Empty for the root; `[0]` for the first nested
//! component; `[2, 1]` for the second child inside the third nested
//! component; etc. The tracker uses a per-depth "next child ordinal"
//! counter so the first `ComponentSection` at a depth allocates
//! ordinal 0, the second ordinal 1, and so on — this differs from the
//! wasmcm-decompose heuristic (which used the current path length as
//! the ordinal, a diagnostic-only shortcut). We keep it faithful here
//! because the emitter side (Phase 2c) will reference component
//! instances by their real index in the enclosing component's
//! component index space.

use std::error::Error;
use std::fmt;
use std::hash::{Hash, Hasher};

use wasmparser::{
    ComponentAlias, ComponentExternName, ComponentExternalKind, ComponentInstance,
    ComponentOuterAliasKind, ComponentTypeRef, Encoding, Instance as CoreInstanceRaw, Parser,
    Payload, TypeBounds,
};

/// Everything the walker collected from a component's byte tree.
///
/// Vectors are appended in the order the walker encountered each
/// artefact, so the position within a vector is not a wire-level
/// index — refer to [`CoreModule::index_in_component`] etc. for the
/// component-index-space slot.
#[derive(Debug, Clone, Default)]
pub struct ComponentTree {
    /// 64-bit FxHash of the whole input `.wasm` bytes. Not a
    /// cryptographic hash — deliberately cheap and dependency-free
    /// so the walker doesn't drag in `sha2`. `wasmcm-decompose`
    /// keeps a SHA-256 because its outputs feed a runtime-guest
    /// registry that must resist collision-adversaries; here we
    /// only need a stable identifier for diagnostics.
    pub root_hash: u64,
    /// Total byte length of the input — the emitter uses this to
    /// bound its own byte-range assertions.
    pub root_bytes_len: usize,
    /// Every core module, in walk order (depth-first through the
    /// component tree). Each entry carries its enclosing component's
    /// path so the emitter can distinguish `main`/`shim`/`fixup`
    /// triples across sibling sub-components.
    pub core_modules: Vec<CoreModule>,
    /// Every core-instance definition (module-instantiate or
    /// from-exports) across all nesting depths.
    pub core_instances: Vec<CoreInstance>,
    /// Every component-instance definition across all nesting
    /// depths. The 27-module smoke fixture (§2.1 of Phase 2a doc)
    /// has a small handful — these are the outer instantiation
    /// backbone that binds sub-components together.
    pub component_instances: Vec<ComponentInstance_>,
    /// Every alias across all nesting depths. The three variants
    /// (`InstanceExport`, `CoreInstanceExport`, `Outer`) are the
    /// canonical-ABI bridge — the emitter side of Option E resolves
    /// each cross-module wiring point through one of these.
    pub aliases: Vec<Alias>,
    /// Every component-level import across all nesting depths.
    /// Filter by `component_path.is_empty()` to get the top-level
    /// WIT surface the host must satisfy (3 imports on the smoke
    /// fixture).
    pub imports: Vec<Import>,
    /// Every component-level export across all nesting depths.
    /// Filter by `component_path.is_empty()` to get the top-level
    /// WIT surface JS consumers see (2 exports on the smoke fixture).
    pub exports: Vec<Export>,
}

/// One core module extracted from the component tree.
#[derive(Debug, Clone)]
pub struct CoreModule {
    /// 64-bit FxHash of the module's raw bytes (dedup key —
    /// same-shape core modules embedded twice hash to the same
    /// value).
    pub hash: u64,
    /// The module's raw bytes, starting with `\0asm`. `Vec<u8>`
    /// rather than `&[u8]` because the walker owns its output —
    /// the emitter reuses these across multiple emission passes
    /// and wants a lifetime-free type.
    pub bytes: Vec<u8>,
    /// Stack of nested-component child ordinals from the root.
    /// Empty for a module embedded directly in the root component.
    pub component_path: Vec<u32>,
    /// Zero-based slot in the enclosing component's core-module
    /// index space (i.e. the Nth ModuleSection seen within its
    /// parent). Referenced by later `core:instantiate` records.
    pub index_in_component: u32,
    /// Absolute byte range in the ORIGINAL component covering the
    /// module's body (matches `unchecked_range` from
    /// `wasmparser::Payload::ModuleSection`). The full wire
    /// section is `[range.start - 1 - leb(len) .. range.end]`;
    /// callers that need the header can compute it themselves.
    pub bytes_range_start: usize,
    /// Exclusive end of the byte range above.
    pub bytes_range_end: usize,
}

/// A core-instance definition (component-model section id 2).
#[derive(Debug, Clone)]
pub struct CoreInstance {
    /// The enclosing component's nested path (see
    /// [`CoreModule::component_path`]).
    pub component_path: Vec<u32>,
    /// Zero-based slot in the enclosing component's core-instance
    /// index space.
    pub index_in_component: u32,
    /// How the instance is built.
    pub kind: CoreInstanceKind,
}

/// The wire flavour of a core-instance definition.
#[derive(Debug, Clone)]
pub enum CoreInstanceKind {
    /// `core:instantiate <module_index> [<arg>...]` — instantiate
    /// a core module against a named-arg list of prior core
    /// instances.
    Instantiate {
        /// Index into the enclosing component's core-module space.
        module_index: u32,
        /// Number of `(name, instance_index)` arguments. The full
        /// arg list is not retained — Phase 2b only surfaces
        /// counts; the emitter (Phase 2c+) will re-parse if it
        /// needs argument names.
        arg_count: usize,
    },
    /// `core:from-exports [<name = sortidx>...]` — synthesise a
    /// core instance whose exports are individually named prior
    /// items. Used by wac-plug's fixup adapters.
    FromExports {
        /// Number of `(name, sortidx)` export entries.
        export_count: usize,
    },
}

/// A component-instance definition (component-model section id 5).
/// Named with a trailing underscore to avoid colliding with
/// `wasmparser::ComponentInstance`, which we import as the wire
/// enum but don't re-export.
#[derive(Debug, Clone)]
pub struct ComponentInstance_ {
    /// The enclosing component's nested path.
    pub component_path: Vec<u32>,
    /// Zero-based slot in the enclosing component's
    /// component-instance index space.
    pub index_in_component: u32,
    /// How the instance is built.
    pub kind: ComponentInstanceKind,
}

/// The wire flavour of a component-instance definition.
#[derive(Debug, Clone)]
pub enum ComponentInstanceKind {
    /// `instantiate <component_index> [<arg>...]`.
    Instantiate {
        /// Index into the enclosing component's component index
        /// space.
        component_index: u32,
        /// Number of `(name, sort, index)` arguments.
        arg_count: usize,
    },
    /// `from-exports [<name = sortidx>...]`.
    FromExports {
        /// Number of `(name, sortidx)` export entries.
        export_count: usize,
    },
}

/// An alias record (component-model section id 6).
#[derive(Debug, Clone)]
pub struct Alias {
    /// The enclosing component's nested path.
    pub component_path: Vec<u32>,
    /// Zero-based slot in the enclosing component's alias-space
    /// (which is intertwined with the aliased sort's index space —
    /// tracking it here is diagnostic).
    pub index_in_component: u32,
    /// The alias variant + its target.
    pub kind: AliasKind,
}

/// The wire flavour of an alias.
#[derive(Debug, Clone)]
pub enum AliasKind {
    /// Alias a component-instance's export into the current
    /// component's index space.
    InstanceExport {
        /// The aliased sort.
        sort: ExternKind,
        /// The source component instance's index.
        instance_index: u32,
        /// Name of the export inside that instance.
        name: String,
    },
    /// Alias a core-instance's export into the current component's
    /// core index space.
    CoreInstanceExport {
        /// The aliased core sort (as a coarse string so we don't
        /// leak `wasmparser::ExternalKind` — the emitter only
        /// cares whether it's a func / table / memory / global /
        /// tag).
        core_sort: String,
        /// The source core instance's index.
        instance_index: u32,
        /// Name of the export inside that instance.
        name: String,
    },
    /// Alias an item from an outer enclosing component. `count`
    /// counts outward (0 == current component, 1 == parent, …).
    Outer {
        /// The aliased sort (only the four outer-legal kinds).
        outer_sort: OuterAliasSort,
        /// Number of enclosing components to walk outward.
        count: u32,
        /// Index of the aliased item in that outer component.
        index: u32,
    },
}

/// The sort variants an outer-alias may reach for. Mirrors
/// `wasmparser::ComponentOuterAliasKind` verbatim; kept as our own
/// enum so the walker's public IR does not leak the upstream
/// crate's enums into every downstream caller.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum OuterAliasSort {
    /// A core module.
    CoreModule,
    /// A core type.
    CoreType,
    /// A component type.
    Type,
    /// A component.
    Component,
}

/// A component-level import (top-level or nested).
#[derive(Debug, Clone)]
pub struct Import {
    /// The enclosing component's nested path. Empty for a
    /// top-level import (the WIT-world surface the host binds).
    pub component_path: Vec<u32>,
    /// Zero-based slot in the enclosing component's import order.
    pub index_in_component: u32,
    /// The import name (e.g. `browser:webgpu/gpu@0.8.0`).
    pub name: String,
    /// The extern kind (instance / func / type / value / component
    /// / core-module).
    pub kind: ExternKind,
    /// The optional `implements` clause from the extern-name (per
    /// CM `#263`). Present on some canon-names imports; usually
    /// `None`.
    pub implements: Option<String>,
    /// Optional `@<semver>` suffix. Extracted from
    /// `ComponentExternName::version_suffix`; may be `None` for
    /// unversioned imports.
    pub version_suffix: Option<String>,
}

/// A component-level export (top-level or nested).
#[derive(Debug, Clone)]
pub struct Export {
    /// The enclosing component's nested path.
    pub component_path: Vec<u32>,
    /// Zero-based slot in the enclosing component's export order.
    pub index_in_component: u32,
    /// The export name.
    pub name: String,
    /// The extern kind.
    pub kind: ExternKind,
    /// Optional `implements` clause from the extern-name.
    pub implements: Option<String>,
    /// Optional `@<semver>` suffix.
    pub version_suffix: Option<String>,
    /// Index into the enclosing component's index space for the
    /// exported sort.
    pub index: u32,
}

/// Component-level extern kinds. Mirrors
/// `wasmparser::ComponentExternalKind` — kept as our own enum so
/// callers don't need to depend on wasmparser to read the walker
/// output.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum ExternKind {
    /// A core module.
    Module,
    /// A component function.
    Func,
    /// A component-model value (Preview-3 territory).
    Value,
    /// A type (typically a resource — `TypeBounds::SubResource`).
    Type,
    /// A component instance (WIT-interface-shaped).
    Instance,
    /// A whole nested component.
    Component,
}

impl ExternKind {
    /// Machine-friendly discriminant string. Stable across
    /// snapshots.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Module => "module",
            Self::Func => "func",
            Self::Value => "value",
            Self::Type => "type",
            Self::Instance => "instance",
            Self::Component => "component",
        }
    }
}

impl OuterAliasSort {
    /// Machine-friendly discriminant string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CoreModule => "core-module",
            Self::CoreType => "core-type",
            Self::Type => "type",
            Self::Component => "component",
        }
    }
}

/// Errors surfaced by [`walk`].
///
/// Hand-rolled `Display` + `Error` impls rather than a `thiserror`
/// derive to keep the walker's dep footprint at `wasmparser` only —
/// wit-js-bindgen does not otherwise depend on `thiserror` and this
/// crate deliberately stays small.
#[derive(Debug)]
pub enum WalkError {
    /// The bytes are too short to hold a component preamble.
    TooShort {
        /// Actual byte length.
        actual: usize,
    },
    /// The preamble does not identify a component (missing the
    /// component layer byte).
    NotAComponent,
    /// `wasmparser` failed to parse a section.
    Parse(wasmparser::BinaryReaderError),
    /// A `ModuleSection` payload pointed at a byte range outside
    /// the input buffer — only reachable on truncated input that
    /// wasmparser did not otherwise catch.
    RangeOutOfBounds {
        /// Range start.
        start: usize,
        /// Range end.
        end: usize,
        /// Buffer length.
        len: usize,
    },
    /// A `ComponentSection` / `End` mismatch left the walker with
    /// an inconsistent nested-component path stack.
    PathStackUnderflow,
}

impl fmt::Display for WalkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort { actual } => write!(
                f,
                "input is only {actual} bytes; a component preamble is 8 bytes"
            ),
            Self::NotAComponent => f.write_str("preamble does not identify a WebAssembly component"),
            Self::Parse(e) => write!(f, "wasmparser: {e}"),
            Self::RangeOutOfBounds { start, end, len } => write!(
                f,
                "module bytes {start}..{end} extend past buffer length {len}"
            ),
            Self::PathStackUnderflow => {
                f.write_str("nested component path stack underflow at End event")
            }
        }
    }
}

impl Error for WalkError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Parse(e) => Some(e),
            _ => None,
        }
    }
}

impl From<wasmparser::BinaryReaderError> for WalkError {
    fn from(e: wasmparser::BinaryReaderError) -> Self {
        Self::Parse(e)
    }
}

/// Public entry point: walk `bytes` (a composed component `.wasm`)
/// and return the collected [`ComponentTree`].
///
/// # Errors
///
/// Returns [`WalkError::NotAComponent`] on non-component input,
/// [`WalkError::Parse`] on any wasmparser structural error,
/// [`WalkError::RangeOutOfBounds`] if a `ModuleSection` payload
/// exceeds the buffer, and [`WalkError::PathStackUnderflow`] on
/// unbalanced `ComponentSection`/`End` events.
pub fn walk(bytes: &[u8]) -> Result<ComponentTree, WalkError> {
    if bytes.len() < 8 {
        return Err(WalkError::TooShort {
            actual: bytes.len(),
        });
    }
    if !Parser::is_component(&bytes[..8]) {
        return Err(WalkError::NotAComponent);
    }

    // Depth-tracking state. Each `Vec` is indexed by walker depth
    // (root == 0; a nested component inside the root == 1; …).
    // We grow the stacks lazily as `Version { Component }` events
    // fire.
    let mut path: Vec<u32> = Vec::new();
    let mut next_child_ord_at_depth: Vec<u32> = vec![0];
    let mut core_module_counter: Vec<u32> = vec![0];
    let mut core_instance_counter: Vec<u32> = vec![0];
    let mut component_instance_counter: Vec<u32> = vec![0];
    let mut alias_counter: Vec<u32> = vec![0];
    let mut import_counter: Vec<u32> = vec![0];
    let mut export_counter: Vec<u32> = vec![0];
    // Tracks whether we are currently *inside* a core module's
    // structural walk. wasmparser emits `Version { Module }` +
    // section events + `End` for the inner core module bytes too;
    // those events must NOT touch the component-level counters.
    let mut core_module_depth: u32 = 0;

    let mut out = ComponentTree {
        root_bytes_len: bytes.len(),
        root_hash: fx_hash_bytes(bytes),
        ..ComponentTree::default()
    };

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload?;

        // Any event while we are inside a nested core module (from
        // the inner Wasm's Version{Module} through its own End)
        // belongs to that module's own structural walk, which the
        // walker treats as opaque bytes captured via
        // `ModuleSection`. Skip these until the End that closes
        // the core module fires. v1 core modules cannot nest, so
        // one End is always enough to pop us back to
        // component-level parsing.
        if core_module_depth > 0 {
            if matches!(payload, Payload::End(_)) {
                core_module_depth -= 1;
            }
            continue;
        }

        match payload {
            Payload::Version {
                encoding: Encoding::Component,
                ..
            } => {
                // Nothing to do — the enclosing ComponentSection
                // already pushed our depth. For the root, the
                // initial counters are seeded above.
            }
            Payload::Version {
                encoding: Encoding::Module,
                ..
            } => {
                // Should be unreachable — the ModuleSection handler
                // sets `core_module_depth = 1` before the inner
                // Version { Module } fires, so the guard at the top
                // of the loop consumes it first. Ignore defensively.
            }
            Payload::ComponentSection { .. } => {
                // A nested component definition. Allocate its
                // ordinal in *this* component's component index
                // space, then descend.
                let depth = path.len();
                grow(&mut next_child_ord_at_depth, depth + 1, 0);
                let ord = next_child_ord_at_depth[depth];
                next_child_ord_at_depth[depth] = ord.saturating_add(1);
                path.push(ord);

                // Push per-child counters for the newly-entered
                // depth.
                push_counter(&mut next_child_ord_at_depth, path.len());
                push_counter(&mut core_module_counter, path.len());
                push_counter(&mut core_instance_counter, path.len());
                push_counter(&mut component_instance_counter, path.len());
                push_counter(&mut alias_counter, path.len());
                push_counter(&mut import_counter, path.len());
                push_counter(&mut export_counter, path.len());
            }
            Payload::End(_) => {
                if path.is_empty() {
                    // The root component's terminating End. Nothing
                    // to pop.
                    continue;
                }
                path.pop();
                // Trim per-child counters that belonged to the
                // now-exited depth. The root's slot (index 0) is
                // never popped.
                pop_counter(&mut next_child_ord_at_depth, path.len());
                pop_counter(&mut core_module_counter, path.len());
                pop_counter(&mut core_instance_counter, path.len());
                pop_counter(&mut component_instance_counter, path.len());
                pop_counter(&mut alias_counter, path.len());
                pop_counter(&mut import_counter, path.len());
                pop_counter(&mut export_counter, path.len());
            }
            Payload::ModuleSection {
                unchecked_range, ..
            } => {
                let start = unchecked_range.start;
                let end = unchecked_range.end;
                if end > bytes.len() {
                    return Err(WalkError::RangeOutOfBounds {
                        start,
                        end,
                        len: bytes.len(),
                    });
                }
                let mod_bytes = bytes[start..end].to_vec();
                let hash = fx_hash_bytes(&mod_bytes);
                let depth = path.len();
                let idx = allocate_index(&mut core_module_counter, depth);
                out.core_modules.push(CoreModule {
                    hash,
                    bytes: mod_bytes,
                    component_path: path.clone(),
                    index_in_component: idx,
                    bytes_range_start: start,
                    bytes_range_end: end,
                });
                // The next Payload events (Version{Module}, …,
                // End) belong to the inner core-module walk; the
                // top-of-loop guard skips them.
                core_module_depth = 1;
            }
            Payload::InstanceSection(reader) => {
                let depth = path.len();
                for entry in reader {
                    let entry = entry?;
                    let idx = allocate_index(&mut core_instance_counter, depth);
                    let kind = match entry {
                        CoreInstanceRaw::Instantiate { module_index, args } => {
                            CoreInstanceKind::Instantiate {
                                module_index,
                                arg_count: args.len(),
                            }
                        }
                        CoreInstanceRaw::FromExports(exports) => CoreInstanceKind::FromExports {
                            export_count: exports.len(),
                        },
                    };
                    out.core_instances.push(CoreInstance {
                        component_path: path.clone(),
                        index_in_component: idx,
                        kind,
                    });
                }
            }
            Payload::ComponentInstanceSection(reader) => {
                let depth = path.len();
                for entry in reader {
                    let entry = entry?;
                    let idx = allocate_index(&mut component_instance_counter, depth);
                    let kind = match entry {
                        ComponentInstance::Instantiate {
                            component_index,
                            args,
                        } => ComponentInstanceKind::Instantiate {
                            component_index,
                            arg_count: args.len(),
                        },
                        ComponentInstance::FromExports(exports) => {
                            ComponentInstanceKind::FromExports {
                                export_count: exports.len(),
                            }
                        }
                    };
                    out.component_instances.push(ComponentInstance_ {
                        component_path: path.clone(),
                        index_in_component: idx,
                        kind,
                    });
                }
            }
            Payload::ComponentAliasSection(reader) => {
                let depth = path.len();
                for entry in reader {
                    let entry = entry?;
                    let idx = allocate_index(&mut alias_counter, depth);
                    let kind = match entry {
                        ComponentAlias::InstanceExport {
                            kind,
                            instance_index,
                            name,
                        } => AliasKind::InstanceExport {
                            sort: extern_kind_from(kind),
                            instance_index,
                            name: name.to_string(),
                        },
                        ComponentAlias::CoreInstanceExport {
                            kind,
                            instance_index,
                            name,
                        } => AliasKind::CoreInstanceExport {
                            core_sort: core_kind_str(kind).to_string(),
                            instance_index,
                            name: name.to_string(),
                        },
                        ComponentAlias::Outer { kind, count, index } => AliasKind::Outer {
                            outer_sort: outer_alias_sort_from(kind),
                            count,
                            index,
                        },
                    };
                    out.aliases.push(Alias {
                        component_path: path.clone(),
                        index_in_component: idx,
                        kind,
                    });
                }
            }
            Payload::ComponentImportSection(reader) => {
                let depth = path.len();
                for entry in reader {
                    let entry = entry?;
                    let idx = allocate_index(&mut import_counter, depth);
                    let (name, implements, version_suffix) = extern_name_parts(entry.name);
                    let kind = extern_kind_from_typeref(&entry.ty);
                    out.imports.push(Import {
                        component_path: path.clone(),
                        index_in_component: idx,
                        name,
                        kind,
                        implements,
                        version_suffix,
                    });
                }
            }
            Payload::ComponentExportSection(reader) => {
                let depth = path.len();
                for entry in reader {
                    let entry = entry?;
                    let idx = allocate_index(&mut export_counter, depth);
                    let (name, implements, version_suffix) = extern_name_parts(entry.name);
                    out.exports.push(Export {
                        component_path: path.clone(),
                        index_in_component: idx,
                        name,
                        kind: extern_kind_from(entry.kind),
                        implements,
                        version_suffix,
                        index: entry.index,
                    });
                }
            }
            _ => {}
        }
    }

    if !path.is_empty() {
        return Err(WalkError::PathStackUnderflow);
    }

    Ok(out)
}

// ------- helpers --------------------------------------------------

fn grow<T: Copy>(v: &mut Vec<T>, target_len: usize, fill: T) {
    while v.len() < target_len {
        v.push(fill);
    }
}

fn push_counter(v: &mut Vec<u32>, target_len: usize) {
    grow(v, target_len + 1, 0);
}

fn pop_counter(v: &mut Vec<u32>, new_len: usize) {
    while v.len() > new_len + 1 {
        v.pop();
    }
}

/// Read and increment the depth-scoped counter, returning the
/// pre-increment value as the new item's index.
fn allocate_index(counter: &mut Vec<u32>, depth: usize) -> u32 {
    grow(counter, depth + 1, 0);
    let idx = counter[depth];
    counter[depth] = idx.saturating_add(1);
    idx
}

fn extern_kind_from(k: ComponentExternalKind) -> ExternKind {
    match k {
        ComponentExternalKind::Module => ExternKind::Module,
        ComponentExternalKind::Func => ExternKind::Func,
        ComponentExternalKind::Value => ExternKind::Value,
        ComponentExternalKind::Type => ExternKind::Type,
        ComponentExternalKind::Instance => ExternKind::Instance,
        ComponentExternalKind::Component => ExternKind::Component,
    }
}

fn extern_kind_from_typeref(tr: &ComponentTypeRef) -> ExternKind {
    match tr {
        ComponentTypeRef::Module(_) => ExternKind::Module,
        ComponentTypeRef::Func(_) => ExternKind::Func,
        ComponentTypeRef::Value(_) => ExternKind::Value,
        ComponentTypeRef::Type(TypeBounds::Eq(_) | TypeBounds::SubResource) => ExternKind::Type,
        ComponentTypeRef::Instance(_) => ExternKind::Instance,
        ComponentTypeRef::Component(_) => ExternKind::Component,
    }
}

fn outer_alias_sort_from(k: ComponentOuterAliasKind) -> OuterAliasSort {
    match k {
        ComponentOuterAliasKind::CoreModule => OuterAliasSort::CoreModule,
        ComponentOuterAliasKind::CoreType => OuterAliasSort::CoreType,
        ComponentOuterAliasKind::Type => OuterAliasSort::Type,
        ComponentOuterAliasKind::Component => OuterAliasSort::Component,
    }
}

fn core_kind_str(k: wasmparser::ExternalKind) -> &'static str {
    use wasmparser::ExternalKind::*;
    match k {
        Func | FuncExact => "func",
        Table => "table",
        Memory => "memory",
        Global => "global",
        Tag => "tag",
    }
}

/// Break a `ComponentExternName` into (name, implements, version).
/// The `external_id` slot is dropped — Phase 2b doesn't consume it
/// and adding it later is source-compatible.
fn extern_name_parts(n: ComponentExternName<'_>) -> (String, Option<String>, Option<String>) {
    (
        n.name.to_string(),
        n.implements.map(str::to_string),
        n.version_suffix.map(str::to_string),
    )
}

/// Cheap, dependency-free byte hash. Wraps `std::hash::DefaultHasher`
/// (SipHash 1-3) — not collision-resistant, but stable across
/// process runs on a given host and enough for a dedup key /
/// snapshot fingerprint. When Option E's runtime side needs a real
/// content hash it can pull in `sha2` in a later pass; the walker
/// deliberately keeps its dep footprint at `wasmparser` only.
fn fx_hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

impl ComponentTree {
    /// Number of top-level (root component) imports. Handy for the
    /// snapshot test that asserts the WIT surface count.
    #[must_use]
    pub fn top_level_import_count(&self) -> usize {
        self.imports
            .iter()
            .filter(|i| i.component_path.is_empty())
            .count()
    }

    /// Number of top-level (root component) exports.
    #[must_use]
    pub fn top_level_export_count(&self) -> usize {
        self.exports
            .iter()
            .filter(|e| e.component_path.is_empty())
            .count()
    }

    /// Number of distinct core-module byte hashes. Modules that
    /// share a hash typically share bytes — the emitter can
    /// instantiate them once and reuse the `WebAssembly.Module`.
    #[must_use]
    pub fn unique_core_module_count(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        for m in &self.core_modules {
            seen.insert(m.hash);
        }
        seen.len()
    }
}
