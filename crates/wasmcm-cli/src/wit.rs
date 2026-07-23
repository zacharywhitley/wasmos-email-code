//! `wasmcm inspect --wit` — render a component's declared world as
//! WIT source text.
//!
//! The subcommand walks the [`wasmcm_ir::Component`] produced by
//! `wasmcm-parser`, translates each import/export/type into the
//! `wit-parser` model, and prints the resulting `world` block in a
//! shape a human — or a diffing tool — can read.
//!
//! # Why we don't drive `wit-component::WitPrinter`
//!
//! The task brief says "render via wit-parser's built-in printer".
//! There isn't one: as of `wit-parser` 0.252 the printer lives in the
//! sibling `wit-component` crate ([`wit_component::WitPrinter`]).
//! Pulling `wit-component` transitively drags `wasm-encoder`,
//! `wasm-metadata`, and a much larger dependency graph — heavier than
//! this feature warrants for a CLI subcommand. Instead this module
//! emits WIT source directly, in the same textual shape
//! `WitPrinter` would produce for the constructs we cover, and pulls
//! in `wit-parser` only for its `PackageName` validator (kebab-case
//! identifiers) so the emitted names round-trip through a real WIT
//! parse.
//!
//! # Coverage
//!
//! Common WIT surface is emitted verbatim:
//!
//! * `world` / `import <name>` / `export <name>` at the top level.
//! * Inline `instance` type bodies become `import <name>: interface { .. }`
//!   / `export <name>: interface { .. }` blocks.
//! * `record` / `variant` / `enum` / `flags` / `tuple` / `list<T>` /
//!   `option<T>` / `result<T,E>` / `own<T>` / `borrow<T>` /
//!   `string` / primitive scalars — direct 1:1 mapping.
//! * `resource` declarations (without their methods — those are
//!   emitted only for the concrete-resource case, not the imported
//!   abstract case).
//! * `func` types with named params + optional single result.
//!
//! Skipped (emitted as `// unsupported: <feature>` comments):
//!
//! * Deferred `defvaltype` variants: `stream<T>`, `future<T>`,
//!   `map<K,V>`, `fixed-length list`, `error-context` in valtype
//!   position. Marked in [`wasmcm_ir::FeatureSet`] on the component.
//! * `type` and `component` extern types that carry a bound —
//!   printed as a `// unsupported: type-import-alias` comment. A
//!   Milestone-scale round of work would re-project them against
//!   this component's alias/import scope; that's out of scope here.
//! * `value` bounds (🪙 — deferred everywhere in the pipeline).
//!
//! # Public entry point
//!
//! [`print_wit`] takes a component path and prints the WIT to stdout.

use core::fmt::Write as _;
use std::path::Path;

use wasmcm_ir::{
    Component, ComponentTypeExtern, DefValType, DefinedResource, Export, ExternName, ExternType,
    FuncType, Import, InstanceTypeBody, InstanceTypeDecl, PrimValType, RecordField, ResourceType,
    TypeBound, TypeDef, TypeIdx, ValType, VariantCase,
};

/// Public entry point: read `path`, parse it, and print WIT source
/// derived from the component's declared world to stdout.
///
/// # Errors
///
/// Returns a [`WitError`] on IO failures or if the underlying
/// [`wasmcm_parser::parse`] call fails.
pub fn print_wit(path: &Path) -> Result<(), WitError> {
    let bytes = std::fs::read(path)?;
    let component = wasmcm_parser::parse(&bytes)?;
    let world_name = world_name_from_path(path);
    let source = emit(&world_name, &component);
    print!("{source}");
    Ok(())
}

/// JSON sibling of [`print_wit`]. Emits a compact manifest with the
/// same import/export naming/kind/signature information the text
/// renderer carries, but as JSON — suitable for cross-language
/// consumers (see `adapters/endive/…/WitIntrospector`) that shouldn't
/// have to link `wit-parser` themselves.
///
/// Schema:
/// ```json
/// {
///   "world":   "<derived world name>",
///   "package": "root:component",
///   "imports": [{"name": "…", "kind": "func|instance|type|component|core-module|value", "signature": "…"}],
///   "exports": [ ... same shape ... ]
/// }
/// ```
///
/// Signature strings match what the text renderer would emit after
/// the `import <name>: ` / `export <name>: ` prefix — an interface
/// body for `kind=instance`, a func signature (including the `func`
/// keyword) for `kind=func`, and a short discriminator for the other
/// kinds. Reuses [`emit_func_sig`] / [`emit_instance_body`] verbatim
/// so text and JSON output can never disagree.
///
/// # Errors
///
/// Same as [`print_wit`].
pub fn print_wit_json(path: &Path) -> Result<(), WitError> {
    let bytes = std::fs::read(path)?;
    let component = wasmcm_parser::parse(&bytes)?;
    let world_name = world_name_from_path(path);
    let json = emit_json(&world_name, &component);
    println!("{json}");
    Ok(())
}

