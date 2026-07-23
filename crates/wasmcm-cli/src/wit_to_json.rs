//! `wasmcm wit-to-json` — parse WIT source (from stdin or a file
//! path) and emit the same JSON manifest schema as `inspect --wit
//! --format=json`.
//!
//! The intended consumer is the Java `WitIntrospector.fromWitSource`
//! helper: Java shells out to this subcommand instead of linking
//! `wit-parser` into the JVM. That keeps the Rust CLI as the sole
//! owner of `wit-parser` and lets Java express expected-world specs
//! in raw WIT text, not just the `WorldManifest` DTO.
//!
//! # Input modes
//!
//! * `--input=stdin` — read WIT source verbatim from stdin, feed it
//!   through [`wit_parser::Resolve::push_str`]. This does *not*
//!   touch the filesystem, so transitive `use` clauses across
//!   packages will not resolve (see limitations).
//! * `--input=<path>` — delegate to [`wit_parser::Resolve::push_path`],
//!   which honors a `deps/` tree next to the file.
//!
//! # World selection
//!
//! `--world <name>` picks a specific world; omitted, the module
//! defers to [`wit_parser::Resolve::select_world`] with `None` — that
//! succeeds when the package contains exactly one world and errors
//! otherwise with a listing.
//!
//! # Output
//!
//! Byte-for-shape identical to what `inspect --wit --format=json`
//! emits for the equivalent component:
//!
//! ```json
//! {
//!   "world":   "<world name from the WIT>",
//!   "package": "<ns:pkg[@ver]>",
//!   "imports": [{"name": "…", "kind": "instance|func|type", "signature": "…"}],
//!   "exports": [ ... same shape ... ]
//! }
//! ```
//!
//! Signature strings intentionally mirror the IR-side renderer in
//! `wit.rs` so a round-trip diff (WIT → JSON via this path, wasm →
//! JSON via `inspect --wit --format=json`) has a fighting chance of
//! being textually equal for the primitive-func / simple-interface
//! surface both renderers agree on.
//!
//! # Limitations
//!
//! The stdin form only accepts *self-contained* WIT: any `use`
//! clause pulling from a sibling package will fail during
//! [`wit_parser::Resolve::push_str`] because there is no filesystem
//! lookup path. Callers with a WIT tree that has transitive `use`
//! deps should pass `--input=<file-in-a-tree>` (the file's parent
//! `deps/` will be searched by wit-parser) or use the existing
//! `validate --against <wit-tree>` flow that already accepts a
//! directory root.

use std::io::Read;
use std::path::PathBuf;

use wit_parser::{
    Function, Handle, PackageName, Resolve, Result_, Tuple, Type, TypeDefKind, WorldId, WorldItem,
};

/// Argument container for [`run`] — mirrors the CLI flag grammar
/// (`--input=stdin` | `--input=<path>`).
pub enum Input {
    Stdin,
    Path(PathBuf),
}

/// Error surface for `wit-to-json`. Kept separate from `WitError` /
/// `AgainstError` so the exit-code mapping in `main.rs` can route
/// each independently.
#[derive(thiserror::Error, Debug)]
pub enum WitToJsonError {
    /// File read (or stdin drain) failed.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// `wit-parser` rejected the source text.
    #[error("wit parse: {0}")]
    WitParse(String),
    /// `wit-parser` succeeded but no unique world could be selected —
    /// typically "package has more than one world; pass `--world`".
    #[error("wit world: {0}")]
    WorldSelect(String),
}

/// Public entry point: parse the requested input, select a world,
/// and print the JSON manifest to stdout.
pub fn run(input: Input, world_choice: Option<&str>) -> Result<(), WitToJsonError> {
    let (resolve, pkg_id) = match input {
        Input::Stdin => {
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            // The virtual path is only used for error messages; a
            // recognizable placeholder makes stdin diagnostics grep-
            // greppable.
            let mut resolve = Resolve::default();
            let pkg = resolve
                .push_str("<stdin>", &buf)
                .map_err(|e| WitToJsonError::WitParse(format!("{e:#}")))?;
            (resolve, pkg)
        }
        Input::Path(path) => {
            let mut resolve = Resolve::default();
            let (pkg, _sources) = resolve
                .push_path(&path)
                .map_err(|e| WitToJsonError::WitParse(format!("{e:#}")))?;
            (resolve, pkg)
        }
    };
    let world_id = resolve
        .select_world(&[pkg_id], world_choice)
        .map_err(|e| WitToJsonError::WorldSelect(format!("{e:#}")))?;

    let json = emit_json(&resolve, world_id);
    println!("{json}");
    Ok(())
}

