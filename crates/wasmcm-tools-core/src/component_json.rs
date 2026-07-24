//! JSON emission for a parsed Component Model binary.
//!
//! Extracted verbatim from `wasmcm-cli`'s `src/wit.rs` (the
//! `emit_json` / `classify_import` / `classify_export` chain plus the
//! shared `emit_instance_body` / `emit_func_sig` / `render_valtype` /
//! `render_defvaltype` helpers). Behavior is byte-identical to the
//! historical CLI output; the shared library form lets both the native
//! CLI and the `wasmcm-tools-guest` component render from a single
//! source of truth.
//!
//! Coverage matches the CLI: primitive types, records, variants,
//! enums, flags, tuples, list, option, result, own/borrow. Deferred
//! `defvaltype`s (`stream`, `future`, `map`, `fixed-length list`,
//! `error-context` in valtype position) render as `/* unsupported: */`
//! comments — the caller is expected to consume `features_used` off
//! the IR to flag them.

use core::fmt::Write as _;

use wasmcm_ir::{
    Component, ComponentTypeExtern, DefValType, DefinedResource, Export, ExternName, ExternType,
    FuncType, Import, InstanceTypeBody, InstanceTypeDecl, PrimValType, RecordField, ResourceType,
    TypeBound, TypeDef, TypeIdx, ValType, VariantCase,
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
/// parser (unit tests in `wasmcm-cli/src/wit.rs` retain their coverage
/// by calling through here).
#[must_use]
pub fn emit_json(world_name: &str, c: &Component) -> String {
    let imports: Vec<ExternEntry> = c.imports.iter().map(|i| classify_import(c, i)).collect();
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
struct ExternEntry {
    name: String,
    kind: &'static str,
    signature: String,
}

fn entry_to_json(e: &ExternEntry) -> serde_json::Value {
    serde_json::json!({
        "name": e.name,
        "kind": e.kind,
        "signature": e.signature,
    })
}

fn classify_import(c: &Component, imp: &Import) -> ExternEntry {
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
            ExternEntry {
                name,
                kind: "instance",
                signature,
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
            }
        }
        ExternType::Type(_) => ExternEntry {
            name,
            kind: "type",
            signature: String::from("type"),
        },
        ExternType::Component(_) => ExternEntry {
            name,
            kind: "component",
            signature: String::from("component"),
        },
        ExternType::CoreModule(_) => ExternEntry {
            name,
            kind: "core-module",
            signature: String::from("core-module"),
        },
        ExternType::Value(_) => ExternEntry {
            name,
            kind: "value",
            signature: String::from("value"),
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
            }
        }
        Some(ExternType::Type(_)) => ExternEntry {
            name,
            kind: "type",
            signature: String::from("type"),
        },
        Some(ExternType::Component(_)) => ExternEntry {
            name,
            kind: "component",
            signature: String::from("component"),
        },
        Some(ExternType::CoreModule(_)) => ExternEntry {
            name,
            kind: "core-module",
            signature: String::from("core-module"),
        },
        Some(ExternType::Value(_)) => ExternEntry {
            name,
            kind: "value",
            signature: String::from("value"),
        },
        None => ExternEntry {
            name,
            kind: "unknown",
            signature: String::new(),
        },
    }
}

fn extern_name_ref(n: &ExternName) -> String {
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
/// as a nested WIT block. Same shape [`wasmcm-cli`] emits.
fn emit_instance_body(out: &mut String, c: &Component, body: &InstanceTypeBody, indent: &str) {
    let mut local_types: Vec<&TypeDef> = Vec::new();
    for decl in &body.decls {
        match decl {
            InstanceTypeDecl::Type(td) => {
                local_types.push(td);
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

fn emit_type_decl(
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

fn emit_defined_type_anon(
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

fn emit_inner_extern(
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

fn emit_defined_type_named(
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

fn emit_resource(out: &mut String, r: &ResourceType, indent: &str) {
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

fn emit_func_sig(out: &mut String, c: &Component, local_types: &[&TypeDef], f: &FuncType) {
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

fn render_valtype(out: &mut String, c: &Component, local_types: &[&TypeDef], ty: &ValType) {
    match ty {
        ValType::Prim(p) => out.push_str(prim_name(*p)),
        ValType::Ref(idx) => match resolve_scoped(c, local_types, *idx) {
            Some(TypeDef::Defined(dv)) => render_defvaltype(out, c, local_types, dv),
            Some(TypeDef::Resource(_)) => {
                let _ = write!(out, "resource-{}", idx.0);
            }
            _ => {
                let _ = write!(out, "type-{}", idx.0);
            }
        },
    }
}

fn render_defvaltype(out: &mut String, c: &Component, local_types: &[&TypeDef], dv: &DefValType) {
    match dv {
        DefValType::Prim(p) => out.push_str(prim_name(*p)),
        DefValType::List(t) => {
            out.push_str("list<");
            render_valtype(out, c, local_types, t);
            out.push('>');
        }
        DefValType::Option(t) => {
            out.push_str("option<");
            render_valtype(out, c, local_types, t);
            out.push('>');
        }
        DefValType::Result { ok, err } => {
            out.push_str("result");
            match (ok, err) {
                (None, None) => {}
                (Some(o), None) => {
                    out.push('<');
                    render_valtype(out, c, local_types, o);
                    out.push('>');
                }
                (None, Some(e)) => {
                    out.push_str("<_, ");
                    render_valtype(out, c, local_types, e);
                    out.push('>');
                }
                (Some(o), Some(e)) => {
                    out.push('<');
                    render_valtype(out, c, local_types, o);
                    out.push_str(", ");
                    render_valtype(out, c, local_types, e);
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
                render_valtype(out, c, local_types, t);
            }
            out.push('>');
        }
        DefValType::Record(_)
        | DefValType::Variant(_)
        | DefValType::Enum(_)
        | DefValType::Flags(_) => {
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

fn prim_name(p: PrimValType) -> &'static str {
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

/// Resolve a [`TypeIdx`] via the component's `types_by_idx` table.
/// Public within the crate so `subtype`-side callers (in `wasmcm-cli`)
/// can reuse the same scoping rule.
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

/// Resolve a [`TypeIdx`] via the component's `types_by_idx` table.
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
