//! Shared IR-walk helpers used by both the JSON and text emitters
//! (`component_json.rs`, `component_text.rs`) plus the structural
//! subtype check (`subtype.rs`).
//!
//! Historically these lived duplicated between
//! `wasmcm-cli/src/wit.rs` (text emitter) and
//! `wasmcm-tools-core/src/component_json.rs` (JSON emitter). Task 27
//! consolidated the JSON side into tools-core; this module completes
//! the extraction so the text emitter — folded into tools-core in the
//! follow-on task — can share the walker functions rather than
//! duplicate them for a third time.
//!
//! # What lives here
//!
//! * [`resolve_scoped`], [`resolve_type`], [`resolve_instance_body`],
//!   [`resolve_func`] — the IR type-index resolution helpers.
//! * [`emit_instance_body`], [`emit_type_decl`],
//!   [`emit_defined_type_anon`], [`emit_inner_extern`],
//!   [`emit_defined_type_named`], [`emit_resource`] — the instance-body
//!   walker: turns an `instancetype` body into pretty-printed WIT
//!   fragments. Same shape both emitters wanted.
//! * [`emit_func_sig`], [`render_valtype`], [`render_defvaltype`],
//!   [`prim_name`] — value-type rendering.
//! * [`extern_name_ref`] — extern-name formatter for top-level lines.
//!
//! # Pure computation
//!
//! Every function here operates on in-memory IR / strings and returns
//! bytes/&str; no filesystem, thread, or system calls. Compiles on
//! `wasm32-unknown-unknown`.

use core::fmt::Write as _;

use wasmcm_ir::{
    Alias, Component, ComponentTypeExtern, DefValType, DefinedResource, ExternName, ExternType,
    FuncType, InstanceTypeBody, InstanceTypeDecl, Origin, PrimValType, RecordField, ResourceType,
    SortTag, TypeBound, TypeDef, TypeIdx, ValType, VariantCase,
};

/// Look up a [`TypeIdx`] in the enclosing instance-body's local type
/// space first, then fall back to the component's global
/// `types_by_idx` table.
///
/// Types declared inline in an `instancetype` body extend a **fresh**
/// type index space starting at 0; only after exhausting that do
/// references cross into the outer component's namespace.
#[must_use]
pub fn resolve_scoped<'a>(
    c: &'a Component,
    local_types: &[&'a TypeDef],
    idx: TypeIdx,
) -> Option<&'a TypeDef> {
    local_types
        .get(idx.0 as usize)
        .copied()
        .or_else(|| resolve_type(c, idx))
}

/// Look up a [`TypeIdx`] via the component's `types_by_idx` table and
/// dereference through the origin.
///
/// Only `Origin::Definition` yields a body inline here — imports and
/// aliases live in different scopes and would need scope-stack walking
/// to resolve.
#[must_use]
pub fn resolve_type(c: &Component, idx: TypeIdx) -> Option<&TypeDef> {
    use wasmcm_ir::instances::Origin;
    let resolved = c.types_by_idx.get(idx.0 as usize)?;
    match resolved.origin {
        Origin::Definition(k) => c.types.get(k as usize),
        _ => None,
    }
}

/// Narrow [`resolve_type`] to an instance body.
#[must_use]
pub fn resolve_instance_body(c: &Component, idx: TypeIdx) -> Option<&InstanceTypeBody> {
    match resolve_type(c, idx)? {
        TypeDef::Instance(body) => Some(body),
        _ => None,
    }
}

/// Narrow [`resolve_type`] to a func body.
#[must_use]
pub fn resolve_func(c: &Component, idx: TypeIdx) -> Option<&FuncType> {
    match resolve_type(c, idx)? {
        TypeDef::Func(f) => Some(f),
        _ => None,
    }
}