/// Emit the JSON manifest as an owned string — pure function on a
/// resolved [`Resolve`] + [`WorldId`] so it can be unit-tested
/// without shelling out to `cargo run`.
pub(crate) fn emit_json(resolve: &Resolve, world_id: WorldId) -> String {
    let world = &resolve.worlds[world_id];
    let world_name = world.name.clone();
    let package_name = world
        .package
        .and_then(|p| resolve.packages.get(p).map(|pkg| render_package_name(&pkg.name)))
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

/// Render one world-imports / world-exports entry to a JSON object
/// matching the IR-side `ExternEntry` shape (`{name, kind, signature}`).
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

/// Emit `interface { … }` body — mirrors the layout `wit.rs`
/// produces for the JSON signature field on `kind=instance`. Members
/// print as `  <name>: func(…);` at a fixed 2-space indent.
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

/// Append the parenthesized parameter list (and optional `-> ret`)
/// for a WIT [`Function`]. Same rendering the `validate --against`
/// canonical-shape check uses, kept private here to avoid coupling
/// the two modules through a `pub(crate)` on the other side.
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
        TypeDefKind::Result(Result_ { ok, err }) => {
            match (ok, err) {
                (None, None) => "result".into(),
                (Some(o), None) => format!("result<{}>", render_wit_type(resolve, o)),
                (None, Some(e)) => format!("result<_, {}>", render_wit_type(resolve, e)),
                (Some(o), Some(e)) => format!(
                    "result<{}, {}>",
                    render_wit_type(resolve, o),
                    render_wit_type(resolve, e),
                ),
            }
        }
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

    fn parse_stdin_like(source: &str) -> (Resolve, WorldId) {
        let mut resolve = Resolve::default();
        let pkg = resolve
            .push_str("<test>", source)
            .expect("test WIT source should parse");
        let world = resolve
            .select_world(&[pkg], None)
            .expect("test WIT source should have exactly one world");
        (resolve, world)
    }

    #[test]
    fn minimal_world_emits_expected_json_shape() {
        let source = r"
            package example:demo;

            world greeter {
                export greet: func(name: string) -> string;
            }
        ";
        let (resolve, world) = parse_stdin_like(source);
        let json = emit_json(&resolve, world);
        let parsed: serde_json::Value =
            serde_json::from_str(&json).expect("emit_json must produce valid JSON");
        assert_eq!(parsed["world"], "greeter");
        assert_eq!(parsed["package"], "example:demo");
        assert!(parsed["imports"].is_array());
        assert!(parsed["exports"].is_array());
        assert_eq!(parsed["imports"].as_array().unwrap().len(), 0);
        let exports = parsed["exports"].as_array().unwrap();
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0]["name"], "greet");
        assert_eq!(exports[0]["kind"], "func");
        assert_eq!(exports[0]["signature"], "func(name: string) -> string");
    }

    #[test]
    fn interface_body_names_member_functions() {
        let source = r"
            package example:demo;

            interface math {
                add: func(x: u32, y: u32) -> u32;
                identity: func(x: u32) -> u32;
            }

            world calc {
                export math;
            }
        ";
        let (resolve, world) = parse_stdin_like(source);
        let json = emit_json(&resolve, world);
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        let exports = parsed["exports"].as_array().unwrap();
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0]["kind"], "instance");
        let sig = exports[0]["signature"].as_str().unwrap();
        assert!(sig.starts_with("interface {"), "signature was: {sig}");
        assert!(sig.contains("add: func(x: u32, y: u32) -> u32;"), "{sig}");
        assert!(sig.contains("identity: func(x: u32) -> u32;"), "{sig}");
    }
}
