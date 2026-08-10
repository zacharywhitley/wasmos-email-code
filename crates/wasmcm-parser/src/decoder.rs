//! Top-level decode driver.
//!
//! `parse_component_bytes` walks a full `component.wasm` byte slice by
//! chaining `wasmparser::Parser::parse_all` for the parse events and
//! `wasmparser::Validator::payload` for structural validation. Nested
//! components produce `Arc<Component>` children; nested core modules
//! are captured as raw byte windows.
//!
//! Nesting model (mirrors the `parse_all` state machine):
//! * On `Version { encoding: Component }` we push a fresh
//!   [`ComponentBuilder`] onto the stack.
//! * On `Version { encoding: Module }` we are inside a nested core
//!   module — the bytes were already captured at the enclosing
//!   `ModuleSection`; we do not touch `builder_stack`.
//! * On `End` we pop:
//!   * if inside a module (`module_depth > 0`) we decrement the
//!     module counter,
//!   * else we finalise the top builder into a `Component`. If the
//!     stack is non-empty, the finalised `Arc<Component>` is added to
//!     the *new* top's `components` vector; otherwise we've reached
//!     the root and return.

use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_ir::{
    Alias, Component, CoreType, Feature, FeatureSet, ResolvedRef, ScopeAllocator, StringTable,
    TypeDef,
};
use wasmcm_loc::{ComponentPath, Location, SectionCtx, Span};
use wasmparser::{Encoding, Parser, Payload, Validator};

use crate::aliases::translate_alias;
use crate::canon::translate_canon;
use crate::core_modules::{absorb_core_module, absorb_core_type};
use crate::features::wasm_features;
use crate::helpers::{internal_error, u32_index, DeferredStart};
use crate::imports_exports::{absorb_export, absorb_import};
use crate::instances::{translate_component_instance, translate_core_instance};
use crate::types::translate_component_type;
use crate::wp_err::wp_to_parse_error;
use crate::{ParseArtifacts, ParseError, ParseErrorKind, ParseResult};

/// Growing scratch used during a single component's decode. Mirrors
/// [`wasmcm_ir::Component`] field-for-field so we can convert with a
/// straight move at `finish` time.
pub(crate) struct ComponentBuilder {
    pub(crate) resource_scope: u32,
    pub(crate) features_used: FeatureSet,
    pub(crate) types: Vec<TypeDef>,
    pub(crate) imports: Vec<wasmcm_ir::Import>,
    pub(crate) exports: Vec<wasmcm_ir::Export>,
    pub(crate) core_modules: Vec<wasmcm_ir::CoreModule>,
    pub(crate) core_instances: Vec<wasmcm_ir::CoreInstance>,
    pub(crate) components: Vec<Arc<Component>>,
    pub(crate) component_instances: Vec<wasmcm_ir::ComponentInstance>,
    pub(crate) aliases: Vec<Alias>,
    pub(crate) canon: Vec<wasmcm_ir::Canon>,
    /// Section id 3: core-type bodies in wire order. Populated by
    /// `absorb_core_type`; parallel to `core_types_by_idx` for the
    /// `Definition`-origin subset.
    pub(crate) core_types: Vec<CoreType>,
    pub(crate) funcs: Vec<ResolvedRef>,
    pub(crate) values: Vec<ResolvedRef>,
    pub(crate) types_by_idx: Vec<ResolvedRef>,
    pub(crate) components_by_idx: Vec<ResolvedRef>,
    pub(crate) instances_by_idx: Vec<ResolvedRef>,
    pub(crate) core_funcs: Vec<ResolvedRef>,
    pub(crate) core_mems: Vec<ResolvedRef>,
    pub(crate) core_tables: Vec<ResolvedRef>,
    pub(crate) core_globals: Vec<ResolvedRef>,
    pub(crate) core_tags: Vec<ResolvedRef>,
    pub(crate) core_types_by_idx: Vec<ResolvedRef>,
    pub(crate) core_modules_by_idx: Vec<ResolvedRef>,
    pub(crate) core_instances_by_idx: Vec<ResolvedRef>,
    pub(crate) strings: StringTable,
    /// Monotonic slot counter for resource-type declarations in this
    /// component. Used only by the type-section decoder.
    pub(crate) next_resource_slot: u32,
    /// Path from the root component down to (but not including) this
    /// one. Root's builder has an empty path. Retained for
    /// diagnostic-building in a future pass — [`wasmcm_loc::Location`]
    /// carries the same path shape.
    #[allow(dead_code)]
    pub(crate) path: ComponentPath,
    /// Captured `component:start` payloads decoded from this
    /// component's Payload::ComponentStartSection events. Finding #8:
    /// wasmcm-ir has no first-class carrier for these yet, so we hold
    /// them per-component during parse and surface the root's list
    /// through [`ParseArtifacts::deferred_starts`]. Nested-component
    /// starts are currently discarded on finish — see the TODO in
    /// [`DeferredStart`].
    pub(crate) deferred_starts: Vec<DeferredStart>,
}

