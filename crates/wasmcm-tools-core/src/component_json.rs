//! JSON emission for a parsed Component Model binary.
//!
//! The walker helpers (`emit_instance_body`, `emit_func_sig`,
//! `render_valtype`, `render_defvaltype`, `prim_name`,
//! `extern_name_ref`, `resolve_*`) live in
//! [`crate::ir_helpers`] — shared by the JSON emitter here and the
//! text emitter in [`crate::component_text`]. Behavior is
//! byte-identical to the historical CLI output.
//!
//! Coverage matches the CLI: primitive types, records, variants,
//! enums, flags, tuples, list, option, result, own/borrow. Deferred
//! `defvaltype`s (`stream`, `future`, `map`, `fixed-length list`,
//! `error-context` in valtype position) render as `/* unsupported: */`
//! comments — the caller is expected to consume `features_used` off
//! the IR to flag them.

use wasmcm_ir::{Component, Export, ExternType, Import};

use crate::ir_helpers::{
    emit_func_sig, emit_instance_body, extern_name_ref, imported_instance_functions,
    imported_instance_resources, resolve_func, resolve_instance_body,
};
use crate::{DEFAULT_WORLD_NAME, PLACEHOLDER_PACKAGE};

/// Errors returned by [`inspect_component_json`].
#[derive(thiserror::Error, Debug)]
pub enum InspectError {
    /// Wrapped `wasmcm_parser::parse` failure.
    #[error(transparent)]
    Parse(#[from] wasmcm_parser::ParseError),
}

/// Parse a Component Model binary and emit its declared world as the
/// JSON manifest string.
///
/// `world_name` is threaded into the top-level `"world"` field; pass
/// `None` to use [`DEFAULT_WORLD_NAME`]. The parity test in the guest
/// crate calls with `None`; the native CLI passes the file-basename-
/// derived name.
///
/// # Errors
///
/// Returns [`InspectError::Parse`] if [`wasmcm_parser::parse`] fails.
pub fn inspect_component_json(
    bytes: &[u8],
    world_name: Option<&str>,
) -> Result<String, InspectError> {
    let component = wasmcm_parser::parse(bytes)?;
    let name = world_name.unwrap_or(DEFAULT_WORLD_NAME);
    Ok(emit_json(name, &component))
}

/// Emit the JSON manifest for an already-parsed component. Pure
/// function on the IR so it can be exercised without hitting the
/// parser.
#[must_use]
pub fn emit_json(world_name: &str, c: &Component) -> String {
    let imports: Vec<ExternEntry> = c
        .imports
        .iter()
        .enumerate()
        .map(|(ord, i)| {
            #[allow(clippy::cast_possible_truncation)]
            let ord = ord as u32;
            classify_import(c, ord, i)
        })
        .collect();
    let exports: Vec<ExternEntry> = c.exports.iter().map(|e| classify_export(c, e)).collect();

    let value = serde_json::json!({
        "world": world_name,
        "package": PLACEHOLDER_PACKAGE,
        "imports": imports.iter().map(entry_to_json).collect::<Vec<_>>(),
        "exports": exports.iter().map(entry_to_json).collect::<Vec<_>>(),
    });
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| String::from("{}"))
}

/// Structured description of a single top-level extern (`import` or
/// `export` at world scope).
///
/// FU-1 (2026-08-15): imports of instance-kind additionally carry a
/// `resources` list of `(name, typeIdx)` pairs — one entry per
/// component-scope `TypeIdx` that projects an imported-resource type
/// out of this import's instance body. Consumers of the JSON build
/// a `(iface, resource) → typeIdx` map to drive
/// `wasmcm_set_imported_resource_drop_observer` per-resource
/// observer registration. Export-side entries never carry
/// `resources` — the runtime's observer surface is import-scoped.
///
/// Name-keyed router (2026-08-27, bytecodealliance/wasm-tools#2618):
/// imports of instance-kind ALSO carry a `functions` list of names
/// in the exact wire order the runtime's
/// `resolve_interface_func_slot` uses to derive `funcIdx`. The JS
/// bindings side reads `functions[funcIdx]` at boot to build a
/// name-keyed dispatch table, so a WIT text round-trip that reorders
/// resource/freestanding interleaving does not desync the router.
struct ExternEntry {
    name: String,
    kind: &'static str,
    signature: String,
    /// Empty for non-instance imports and for every export. See the
    /// struct-level doc for the shape.
    resources: Vec<(String, u32)>,
    /// Empty for non-instance imports and for every export. Names
    /// are in wire order (matches runtime `funcIdx`).
    functions: Vec<String>,
}

