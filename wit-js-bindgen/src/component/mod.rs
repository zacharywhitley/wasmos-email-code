//! Byte-level component walker.
//!
//! Sits alongside — not on top of — the WIT resolver in
//! [`crate::load_wit`]. The WIT resolver surfaces the world's typed
//! shape (`Resolve` + `WorldId`); this module opens up the composed
//! `.wasm` byte tree and enumerates the concrete artefacts the
//! canonical-ABI transpiler needs to emit:
//!
//! - every core module (with SHA-like hash + byte range) at every
//!   nesting depth,
//! - every core instance and how it is built (module-instantiate /
//!   from-exports),
//! - every component instance and how it is built,
//! - every alias (with a coarse kind label),
//! - the top-level component's imports and exports.
//!
//! This is a data-collection pass only — the emitter side is
//! intentionally out of scope for the walker landing (Option E
//! Phase 2b). See
//! `docs/wasmcm-interpreter-replacement-option-e-phase2a.md` §6 for
//! the boundary vs Phase 2c (orchestrator + cross-module wiring).

pub mod walker;

pub use walker::{
    detect_reactor_exports, detect_wasi_reactor_start_shim, walk, Alias, AliasKind,
    ComponentInstance_, ComponentInstanceKind, ComponentTree, CoreInstance, CoreInstanceKind,
    CoreModule, Export, ExternKind, Import, OuterAliasSort, ReactorExports, WalkError,
};

use serde_json::{json, Value};

/// Format the walker output as a stable JSON summary — the shape
/// the `wit-js-bindgen inspect` CLI prints and the snapshot tests
/// assert against. Counts + a small sample of the collected items
/// (first 8 imports, exports, core modules, aliases) so a `| jq`
/// consumer can eyeball the top-level structure without drowning in
/// a 107-entry core-instance dump.
///
/// The full inventory is still available programmatically on the
/// [`ComponentTree`] value — the JSON is deliberately truncated.
#[must_use]
pub fn inspect_summary_json(tree: &ComponentTree, pretty: bool) -> String {
    let value = summary_value(tree);
    if pretty {
        serde_json::to_string_pretty(&value).unwrap_or_else(|_| String::from("{}"))
    } else {
        serde_json::to_string(&value).unwrap_or_else(|_| String::from("{}"))
    }
}

fn summary_value(tree: &ComponentTree) -> Value {
    json!({
        "root_bytes_len": tree.root_bytes_len,
        "root_hash": format!("{:016x}", tree.root_hash),
        "counts": {
            "core_modules": tree.core_modules.len(),
            "core_modules_unique_by_hash": tree.unique_core_module_count(),
            "core_instances": tree.core_instances.len(),
            "component_instances": tree.component_instances.len(),
            "aliases": tree.aliases.len(),
            "imports": tree.imports.len(),
            "exports": tree.exports.len(),
            "top_level_imports": tree.top_level_import_count(),
            "top_level_exports": tree.top_level_export_count(),
        },
        "top_level_imports": tree.imports.iter()
            .filter(|i| i.component_path.is_empty())
            .map(|i| json!({
                "index": i.index_in_component,
                "name": i.name,
                "kind": i.kind.as_str(),
                "version_suffix": i.version_suffix,
            }))
            .collect::<Vec<_>>(),
        "top_level_exports": tree.exports.iter()
            .filter(|e| e.component_path.is_empty())
            .map(|e| json!({
                "index": e.index_in_component,
                "name": e.name,
                "kind": e.kind.as_str(),
                "version_suffix": e.version_suffix,
                "target_index": e.index,
            }))
            .collect::<Vec<_>>(),
        "core_modules_sample": tree.core_modules.iter().take(8)
            .map(|m| json!({
                "component_path": m.component_path,
                "index_in_component": m.index_in_component,
                "byte_len": m.bytes_range_end.saturating_sub(m.bytes_range_start),
                "hash": format!("{:016x}", m.hash),
            }))
            .collect::<Vec<_>>(),
        "aliases_sample": tree.aliases.iter().take(8)
            .map(|a| json!({
                "component_path": a.component_path,
                "index_in_component": a.index_in_component,
                "kind": alias_kind_summary(&a.kind),
            }))
            .collect::<Vec<_>>(),
    })
}

fn alias_kind_summary(k: &AliasKind) -> Value {
    match k {
        AliasKind::InstanceExport {
            sort,
            instance_index,
            name,
        } => json!({
            "variant": "instance-export",
            "sort": sort.as_str(),
            "instance_index": instance_index,
            "name": name,
        }),
        AliasKind::CoreInstanceExport {
            core_sort,
            instance_index,
            name,
        } => json!({
            "variant": "core-instance-export",
            "core_sort": core_sort,
            "instance_index": instance_index,
            "name": name,
        }),
        AliasKind::Outer {
            outer_sort,
            count,
            index,
        } => json!({
            "variant": "outer",
            "outer_sort": outer_sort.as_str(),
            "count": count,
            "index": index,
        }),
    }
}