/// Enumerate the resource types the imported instance at
/// `import_ord` contributes to the outer component's type-index
/// space, as `(resource_name, component_typeidx)` pairs.
///
/// Backs the `resources` field the JSON emitter writes alongside
/// `signature` for each `kind: "instance"` import. The `typeIdx`
/// values match what
/// `wasmcm_runtime::RuntimeInstance::set_imported_resource_drop_observer`
/// accepts on the runtime side — they are the outer-component
/// `TypeIdx` values whose `types_by_idx` entry has `Origin::Alias`
/// projecting an imported-resource export from the named import's
/// instance body.
///
/// Returns an empty vec when the import ordinal is out of range,
/// the import is not an instance, or the instance body carries no
/// resource types projected via alias into the outer scope.
///
/// The walker considers three shapes of resource export inside the
/// instance body — all treated as resources:
///
/// * `Export { ty: Type(SubResource) }` — abstract resource import.
/// * `Export { ty: Type(Eq(K)) }` where local type `K` is
///   `TypeDef::Resource(_)` — inline resource with `type ... eq K`
///   projection.
/// * `Export { ty: Type(Eq(K)) }` where local type `K` is
///   `TypeDef::Defined(_)` — declined; this is a type-alias, not
///   a resource.
#[must_use]
pub fn imported_instance_resources(c: &Component, import_ord: u32) -> Vec<(String, u32)> {
    // Pre-collect the imported instance body's resource export names
    // (kept as StringId → true) so the outer alias walk below can
    // skip non-resource aliased exports (e.g. type aliases from the
    // same instance body).
    let Some(import) = c.imports.get(import_ord as usize) else {
        return Vec::new();
    };
    let ExternType::Instance(inst_ty_idx) = import.ty else {
        return Vec::new();
    };
    let Some(inst_body) = resolve_instance_body(c, inst_ty_idx) else {
        return Vec::new();
    };
    // First pass over the instance body: build the local type space
    // (Type decls extend a fresh space starting at 0) so we can
    // classify `Export { ty: Type(Eq(K)) }` by chasing K.
    let mut local_types: Vec<Option<&TypeDef>> = Vec::new();
    for decl in inst_body.decls.iter() {
        match decl {
            InstanceTypeDecl::Type(td) => local_types.push(Some(&**td)),
            InstanceTypeDecl::Alias(_) => local_types.push(None),
            InstanceTypeDecl::Export { ty, .. } => {
                if let ComponentTypeExtern::Type(bound) = ty {
                    let entry = match bound {
                        TypeBound::Eq(target) => {
                            local_types.get(target.0 as usize).copied().flatten()
                        }
                        TypeBound::SubResource => None,
                    };
                    local_types.push(entry);
                }
            }
            _ => {}
        }
    }
    let mut resource_export_names: std::collections::BTreeMap<u32, ()> =
        std::collections::BTreeMap::new();
    let mut local_idx: usize = 0;
    for decl in inst_body.decls.iter() {
        match decl {
            InstanceTypeDecl::Type(_) | InstanceTypeDecl::Alias(_) => {
                local_idx += 1;
            }
            InstanceTypeDecl::Export { name, ty } => {
                if let ComponentTypeExtern::Type(bound) = ty {
                    let is_resource = match bound {
                        TypeBound::SubResource => true,
                        TypeBound::Eq(target) => matches!(
                            local_types.get(target.0 as usize).copied().flatten(),
                            Some(TypeDef::Resource(_))
                        ),
                    };
                    if is_resource {
                        resource_export_names.insert(name.0, ());
                    }
                    local_idx += 1;
                }
            }
            _ => {}
        }
    }
    let _ = local_idx; // silence unused-mut when compiled without walker
                       // Second pass: walk `types_by_idx` for outer aliases into this
                       // import's instance body and collect the matching resource exports.
                       // A component may project the same resource under multiple outer
                       // TypeIdx values (aliasing chain); dedupe by name — first typeIdx
                       // wins so the emitted resources array is stable.
    let mut seen: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    let mut out: Vec<(String, u32)> = Vec::new();
    for (idx, resolved) in c.types_by_idx.iter().enumerate() {
        let Origin::Alias(alias_k) = resolved.origin else {
            continue;
        };
        let Some(Alias::InstanceExport {
            sort: SortTag::Type,
            instance,
            name,
        }) = c.aliases.get(alias_k as usize)
        else {
            continue;
        };
        let Some(instance_entry) = c.instances_by_idx.get(*instance as usize) else {
            continue;
        };
        let src_import = match instance_entry.origin {
            Origin::Import(k) => k,
            _ => continue,
        };
        if src_import != import_ord {
            continue;
        }
        if !resource_export_names.contains_key(&name.0) {
            continue;
        }
        if !seen.insert(name.0) {
            continue;
        }
        let Some(name_str) = c.strings.get(*name) else {
            continue;
        };
        #[allow(clippy::cast_possible_truncation)]
        out.push((String::from(name_str), idx as u32));
    }
    out
}