fn entry_to_json(e: &ExternEntry) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("name".into(), serde_json::Value::String(e.name.clone()));
    obj.insert(
        "kind".into(),
        serde_json::Value::String(String::from(e.kind)),
    );
    obj.insert(
        "signature".into(),
        serde_json::Value::String(e.signature.clone()),
    );
    if !e.resources.is_empty() {
        let resources: Vec<serde_json::Value> = e
            .resources
            .iter()
            .map(|(name, typeidx)| serde_json::json!({ "name": name, "typeIdx": typeidx }))
            .collect();
        obj.insert("resources".into(), serde_json::Value::Array(resources));
    }
    if !e.functions.is_empty() {
        obj.insert(
            "functions".into(),
            serde_json::Value::Array(
                e.functions
                    .iter()
                    .map(|n| serde_json::Value::String(n.clone()))
                    .collect(),
            ),
        );
    }
    serde_json::Value::Object(obj)
}

fn classify_import(c: &Component, import_ord: u32, imp: &Import) -> ExternEntry {
    let name = extern_name_ref(&imp.name);
    match &imp.ty {
        ExternType::Instance(idx) => {
            let signature = match resolve_instance_body(c, *idx) {
                Some(body) => {
                    let mut buf = String::new();
                    buf.push_str("interface {\n");
                    emit_instance_body(&mut buf, c, body, "  ");
                    buf.push('}');
                    buf
                }
                None => String::from("interface {}"),
            };
            let resources = imported_instance_resources(c, import_ord);
            let functions = imported_instance_functions(c, import_ord);
            ExternEntry {
                name,
                kind: "instance",
                signature,
                resources,
                functions,
            }
        }
        ExternType::Func(idx) => {
            let signature = match resolve_func(c, *idx) {
                Some(f) => {
                    let mut sig = String::from("func");
                    emit_func_sig(&mut sig, c, &[], f);
                    sig
                }
                None => String::from("func()"),
            };
            ExternEntry {
                name,
                kind: "func",
                signature,
                resources: Vec::new(),
                functions: Vec::new(),
            }
        }
        ExternType::Type(_) => ExternEntry {
            name,
            kind: "type",
            signature: String::from("type"),
            resources: Vec::new(),
            functions: Vec::new(),
        },
        ExternType::Component(_) => ExternEntry {
            name,
            kind: "component",
            signature: String::from("component"),
            resources: Vec::new(),
            functions: Vec::new(),
        },
        ExternType::CoreModule(_) => ExternEntry {
            name,
            kind: "core-module",
            signature: String::from("core-module"),
            resources: Vec::new(),
            functions: Vec::new(),
        },
        ExternType::Value(_) => ExternEntry {
            name,
            kind: "value",
            signature: String::from("value"),
            resources: Vec::new(),
            functions: Vec::new(),
        },
    }
}