impl ComponentBuilder {
    fn new(scope: u32, path: ComponentPath) -> Self {
        Self {
            resource_scope: scope,
            features_used: FeatureSet::new(),
            types: Vec::new(),
            imports: Vec::new(),
            exports: Vec::new(),
            core_modules: Vec::new(),
            core_instances: Vec::new(),
            components: Vec::new(),
            component_instances: Vec::new(),
            aliases: Vec::new(),
            canon: Vec::new(),
            core_types: Vec::new(),
            funcs: Vec::new(),
            values: Vec::new(),
            types_by_idx: Vec::new(),
            components_by_idx: Vec::new(),
            instances_by_idx: Vec::new(),
            core_funcs: Vec::new(),
            core_mems: Vec::new(),
            core_tables: Vec::new(),
            core_globals: Vec::new(),
            core_tags: Vec::new(),
            core_types_by_idx: Vec::new(),
            core_modules_by_idx: Vec::new(),
            core_instances_by_idx: Vec::new(),
            strings: StringTable::new(),
            next_resource_slot: 0,
            path,
            deferred_starts: Vec::new(),
        }
    }

    fn finish(self) -> Component {
        Component {
            schema_version: wasmcm_ir::SCHEMA_VERSION,
            resource_scope: self.resource_scope,
            features_used: self.features_used,
            types: self.types,
            imports: self.imports,
            exports: self.exports,
            core_modules: self.core_modules,
            core_instances: self.core_instances,
            components: self.components,
            component_instances: self.component_instances,
            aliases: self.aliases,
            canon: self.canon,
            core_types: self.core_types,
            funcs: self.funcs,
            values: self.values,
            types_by_idx: self.types_by_idx,
            components_by_idx: self.components_by_idx,
            instances_by_idx: self.instances_by_idx,
            core_funcs: self.core_funcs,
            core_mems: self.core_mems,
            core_tables: self.core_tables,
            core_globals: self.core_globals,
            core_tags: self.core_tags,
            core_types_by_idx: self.core_types_by_idx,
            core_modules_by_idx: self.core_modules_by_idx,
            core_instances_by_idx: self.core_instances_by_idx,
            strings: self.strings,
            // ADR-0026 F.6 (2026-08-10): always-present sidecar.
            synthetic_type_store: alloc::sync::Arc::new(spin::Mutex::new(
                alloc::vec::Vec::new(),
            )),
        }
    }
}

/// The wire byte identifiers per
/// `docs/milestones/m1-artifacts/research-cm-binary.md` — kept here
/// (not shared) so a message can attribute a section without asking
/// wasmparser.
#[allow(dead_code)]
mod section_id {
    pub const CUSTOM: u8 = 0;
    pub const CORE_MODULE: u8 = 1;
    pub const CORE_INSTANCE: u8 = 2;
    pub const CORE_TYPE: u8 = 3;
    pub const COMPONENT: u8 = 4;
    pub const COMPONENT_INSTANCE: u8 = 5;
    pub const ALIAS: u8 = 6;
    pub const COMPONENT_TYPE: u8 = 7;
    pub const CANON: u8 = 8;
    pub const START: u8 = 9;
    pub const IMPORT: u8 = 10;
    pub const EXPORT: u8 = 11;
}