/// Enumerate an imported instance's function-export names in the
/// exact wire order the runtime's `resolve_interface_func_slot` uses
/// to derive `funcIdx` — the 0-based position of each
/// `InstanceTypeDecl::Export { ty: Func(_) }` walked in declaration
/// order over `inst_body.decls`. Non-Func exports (types, resources)
/// and non-Export decls (Type, Alias) are skipped.
///
/// Returns an empty vec when the import ordinal is out of range,
/// the import is not an instance, or the instance body carries no
/// function exports.
///
/// This is the sister to [`imported_instance_resources`] — same
/// import-walk, different export-kind filter. Consumers use the
/// returned vec to build a `funcIdx → name` map so the JS-side
/// router can key dispatch off names instead of positions
/// (bytecodealliance/wasm-tools#2618 — WIT text round-trip does not
/// preserve interleaved function order, so position-keyed dispatch
/// is fragile once a `component wit` step is anywhere in the chain).
#[must_use]
pub fn imported_instance_functions(c: &Component, import_ord: u32) -> Vec<String> {
    let Some(import) = c.imports.get(import_ord as usize) else {
        return Vec::new();
    };
    let ExternType::Instance(inst_ty_idx) = import.ty else {
        return Vec::new();
    };
    let Some(inst_body) = resolve_instance_body(c, inst_ty_idx) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for decl in inst_body.decls.iter() {
        if let InstanceTypeDecl::Export { name, ty } = decl {
            if let ComponentTypeExtern::Func(_) = ty {
                if let Some(name_str) = c.strings.get(*name) {
                    out.push(String::from(name_str));
                }
            }
        }
    }
    out
}

/// Format an extern-name for the top-level `import <..>` / `export
/// <..>` keyword position. If it already looks like a qualified WIT
/// interface name (`ns:pkg/iface@ver`), pass it through verbatim;
/// otherwise wrap in quotes.
#[must_use]
pub fn extern_name_ref(n: &ExternName) -> String {
    let raw: &str = &n.name;
    if raw
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':' | '/' | '@' | '.'))
    {
        raw.to_owned()
    } else {
        format!("\"{raw}\"")
    }
}

/// Walk an `instancetype` body and emit its `type` / `export` decls
/// as a nested WIT block. `indent` is prepended verbatim to every
/// line — call with `"    "` for a nested interface block, `"  "` at
/// world level.
///
/// Types declared inline in the body extend a **fresh** type index
/// space starting at 0. Downstream `Export { ty: Func(TypeIdx(N)) }`
/// entries index into that local space, not the enclosing
/// component's `types_by_idx`. We track it in `local_types` so
/// inner func signatures resolve to their actual bodies.
pub fn emit_instance_body(out: &mut String, c: &Component, body: &InstanceTypeBody, indent: &str) {
    let mut local_types: Vec<&TypeDef> = Vec::new();
    for decl in &body.decls {
        match decl {
            InstanceTypeDecl::Type(td) => {
                local_types.push(td);
                // Named-type decls: no WIT line of their own — the
                // enclosing `Export` names them. Anonymous funcs are
                // skipped; anonymous defvals become a `// type:`
                // shape comment so a reader can trace the reference
                // from the export line below.
                match &**td {
                    TypeDef::Func(_) => {}
                    TypeDef::Defined(dv) => {
                        emit_defined_type_anon(out, c, &local_types, dv, indent);
                    }
                    other => emit_type_decl(out, c, &local_types, other, indent),
                }
            }
            InstanceTypeDecl::Export { name, ty } => {
                let label = c.strings.get(*name).unwrap_or("<?>");
                emit_inner_extern(out, c, &local_types, label, ty, indent);
            }
            InstanceTypeDecl::CoreType(_) => {
                let _ = writeln!(out, "{indent}// unsupported: nested core-type");
            }
            InstanceTypeDecl::Alias(_) => {
                let _ = writeln!(out, "{indent}// unsupported: alias inside instance-type");
            }
        }
    }
}