fn classify_export(c: &Component, exp: &Export) -> ExternEntry {
    let name = extern_name_ref(&exp.name);
    match exp.ascribed.as_ref() {
        Some(ExternType::Instance(idx)) => {
            let signature = match resolve_instance_body(c, *idx) {
                Some(body) => {
                    let mut buf = String::new();
                    buf.push_str("interface {\n");
                    emit_instance_body(&mut buf, c, body, "  ");
                    buf.push('}');
                    buf
                }
                None => String::from("interface {}"),
            };
            ExternEntry {
                name,
                kind: "instance",
                signature,
                resources: Vec::new(),
                functions: Vec::new(),
            }
        }
        Some(ExternType::Func(idx)) => {
            let signature = match resolve_func(c, *idx) {
                Some(f) => {
                    let mut sig = String::from("func");
                    emit_func_sig(&mut sig, c, &[], f);
                    sig
                }
                None => String::from("func()"),
            };
            ExternEntry {
                name,
                kind: "func",
                signature,
                resources: Vec::new(),
                functions: Vec::new(),
            }
        }
        Some(ExternType::Type(_)) => ExternEntry {
            name,
            kind: "type",
            signature: String::from("type"),
            resources: Vec::new(),
            functions: Vec::new(),
        },
        Some(ExternType::Component(_)) => ExternEntry {
            name,
            kind: "component",
            signature: String::from("component"),
            resources: Vec::new(),
            functions: Vec::new(),
        },
        Some(ExternType::CoreModule(_)) => ExternEntry {
            name,
            kind: "core-module",
            signature: String::from("core-module"),
            resources: Vec::new(),
            functions: Vec::new(),
        },
        Some(ExternType::Value(_)) => ExternEntry {
            name,
            kind: "value",
            signature: String::from("value"),
            resources: Vec::new(),
            functions: Vec::new(),
        },
        None => ExternEntry {
            name,
            kind: "unknown",
            signature: String::new(),
            resources: Vec::new(),
            functions: Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmcm_ir::{
        Alias, ComponentTypeExtern, CoreValType, DefinedResource, ExternName, ExternType, Import,
        InstanceTypeBody, InstanceTypeDecl, Origin, ResolvedRef, ResourceId, ResourceType, SortTag,
        TypeBound, TypeDef, TypeIdx,
    };

    #[test]
    fn empty_component_json_shape() {
        let c = Component::empty(0);
        let out = emit_json("root", &c);
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        assert_eq!(parsed["world"], "root");
        assert_eq!(parsed["package"], "root:component");
        assert_eq!(parsed["imports"].as_array().unwrap().len(), 0);
        assert_eq!(parsed["exports"].as_array().unwrap().len(), 0);
    }

    /// FU-1 (2026-08-15): imports of resource-carrying interfaces
    /// emit a `resources: [{name, typeIdx}]` array so JS consumers
    /// can drive per-resource observer registration.
    ///
    /// Fixture: an outer component that imports `wasi:io/streams`,
    /// whose instance body declares two abstract resources
    /// (`input-stream`, `output-stream`) and one non-resource type
    /// export. The outer scope projects each resource via an
    /// `alias export instance <name>` alias into its own type-index
    /// space at TypeIdx(2) and TypeIdx(3).
    #[test]
    fn imported_instance_emits_resources_array() {
        let mut c = Component::empty(0);
        let iface_name = c.strings.intern("wasi:io/streams@0.2.9");
        let input_stream = c.strings.intern("input-stream");
        let output_stream = c.strings.intern("output-stream");
        let type_alias = c.strings.intern("stream-name");

        // Inline instance-body decls with the three exports.
        // Layout: local_types[0] = inline resource #1, local_types[1] = inline resource #2,
        // followed by the exports which extend the local space via Type(Eq)/Type(SubResource).
        // We use SubResource shape for simplicity — matches the abstract-imported
        // resource pattern the wasi:io/streams import uses in practice.
        let body = InstanceTypeBody {
            decls: Box::from([
                InstanceTypeDecl::Export {
                    name: input_stream,
                    ty: ComponentTypeExtern::Type(TypeBound::SubResource),
                },
                InstanceTypeDecl::Export {
                    name: output_stream,
                    ty: ComponentTypeExtern::Type(TypeBound::SubResource),
                },
                // A non-resource inline type decl — MUST NOT appear
                // in the emitted resources array.
                InstanceTypeDecl::Type(Box::new(TypeDef::Defined(
                    wasmcm_ir::DefValType::Prim(wasmcm_ir::PrimValType::U32),
                ))),
                InstanceTypeDecl::Export {
                    name: type_alias,
                    ty: ComponentTypeExtern::Type(TypeBound::Eq(TypeIdx(0))),
                },
            ]),
        };
        // TypeDef #0 = the instance body.
        c.types.push(TypeDef::Instance(body));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));

        // Import #0: (import "wasi:io/streams@0.2.9" (instance TypeIdx(0)))
        let _ = iface_name; // interned for potential future use; not read here
        c.imports.push(Import {
            name: ExternName {
                name: Box::from("wasi:io/streams@0.2.9"),
                attrs: Box::from([]),
            },
            ty: ExternType::Instance(TypeIdx(0)),
        });
        c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));

        // Two `alias export instance` entries lift the resources into
        // the outer's type space at TypeIdx(1) and TypeIdx(2).
        c.aliases.push(Alias::InstanceExport {
            sort: SortTag::Type,
            instance: 0,
            name: input_stream,
        });
        c.types_by_idx.push(ResolvedRef::new(Origin::Alias(0)));
        c.aliases.push(Alias::InstanceExport {
            sort: SortTag::Type,
            instance: 0,
            name: output_stream,
        });
        c.types_by_idx.push(ResolvedRef::new(Origin::Alias(1)));

        // And a non-resource alias — projecting the type export —
        // which the emitter MUST skip.
        c.aliases.push(Alias::InstanceExport {
            sort: SortTag::Type,
            instance: 0,
            name: type_alias,
        });
        c.types_by_idx.push(ResolvedRef::new(Origin::Alias(2)));

        // A second-copy alias for input-stream at TypeIdx(4) — dedup
        // check: first typeIdx wins.
        c.aliases.push(Alias::InstanceExport {
            sort: SortTag::Type,
            instance: 0,
            name: input_stream,
        });
        c.types_by_idx.push(ResolvedRef::new(Origin::Alias(3)));

        // A locally-Defined resource (unrelated to the import) —
        // MUST NOT appear as one of the import's resources.
        c.types.push(TypeDef::Resource(ResourceType::Defined(
            DefinedResource {
                id: ResourceId::new(0, 0),
                rep: CoreValType::I32,
                dtor: None,
            },
        )));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(1)));

        let out = emit_json("root", &c);
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");

        let imports = parsed["imports"].as_array().expect("imports array");
        assert_eq!(imports.len(), 1);
        let import = &imports[0];
        assert_eq!(import["name"], "wasi:io/streams@0.2.9");
        assert_eq!(import["kind"], "instance");
        // signature is a rendered WIT interface block — presence, not shape.
        assert!(import["signature"].as_str().is_some());

        let resources = import["resources"]
            .as_array()
            .expect("resources array present");
        assert_eq!(
            resources.len(),
            2,
            "want exactly two resources (dedup by name; non-resource skipped): {resources:?}"
        );
        // Order is walk order on types_by_idx — TypeIdx(1) for
        // input-stream, TypeIdx(2) for output-stream.
        assert_eq!(resources[0]["name"], "input-stream");
        assert_eq!(resources[0]["typeIdx"], 1);
        assert_eq!(resources[1]["name"], "output-stream");
        assert_eq!(resources[1]["typeIdx"], 2);
    }

    /// bytecodealliance/wasm-tools#2618: emit per-import `functions:
    /// [name0, name1, ...]` in wire order — the exact order the
    /// runtime's `resolve_interface_func_slot` uses to derive
    /// `funcIdx`. Fixture models the specific footgun the issue
    /// calls out: an interface with resource declarations
    /// interleaved *between* freestanding functions in the compiled
    /// component's canonical order. WIT text round-trip through
    /// `wasm-tools component wit` prints the freestanding names in
    /// `Interface.functions` IndexMap iteration order (which loses
    /// the interleave), but this walker MUST reflect the compiled
    /// component's actual decl order so the JS-side resolver can
    /// key dispatch off names.
    #[test]
    fn imported_instance_emits_functions_array_in_wire_order() {
        let mut c = Component::empty(0);
        let iface_name = c.strings.intern("poc:demo/ordering@1");
        let method_c = c.strings.intern("method-c");
        let method_a = c.strings.intern("method-a");
        let method_b = c.strings.intern("method-b");
        let some_resource = c.strings.intern("handle");

        // Interleaved fixture: method-c, then a resource type export,
        // then method-a, method-b. Wire order for router `funcIdx`
        // is method-c=0, method-a=1, method-b=2 (Func-typed exports
        // only; type exports are skipped by the walker).
        //
        // Type space (local): we need a Func type to reference from
        // each Export. Reuse a single unit-returning FuncType.
        let unit_func = wasmcm_ir::FuncType {
            params: Box::from([]),
            result: None,
            is_async: false,
        };
        let body = InstanceTypeBody {
            decls: Box::from([
                // Local type 0: a shared func-type body.
                InstanceTypeDecl::Type(Box::new(TypeDef::Func(unit_func.clone()))),
                // funcIdx=0 — method-c (declared first)
                InstanceTypeDecl::Export {
                    name: method_c,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
                // A resource type export sitting in the middle.
                // MUST be skipped by the function walker.
                InstanceTypeDecl::Export {
                    name: some_resource,
                    ty: ComponentTypeExtern::Type(TypeBound::SubResource),
                },
                // funcIdx=1 — method-a (declared after the resource)
                InstanceTypeDecl::Export {
                    name: method_a,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
                // funcIdx=2 — method-b
                InstanceTypeDecl::Export {
                    name: method_b,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
            ]),
        };
        c.types.push(TypeDef::Instance(body));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));

        let _ = iface_name;
        c.imports.push(Import {
            name: ExternName {
                name: Box::from("poc:demo/ordering@1"),
                attrs: Box::from([]),
            },
            ty: ExternType::Instance(TypeIdx(0)),
        });
        c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));

        let out = emit_json("root", &c);
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        let imports = parsed["imports"].as_array().expect("imports array");
        assert_eq!(imports.len(), 1);
        let functions = imports[0]["functions"]
            .as_array()
            .expect("functions array present");
        assert_eq!(
            functions.len(),
            3,
            "want three function exports (resource skipped): {functions:?}"
        );
        // Wire order — matches compiled component's canonical
        // order, NOT alphabetical, NOT WIT-source-file order.
        assert_eq!(functions[0], "method-c");
        assert_eq!(functions[1], "method-a");
        assert_eq!(functions[2], "method-b");
    }

    /// A non-instance import (e.g. a bare func import) MUST NOT
    /// carry a `resources` field — the field is instance-scoped.
    #[test]
    fn non_instance_import_omits_resources_field() {
        let mut c = Component::empty(0);
        let name_key = c.strings.intern("bare-func");
        c.types.push(TypeDef::Func(wasmcm_ir::FuncType {
            params: Box::from([]),
            result: None,
            is_async: false,
        }));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        let _ = name_key; // interned for potential future use; not read here
        c.imports.push(Import {
            name: ExternName {
                name: Box::from("bare-func"),
                attrs: Box::from([]),
            },
            ty: ExternType::Func(TypeIdx(0)),
        });

        let out = emit_json("root", &c);
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        let imports = parsed["imports"].as_array().expect("imports array");
        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0]["kind"], "func");
        assert!(
            imports[0].get("resources").is_none(),
            "func imports MUST NOT carry a `resources` field: {imports:?}"
        );
        assert!(
            imports[0].get("functions").is_none(),
            "func imports MUST NOT carry a `functions` field: {imports:?}"
        );
    }
}