/// Entry-point: decode a full component binary.
///
/// One function on purpose: every wire section is dispatched in the
/// same match statement so the section-order invariants live in one
/// place. Splitting per-section would move the shared `builder_stack`
/// and `module_depth` state through nine helper signatures.
#[allow(clippy::too_many_lines)]
pub(crate) fn parse_component_bytes(bytes: &[u8]) -> ParseResult<ParseArtifacts> {
    // Fast preamble check before wasmparser even starts — the error
    // model doc calls out `BadPreamble` as a distinct variant we can
    // point at the exact 8 bytes involved. Any input that's shorter
    // than the 8-byte preamble, OR whose first 8 bytes don't match
    // the Component Model magic + version + layer, folds into
    // `BadPreamble` with the first 8 bytes (zero-padded on short
    // inputs) as `found`.
    let mut preamble = [0u8; 8];
    let take = bytes.len().min(8);
    preamble[..take].copy_from_slice(&bytes[..take]);
    if bytes.len() < 8 || !Parser::is_component(&preamble) {
        // `take` is bounded by 8 above, so the cast to u32 is total.
        let span_end = u32::try_from(take).unwrap_or(8);
        return Err(ParseError {
            kind: ParseErrorKind::BadPreamble { found: preamble },
            loc: Location {
                span: Span::new(0, span_end),
                section: None,
                component_path: ComponentPath::default(),
                source_ref: None,
            },
        });
    }

    let features = wasm_features();
    let mut validator = Validator::new_with_features(features);
    let mut parser = Parser::new(0);
    parser.set_features(features);

    let mut scope_alloc = ScopeAllocator::new();
    let mut builder_stack: Vec<ComponentBuilder> = Vec::new();
    // Path from root down to (but not including) the current top of
    // `builder_stack`. Pushed on ComponentSection, popped on End.
    let mut current_path: ComponentPath = ComponentPath::default();
    // How many core modules are currently open (nested modules inside
    // components / other modules).
    let mut module_depth: u32 = 0;
    // Track index of each pending nested component (for `component_path`
    // building). Simpler than re-deriving it from the stack.
    let mut pending_nested_component_idx: Vec<u32> = Vec::new();

    for item in parser.parse_all(bytes) {
        let payload = item.map_err(|e| {
            wp_to_parse_error(&e,
                current_section_ctx(&builder_stack, module_depth),
                current_path.clone(),
            )
        })?;

        // Run wasmparser's Validator in lockstep. Structural failures
        // (wrong section discriminants, out-of-range indices, etc.)
        // surface here.
        if let Err(e) = validator.payload(&payload) {
            return Err(wp_to_parse_error(&e,
                current_section_ctx(&builder_stack, module_depth),
                current_path.clone(),
            ));
        }

        match payload {
            Payload::Version { encoding, .. } => match encoding {
                Encoding::Component => {
                    // If this is the root, mint scope 0 and start.
                    // If nested, we've already pushed
                    // `pending_nested_component_idx`; extend the path.
                    if let Some(idx) = pending_nested_component_idx.last().copied() {
                        current_path.0.push(idx);
                    }
                    let scope = scope_alloc.mint();
                    builder_stack.push(ComponentBuilder::new(scope, current_path.clone()));
                }
                Encoding::Module => {
                    // Nested core-module preamble — bytes already
                    // captured at ModuleSection. Nothing to do here.
                }
            },

            Payload::End(_) => {
                if module_depth > 0 {
                    module_depth -= 1;
                    continue;
                }
                // Finalise a component.
                let Some(top) = builder_stack.pop() else {
                    // Shouldn't happen if wasmparser is well-behaved;
                    // treat as a structural error.
                    return Err(internal_error(
                        "unexpected End with no open component",
                        &Location {
                            component_path: current_path.clone(),
                            ..Location::default()
                        },
                    ));
                };
                let root_deferred_starts = top.deferred_starts.clone();
                let finished = Arc::new(top.finish());
                if builder_stack.is_empty() {
                    // Root complete.
                    // Reject trailing garbage — parse_all consumes all
                    // bytes for a well-formed component; if not, the
                    // validator's End check already failed and we'd
                    // have bailed above.
                    let component = match Arc::try_unwrap(finished) {
                        Ok(c) => c,
                        Err(arc) => (*arc).clone_shallow(),
                    };
                    return Ok(ParseArtifacts {
                        component,
                        deferred_starts: root_deferred_starts,
                    });
                }
                // Nested — pop the path and index tracker. Finding
                // #11: previously these `Vec::pop()` calls dropped
                // their `Option` on the floor, so a wasmparser event
                // stream that emitted an End without a matching
                // Version { Component } + ComponentSection would
                // silently corrupt every sibling's `current_path`.
                // Enforce the invariant instead.
                if current_path.0.pop().is_none() {
                    return Err(internal_error(
                        "nested End with empty component-path stack",
                        &Location {
                            component_path: current_path.clone(),
                            ..Location::default()
                        },
                    ));
                }
                if pending_nested_component_idx.pop().is_none() {
                    return Err(internal_error(
                        "nested End with no pending nested-component index",
                        &Location {
                            component_path: current_path.clone(),
                            ..Location::default()
                        },
                    ));
                }
                let parent = builder_stack
                    .last_mut()
                    .expect("stack was checked non-empty");
                let idx = u32_index(
                    parent.components.len(),
                    "nested components",
                    &Location {
                        component_path: current_path.clone(),
                        ..Location::default()
                    },
                )?;
                parent.components.push(finished);
                parent
                    .components_by_idx
                    .push(ResolvedRef::new(wasmcm_ir::instances::Origin::Definition(
                        idx,
                    )));
            }

            // -- Section events we absorb into the current builder. --
            Payload::ComponentTypeSection(reader) => {
                let Some(builder) = builder_stack.last_mut() else {
                    continue;
                };
                let section_loc = || section_location(&current_path, section_id::COMPONENT_TYPE);
                for entry in reader {
                    let entry = entry.map_err(|e| {
                        wp_to_parse_error(&e,
                            Some(SectionCtx {
                                id: section_id::COMPONENT_TYPE,
                                entry_index: None,
                            }),
                            current_path.clone(),
                        )
                    })?;
                    let td = translate_component_type(&entry, builder);
                    let ordinal = u32_index(builder.types.len(), "types", &section_loc())?;
                    builder.types.push(td);
                    builder
                        .types_by_idx
                        .push(ResolvedRef::new(wasmcm_ir::instances::Origin::Definition(
                            ordinal,
                        )));
                }
            }
            Payload::ComponentImportSection(reader) => {
                let Some(builder) = builder_stack.last_mut() else {
                    continue;
                };
                let section_loc = || section_location(&current_path, section_id::IMPORT);
                for entry in reader {
                    let entry = entry.map_err(|e| {
                        wp_to_parse_error(&e,
                            Some(SectionCtx {
                                id: section_id::IMPORT,
                                entry_index: None,
                            }),
                            current_path.clone(),
                        )
                    })?;
                    absorb_import(&entry, builder, &section_loc())?;
                }
            }
            Payload::ComponentExportSection(reader) => {
                let Some(builder) = builder_stack.last_mut() else {
                    continue;
                };
                for entry in reader {
                    let entry = entry.map_err(|e| {
                        wp_to_parse_error(&e,
                            Some(SectionCtx {
                                id: section_id::EXPORT,
                                entry_index: None,
                            }),
                            current_path.clone(),
                        )
                    })?;
                    absorb_export(&entry, builder);
                }
            }
            Payload::ComponentCanonicalSection(reader) => {
                let Some(builder) = builder_stack.last_mut() else {
                    continue;
                };
                let section_loc = || section_location(&current_path, section_id::CANON);
                for entry in reader {
                    let entry = entry.map_err(|e| {
                        wp_to_parse_error(&e,
                            Some(SectionCtx {
                                id: section_id::CANON,
                                entry_index: None,
                            }),
                            current_path.clone(),
                        )
                    })?;
                    let canon = translate_canon(&entry, builder, &section_loc())?;
                    builder.canon.push(canon);
                }
            }
            Payload::ComponentAliasSection(reader) => {
                let Some(builder) = builder_stack.last_mut() else {
                    continue;
                };
                let section_loc = || section_location(&current_path, section_id::ALIAS);
                for entry in reader {
                    let entry = entry.map_err(|e| {
                        wp_to_parse_error(&e,
                            Some(SectionCtx {
                                id: section_id::ALIAS,
                                entry_index: None,
                            }),
                            current_path.clone(),
                        )
                    })?;
                    let alias = translate_alias(&entry, builder);
                    let alias_ordinal =
                        u32_index(builder.aliases.len(), "aliases", &section_loc())?;
                    grow_alias_index_space(builder, &alias, alias_ordinal);
                    builder.aliases.push(alias);
                }
            }
            Payload::InstanceSection(reader) => {
                let Some(builder) = builder_stack.last_mut() else {
                    continue;
                };
                let section_loc = || section_location(&current_path, section_id::CORE_INSTANCE);
                for entry in reader {
                    let entry = entry.map_err(|e| {
                        wp_to_parse_error(&e,
                            Some(SectionCtx {
                                id: section_id::CORE_INSTANCE,
                                entry_index: None,
                            }),
                            current_path.clone(),
                        )
                    })?;
                    let ci = translate_core_instance(&entry, builder);
                    let ordinal = u32_index(
                        builder.core_instances.len(),
                        "core instances",
                        &section_loc(),
                    )?;
                    builder.core_instances.push(ci);
                    builder
                        .core_instances_by_idx
                        .push(ResolvedRef::new(wasmcm_ir::instances::Origin::Definition(
                            ordinal,
                        )));
                }
            }
            Payload::ComponentInstanceSection(reader) => {
                let Some(builder) = builder_stack.last_mut() else {
                    continue;
                };
                let section_loc =
                    || section_location(&current_path, section_id::COMPONENT_INSTANCE);
                for entry in reader {
                    let entry = entry.map_err(|e| {
                        wp_to_parse_error(&e,
                            Some(SectionCtx {
                                id: section_id::COMPONENT_INSTANCE,
                                entry_index: None,
                            }),
                            current_path.clone(),
                        )
                    })?;
                    let ci = translate_component_instance(&entry, builder);
                    let ordinal = u32_index(
                        builder.component_instances.len(),
                        "component instances",
                        &section_loc(),
                    )?;
                    builder.component_instances.push(ci);
                    builder
                        .instances_by_idx
                        .push(ResolvedRef::new(wasmcm_ir::instances::Origin::Definition(
                            ordinal,
                        )));
                }
            }
            Payload::CoreTypeSection(reader) => {
                let Some(builder) = builder_stack.last_mut() else {
                    continue;
                };
                let section_loc = || section_location(&current_path, section_id::CORE_TYPE);
                for entry in reader {
                    let entry = entry.map_err(|e| {
                        wp_to_parse_error(&e,
                            Some(SectionCtx {
                                id: section_id::CORE_TYPE,
                                entry_index: None,
                            }),
                            current_path.clone(),
                        )
                    })?;
                    // Finding #6: previously we only grew the ordinal
                    // resolution table and threw the body away, so
                    // `ExternType::CoreModule(CoreTypeIdx(N))` pointed
                    // at an entry that had no reachable definition.
                    // Now we translate the wasmparser body via the same
                    // helper the inline CoreType paths use.
                    let body = crate::types::translate_core_type(&entry);
                    absorb_core_type(builder, body, &section_loc())?;
                }
            }
            Payload::ModuleSection {
                unchecked_range, ..
            } => {
                let Some(builder) = builder_stack.last_mut() else {
                    continue;
                };
                let loc = section_location(&current_path, section_id::CORE_MODULE);
                absorb_core_module(bytes, unchecked_range, builder, &loc)?;
                module_depth += 1;
            }
            Payload::ComponentSection { .. } => {
                // Nothing to absorb here — the child component builder
                // is created on its `Version` event. Just record the
                // child's index in the parent for path tracking.
                if let Some(parent) = builder_stack.last() {
                    let loc = section_location(&current_path, section_id::COMPONENT);
                    let idx =
                        u32_index(parent.components.len(), "nested components", &loc)?;
                    pending_nested_component_idx.push(idx);
                } else {
                    pending_nested_component_idx.push(0);
                }
            }
            Payload::ComponentStartSection { start, .. } => {
                if let Some(builder) = builder_stack.last_mut() {
                    // Finding #8: capture the whole ComponentStartFunction
                    // payload (func idx, args, result count) into a
                    // parser-owned struct so a future IR-shape review
                    // can flip Preview-3 values on without a re-parse.
                    // Nested-component starts stay on the child's
                    // builder and are dropped on finish; the root's list
                    // is surfaced via ParseArtifacts::deferred_starts.
                    builder.deferred_starts.push(DeferredStart {
                        func_index: start.func_index,
                        arguments: start.arguments.clone(),
                        results: start.results,
                    });
                    builder.features_used.mark(Feature::Values);
                }
            }
            Payload::UnknownSection { id, .. } => {
                return Err(ParseError {
                    kind: ParseErrorKind::UnknownSectionId(id),
                    loc: Location {
                        span: Span::default(),
                        section: Some(SectionCtx {
                            id,
                            entry_index: None,
                        }),
                        component_path: current_path.clone(),
                        source_ref: None,
                    },
                });
            }
            // Two categories collapse here:
            //   1. `Payload` is `#[non_exhaustive]`; any variant
            //      wasmparser adds in a future minor release should
            //      parse without incident so a v0.1 build does not fail
            //      hard on a v0.2 corpus.
            //   2. Every core-module inner payload
            //      (`TypeSection`/`FunctionSection`/`CodeSectionEntry`/
            //      etc.) already ran through
            //      `Validator::payload` above and has no IR
            //      side-effect in v0.1 (the runtime hands core-module
            //      bytes to its core engine and re-decodes there).
            //
            // Neither case touches the IR — a truly novel construct
            // needs a deliberate translation choice, not silent
            // inclusion.
            _ => {}
        }
    }

    // Reaching here means the parse-all iterator ended without a root
    // `End` event — treat as truncated.
    Err(ParseError {
        kind: ParseErrorKind::UnexpectedEof {
            needed: 0,
            what: "root component End",
        },
        loc: Location::default(),
    })
}