/// Anonymous type-body encoder — writes the value-type portion of a
/// nested `type` decl (name is emitted by the caller).
///
/// `local_types` is the ordered list of `type` decls seen so far in
/// this instance body, threaded through so inner
/// [`ValType::Ref`]/[`DefValType::Own`]/etc. can resolve back to
/// their local defs.
pub fn emit_type_decl(
    out: &mut String,
    c: &Component,
    local_types: &[&TypeDef],
    td: &TypeDef,
    indent: &str,
) {
    match td {
        TypeDef::Defined(dv) => emit_defined_type_anon(out, c, local_types, dv, indent),
        TypeDef::Func(f) => {
            let mut sig = String::new();
            emit_func_sig(&mut sig, c, local_types, f);
            let _ = writeln!(out, "{indent}// anonymous func-type: func{sig}");
        }
        TypeDef::Resource(r) => emit_resource(out, r, indent),
        TypeDef::Component(_) | TypeDef::Instance(_) => {
            let _ = writeln!(
                out,
                "{indent}// unsupported: nested component/instance type"
            );
        }
    }
}

/// Emit an anonymous `defvaltype` as a stand-alone `// type: <shape>`
/// comment — used when we hit a `type` decl without an accompanying
/// name. The named path uses [`emit_defined_type_named`] below.
pub fn emit_defined_type_anon(
    out: &mut String,
    c: &Component,
    local_types: &[&TypeDef],
    dv: &DefValType,
    indent: &str,
) {
    let mut ty = String::new();
    render_defvaltype(&mut ty, c, local_types, dv);
    let _ = writeln!(out, "{indent}// type: {ty}");
}

/// Emit an interface-inner `import <name>: <ty>;` / `export <name>: <ty>;`
/// decl for an `instancedecl::Export`.
///
/// `local_types` is the type index space accumulated by walking the
/// enclosing `InstanceTypeBody` — TypeIdx references inside the body
/// resolve there first, falling back to the component's outer
/// `types_by_idx` on miss.
pub fn emit_inner_extern(
    out: &mut String,
    c: &Component,
    local_types: &[&TypeDef],
    name: &str,
    ty: &ComponentTypeExtern,
    indent: &str,
) {
    match ty {
        ComponentTypeExtern::Func(idx) => match resolve_scoped(c, local_types, *idx) {
            Some(TypeDef::Func(f)) => {
                let mut sig = String::new();
                emit_func_sig(&mut sig, c, local_types, f);
                let _ = writeln!(out, "{indent}{name}: func{sig};");
            }
            _ => {
                let _ = writeln!(out, "{indent}{name}: func();");
            }
        },
        ComponentTypeExtern::Type(bound) => match bound {
            TypeBound::SubResource => {
                let _ = writeln!(out, "{indent}resource {name};");
            }
            TypeBound::Eq(idx) => match resolve_scoped(c, local_types, *idx) {
                Some(TypeDef::Defined(dv)) => {
                    emit_defined_type_named(out, c, local_types, name, dv, indent);
                }
                Some(TypeDef::Resource(_)) => {
                    let _ = writeln!(out, "{indent}resource {name};");
                }
                _ => {
                    let _ = writeln!(out, "{indent}// unsupported: type {name} eq {idx:?}");
                }
            },
        },
        ComponentTypeExtern::Instance(_) => {
            let _ = writeln!(out, "{indent}// unsupported: nested instance in interface");
        }
        ComponentTypeExtern::Component(_) => {
            let _ = writeln!(out, "{indent}// unsupported: component in interface");
        }
        ComponentTypeExtern::CoreModule(_) => {
            let _ = writeln!(out, "{indent}// unsupported: core-module in interface");
        }
        ComponentTypeExtern::Value(_) => {
            let _ = writeln!(out, "{indent}// unsupported: value in interface");
        }
    }
}

