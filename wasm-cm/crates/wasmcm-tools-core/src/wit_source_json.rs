//! JSON emission for a raw WIT-source string.
//!
//! Extracted verbatim from `wasmcm-cli`'s `src/wit_to_json.rs`
//! (`emit_json` / `entry_json` / `render_iface_body` /
//! `append_wit_func` / `render_wit_type` / `render_wit_typedef`).
//! Behavior is byte-identical to the historical CLI output.
//!
//! # Input mode
//!
//! Accepts *self-contained* WIT source only — the routine calls
//! [`wit_parser::Resolve::push_str`], which does not touch the
//! filesystem. WIT sources that pull in sibling packages via `use`
//! must be assembled into a single string on the caller's side (or
//! use the native CLI's `wit-to-json --input=<path>` mode, which
//! keeps `push_path` for its `deps/` tree lookup).

use wit_parser::{
    Function, Handle, PackageName, Resolve, Result_, Tuple, Type, TypeDefKind, WorldId, WorldItem,
};

/// Errors returned by [`wit_source_to_json`].
#[derive(thiserror::Error, Debug)]
pub enum WitSourceError {
    /// `wit-parser` rejected the source text.
    #[error("wit parse: {0}")]
    WitParse(String),
    /// `wit-parser` succeeded but no unique world could be selected —
    /// typically "package has more than one world; specify one".
    #[error("wit world: {0}")]
    WorldSelect(String),
}

/// Parse a self-contained WIT source string and emit the JSON manifest.
///
/// `world_choice` picks a specific world by name when the package
/// contains more than one; pass `None` to require the package to have
/// exactly one world.
///
/// # Errors
///
/// * [`WitSourceError::WitParse`] — WIT parse failed.
/// * [`WitSourceError::WorldSelect`] — world selection failed.
pub fn wit_source_to_json(
    source: &str,
    world_choice: Option<&str>,
) -> Result<String, WitSourceError> {
    let mut resolve = Resolve::default();
    let pkg_id = resolve
        .push_str("<input>", source)
        .map_err(|e| WitSourceError::WitParse(format!("{e:#}")))?;
    let world_id = resolve
        .select_world(&[pkg_id], world_choice)
        .map_err(|e| WitSourceError::WorldSelect(format!("{e:#}")))?;
    Ok(emit_json(&resolve, world_id))
}

/// Emit the JSON manifest for an already-parsed [`Resolve`] +
/// [`WorldId`]. Pure function; unit-testable without a real WIT input.
#[must_use]
pub fn emit_json(resolve: &Resolve, world_id: WorldId) -> String {
    let world = &resolve.worlds[world_id];
    let world_name = world.name.clone();
    let package_name = world
        .package
        .and_then(|p| {
            resolve
                .packages
                .get(p)
                .map(|pkg| render_package_name(&pkg.name))
        })
        .unwrap_or_else(|| "<unknown>".to_owned());

    let imports: Vec<serde_json::Value> = world
        .imports
        .iter()
        .map(|(key, item)| entry_json(resolve, key, item))
        .collect();
    let exports: Vec<serde_json::Value> = world
        .exports
        .iter()
        .map(|(key, item)| entry_json(resolve, key, item))
        .collect();

    let value = serde_json::json!({
        "world":   world_name,
        "package": package_name,
        "imports": imports,
        "exports": exports,
    });
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| String::from("{}"))
}

fn render_package_name(name: &PackageName) -> String {
    match &name.version {
        Some(v) => format!("{}:{}@{}", name.namespace, name.name, v),
        None => format!("{}:{}", name.namespace, name.name),
    }
}

fn entry_json(
    resolve: &Resolve,
    key: &wit_parser::WorldKey,
    item: &WorldItem,
) -> serde_json::Value {
    let name = resolve.name_world_key(key);
    let (kind, signature) = match item {
        WorldItem::Interface { id, .. } => ("instance", render_iface_body(resolve, *id)),
        WorldItem::Function(f) => {
            let mut sig = String::from("func");
            append_wit_func(&mut sig, resolve, f);
            ("func", sig)
        }
        WorldItem::Type { .. } => ("type", String::from("type")),
    };
    serde_json::json!({
        "name": name,
        "kind": kind,
        "signature": signature,
    })
}

fn render_iface_body(resolve: &Resolve, iface_id: wit_parser::InterfaceId) -> String {
    let iface = &resolve.interfaces[iface_id];
    let mut out = String::from("interface {\n");
    for (fname, f) in &iface.functions {
        out.push_str("  ");
        out.push_str(fname);
        out.push_str(": func");
        append_wit_func(&mut out, resolve, f);
        out.push_str(";\n");
    }
    out.push('}');
    out
}

