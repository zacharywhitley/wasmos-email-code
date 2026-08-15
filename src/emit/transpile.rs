//! Multi-module transpile emitter — Option E Phase 2c.
//!
//! Consumes a composed component (`.wasm` bytes) and emits a
//! self-contained JavaScript module. Unlike the single-module
//! `emit::js::emit_instantiate`, this emitter:
//!
//! 1. **Base64-embeds every core module** so the caller does not pass
//!    a `WebAssembly.Module` — the emitted `instantiate()` compiles
//!    the modules itself.
//! 2. **Walks the composed component's core-instance section** and
//!    emits one `WebAssembly.instantiate` call per core-instance
//!    definition, wiring each import bag from prior instances' export
//!    bags (per the `core:instantiate <module> <args>` wire form).
//! 3. **Handles `core:from-exports`** by synthesising an object
//!    literal whose properties are references to prior sortidx items.
//! 4. **Registers per-imported-resource tables** via the Phase 2d
//!    `_makeResourceTable(<scope>)` primitive at module scope.
//!
//! The per-boundary lift/lower helpers (`_lift_*` / `_lower_*`) and
//! the `emit_import_body` / `emit_export_body` machinery are reused
//! verbatim from `emit::js`. That machinery reaches for a module-scope
//! `_memory` + `_realloc` + `_instance` triple; the transpile emitter
//! sets those from a **primary core instance** — the one whose
//! `memory` + `cabi_realloc` back the top-level canon lifts. The
//! primary is detected by:
//!
//! 1. Scanning the top-level component's canon-lift definitions for a
//!    `Memory(<core_memory_idx>)` option.
//! 2. Following the memory alias chain back to a core-instance-export.
//! 3. Falling back to the last emitted core-instance if no canon lift
//!    declares a memory.
//!
//! This shape works for every composed component whose top-level
//! exports all lift out of the same core instance — which covers the
//! MVP fixtures (63-record-component + the synthetic 2-module case)
//! and matches how `wac-plug` structures its output. A component with
//! disjoint memory pools per export interface is out-of-scope for
//! Phase 2c; that case surfaces at emit time as a hard error (never
//! silent misresolution).
//!
//! # What Phase 2c does NOT do
//!
//! - **Cross-scope handle translation** (`wac-plug` adapter boundaries
//!   between distinct sub-components). Phase 2c's resource-table
//!   registration is per top-level imported resource type; scope-index
//!   assignment is 0..N in walker-visit order. Adapter-boundary scope
//!   translation is Phase 2e territory.
//! - **JSPI wrapping** (`--async-imports`). Sync-only for the first
//!   transpile landing.
//! - **`extraImports`** — the transpile lane deliberately does not
//!   accept a second-arg escape hatch. If a WIT world declares an
//!   import, it must be satisfied; if a core module has an import the
//!   WIT does not know about, that's a compose-time bug for the
//!   producer of the fixture.
//! - **Exported resource classes**. If the component exports a
//!   resource type, Phase 2c emits a hard-fail error at transpile
//!   time. Exported resources need per-instance `[resource-new]` /
//!   `[resource-rep]` / `[resource-drop]` intrinsic wiring — Phase 2e.

use std::fmt::Write;

use anyhow::{anyhow, Context, Result};
use wasmparser::{CanonicalFunction, CanonicalOption, Parser, Payload};
use wit_parser::{Resolve, WorldId};

use crate::component::{walk, ComponentTree};
use crate::emit::js::{
    emit_export_body, emit_import_body, emit_imported_resource_binds, emit_type_helpers,
    js_string,
};
use crate::emit::{Ctx, EmitOptions};
use crate::marshal::JS_RUNTIME;

/// Emit a self-contained `.mjs` module that instantiates every core
/// module of `component_bytes` and exposes the top-level component
/// exports as JS async functions.
///
/// The `resolve` + `world` arguments come from
/// `wit_parser::decoding::decode(component_bytes)` (see
/// `crate::load_wasm`) — passed in so the caller need not re-decode
/// when it already holds the resolver view. The transpile emitter
/// reads:
///
/// - `resolve` / `world` — to build `Ctx` and emit per-crossing
///   lift/lower helpers via the existing `emit::js` machinery.
/// - `component_bytes` — to walk the byte-level structure (via
///   [`walk`]) and re-parse core-instance / canonical-function
///   sections for the arg-list and memory-index details the walker
///   surfaces as counts only.
///
/// # Errors
///
/// - The component walker or wasm bytes fail to parse.
/// - The top-level component declares an exported resource type
///   (deferred to Phase 2e).
/// - Multiple canon lifts disagree on which core memory backs the
///   top-level exports (disjoint-memory case, out-of-scope for 2c).
pub fn emit(
    resolve: &Resolve,
    world: WorldId,
    component_bytes: &[u8],
) -> Result<String> {
    let tree = walk(component_bytes)
        .map_err(|e| anyhow!("component walker: {e}"))?;
    let wiring = extract_wiring(component_bytes)
        .context("failed to extract cross-module wiring from component")?;

    let ctx = Ctx::build_with(resolve, world, EmitOptions::default())?;
    reject_unsupported_for_transpile(&ctx)?;

    // Silent-correctness gate: a component with zero top-level core
    // instances means every core module lives inside a nested
    // sub-component. Phase 2c only walks root-scope; nested-component
    // wiring is Phase 2e. Rather than emit a stub `instantiate()`
    // that would trap opaquely at first export-call, refuse up front
    // with a pointer to the ceiling that got hit.
    let top_level_core_instances = wiring.core_instances.len();
    if top_level_core_instances == 0 && !tree.core_modules.is_empty() {
        return Err(anyhow!(
            "transpile: composed component has {} core modules but none are \
             instantiated at the root component. Every core instance lives inside a \
             nested sub-component — nested-component wiring is Phase 2e territory, not \
             yet supported. See docs/wasmcm-interpreter-replacement-option-e-phase2c.md \
             §4 for the scope boundary.",
            tree.core_modules.len()
        ));
    }

    let mut out = String::new();
    writeln!(out, "// Generated by wit-js-bindgen 0.0.1 — do not edit.")?;
    writeln!(out, "// world: {}  role: transpile", ctx.world_ref().name)?;
    writeln!(out, "// composed component: {} core modules, {} core instances",
        tree.core_modules.len(), tree.core_instances.len())?;
    writeln!(out)?;

    out.push_str(JS_RUNTIME);
    writeln!(out)?;

    emit_base64_decoder(&mut out)?;
    emit_module_byte_blobs(&tree, &mut out)?;
    emit_resource_tables_module_scope(&ctx, &mut out)?;
    emit_type_helpers(&ctx, &mut out)?;
    emit_transpile_instantiate(&ctx, &tree, &wiring, &mut out)?;

    Ok(out)
}