/// A named `type <name> = <shape>;` line — the pretty-printed shape
/// depends on the [`DefValType`] variant. Records / variants /
/// enums / flags use their block syntax; everything else uses
/// `type <name> = <ty>;`.
pub fn emit_defined_type_named(
    out: &mut String,
    c: &Component,
    local_types: &[&TypeDef],
    name: &str,
    dv: &DefValType,
    indent: &str,
) {
    match dv {
        DefValType::Record(fields) => {
            let _ = writeln!(out, "{indent}record {name} {{");
            for RecordField { name: fname, ty } in fields {
                let mut t = String::new();
                render_valtype(&mut t, c, local_types, ty);
                let fname = c.strings.get(*fname).unwrap_or("<?>");
                let _ = writeln!(out, "{indent}  {fname}: {t},");
            }
            let _ = writeln!(out, "{indent}}}");
        }
        DefValType::Variant(cases) => {
            let _ = writeln!(out, "{indent}variant {name} {{");
            for VariantCase {
                name: cname,
                ty,
                refines: _,
            } in cases
            {
                let cname = c.strings.get(*cname).unwrap_or("<?>");
                if let Some(payload) = ty {
                    let mut t = String::new();
                    render_valtype(&mut t, c, local_types, payload);
                    let _ = writeln!(out, "{indent}  {cname}({t}),");
                } else {
                    let _ = writeln!(out, "{indent}  {cname},");
                }
            }
            let _ = writeln!(out, "{indent}}}");
        }
        DefValType::Enum(labels) => {
            let _ = writeln!(out, "{indent}enum {name} {{");
            for lbl in labels {
                let lbl = c.strings.get(*lbl).unwrap_or("<?>");
                let _ = writeln!(out, "{indent}  {lbl},");
            }
            let _ = writeln!(out, "{indent}}}");
        }
        DefValType::Flags(labels) => {
            let _ = writeln!(out, "{indent}flags {name} {{");
            for lbl in labels {
                let lbl = c.strings.get(*lbl).unwrap_or("<?>");
                let _ = writeln!(out, "{indent}  {lbl},");
            }
            let _ = writeln!(out, "{indent}}}");
        }
        _ => {
            let mut ty = String::new();
            render_defvaltype(&mut ty, c, local_types, dv);
            let _ = writeln!(out, "{indent}type {name} = {ty};");
        }
    }
}

/// Emit a `resource <name>;` — we don't have the method list attached
/// to the resource type in the IR at the point we see it, so this is
/// the minimal correct form.
pub fn emit_resource(out: &mut String, r: &ResourceType, indent: &str) {
    match r {
        ResourceType::Defined(DefinedResource { id, .. }) => {
            let _ = writeln!(
                out,
                "{indent}// resource #{}:{}",
                id.component_scope, id.slot
            );
        }
        ResourceType::Imported(_) => {
            let _ = writeln!(out, "{indent}// resource (imported abstract)");
        }
    }
}

/// Render a `functy` into an existing `String` buffer as
/// `(p1: t1, p2: t2) -> tr` — no `func` keyword, that's the caller's
/// job (`import foo: func<here>;`).
pub fn emit_func_sig(out: &mut String, c: &Component, local_types: &[&TypeDef], f: &FuncType) {
    if f.is_async {
        out.push_str(" /* async */");
    }
    out.push('(');
    for (i, (name, ty)) in f.params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let name = c.strings.get(*name).unwrap_or("_");
        let _ = write!(out, "{name}: ");
        render_valtype(out, c, local_types, ty);
    }
    out.push(')');
    if let Some(ret) = &f.result {
        out.push_str(" -> ");
        render_valtype(out, c, local_types, ret);
    }
}