/// Error surface for `--wit` emission.
///
/// Kept `pub(crate)`-visible for the parent [`crate::WasmcmError`]
/// wrapper to `From`-lift.
#[derive(thiserror::Error, Debug)]
pub enum WitError {
    /// Underlying `wasmcm_parser::parse` failed.
    #[error(transparent)]
    Parse(#[from] wasmcm_parser::ParseError),
    /// File read failed.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Derive a plausible world name from the input file's basename.
///
/// `wasi_p2_clocks.component.wasm` → `clocks`; falls back to `root`
/// if no useful stem is available.
fn world_name_from_path(path: &Path) -> String {
    let stem = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("root");
    // Strip `.component.wasm` / `.wasm` suffixes.
    let stem = stem
        .strip_suffix(".component.wasm")
        .or_else(|| stem.strip_suffix(".wasm"))
        .unwrap_or(stem);
    // `wasi_p2_clocks` → last underscore-delimited segment.
    let short = stem.rsplit('_').next().unwrap_or(stem);
    if valid_kebab(short) {
        short.to_owned()
    } else {
        sanitize_kebab(short)
    }
}

/// Emit the full document as a `String` — pure function on the IR so
/// it can be exercised by unit tests without an on-disk fixture.
fn emit(world_name: &str, c: &Component) -> String {
    let mut out = String::new();
    // Package header: `root:component` is a valid, distinctive
    // placeholder — the wasm has no package name of its own to steal.
    let _ = writeln!(out, "package root:component;");
    let _ = writeln!(out);

    if c.features_used != wasmcm_ir::FeatureSet::new() {
        // The IR carries a ledger of deferred features seen during
        // parse. Surface them as a comment so a reader knows why some
        // items may be missing from the body.
        let _ = writeln!(out, "// features-used: {:?}", c.features_used);
    }

    let _ = writeln!(out, "world {world_name} {{");

    for imp in &c.imports {
        emit_import(&mut out, c, imp);
    }
    if !c.imports.is_empty() && !c.exports.is_empty() {
        let _ = writeln!(out);
    }
    for exp in &c.exports {
        emit_export(&mut out, c, exp);
    }

    let _ = writeln!(out, "}}");
    out
}

/// A single top-level `import` line — the body may inline an
/// `interface { .. }` block when the referenced type is an
/// `instancetype`, or degrade to `// unsupported:` on cases we don't
/// cover.
fn emit_import(out: &mut String, c: &Component, imp: &Import) {
    let name = extern_name_ref(&imp.name);
    match &imp.ty {
        ExternType::Instance(idx) => match resolve_instance_body(c, *idx) {
            Some(body) => {
                let _ = writeln!(out, "  import {name}: interface {{");
                emit_instance_body(out, c, body, "    ");
                let _ = writeln!(out, "  }}");
            }
            None => {
                let _ = writeln!(out, "  import {name};");
            }
        },
        ExternType::Func(idx) => match resolve_type(c, *idx) {
            Some(TypeDef::Func(f)) => {
                let mut sig = String::new();
                emit_func_sig(&mut sig, c, &[], f);
                let _ = writeln!(out, "  import {name}: func{sig};");
            }
            _ => {
                let _ = writeln!(out, "  import {name}; // func-type unresolved");
            }
        },
        ExternType::Type(_) | ExternType::Component(_) => {
            let _ = writeln!(
                out,
                "  import {name}; // unsupported: type-import-alias projection"
            );
        }
        ExternType::CoreModule(_) => {
            let _ = writeln!(out, "  import {name}; // unsupported: core-module import");
        }
        ExternType::Value(_) => {
            let _ = writeln!(out, "  import {name}; // unsupported: value import");
        }
    }
}

/// Companion to [`emit_import`] — export lines. Uses the recorded
/// `ascribed` extern-type when present, otherwise falls back on the
/// `target` sort.
fn emit_export(out: &mut String, c: &Component, exp: &Export) {
    let name = extern_name_ref(&exp.name);
    let ty_hint = exp.ascribed.as_ref();
    match ty_hint {
        Some(ExternType::Instance(idx)) => match resolve_instance_body(c, *idx) {
            Some(body) => {
                let _ = writeln!(out, "  export {name}: interface {{");
                emit_instance_body(out, c, body, "    ");
                let _ = writeln!(out, "  }}");
            }
            None => {
                let _ = writeln!(out, "  export {name};");
            }
        },
        Some(ExternType::Func(idx)) => match resolve_type(c, *idx) {
            Some(TypeDef::Func(f)) => {
                let mut sig = String::new();
                emit_func_sig(&mut sig, c, &[], f);
                let _ = writeln!(out, "  export {name}: func{sig};");
            }
            _ => {
                let _ = writeln!(out, "  export {name};");
            }
        },
        Some(ExternType::Type(_) | ExternType::Component(_)) => {
            let _ = writeln!(
                out,
                "  export {name}; // unsupported: type/component projection"
            );
        }
        Some(ExternType::CoreModule(_) | ExternType::Value(_)) => {
            let _ = writeln!(out, "  export {name}; // unsupported: core/value export");
        }
        None => {
            let _ = writeln!(out, "  export {name};");
        }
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
fn emit_instance_body(out: &mut String, c: &Component, body: &InstanceTypeBody, indent: &str) {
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
            let _ = writeln!(out, "{indent}// unsupported: nested component/instance type");
        }
    }
}

/// Emit an anonymous `defvaltype` as a stand-alone `// type: <shape>`
/// comment — used when we hit a `type` decl without an accompanying
/// name. The named path uses [`emit_defined_type_named`] below.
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

/// Emit an interface-inner `import <name>: <ty>;` / `export <name>: <ty>;`
/// decl for an `instancedecl::Export`.
///
/// `local_types` is the type index space accumulated by walking the
/// enclosing `InstanceTypeBody` — TypeIdx references inside the body
/// resolve there first, falling back to the component's outer
/// `types_by_idx` on miss.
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

/// Resolve a [`TypeIdx`] against the instance-body-local type space
/// first, then the enclosing component's `types_by_idx` table.
pub(crate) fn resolve_scoped<'a>(
    c: &'a Component,
    local_types: &[&'a TypeDef],
    idx: TypeIdx,
) -> Option<&'a TypeDef> {
    local_types
        .get(idx.0 as usize)
        .copied()
        .or_else(|| resolve_type(c, idx))
}

/// A named `type <name> = <shape>;` line — the pretty-printed shape
/// depends on the [`DefValType`] variant. Records / variants /
/// enums / flags use their block syntax; everything else uses
/// `type <name> = <ty>;`.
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

/// Emit a `resource <name>;` — we don't have the method list attached
/// to the resource type in the IR at the point we see it, so this is
/// the minimal correct form. Adding methods is a Milestone-scale
/// task.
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

/// Render a `functy` into an existing `String` buffer as
/// `(p1: t1, p2: t2) -> tr` — no `func` keyword, that's the caller's
/// job (`import foo: func<here>;`).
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

/// Value-type renderer. `local_types` — see [`emit_instance_body`].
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

/// Anonymous `defvaltype` renderer — used both for standalone
/// references (`ValType::Ref`) and for anonymous positions inside a
/// larger type.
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

/// Look up a [`TypeIdx`] via the component's `types_by_idx` table and
/// dereference through the origin. Only `Origin::Definition` yields a
/// body inline here — imports and aliases live in different scopes
/// and would need scope-stack walking to resolve.
fn resolve_type(c: &Component, idx: TypeIdx) -> Option<&TypeDef> {
    use wasmcm_ir::instances::Origin;
    let resolved = c.types_by_idx.get(idx.0 as usize)?;
    match resolved.origin {
        Origin::Definition(k) => c.types.get(k as usize),
        _ => None,
    }
}

/// Convenience helper — narrow [`resolve_type`] to
/// [`TypeDef::Instance`], the only variant `emit_import`/`emit_export`
/// know how to unfold as an interface body.
pub(crate) fn resolve_instance_body(c: &Component, idx: TypeIdx) -> Option<&InstanceTypeBody> {
    match resolve_type(c, idx)? {
        TypeDef::Instance(body) => Some(body),
        _ => None,
    }
}

/// Convenience helper — narrow [`resolve_type`] to [`TypeDef::Func`],
/// the shape needed to render a top-level function externtype.
pub(crate) fn resolve_func(c: &Component, idx: TypeIdx) -> Option<&FuncType> {
    match resolve_type(c, idx)? {
        TypeDef::Func(f) => Some(f),
        _ => None,
    }
}

/// Format an extern-name for the top-level `import <..>` / `export <..>`
/// keyword position. If it already looks like a qualified WIT
/// interface name (`ns:pkg/iface@ver`), pass it through verbatim;
/// otherwise wrap in quotes.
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

fn valid_kebab(s: &str) -> bool {
    // Round-trip through `wit_parser::validate_id` so a name we emit
    // is one a downstream WIT parser will accept as a bare identifier.
    // Falls back to a permissive lowercase-kebab check on any error —
    // `validate_id` doesn't panic, but its error type is `anyhow::Error`
    // and we treat any rejection uniformly.
    wit_parser::validate_id(s).is_ok()
        && s.chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
}

fn sanitize_kebab(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "root".into()
    } else {
        trimmed
    }
}