/// Grow the resolution table for whatever sort an alias projects into.
fn grow_alias_index_space(
    builder: &mut ComponentBuilder,
    alias: &Alias,
    alias_ordinal: u32,
) {
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    let origin = Origin::Alias(alias_ordinal);
    let entry = ResolvedRef::new(origin);
    match alias {
        Alias::InstanceExport { sort, .. } | Alias::CoreInstanceExport { sort, .. } => {
            push_by_sort(builder, *sort, entry);
        }
        Alias::Outer { sort, .. } => match sort {
            wasmcm_ir::OuterSortTag::CoreType => builder.core_types_by_idx.push(entry),
            wasmcm_ir::OuterSortTag::CoreModule => builder.core_modules_by_idx.push(entry),
            wasmcm_ir::OuterSortTag::Type => builder.types_by_idx.push(entry),
            wasmcm_ir::OuterSortTag::Component => builder.components_by_idx.push(entry),
        },
    }
}

fn push_by_sort(builder: &mut ComponentBuilder, sort: wasmcm_ir::SortTag, entry: ResolvedRef) {
    use wasmcm_ir::SortTag;
    match sort {
        SortTag::CoreFunc => builder.core_funcs.push(entry),
        SortTag::CoreTable => builder.core_tables.push(entry),
        SortTag::CoreMem => builder.core_mems.push(entry),
        SortTag::CoreGlobal => builder.core_globals.push(entry),
        SortTag::CoreTag => builder.core_tags.push(entry),
        SortTag::CoreType => builder.core_types_by_idx.push(entry),
        SortTag::CoreModule => builder.core_modules_by_idx.push(entry),
        SortTag::CoreInstance => builder.core_instances_by_idx.push(entry),
        SortTag::Func => builder.funcs.push(entry),
        SortTag::Value => builder.values.push(entry),
        SortTag::Type => builder.types_by_idx.push(entry),
        SortTag::Component => builder.components_by_idx.push(entry),
        SortTag::Instance => builder.instances_by_idx.push(entry),
    }
}