/// Value-type renderer. `local_types` — see [`emit_instance_body`].
///
/// Self-referential WIT type graphs (Arrow's `data-type` variant that
/// contains `list-t: field`, where `field` records include a
/// `data-type` field — the pattern arrow-wasm + parquet-wasm surface)
/// used to infinite-recurse here: every `ValType::Ref(idx)` was
/// resolved and inlined, so a cycle through Refs walked forever. The
/// public API stays a two-argument entry point; internally it defers
/// to [`render_valtype_impl`] with a fresh in-flight-refs stack that
/// short-circuits re-entry to the symbolic `type-<idx>` form.
pub fn render_valtype(out: &mut String, c: &Component, local_types: &[&TypeDef], ty: &ValType) {
    let mut seen: Vec<u32> = Vec::with_capacity(16);
    render_valtype_impl(out, c, local_types, ty, &mut seen);
}

/// Anonymous `defvaltype` renderer — used both for standalone
/// references (`ValType::Ref`) and for anonymous positions inside a
/// larger type. See [`render_valtype`] for the cycle-detection
/// rationale.
pub fn render_defvaltype(
    out: &mut String,
    c: &Component,
    local_types: &[&TypeDef],
    dv: &DefValType,
) {
    let mut seen: Vec<u32> = Vec::with_capacity(16);
    render_defvaltype_impl(out, c, local_types, dv, &mut seen);
}

/// Cycle-aware implementation of [`render_valtype`]. `seen` holds the
/// TypeIdx values whose inline expansion is currently in progress up
/// the recursion stack. A `ValType::Ref(idx)` whose idx is already on
/// the stack degrades to the symbolic `type-<idx>` form — the same
/// fallback the resolver-miss arm already prints. `Vec::push` on the
/// enter, `Vec::pop` on the exit; membership check is `Vec::contains`,
/// linear in current depth but cheap for the shallow depths WIT
/// value-type graphs typically reach.
fn render_valtype_impl(
    out: &mut String,
    c: &Component,
    local_types: &[&TypeDef],
    ty: &ValType,
    seen: &mut Vec<u32>,
) {
    match ty {
        ValType::Prim(p) => out.push_str(prim_name(*p)),
        ValType::Ref(idx) => {
            if seen.contains(&idx.0) {
                let _ = write!(out, "type-{}", idx.0);
                return;
            }
            match resolve_scoped(c, local_types, *idx) {
                Some(TypeDef::Defined(dv)) => {
                    seen.push(idx.0);
                    render_defvaltype_impl(out, c, local_types, dv, seen);
                    seen.pop();
                }
                Some(TypeDef::Resource(_)) => {
                    let _ = write!(out, "resource-{}", idx.0);
                }
                _ => {
                    let _ = write!(out, "type-{}", idx.0);
                }
            }
        }
    }
}