fn append_wit_func(out: &mut String, resolve: &Resolve, f: &Function) {
    out.push('(');
    for (i, p) in f.params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&p.name);
        out.push_str(": ");
        out.push_str(&render_wit_type(resolve, &p.ty));
    }
    out.push(')');
    if let Some(r) = &f.result {
        out.push_str(" -> ");
        out.push_str(&render_wit_type(resolve, r));
    }
}

fn render_wit_type(resolve: &Resolve, ty: &Type) -> String {
    match ty {
        Type::Bool => "bool".into(),
        Type::U8 => "u8".into(),
        Type::U16 => "u16".into(),
        Type::U32 => "u32".into(),
        Type::U64 => "u64".into(),
        Type::S8 => "s8".into(),
        Type::S16 => "s16".into(),
        Type::S32 => "s32".into(),
        Type::S64 => "s64".into(),
        Type::F32 => "f32".into(),
        Type::F64 => "f64".into(),
        Type::Char => "char".into(),
        Type::String => "string".into(),
        Type::ErrorContext => "/* error-context */".into(),
        Type::Id(id) => render_wit_typedef(resolve, *id),
    }
}

fn render_wit_typedef(resolve: &Resolve, id: wit_parser::TypeId) -> String {
    let td = &resolve.types[id];
    match &td.kind {
        TypeDefKind::Type(inner) => render_wit_type(resolve, inner),
        TypeDefKind::Handle(Handle::Own(_)) => "own<resource>".into(),
        TypeDefKind::Handle(Handle::Borrow(_)) => "borrow<resource>".into(),
        TypeDefKind::Resource => "resource".into(),
        TypeDefKind::List(t) => format!("list<{}>", render_wit_type(resolve, t)),
        TypeDefKind::Option(t) => format!("option<{}>", render_wit_type(resolve, t)),
        TypeDefKind::Tuple(Tuple { types }) => {
            let inner: Vec<_> = types.iter().map(|t| render_wit_type(resolve, t)).collect();
            format!("tuple<{}>", inner.join(", "))
        }
        TypeDefKind::Result(Result_ { ok, err }) => match (ok, err) {
            (None, None) => "result".into(),
            (Some(o), None) => format!("result<{}>", render_wit_type(resolve, o)),
            (None, Some(e)) => format!("result<_, {}>", render_wit_type(resolve, e)),
            (Some(o), Some(e)) => format!(
                "result<{}, {}>",
                render_wit_type(resolve, o),
                render_wit_type(resolve, e),
            ),
        },
        TypeDefKind::Record(r) => {
            let inner: Vec<_> = r
                .fields
                .iter()
                .map(|f| format!("{}: {}", f.name, render_wit_type(resolve, &f.ty)))
                .collect();
            format!("record {{ {} }}", inner.join(", "))
        }
        TypeDefKind::Variant(v) => {
            let inner: Vec<_> = v
                .cases
                .iter()
                .map(|c| match &c.ty {
                    Some(t) => format!("{}({})", c.name, render_wit_type(resolve, t)),
                    None => c.name.clone(),
                })
                .collect();
            format!("variant {{ {} }}", inner.join(", "))
        }
        TypeDefKind::Enum(e) => {
            let inner: Vec<_> = e.cases.iter().map(|c| c.name.clone()).collect();
            format!("enum {{ {} }}", inner.join(", "))
        }
        TypeDefKind::Flags(f) => {
            let inner: Vec<_> = f.flags.iter().map(|c| c.name.clone()).collect();
            format!("flags {{ {} }}", inner.join(", "))
        }
        TypeDefKind::Future(_)
        | TypeDefKind::Stream(_)
        | TypeDefKind::Map(_, _)
        | TypeDefKind::FixedLengthList(_, _)
        | TypeDefKind::Unknown => td.kind.as_str().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_world_emits_expected_shape() {
        let source = r"
            package example:demo;

            world greeter {
                export greet: func(name: string) -> string;
            }
        ";
        let json = wit_source_to_json(source, None).expect("must parse");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(parsed["world"], "greeter");
        assert_eq!(parsed["package"], "example:demo");
        let exports = parsed["exports"].as_array().unwrap();
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0]["name"], "greet");
        assert_eq!(exports[0]["kind"], "func");
        assert_eq!(exports[0]["signature"], "func(name: string) -> string");
    }
}