/// Build a coarse [`SectionCtx`] describing "which section a wasmparser
/// error most likely came from" — used only when the error surfaces
/// between our own reader loops, where we don't have a specific
/// section in hand.
fn current_section_ctx(_stack: &[ComponentBuilder], module_depth: u32) -> Option<SectionCtx> {
    if module_depth > 0 {
        // Inside a core module; the exact core section id is lost, use
        // 0 (custom) as a sentinel.
        return Some(SectionCtx {
            id: 0,
            entry_index: None,
        });
    }
    None
}

/// Build a [`Location`] pointing at the current section for a given
/// component path — used to attach the enclosing context to
/// ordinal-overflow / helper-produced errors.
fn section_location(path: &ComponentPath, id: u8) -> Location {
    Location {
        span: Span::default(),
        section: Some(SectionCtx {
            id,
            entry_index: None,
        }),
        component_path: path.clone(),
        source_ref: None,
    }
}

// -- Component doesn't derive Clone; we need a shallow clone for the
// -- Arc::try_unwrap fallback path (a nested component can theoretically
// -- still be shared if the caller cloned it — it can't in the parse
// -- flow, but rustc doesn't know that). Provide a small helper.
trait ShallowClone {
    fn clone_shallow(&self) -> Self;
}
impl ShallowClone for Component {
    fn clone_shallow(&self) -> Self {
        Component {
            schema_version: self.schema_version,
            resource_scope: self.resource_scope,
            features_used: self.features_used,
            types: self.types.clone(),
            imports: self.imports.clone(),
            exports: self.exports.clone(),
            core_modules: self.core_modules.clone(),
            core_instances: self.core_instances.clone(),
            components: self.components.clone(),
            component_instances: self.component_instances.clone(),
            aliases: self.aliases.clone(),
            canon: self.canon.clone(),
            core_types: self.core_types.clone(),
            funcs: self.funcs.clone(),
            values: self.values.clone(),
            types_by_idx: self.types_by_idx.clone(),
            components_by_idx: self.components_by_idx.clone(),
            instances_by_idx: self.instances_by_idx.clone(),
            core_funcs: self.core_funcs.clone(),
            core_mems: self.core_mems.clone(),
            core_tables: self.core_tables.clone(),
            core_globals: self.core_globals.clone(),
            core_tags: self.core_tags.clone(),
            core_types_by_idx: self.core_types_by_idx.clone(),
            core_modules_by_idx: self.core_modules_by_idx.clone(),
            core_instances_by_idx: self.core_instances_by_idx.clone(),
            strings: rebuild_string_table(&self.strings),
            // Shallow-clone shares the sidecar via Arc — cloned
            // Components see the same synthetic entries. Correct
            // because sidecars are Component-scoped, not
            // clone-scoped, and shallow-clone is used for cache
            // round-tripping / diagnostic snapshotting.
            synthetic_type_store: self.synthetic_type_store.clone(),
        }
    }
}

fn rebuild_string_table(src: &StringTable) -> StringTable {
    let mut out = StringTable::new();
    for i in 0..src.len() {
        // A StringTable that grew past u32::MAX entries cannot be
        // fully addressed anyway (StringId wraps a u32); the interned
        // suffix is already unreachable. Stop before we'd overflow.
        let Ok(id) = u32::try_from(i) else { break };
        if let Some(s) = src.get(wasmcm_ir::StringId(id)) {
            out.intern(s);
        }
    }
    out
}