fn render_defvaltype_impl(
    out: &mut String,
    c: &Component,
    local_types: &[&TypeDef],
    dv: &DefValType,
    seen: &mut Vec<u32>,
) {
    match dv {
        DefValType::Prim(p) => out.push_str(prim_name(*p)),
        DefValType::List(t) => {
            out.push_str("list<");
            render_valtype_impl(out, c, local_types, t, seen);
            out.push('>');
        }
        DefValType::Option(t) => {
            out.push_str("option<");
            render_valtype_impl(out, c, local_types, t, seen);
            out.push('>');
        }
        DefValType::Result { ok, err } => {
            out.push_str("result");
            match (ok, err) {
                (None, None) => {}
                (Some(o), None) => {
                    out.push('<');
                    render_valtype_impl(out, c, local_types, o, seen);
                    out.push('>');
                }
                (None, Some(e)) => {
                    out.push_str("<_, ");
                    render_valtype_impl(out, c, local_types, e, seen);
                    out.push('>');
                }
                (Some(o), Some(e)) => {
                    out.push('<');
                    render_valtype_impl(out, c, local_types, o, seen);
                    out.push_str(", ");
                    render_valtype_impl(out, c, local_types, e, seen);
                    out.push('>');
                }
            }
        }
        DefValType::Tuple(elems) => {
            out.push_str("tuple<");
            for (i, t) in elems.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                render_valtype_impl(out, c, local_types, t, seen);
            }
            out.push('>');
        }
        DefValType::Record(_)
        | DefValType::Variant(_)
        | DefValType::Enum(_)
        | DefValType::Flags(_) => {
            // These would normally live behind a `type` name; we
            // shouldn't hit them at anonymous positions but if we do
            // we print a shape hint.
            out.push_str("<inline record/variant/enum/flags>");
        }
        DefValType::Own(idx) => {
            let _ = write!(out, "own<type-{}>", idx.0);
        }
        DefValType::Borrow(idx) => {
            let _ = write!(out, "borrow<type-{}>", idx.0);
        }
        DefValType::Stream(_) => out.push_str("/* unsupported: stream */"),
        DefValType::Future(_) => out.push_str("/* unsupported: future */"),
        DefValType::Map { .. } => out.push_str("/* unsupported: map */"),
        DefValType::FixedLengthList { .. } => {
            out.push_str("/* unsupported: fixed-length list */");
        }
        DefValType::ErrorContext => out.push_str("/* unsupported: error-context */"),
    }
}

/// Primitive-name lookup used by both renderers.
#[must_use]
pub fn prim_name(p: PrimValType) -> &'static str {
    match p {
        PrimValType::Bool => "bool",
        PrimValType::S8 => "s8",
        PrimValType::U8 => "u8",
        PrimValType::S16 => "s16",
        PrimValType::U16 => "u16",
        PrimValType::S32 => "s32",
        PrimValType::U32 => "u32",
        PrimValType::S64 => "s64",
        PrimValType::U64 => "u64",
        PrimValType::F32 => "f32",
        PrimValType::F64 => "f64",
        PrimValType::Char => "char",
        PrimValType::String => "string",
        PrimValType::ErrorContext => "/* unsupported: error-context */",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmcm_ir::instances::Origin;
    use wasmcm_ir::{Component, DefValType, ResolvedRef, TypeDef, TypeIdx, ValType};

    /// Two TypeDefs whose Defined body Refs the other one form a
    /// two-node cycle through `List`. Pre-fix, `render_valtype` on
    /// either idx recursed until the JS engine (in a `wasm32` build)
    /// or Rust's own stack blew. Post-fix, the second visit to a
    /// TypeIdx on the render stack short-circuits to `type-<idx>`.
    #[test]
    fn render_valtype_breaks_cycle_between_two_list_aliases() {
        let mut c = Component::empty(0);
        // TypeDef #0 = list<type-1>   (placeholder ValType filled after both are pushed)
        c.types
            .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Ref(
                TypeIdx(1),
            )))));
        c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
        // TypeDef #1 = list<type-0>
        c.types
            .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Ref(
                TypeIdx(0),
            )))));
        c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

        let mut out = String::new();
        render_valtype(&mut out, &c, &[], &ValType::Ref(TypeIdx(0)));
        // The exact text is an implementation detail; what matters is
        // that we returned at all AND the output names the cycled
        // TypeIdx symbolically.
        assert!(
            out.contains("type-0"),
            "cycle-break should surface type-0: {out}"
        );
        assert!(out.starts_with("list<"), "outer type still renders: {out}");
    }

    /// Self-referential aggregate (arrow's `data-type` / `field`
    /// pattern the parquet-arrow composed component exposes). One
    /// TypeDef Refs itself through a `list`. Same short-circuit
    /// applies.
    #[test]
    fn render_valtype_breaks_direct_self_reference() {
        let mut c = Component::empty(0);
        c.types
            .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Ref(
                TypeIdx(0),
            )))));
        c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

        let mut out = String::new();
        render_valtype(&mut out, &c, &[], &ValType::Ref(TypeIdx(0)));
        assert_eq!(out, "list<type-0>");
    }
}