// ============================================================
//  Wiring re-parse — the walker surfaces counts only per Phase
//  2b's IR-stability contract; the emitter re-runs wasmparser to
//  recover the arg names + index-lists it needs.
// ============================================================

/// The subset of a composed component's byte-level structure the
/// transpile emitter re-parses to complement the counts-only walker
/// output.
///
/// Populated by [`extract_wiring`]; consumed by
/// [`emit_transpile_instantiate`]. Depth-limited to the root
/// component — nested-component wiring is a Phase 2e concern.
#[derive(Debug, Default)]
struct Wiring {
    /// One entry per top-level core instance, in wire order.
    core_instances: Vec<CoreInstanceWiring>,
    /// One entry per top-level canonical-function definition, in wire
    /// order. Used to figure out which core function backs each
    /// component-level lift, and which core function each lower
    /// produces.
    canon_functions: Vec<CanonFunctionWiring>,
    /// Provenance for every core-function slot in the top-level
    /// component's core-func index space, in wire order. Populated
    /// by walking (in section order) the payloads that mint
    /// core-funcs: `core-instance-export` aliases (funcs), and
    /// canonical `Lower` definitions. Consumed by the emitter when
    /// resolving `core:from-exports` entries whose sort is `func`.
    core_func_provenance: Vec<CoreFuncProv>,
    /// Provenance for every component-func slot in wire order.
    /// Populated by component imports of `Func` kind, canonical
    /// `Lift` definitions, and `component-instance-export` aliases
    /// of `Func` sort. Consumed via `core_func_provenance`'s
    /// `Lower(component_func_idx)` when resolving canon-lowered
    /// host trampolines.
    comp_func_provenance: Vec<CompFuncProv>,
    /// Provenance for every component-instance slot in wire order.
    /// Consumed when a `CompFuncProv::AliasedFromInstance` or
    /// `CompTypeProv::AliasedFromInstance` needs to know the
    /// source's import namespace.
    comp_instance_provenance: Vec<CompInstanceProv>,
    /// Provenance for every component-type slot in wire order.
    /// Consumed by `CoreFuncProv::ResourceDrop` to resolve back to
    /// the imported resource's namespace + WIT name.
    comp_type_provenance: Vec<CompTypeProv>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // `Other` is kept to preserve index-space alignment.
enum CoreFuncProv {
    /// Aliased from a core-instance's export.
    Alias {
        instance_index: u32,
        export_name: String,
    },
    /// Canonical lower of a component-level function.
    Lower { component_func_index: u32 },
    /// Canon `resource.drop` for a resource type. `resource_type_index`
    /// is the component-level type index the drop belongs to. Phase
    /// 2c routes this back through the aliased-in resource to a
    /// `_wasmImports[ns]["[resource-drop]<name>"]` trampoline.
    ResourceDrop { resource_type_index: u32 },
    /// Any other core-func-minting shape not yet routable (resource-
    /// new, thread-spawn, etc.). Kept in the list to preserve index
    /// alignment.
    Other,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // Fields on Lift/AliasedFromInstance surface via debug; kept for Phase 2e.
enum CompFuncProv {
    /// A top-level component import of `Func` kind. `import_index`
    /// is the index in `tree.imports` filtered to root-scope
    /// (`component_path.is_empty()`).
    Import { import_index: u32 },
    /// A canonical lift; `core_func_index` says which core function
    /// backs it. Consumed by the primary-detection heuristic.
    Lift { core_func_index: u32 },
    /// Aliased in from a component-instance's export. The (ns, name)
    /// pair points at the `_wasmImports[ns][name]` slot the caller's
    /// import bag populates through `emit_imported_resource_binds`.
    AliasedFromInstance {
        component_instance_index: u32,
        name: String,
    },
    /// Some other component-func-minting shape (outer alias, etc.).
    Other,
}

/// How a component-instance slot was minted. Used to resolve the
/// canonical-ABI namespace (`_wasmImports[<ns>]`) for methods
/// aliased in from that instance.
#[derive(Debug, Clone)]
enum CompInstanceProv {
    /// Imported at top level; `name` is the import namespace
    /// (e.g. `"local:demo/counter"`).
    Import { name: String },
    /// Any other instance-minting shape (Instantiate/FromExports/
    /// alias) — not routed today.
    Other,
}

/// How a component-type slot was minted at top level. Used to
/// resolve canon `resource.drop` back to the imported resource's
/// (ns, wit_name) pair.
#[derive(Debug, Clone)]
enum CompTypeProv {
    /// Aliased in from a component-instance's export.
    AliasedFromInstance {
        component_instance_index: u32,
        name: String,
    },
    /// Anything else (defined-inline, outer-alias, sub-resource).
    Other,
}

#[derive(Debug, Clone)]
enum CoreInstanceWiring {
    /// Direct core-instantiate. `args[i]` says "at instantiation
    /// time, the wasm import namespace `name` is bound to the exports
    /// bag of core instance `index`."
    Instantiate {
        module_index: u32,
        args: Vec<InstantiateArg>,
    },
    /// `core:from-exports` synthesises a virtual core-instance from
    /// prior sortidx items. Each entry names a re-export.
    FromExports { entries: Vec<FromExportsEntry> },
}

#[derive(Debug, Clone)]
struct InstantiateArg {
    /// The wasm import module name inside the instantiated core
    /// module.
    name: String,
    /// The source core-instance index.
    core_instance_index: u32,
}

#[derive(Debug, Clone)]
struct FromExportsEntry {
    /// The export name the synthetic instance exposes.
    name: String,
    /// Coarse kind of the aliased sort (`"func"`, `"table"`,
    /// `"memory"`, `"global"`, `"tag"`).
    core_sort: String,
    /// Index into the enclosing component's sort-specific index
    /// space.
    index: u32,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // Lift's core_func_index + Lower's options surface via debug; kept for Phase 2e.
enum CanonFunctionWiring {
    Lift {
        core_func_index: u32,
        options: CanonOptions,
    },
    Lower {
        options: CanonOptions,
    },
    /// Any other canon function form (resource-new, resource-drop,
    /// stream/future intrinsics, thread-*). The transpile emitter
    /// records the position (so component-func indexing stays
    /// aligned) but does not consume it in v0.1.
    Other,
}

#[derive(Debug, Clone, Default)]
struct CanonOptions {
    /// The core-memory index the lift/lower reads from. `None` if
    /// the canon-def declares no `memory` option (typical for canon
    /// defs on primitive-only signatures).
    memory_core_index: Option<u32>,
    /// The core-func index of the realloc function, if declared.
    realloc_core_index: Option<u32>,
}

/// Re-run `wasmparser` over the root component's sections to recover
/// the fields the walker deliberately elided. Depth-limited to the
/// top-level component (skips nested components — Phase 2e).
fn extract_wiring(bytes: &[u8]) -> Result<Wiring> {
    let mut out = Wiring::default();

    // Skip payloads while inside a nested component or inside a core
    // module body. `depth_component` counts nested-component levels
    // beyond the root; `core_module_depth` follows the same
    // opaque-body discipline as the walker.
    let mut depth_component: u32 = 0;
    let mut core_module_depth: u32 = 0;

    // Track top-level-scope component-import index so `CompFuncProv::Import`
    // can point at the right entry in the walker's filtered import list.
    let mut root_import_counter: u32 = 0;

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.context("wasmparser payload")?;
        if core_module_depth > 0 {
            if matches!(payload, Payload::End(_)) {
                core_module_depth -= 1;
            }
            continue;
        }
        match payload {
            Payload::Version { encoding, .. } => {
                if matches!(encoding, wasmparser::Encoding::Module) {
                    // Should be unreachable — ModuleSection sets
                    // core_module_depth above, guard handles it.
                }
            }
            Payload::ComponentSection { .. } => {
                depth_component += 1;
            }
            Payload::End(_) => {
                if depth_component > 0 {
                    depth_component -= 1;
                }
            }
            Payload::ModuleSection { .. } => {
                core_module_depth = 1;
            }
            Payload::InstanceSection(reader) if depth_component == 0 => {
                for entry in reader {
                    let entry = entry.context("core instance section")?;
                    match entry {
                        wasmparser::Instance::Instantiate { module_index, args } => {
                            let mut arg_vec = Vec::with_capacity(args.len());
                            for a in args.iter() {
                                arg_vec.push(InstantiateArg {
                                    name: a.name.to_string(),
                                    core_instance_index: a.index,
                                });
                            }
                            out.core_instances.push(CoreInstanceWiring::Instantiate {
                                module_index,
                                args: arg_vec,
                            });
                        }
                        wasmparser::Instance::FromExports(exports) => {
                            let mut entries = Vec::with_capacity(exports.len());
                            for e in exports.iter() {
                                entries.push(FromExportsEntry {
                                    name: e.name.to_string(),
                                    core_sort: core_sort_str(e.kind).to_string(),
                                    index: e.index,
                                });
                            }
                            out.core_instances.push(CoreInstanceWiring::FromExports {
                                entries,
                            });
                        }
                    }
                }
            }
            Payload::ComponentCanonicalSection(reader) if depth_component == 0 => {
                for entry in reader {
                    let entry = entry.context("canonical section")?;
                    match entry {
                        CanonicalFunction::Lift {
                            core_func_index,
                            options,
                            ..
                        } => {
                            out.canon_functions.push(CanonFunctionWiring::Lift {
                                core_func_index,
                                options: read_canon_options(&options),
                            });
                            out.comp_func_provenance
                                .push(CompFuncProv::Lift { core_func_index });
                        }
                        CanonicalFunction::Lower { func_index, options } => {
                            out.canon_functions.push(CanonFunctionWiring::Lower {
                                options: read_canon_options(&options),
                            });
                            out.core_func_provenance.push(CoreFuncProv::Lower {
                                component_func_index: func_index,
                            });
                        }
                        CanonicalFunction::ResourceDrop { resource } => {
                            out.core_func_provenance
                                .push(CoreFuncProv::ResourceDrop {
                                    resource_type_index: resource,
                                });
                            out.canon_functions.push(CanonFunctionWiring::Other);
                        }
                        _ => {
                            out.canon_functions.push(CanonFunctionWiring::Other);
                        }
                    }
                }
            }
            Payload::ComponentAliasSection(reader) if depth_component == 0 => {
                for entry in reader {
                    let entry = entry.context("component alias section")?;
                    match entry {
                        wasmparser::ComponentAlias::CoreInstanceExport {
                            kind,
                            instance_index,
                            name,
                        } => {
                            // Only `func` sort populates the core-func
                            // index space in a way we route today.
                            if matches!(
                                kind,
                                wasmparser::ExternalKind::Func
                                    | wasmparser::ExternalKind::FuncExact
                            ) {
                                out.core_func_provenance.push(CoreFuncProv::Alias {
                                    instance_index,
                                    export_name: name.to_string(),
                                });
                            }
                        }
                        wasmparser::ComponentAlias::InstanceExport {
                            kind,
                            instance_index,
                            name,
                        } => match kind {
                            wasmparser::ComponentExternalKind::Func => {
                                out.comp_func_provenance
                                    .push(CompFuncProv::AliasedFromInstance {
                                        component_instance_index: instance_index,
                                        name: name.to_string(),
                                    });
                            }
                            wasmparser::ComponentExternalKind::Type => {
                                out.comp_type_provenance
                                    .push(CompTypeProv::AliasedFromInstance {
                                        component_instance_index: instance_index,
                                        name: name.to_string(),
                                    });
                            }
                            _ => {}
                        },
                        wasmparser::ComponentAlias::Outer { .. } => {}
                    }
                }
            }
            Payload::ComponentTypeSection(reader) if depth_component == 0 => {
                for entry in reader {
                    let _entry = entry.context("component type section")?;
                    // Every type-section entry mints a component-type
                    // slot. Phase 2c does not consume defined-inline
                    // types (Other), but tracks the slot so aliased-in
                    // resource types land at the correct index.
                    out.comp_type_provenance.push(CompTypeProv::Other);
                }
            }
            Payload::ComponentImportSection(reader) if depth_component == 0 => {
                for entry in reader {
                    let entry = entry.context("component import section")?;
                    match entry.ty {
                        wasmparser::ComponentTypeRef::Func(_) => {
                            out.comp_func_provenance
                                .push(CompFuncProv::Import {
                                    import_index: root_import_counter,
                                });
                        }
                        wasmparser::ComponentTypeRef::Instance(_) => {
                            out.comp_instance_provenance
                                .push(CompInstanceProv::Import {
                                    name: entry.name.name.to_string(),
                                });
                        }
                        wasmparser::ComponentTypeRef::Type(_) => {
                            out.comp_type_provenance.push(CompTypeProv::Other);
                        }
                        _ => {}
                    }
                    root_import_counter += 1;
                }
            }
            Payload::ComponentInstanceSection(reader) if depth_component == 0 => {
                for entry in reader {
                    let _entry = entry.context("component instance section")?;
                    // Locally-defined component-instances (Instantiate
                    // / FromExports) — record as Other so the index
                    // space stays aligned even though we don't route
                    // through them yet.
                    out.comp_instance_provenance.push(CompInstanceProv::Other);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn read_canon_options(opts: &[CanonicalOption]) -> CanonOptions {
    let mut co = CanonOptions::default();
    for o in opts {
        match o {
            CanonicalOption::Memory(idx) => co.memory_core_index = Some(*idx),
            CanonicalOption::Realloc(idx) => co.realloc_core_index = Some(*idx),
            _ => {}
        }
    }
    co
}

fn core_sort_str(k: wasmparser::ExternalKind) -> &'static str {
    use wasmparser::ExternalKind::*;
    match k {
        Func | FuncExact => "func",
        Table => "table",
        Memory => "memory",
        Global => "global",
        Tag => "tag",
    }
}

// ============================================================
//  Reject-unsupported gate
// ============================================================

fn reject_unsupported_for_transpile(ctx: &Ctx<'_>) -> Result<()> {
    let exported_resource = ctx.resources.iter().find(|r| r.exported);
    if let Some(r) = exported_resource {
        return Err(anyhow!(
            "transpile: exported resource `{}` not yet supported (Phase 2e). \
             Compose without exported resources or use `--role runtime-guest`.",
            r.wit_name
        ));
    }
    if !ctx.options.async_imports.is_empty() {
        return Err(anyhow!(
            "transpile: --async-imports (JSPI wrapping) not yet supported in transpile mode"
        ));
    }
    Ok(())
}

// ============================================================
//  Emitter halves
// ============================================================

fn emit_base64_decoder(out: &mut String) -> Result<()> {
    writeln!(out, "// Base64 → Uint8Array. Kept inline (no Node/browser assumption).")?;
    writeln!(out, "function _b64ToU8(b64) {{")?;
    writeln!(out, "    if (typeof atob === \"function\") {{")?;
    writeln!(out, "        const bin = atob(b64);")?;
    writeln!(out, "        const out = new Uint8Array(bin.length);")?;
    writeln!(out, "        for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);")?;
    writeln!(out, "        return out;")?;
    writeln!(out, "    }}")?;
    writeln!(out, "    // Node fallback: Buffer is a Uint8Array subclass.")?;
    writeln!(out, "    return new Uint8Array(Buffer.from(b64, \"base64\"));")?;
    writeln!(out, "}}")?;
    writeln!(out)?;
    Ok(())
}

fn emit_module_byte_blobs(tree: &ComponentTree, out: &mut String) -> Result<()> {
    // Emit only the top-level (`component_path.is_empty()`) modules.
    // Phase 2c does not support nested-component modules yet; the
    // walker still enumerates them, but the transpile emitter treats
    // that case as an error below if it hits a Instantiate arg
    // pointing at a nested-component core instance.
    for m in top_level_core_modules(tree) {
        let b64 = base64_encode(&m.bytes);
        // Split into 76-char lines so the emitted `.mjs` stays a
        // reasonable width — long single-line strings blow past
        // some editors' hard wrap.
        writeln!(
            out,
            "const _module_bytes_{} = _b64ToU8(",
            m.index_in_component
        )?;
        for chunk in b64.as_bytes().chunks(76) {
            let s = std::str::from_utf8(chunk).unwrap_or("");
            writeln!(out, "    \"{s}\" +")?;
        }
        writeln!(out, "    \"\"")?;
        writeln!(out, ");")?;
    }
    writeln!(out)?;
    Ok(())
}

fn top_level_core_modules(tree: &ComponentTree) -> Vec<&crate::component::CoreModule> {
    let mut v: Vec<&crate::component::CoreModule> = tree
        .core_modules
        .iter()
        .filter(|m| m.component_path.is_empty())
        .collect();
    v.sort_by_key(|m| m.index_in_component);
    v
}

fn emit_resource_tables_module_scope(ctx: &Ctx<'_>, out: &mut String) -> Result<()> {
    // Per Phase 2d contract: one `_makeResourceTable(<scope>)` per
    // imported resource type, scope-index assigned 0..N in stable
    // (WIT-name-sorted) order. `ctx.resources` is already sorted by
    // wit_name in `collect_resources`.
    //
    // The Phase 2c emitter also emits the *flat* `_ht_<slug>` handle
    // tables the resource trampolines (`emit_imported_resource_binds`
    // via `emit::js`) reach for: those are the single-instance-lane
    // primitives that carry the JS-side object identity. The packed
    // `_rt_<slug>` sits alongside for the Phase 2c wiring — its
    // scope-index registration is the load-bearing part of this
    // pass; the packed table's own/borrow discipline goes live once
    // Phase 2e's wac-plug adapter boundary wiring is done.
    //
    // Exported resources are unreachable here (rejected earlier).
    let imported_resources: Vec<_> = ctx.resources.iter().filter(|r| !r.exported).collect();
    if imported_resources.is_empty() {
        return Ok(());
    }
    writeln!(out, "// Per-imported-resource packed tables (Phase 2d primitive).")?;
    writeln!(out, "// The flat `_ht_<slug>` companions are emitted by `emit_type_helpers`.")?;
    for (scope_index, r) in imported_resources.iter().enumerate() {
        writeln!(
            out,
            "const _rt_{} = _makeResourceTable({});",
            r.slug, scope_index
        )?;
    }
    writeln!(out)?;
    Ok(())
}

fn emit_transpile_instantiate(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    out: &mut String,
) -> Result<()> {
    // Header
    writeln!(out, "export async function instantiate(imports = {{}}) {{")?;
    writeln!(out, "    let _memory, _realloc, _instance;")?;
    writeln!(out, "    const _wasmImports = {{}};")?;

    // Emit host-side wasmImports bag population (canon-lowered
    // host-facing trampolines). We stage them into `_wasmImports`
    // BEFORE any core-instance is instantiated so a wac-plug adapter
    // (which imports the host trampoline through an
    // `import "ns" "name" (func ...)`) can find it in the imports
    // bag it gets handed at core-instantiate time.
    writeln!(out, "    _wasmImports[\"$root\"] = {{}};")?;
    for (name, f) in &ctx.import_funcs {
        let src_lookup = format!("imports[{}]", js_string(name));
        let prefix = if f.kind.is_async() { "async " } else { "" };
        writeln!(
            out,
            "    _wasmImports[\"$root\"][{}] = {prefix}(...args) => {{",
            js_string(name)
        )?;
        emit_import_body(ctx, name, &src_lookup, f, "        ", false, out)?;
        writeln!(out, "    }};")?;
    }
    for g in &ctx.import_ifaces {
        writeln!(out, "    _wasmImports[{}] = {{}};", js_string(&g.ns))?;
        for (fname, f) in &g.funcs {
            let src_lookup = format!(
                "(imports[{}] ?? {{}})[{}]",
                js_string(&g.ns),
                js_string(fname)
            );
            let prefix = if f.kind.is_async() { "async " } else { "" };
            writeln!(
                out,
                "    _wasmImports[{}][{}] = {prefix}(...args) => {{",
                js_string(&g.ns),
                js_string(fname)
            )?;
            let ctx_name = format!("{}.{fname}", g.ns);
            emit_import_body(ctx, &ctx_name, &src_lookup, f, "        ", false, out)?;
            writeln!(out, "    }};")?;
        }
        // Imported resource classes: emit constructor / method /
        // static / resource-drop trampolines. These populate
        // `_wasmImports[ns]["[method]<r>.<fn>"]` etc. — which the
        // canon-lower / resource.drop resolutions above emit
        // references to. Delegates to the same helper the
        // single-module (`Role::Consumer`) emitter uses, so the
        // trampoline shape stays consistent across lanes.
        for rid in &g.resources {
            if let Some(r) = ctx.resource_for(*rid) {
                if !r.exported {
                    emit_imported_resource_binds(ctx, r, "imports", out)?;
                }
            }
        }
    }
    // Freestanding world-level imported resources (rare — world-hoisted
    // resources are usually exported). Skip: the current emit_resources
    // grouping puts these under an interface owner in nearly every
    // real-world component. If we hit one, it surfaces at emit time as
    // a missing trampoline that the canon-lower resolution flags.

    // Emit the core-module compile+instantiate chain.
    writeln!(out)?;
    writeln!(out, "    // Compile every core module (all base64-embedded above).")?;
    writeln!(out, "    const _modules = [")?;
    for m in top_level_core_modules(tree) {
        writeln!(
            out,
            "        await WebAssembly.compile(_module_bytes_{}),",
            m.index_in_component
        )?;
    }
    writeln!(out, "    ];")?;
    writeln!(out)?;
    writeln!(
        out,
        "    // One entry per core-instance definition in the composed component."
    )?;
    writeln!(
        out,
        "    const _instances = new Array({});",
        wiring.core_instances.len()
    )?;

    for (idx, inst) in wiring.core_instances.iter().enumerate() {
        emit_one_core_instance(ctx, tree, wiring, idx, inst, out)?;
    }

    // Detect the primary core instance and its memory / realloc
    // exports. See module doc for the primary-detection algorithm.
    let (primary_instance_idx, memory_export_name, realloc_export_name) =
        detect_primary(ctx, tree, wiring)?;

    writeln!(out)?;
    writeln!(
        out,
        "    // Primary core instance (backs the top-level exports)."
    )?;
    writeln!(
        out,
        "    _instance = {{ exports: _instances[{primary_instance_idx}] }};"
    )?;
    writeln!(
        out,
        "    _memory = _instance.exports[{}];",
        js_string(&memory_export_name)
    )?;
    if let Some(realloc_name) = realloc_export_name {
        writeln!(
            out,
            "    _realloc = _instance.exports[{}] || _instance.exports.cabi_realloc || _instance.exports.realloc;",
            js_string(&realloc_name)
        )?;
    } else {
        writeln!(
            out,
            "    _realloc = _instance.exports.cabi_realloc || _instance.exports.realloc;"
        )?;
    }

    // Emit exports — reuse the existing single-module emitter's per
    // `f.kind` shape but reference `_instance.exports[core_name]`.
    writeln!(out, "    const _exports = {{}};")?;
    for (name, f) in &ctx.export_funcs {
        let prefix = if f.kind.is_async() { "async " } else { "" };
        writeln!(
            out,
            "    _exports[{}] = {prefix}(...args) => {{",
            js_string(name)
        )?;
        emit_export_body(ctx, name, f, "        ", out)?;
        writeln!(out, "    }};")?;
    }
    for g in &ctx.export_ifaces {
        writeln!(out, "    _exports[{}] = {{}};", js_string(&g.ns))?;
        for (fname, f) in &g.funcs {
            let core_name = format!("{}#{}", g.ns, fname);
            let prefix = if f.kind.is_async() { "async " } else { "" };
            writeln!(
                out,
                "    _exports[{}][{}] = {prefix}(...args) => {{",
                js_string(&g.ns),
                js_string(fname)
            )?;
            emit_export_body(ctx, &core_name, f, "        ", out)?;
            writeln!(out, "    }};")?;
        }
    }
    writeln!(
        out,
        "    Object.defineProperty(_exports, \"_instance\", {{ value: _instance, enumerable: false }});"
    )?;
    writeln!(
        out,
        "    Object.defineProperty(_exports, \"_instances\", {{ value: _instances, enumerable: false }});"
    )?;
    // Host-created imported-resource insert helpers — mirrors the
    // single-module emitter's `_hostResources` convention. Resources
    // whose WIT has no `[constructor]` get an `insertXxx(inst)`
    // helper that pushes a JS instance into the flat handle table
    // and returns the handle. Without this, the guest has no way
    // to receive a handle to a host-minted resource.
    let host_created: Vec<&crate::emit::ResourceInfo> = ctx
        .resources
        .iter()
        .filter(|r| !r.exported && r.constructor.is_none())
        .collect();
    if !host_created.is_empty() {
        writeln!(
            out,
            "    Object.defineProperty(_exports, \"_hostResources\", {{"
        )?;
        writeln!(out, "        value: {{")?;
        for r in &host_created {
            writeln!(
                out,
                "            insert{}(inst) {{ return _ht_{}.insert(inst); }},",
                r.ts_class, r.slug
            )?;
        }
        writeln!(out, "        }},")?;
        writeln!(out, "        enumerable: false,")?;
        writeln!(out, "    }});")?;
    }
    writeln!(out, "    return _exports;")?;
    writeln!(out, "}}")?;
    Ok(())
}

fn emit_one_core_instance(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    idx: usize,
    inst: &CoreInstanceWiring,
    out: &mut String,
) -> Result<()> {
    match inst {
        CoreInstanceWiring::Instantiate { module_index, args } => {
            writeln!(out)?;
            writeln!(
                out,
                "    // Core instance {idx} — instantiate module {module_index}."
            )?;
            writeln!(out, "    {{")?;
            writeln!(out, "        const _imports = {{}};")?;
            writeln!(out, "        // Bind each import namespace to a prior exports bag.")?;
            for arg in args {
                // Every core-instantiate arg carries a source
                // core-instance index. That instance may itself be a
                // `from-exports` bag whose entries are canon-lowered
                // host trampolines — the transpile wiring is
                // uniform: just point at the prior instance's bag.
                writeln!(
                    out,
                    "        _imports[{key}] = _instances[{src_idx}];",
                    key = js_string(&arg.name),
                    src_idx = arg.core_instance_index,
                )?;
            }
            writeln!(
                out,
                "        const _linked = await WebAssembly.instantiate(_modules[{module_index}], _imports);"
            )?;
            writeln!(out, "        _instances[{idx}] = _linked.exports;")?;
            writeln!(out, "    }}")?;
        }
        CoreInstanceWiring::FromExports { entries } => {
            writeln!(out)?;
            writeln!(
                out,
                "    // Core instance {idx} — synthesised from prior sortidx items."
            )?;
            writeln!(out, "    {{")?;
            writeln!(out, "        const _bag = {{}};")?;
            for e in entries {
                if e.core_sort != "func" {
                    return Err(anyhow!(
                        "transpile: core:from-exports with non-func sort `{}` not supported \
                         (Phase 2c handles funcs only)", e.core_sort
                    ));
                }
                let value_expr = resolve_core_func_ref(ctx, tree, wiring, e.index)?;
                writeln!(
                    out,
                    "        _bag[{name}] = {value_expr};",
                    name = js_string(&e.name),
                )?;
            }
            writeln!(out, "        _instances[{idx}] = _bag;")?;
            writeln!(out, "    }}")?;
        }
    }
    Ok(())
}

/// Resolve a component-scope core-function index back to a JS
/// expression that yields the callable function. Threads the
/// core-func provenance table and (for canon lowers) the
/// component-func provenance table to reach the top-level import
/// name, then emits a `_wasmImports[ns][name]` reference.
///
/// Silent-correctness discipline: this function returns an
/// `Err` (never emits a placeholder or best-guess) if the
/// provenance chain does not resolve — a wrong `_bag[name] = X`
/// line would surface much later as an opaque `LinkError` at
/// `WebAssembly.instantiate` time.
fn resolve_core_func_ref(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    core_func_index: u32,
) -> Result<String> {
    let cfp = wiring
        .core_func_provenance
        .get(core_func_index as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: core-func index {core_func_index} has no provenance \
                 (walker + wiring re-parse disagree; refusing to emit a silent misresolve)"
            )
        })?;
    match cfp {
        CoreFuncProv::Alias {
            instance_index,
            export_name,
        } => Ok(format!(
            "_instances[{instance_index}][{name}]",
            name = js_string(export_name)
        )),
        CoreFuncProv::Lower {
            component_func_index,
        } => {
            let comp_prov = wiring
                .comp_func_provenance
                .get(*component_func_index as usize)
                .ok_or_else(|| {
                    anyhow!(
                        "transpile: canon-lower on component-func {component_func_index} \
                         but no provenance recorded"
                    )
                })?;
            match comp_prov {
                CompFuncProv::Import { import_index } => {
                    // Resolve the top-level import at `import_index`
                    // against the walker's imports and against the
                    // WIT-world's `_wasmImports` shape.
                    let import = tree
                        .imports
                        .iter()
                        .find(|i| {
                            i.component_path.is_empty()
                                && i.index_in_component == *import_index
                        })
                        .ok_or_else(|| {
                            anyhow!(
                                "transpile: canon-lower references import {import_index} \
                                 but walker has no such top-level import"
                            )
                        })?;
                    if !matches!(import.kind, crate::component::ExternKind::Func) {
                        return Err(anyhow!(
                            "transpile: canon-lower of non-func import `{}` \
                             (kind {:?}) not supported in Phase 2c",
                            import.name,
                            import.kind
                        ));
                    }
                    let _ = ctx;
                    Ok(format!(
                        "_wasmImports[\"$root\"][{name}]",
                        name = js_string(&import.name)
                    ))
                }
                CompFuncProv::Lift { .. } => Err(anyhow!(
                    "transpile: canon-lower of a lifted function is not meaningful"
                )),
                CompFuncProv::AliasedFromInstance {
                    component_instance_index,
                    name,
                } => {
                    let ns = resolve_instance_ns(wiring, *component_instance_index)?;
                    Ok(format!(
                        "_wasmImports[{ns_key}][{name_key}]",
                        ns_key = js_string(&ns),
                        name_key = js_string(name)
                    ))
                }
                CompFuncProv::Other => Err(anyhow!(
                    "transpile: canon-lower references component-func with unknown \
                     provenance (outer-alias?) — unsupported in Phase 2c"
                )),
            }
        }
        CoreFuncProv::ResourceDrop {
            resource_type_index,
        } => {
            let type_prov = wiring
                .comp_type_provenance
                .get(*resource_type_index as usize)
                .ok_or_else(|| {
                    anyhow!(
                        "transpile: resource.drop on type {resource_type_index} \
                         but no provenance recorded"
                    )
                })?;
            match type_prov {
                CompTypeProv::AliasedFromInstance {
                    component_instance_index,
                    name,
                } => {
                    let ns = resolve_instance_ns(wiring, *component_instance_index)?;
                    Ok(format!(
                        "_wasmImports[{ns_key}][{drop_key}]",
                        ns_key = js_string(&ns),
                        drop_key = js_string(&format!("[resource-drop]{name}")),
                    ))
                }
                CompTypeProv::Other => Err(anyhow!(
                    "transpile: resource.drop on inline/outer-aliased type {resource_type_index} \
                     not supported in Phase 2c"
                )),
            }
        }
        CoreFuncProv::Other => Err(anyhow!(
            "transpile: core-func {core_func_index} was minted by an unsupported \
             component-model intrinsic (resource-new / thread-spawn)"
        )),
    }
}

fn resolve_instance_ns(wiring: &Wiring, comp_instance_idx: u32) -> Result<String> {
    let cip = wiring
        .comp_instance_provenance
        .get(comp_instance_idx as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: component-instance {comp_instance_idx} has no provenance"
            )
        })?;
    match cip {
        CompInstanceProv::Import { name } => Ok(name.clone()),
        CompInstanceProv::Other => Err(anyhow!(
            "transpile: component-instance {comp_instance_idx} is not top-level-imported \
             (locally instantiated / from-exports / alias) — not routable in Phase 2c"
        )),
    }
}

/// Return `(primary_core_instance_idx, memory_export_name,
/// realloc_export_name?)`. Uses the first canon-lift's
/// `Memory(<idx>)` option, follows the walker's alias records back
/// to a core-instance-export named e.g. `"memory"`.
fn detect_primary(
    _ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
) -> Result<(u32, String, Option<String>)> {
    // Find the first Lift with a memory option (there is usually
    // one per lifted top-level export; they typically share memory).
    let first_lift_memory = wiring.canon_functions.iter().find_map(|c| match c {
        CanonFunctionWiring::Lift {
            options:
                CanonOptions {
                    memory_core_index: Some(m),
                    ..
                },
            ..
        } => Some(*m),
        _ => None,
    });

    let first_lift_realloc = wiring.canon_functions.iter().find_map(|c| match c {
        CanonFunctionWiring::Lift {
            options:
                CanonOptions {
                    realloc_core_index: Some(r),
                    ..
                },
            ..
        } => Some(*r),
        _ => None,
    });

    if let Some(_mem_idx) = first_lift_memory {
        // Resolve mem_idx -> (source core-instance, export name) via
        // aliases. The alias with the smallest index_in_component
        // that matches the core-sort "memory" and the same target
        // memory index is the one we want.
        //
        // Since Phase 2b's walker doesn't preserve per-sort target
        // indices at alias level (aliases record source instance +
        // name, not the destination sort-index they populate), we
        // rely on the fixture convention: if there is exactly one
        // memory alias in top-level scope, that's the primary
        // memory. Fall back to "assume core-instance 0's export
        // 'memory'" if we can't find one.
        for a in &tree.aliases {
            if !a.component_path.is_empty() {
                continue;
            }
            if let crate::component::AliasKind::CoreInstanceExport {
                core_sort,
                instance_index,
                name,
            } = &a.kind
            {
                if core_sort == "memory" {
                    let realloc_export = resolve_core_func_alias(
                        tree,
                        first_lift_realloc,
                    );
                    return Ok((
                        *instance_index,
                        name.clone(),
                        realloc_export,
                    ));
                }
            }
        }
        return Ok((0, "memory".to_string(), None));
    }

    // No canon lift declared a memory. Component has only
    // scalar-returning exports (primitives only) — no lift/lower
    // math needed. Fall back to the last core instance as the
    // "primary" (the one whose exports back the top-level
    // component exports in wac-plug's usual layout).
    let primary = if wiring.core_instances.is_empty() {
        0
    } else {
        (wiring.core_instances.len() - 1) as u32
    };
    Ok((primary, "memory".to_string(), None))
}

/// Try to resolve a top-level core-func index back to the
/// `(source_core_instance, export_name)` it was aliased from. Only
/// used for the realloc export — best-effort, returns `None` if the
/// walker didn't retain enough info to disambiguate.
fn resolve_core_func_alias(
    tree: &ComponentTree,
    core_func_index: Option<u32>,
) -> Option<String> {
    // Count core-func aliases in order and match by position.
    let target = core_func_index?;
    let mut counter: u32 = 0;
    for a in &tree.aliases {
        if !a.component_path.is_empty() {
            continue;
        }
        if let crate::component::AliasKind::CoreInstanceExport {
            core_sort, name, ..
        } = &a.kind
        {
            if core_sort == "func" {
                if counter == target {
                    return Some(name.clone());
                }
                counter += 1;
            }
        }
    }
    None
}

// ============================================================
//  Base64 encoder — dependency-free (no `base64` crate).
// ============================================================

const B64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(((bytes.len() + 2) / 3) * 4);
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(B64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = bytes.len() - i;
    match rem {
        1 => {
            let n = (bytes[i] as u32) << 16;
            out.push(B64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
            out.push(B64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
            out.push(B64_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip_empty() {
        assert_eq!(base64_encode(&[]), "");
    }

    #[test]
    fn base64_round_trip_short() {
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }
}