/// Package placeholder emitted by both text and JSON renderers.
/// The component-model binary has no first-class package name of its
/// own; both renderers agree on `root:component` so cross-format diffs
/// stay stable.
const PLACEHOLDER_PACKAGE: &str = "root:component";

/// Structured description of a single top-level extern (`import` or
/// `export` line at world scope). Used by [`emit_json`] as the JSON
/// element shape; the text renderer keeps its own inline emission
/// path because it descends further into interface bodies than the
/// JSON surface exposes.
struct ExternEntry {
    name: String,
    kind: &'static str,
    signature: String,
}

/// Emit the JSON manifest as an owned `String` — pure function on the
/// IR so it can be unit-tested without shelling out to `cargo run`.
///
/// Reuses [`classify_import`] / [`classify_export`] which in turn
/// reuse [`emit_func_sig`] / [`emit_instance_body`] — the two
/// output modes literally share the signature-rendering code.
pub(crate) fn emit_json(world_name: &str, c: &Component) -> String {
    let imports: Vec<ExternEntry> =
        c.imports.iter().map(|i| classify_import(c, i)).collect();
    let exports: Vec<ExternEntry> =
        c.exports.iter().map(|e| classify_export(c, e)).collect();

    let value = serde_json::json!({
        "world": world_name,
        "package": PLACEHOLDER_PACKAGE,
        "imports": imports.iter().map(entry_to_json).collect::<Vec<_>>(),
        "exports": exports.iter().map(entry_to_json).collect::<Vec<_>>(),
    });
    // `to_string_pretty` keeps output human-diffable and Jackson-
    // parses just as well as compact.
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| String::from("{}"))
}

fn entry_to_json(e: &ExternEntry) -> serde_json::Value {
    serde_json::json!({
        "name": e.name,
        "kind": e.kind,
        "signature": e.signature,
    })
}

/// Classify a top-level `import` for JSON emission. Signature strings
/// intentionally match the trailing portion of the text renderer's
/// `import <name>: <sig>` output — so a downstream consumer diffing
/// text and JSON sees the same shape.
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
            ExternEntry { name, kind: "instance", signature }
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
            ExternEntry { name, kind: "func", signature }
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

/// Companion to [`classify_import`] for the `export` case. Uses the
/// same ascribed-vs-inferred fallback the text renderer applies via
/// [`emit_export`].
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
            ExternEntry { name, kind: "instance", signature }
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
            ExternEntry { name, kind: "func", signature }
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
        // No ascribed type on the export decl — surface the raw sort
        // as a coarse hint. Matches the text renderer's fall-through.
        None => ExternEntry {
            name,
            kind: "unknown",
            signature: String::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn kebab_from_stem() {
        assert_eq!(
            world_name_from_path(&PathBuf::from("wasi_p2_clocks.component.wasm")),
            "clocks"
        );
        assert_eq!(
            world_name_from_path(&PathBuf::from("foo.wasm")),
            "foo"
        );
        assert_eq!(
            world_name_from_path(&PathBuf::from("Something-Weird!.wasm")),
            "something-weird"
        );
    }

    #[test]
    fn empty_component_emits_a_world_block() {
        let c = Component::empty(0);
        let out = emit("root", &c);
        assert!(out.contains("world root {"));
        assert!(out.contains("package root:component"));
    }

    #[test]
    fn empty_component_json_manifest_shape() {
        let c = Component::empty(0);
        let out = emit_json("root", &c);
        let parsed: serde_json::Value =
            serde_json::from_str(&out).expect("emit_json output must parse as JSON");
        assert_eq!(parsed["world"], "root");
        assert_eq!(parsed["package"], "root:component");
        assert!(parsed["imports"].is_array(), "imports should be a JSON array");
        assert!(parsed["exports"].is_array(), "exports should be a JSON array");
        assert_eq!(parsed["imports"].as_array().unwrap().len(), 0);
        assert_eq!(parsed["exports"].as_array().unwrap().len(), 0);
    }
}
