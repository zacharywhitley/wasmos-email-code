//! `wasmcm validate --against <world.wit> <component.wasm>` — check
//! that a component satisfies a declared WIT world.
//!
//! # Model
//!
//! The subcommand parses a WIT source into a
//! [`wit_parser::Resolve`], selects the main package's world, then
//! walks the world's imports and exports. For each declared entry it
//! looks up a matching entry in the component's `imports` / `exports`
//! vector by *extern name*:
//!
//! * `WorldKey::Interface(id)` → `resolve.name_world_key(&key)`, which
//!   yields the qualified `ns:pkg/iface@ver` form the component wire
//!   already carries verbatim on both `import`/`export` lines.
//! * `WorldKey::Name(s)` → the plain kebab-name.
//!
//! Extra imports / exports on the component side are *not* an error —
//! world satisfaction is subtype-style: the component must provide at
//! least what the world declared. That mirrors what tools such as
//! `wasm-tools component targets` accept.
//!
//! # Type-shape comparison
//!
//! Delegated to [`crate::subtype`], which walks both sides of the
//! WIT vs IR tree in tandem, enforcing the Component Model's subtype
//! rules per node kind (records width-subtype, variants width-subtype,
//! tuples exact-length positional, primitives exact, resources by
//! generative identity through a per-run bindings map). See the
//! module docs there for the per-kind semantics.
//!
//! Direction (`Side::Import` vs `Side::Export`) affects only the
//! interface-level "must contain" relationship — the per-function
//! subtype check itself is direction-agnostic.
//!
//! # Diagnostics
//!
//! Diagnostics are collected into a `Vec<Issue>` and joined into a
//! single error at the top of the call. Three shapes:
//!
//! * `missing import <name>` / `missing export <name>`
//! * `<import|export> <name> type mismatch: <path-scoped reason>`
//! * `error: <path>.wit references external packages that require a
//!   WIT deps/ tree` — surfaced when [`wit_parser::Resolve::push_path`]
//!   fails on a bare `.wit` file that pulls in `use wasi:io/…` etc.
//!   (see [`missing_deps_hint`]).
//!
//! `missing export foo` is what the negative test asserts on.

use std::fmt::Write as _;
use std::path::Path;

use wasmcm_ir::{
    Component, ComponentTypeExtern, Export, ExternName, ExternType, FuncType, Import,
    InstanceTypeBody, InstanceTypeDecl, SortIdx, TypeDef,
};
use wit_parser::{Function, Resolve, WorldId, WorldItem};

use crate::subtype::{subtype_func, Ctx as SubtypeCtx};
use crate::wit::{resolve_func, resolve_instance_body, resolve_scoped};

/// Public entry point — read `component_path`, parse `wit_path`, and
/// check that the component satisfies the declared world.
///
/// # Errors
///
/// * [`AgainstError::Io`] — file read failed.
/// * [`AgainstError::Parse`] — component-parse failed.
/// * [`AgainstError::WitParse`] — WIT file parse failed.
/// * [`AgainstError::WitWorld`] — no unique world could be selected.
/// * [`AgainstError::Mismatch`] — one or more world-satisfaction
///   diagnostics were produced.
pub fn validate_against(
    component_path: &Path,
    wit_path: &Path,
) -> Result<(), AgainstError> {
    let bytes = std::fs::read(component_path)?;
    let component = wasmcm_parser::parse(&bytes)?;

    let mut resolve = Resolve::default();
    let (pkg_id, _sources) = resolve.push_path(wit_path).map_err(|e| {
        // wit-parser's failure on a standalone `.wit` that pulls in
        // `use wasi:io/poll` etc. is a raw "package not found" message —
        // upgrade it to a hint that names the offending `use` clauses
        // and points at the deps/ layout. See `missing_deps_hint`.
        let raw = format!("{e:#}");
        if let Some(hint) = missing_deps_hint(wit_path, &raw) {
            AgainstError::WitParse(hint)
        } else {
            AgainstError::WitParse(raw)
        }
    })?;
    let world_id = resolve
        .select_world(&[pkg_id], None)
        .map_err(|e| AgainstError::WitWorld(format!("{e:#}")))?;

    let issues = compare_world(&resolve, world_id, &component);
    if issues.is_empty() {
        Ok(())
    } else {
        Err(AgainstError::Mismatch(issues))
    }
}

/// If `err` looks like wit-parser's "unresolved package" bail on a
/// standalone `.wit` that has `use ns:pkg/…` clauses, build the
/// actionable "you need a deps/ tree" message. Returns `None` otherwise
/// so the caller falls back on the raw error text.
///
/// The heuristic:
/// * the input path must be a `.wit` file (not a directory);
/// * the wit-parser error string must contain a marker word we've seen
///   on unresolved dependencies (`unresolved`, `not found`, `unknown`);
/// * scan the file text for `use <ns>:<pkg>/…;` clauses so the hint
///   can list what triggered the failure.
///
/// The output message intentionally suggests the `wit-parser`
/// on-disk layout the CLI accepts today — a sibling `deps/` directory
/// per external package.
///
/// `raw_err` is the already-rendered `format!("{e:#}")` of the
/// wit-parser error — the caller pre-renders it so this fn stays
/// dependency-free of `anyhow`.
fn missing_deps_hint(path: &Path, raw_err: &str) -> Option<String> {
    // Only trigger on single-file `.wit` inputs.
    if path.is_dir() {
        return None;
    }
    if path.extension().and_then(|e| e.to_str()) != Some("wit") {
        return None;
    }
    let lower = raw_err.to_ascii_lowercase();
    if !(lower.contains("unresolved")
        || lower.contains("not found")
        || lower.contains("unknown")
        || lower.contains("no package"))
    {
        return None;
    }
    // Best-effort scrape of `use ns:pkg/…;` / `import ns:pkg/…;` /
    // `export ns:pkg/…;` — we don't need to be grammatically strict,
    // just enough for the hint's "found:" line. Only clauses that
    // reference a qualified name (contain `:`) are picked up; bare
    // world-scope `import foo: func()` is ignored.
    let src = std::fs::read_to_string(path).ok()?;
    let mut uses: Vec<String> = Vec::new();
    for line in src.lines() {
        let t = line.trim();
        let rest = t
            .strip_prefix("use ")
            .or_else(|| t.strip_prefix("import "))
            .or_else(|| t.strip_prefix("export "));
        let Some(rest) = rest else { continue };
        let end = rest.find([';', '{']).unwrap_or(rest.len());
        let name = rest[..end].trim();
        if name.is_empty() || !name.contains(':') {
            continue;
        }
        if !uses.iter().any(|u| u == name) {
            uses.push(name.to_owned());
        }
    }
    if uses.is_empty() {
        return None;
    }
    // Derive a plausible deps/ path per use clause: `wasi:io/poll` →
    // `deps/wasi-io/` (contains `poll.wit`).
    let mut dep_dirs: Vec<String> = Vec::new();
    for u in &uses {
        // Strip an `@ver` tail if present.
        let head = u.split('@').next().unwrap_or(u);
        // `ns:pkg[/iface]` → `ns-pkg`.
        let pkg = head.split('/').next().unwrap_or(head);
        let dashed = pkg.replace(':', "-");
        if !dep_dirs.iter().any(|d| d == &dashed) {
            dep_dirs.push(dashed);
        }
    }
    let disp = path.display();
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("world.wit");
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{disp} references external packages that require a WIT deps/ tree"
    );
    let _ = writeln!(out, "     found:  {}", uses.join(", "));
    out.push_str("     hint:   place ");
    out.push_str(file_name);
    out.push_str(" inside a directory tree like:\n");
    out.push_str("             my-wit/\n");
    let _ = writeln!(out, "               {file_name}");
    for d in &dep_dirs {
        let _ = writeln!(out, "               deps/{d}/");
    }
    out.push_str("             then run: wasmcm validate --against my-wit/ ...");
    Some(out)
}

/// Error surface for `--against` — mirrors `wit.rs`'s `WitError` shape.
#[derive(thiserror::Error, Debug)]
pub enum AgainstError {
    /// Component parse failed.
    #[error(transparent)]
    Parse(#[from] wasmcm_parser::ParseError),
    /// File read failed.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// `wit-parser` failed to parse the `--against` file.
    #[error("wit parse: {0}")]
    WitParse(String),
    /// `wit-parser` succeeded but no unique world could be selected.
    #[error("wit world: {0}")]
    WitWorld(String),
    /// World-satisfaction diagnostics — one per missing / mismatched
    /// import or export.
    #[error("component does not satisfy declared world:\n  {}", .0.join("\n  "))]
    Mismatch(Vec<String>),
}

/// Walk both sides of the world and produce a flat diagnostic list.
///
/// A single [`SubtypeCtx`] is threaded across every extern in the
/// world so resource-identity bindings accumulate: if the WIT world
/// exposes `resource foo` inside interface A and re-uses it in a
/// function on interface B, the two must resolve to the same IR
/// `ResourceId`.
fn compare_world(resolve: &Resolve, world_id: WorldId, c: &Component) -> Vec<String> {
    let mut out = Vec::new();
    let world = &resolve.worlds[world_id];
    let mut ctx = SubtypeCtx::new(resolve, c);

    for (key, item) in &world.imports {
        let name = resolve.name_world_key(key);
        match find_component_import(c, &name) {
            None => out.push(format!("missing import `{name}`")),
            Some(imp) => {
                if let Some(mismatch) = compare_extern(
                    &mut ctx,
                    item,
                    Some(&imp.ty),
                    None,
                    &name,
                    Side::Import,
                ) {
                    out.push(mismatch);
                }
            }
        }
    }

    for (key, item) in &world.exports {
        let name = resolve.name_world_key(key);
        match find_component_export(c, &name) {
            None => out.push(format!("missing export `{name}`")),
            Some(exp) => {
                if let Some(mismatch) = compare_extern(
                    &mut ctx,
                    item,
                    exp.ascribed.as_ref(),
                    Some(&exp.target),
                    &name,
                    Side::Export,
                ) {
                    out.push(mismatch);
                }
            }
        }
    }

    out
}

/// Which side of the world → component check we're on. Affects both
/// the diagnostic label and the direction of the interface-member
/// subtype check (see [`compare_interface`]).
#[derive(Copy, Clone, Eq, PartialEq)]
enum Side {
    Import,
    Export,
}

impl Side {
    fn label(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::Export => "export",
        }
    }
}

/// Locate a component-side import by exact extern-name match.
///
/// Exact match is what `wit-parser` guarantees via
/// [`Resolve::name_world_key`] — both sides carry the fully qualified
/// `ns:pkg/iface@ver` string.
fn find_component_import<'a>(c: &'a Component, name: &str) -> Option<&'a Import> {
    c.imports.iter().find(|i| extern_name_eq(&i.name, name))
}

/// Companion to [`find_component_import`] on the export side.
fn find_component_export<'a>(c: &'a Component, name: &str) -> Option<&'a Export> {
    c.exports.iter().find(|e| extern_name_eq(&e.name, name))
}

fn extern_name_eq(n: &ExternName, target: &str) -> bool {
    n.name.as_ref() == target
}

/// Kind-check and (for interfaces / funcs) structural-shape-check a
/// single WIT world item against a component-side extern.
///
/// Returns `Some(diagnostic)` on mismatch, `None` on match.
///
/// Exports frequently arrive with `ir_ty = None` because the
/// component leaves the extern-type ascription off the `export`
/// decl. When that happens the caller supplies the export target's
/// [`SortIdx`] via `ir_export_target` so the kind-level check
/// (`interface` / `func`) can still succeed — the deep member walk
/// is skipped for that path (documented limitation).
fn compare_extern(
    ctx: &mut SubtypeCtx<'_>,
    wit_item: &WorldItem,
    ir_ty: Option<&ExternType>,
    ir_export_target: Option<&SortIdx>,
    name: &str,
    side: Side,
) -> Option<String> {
    let side_label = side.label();
    let c = ctx.component;

    // Match on the explicit ascription first; it carries a typeidx
    // we can dereference to a body.
    match (wit_item, ir_ty) {
        (WorldItem::Interface { id, .. }, Some(ExternType::Instance(iidx))) => {
            let Some(body) = resolve_instance_body(c, *iidx) else {
                return Some(format!(
                    "{side_label} `{name}` kind mismatch: WIT declared interface, component instance body unresolved",
                ));
            };
            return compare_interface(ctx, *id, body, name, side);
        }
        (WorldItem::Function(wit_fn), Some(ExternType::Func(fidx))) => {
            let Some(ir_fn) = resolve_func(c, *fidx) else {
                return Some(format!(
                    "{side_label} `{name}` kind mismatch: WIT declared func, component func body unresolved",
                ));
            };
            return compare_func(ctx, wit_fn, &[], ir_fn, name, side_label);
        }
        (WorldItem::Type { .. }, Some(ExternType::Type(_))) => return None,
        (_, Some(_)) => {
            return Some(format!(
                "{side_label} `{name}` kind mismatch: WIT declared {}, component has {}",
                wit_kind_label(wit_item),
                ir_kind_label(ir_ty),
            ));
        }
        (_, None) => {} // fall through to the SortIdx-based check
    }

    // No ascribed extern-type — fall back on the export target's
    // sort. Kind-only match, no member walk. See module docs.
    match (wit_item, ir_export_target) {
        (WorldItem::Interface { .. }, Some(SortIdx::Instance(_)))
        | (WorldItem::Function(_), Some(SortIdx::Func(_)))
        | (WorldItem::Type { .. }, Some(SortIdx::Type(_))) => None,
        _ => Some(format!(
            "{side_label} `{name}` kind mismatch: WIT declared {}, component has {}",
            wit_kind_label(wit_item),
            sort_kind_label(ir_export_target),
        )),
    }
}

fn sort_kind_label(s: Option<&SortIdx>) -> &'static str {
    match s {
        Some(SortIdx::Instance(_)) => "instance",
        Some(SortIdx::Func(_)) => "func",
        Some(SortIdx::Type(_)) => "type",
        Some(SortIdx::Component(_)) => "component",
        Some(SortIdx::CoreModule(_)) => "core-module",
        Some(SortIdx::Value(_)) => "value",
        Some(SortIdx::CoreFunc(_)) => "core-func",
        Some(SortIdx::CoreTable(_)) => "core-table",
        Some(SortIdx::CoreMem(_)) => "core-mem",
        Some(SortIdx::CoreGlobal(_)) => "core-global",
        Some(SortIdx::CoreTag(_)) => "core-tag",
        Some(SortIdx::CoreType(_)) => "core-type",
        Some(SortIdx::CoreInstance(_)) => "core-instance",
        None => "<unknown>",
    }
}

fn wit_kind_label(item: &WorldItem) -> &'static str {
    match item {
        WorldItem::Interface { .. } => "interface",
        WorldItem::Function(_) => "func",
        WorldItem::Type { .. } => "type",
    }
}

fn ir_kind_label(ty: Option<&ExternType>) -> &'static str {
    match ty {
        Some(ExternType::Instance(_)) => "instance",
        Some(ExternType::Func(_)) => "func",
        Some(ExternType::Type(_)) => "type",
        Some(ExternType::Component(_)) => "component",
        Some(ExternType::CoreModule(_)) => "core-module",
        Some(ExternType::Value(_)) => "value",
        None => "<unascribed>",
    }
}

/// Structural check of an interface body against the WIT-declared
/// interface. The direction of the "must contain" relationship flips
/// with `side`:
///
/// * `Side::Export` — the component provides the interface. Every
///   function declared in the WIT interface must be present in the
///   component's body (with a matching signature); extras on the
///   component side are OK.
/// * `Side::Import` — the component consumes the interface. Every
///   function the component's body actually references must be
///   present in the WIT interface (with a matching signature); the
///   component may use a subset. This is the standard component
///   model subtype rule for imports.
///
/// Non-function members (resources, `type` decls) contribute nothing
/// to the check here — they're covered by the top-level kind match
/// and, transitively, by any `own<>` / `borrow<>` reference from a
/// function signature.
fn compare_interface(
    ctx: &mut SubtypeCtx<'_>,
    iface_id: wit_parser::InterfaceId,
    body: &InstanceTypeBody,
    iface_name: &str,
    side: Side,
) -> Option<String> {
    let side_label = side.label();
    let (ir_members, ir_resources) = collect_ir_members(ctx.component, body);

    let mut diags = Vec::new();
    check_resource_names(ctx, iface_id, iface_name, side_label, side, &ir_resources, &mut diags);
    check_interface_members(ctx, iface_id, iface_name, side_label, side, &ir_members, &mut diags);

    if diags.is_empty() {
        None
    } else {
        Some(diags.join("; "))
    }
}

/// One entry in the `ir_members` map — a resolved [`FuncType`] plus
/// the local-type scope needed to walk any `ValType::Ref` chains in
/// its signature.
type IrMember<'a> = (&'a FuncType, Vec<&'a TypeDef>);
/// The `name -> IrMember` map returned by [`collect_ir_members`].
type IrMemberMap<'a> = std::collections::HashMap<&'a str, IrMember<'a>>;
/// The set of resource-export names returned by [`collect_ir_members`].
type IrResourceSet<'a> = std::collections::HashSet<&'a str>;

/// Walk an [`InstanceTypeBody`] in wire order, collecting:
///
/// * `ir_members` — every export line whose target resolves to a
///   [`FuncType`], keyed on the export name and paired with the
///   local-type scope needed to resolve `ValType::Ref` chains later.
/// * `ir_resources` — the set of export names whose target resolves
///   to a resource (either `type foo = <resource>` via `TypeBound::Eq`
///   or `type foo (sub resource)` via `TypeBound::SubResource`).
fn collect_ir_members<'body, 'c: 'body>(
    c: &'c Component,
    body: &'body InstanceTypeBody,
) -> (IrMemberMap<'body>, IrResourceSet<'body>) {
    let mut ir_members = std::collections::HashMap::new();
    let mut ir_resources = std::collections::HashSet::new();
    let mut local_types: Vec<&TypeDef> = Vec::new();
    for decl in &body.decls {
        match decl {
            InstanceTypeDecl::Type(td) => local_types.push(td),
            InstanceTypeDecl::Export {
                name,
                ty: ComponentTypeExtern::Func(fidx),
            } => {
                if let Some(TypeDef::Func(f)) = resolve_scoped(c, &local_types, *fidx) {
                    if let Some(label) = c.strings.get(*name) {
                        ir_members.insert(label, (f, local_types.clone()));
                    }
                }
            }
            InstanceTypeDecl::Export {
                name,
                ty: ComponentTypeExtern::Type(bound),
            } => {
                let is_resource = match bound {
                    wasmcm_ir::TypeBound::Eq(idx) => matches!(
                        resolve_scoped(c, &local_types, *idx),
                        Some(TypeDef::Resource(_))
                    ),
                    wasmcm_ir::TypeBound::SubResource => true,
                };
                if is_resource {
                    if let Some(label) = c.strings.get(*name) {
                        ir_resources.insert(label);
                    }
                }
            }
            _ => {}
        }
    }
    (ir_members, ir_resources)
}

/// Cross-check the interface's resource declarations. Every WIT
/// `resource` must be declared under the same name on the IR side;
/// extras in the IR body are OK for exports and flagged for imports.
fn check_resource_names(
    ctx: &SubtypeCtx<'_>,
    iface_id: wit_parser::InterfaceId,
    iface_name: &str,
    side_label: &str,
    side: Side,
    ir_resources: &IrResourceSet<'_>,
    diags: &mut Vec<String>,
) {
    let iface = &ctx.resolve.interfaces[iface_id];
    let wit_resource_names: Vec<&str> = iface
        .types
        .iter()
        .filter_map(|(n, tid)| {
            matches!(
                ctx.resolve.types[*tid].kind,
                wit_parser::TypeDefKind::Resource
            )
            .then_some(n.as_str())
        })
        .collect();
    for rname in &wit_resource_names {
        if !ir_resources.contains(rname) {
            let mut ir_names: Vec<&str> = ir_resources.iter().copied().collect();
            ir_names.sort_unstable();
            let ir_hint = if ir_names.is_empty() {
                "(component declares no resources here)".to_owned()
            } else {
                format!("component declares: {}", ir_names.join(", "))
            };
            diags.push(format!(
                "{side_label} `{iface_name}` resource mismatch: WIT declared `resource {rname}`, {ir_hint}",
            ));
        }
    }
    if side == Side::Import {
        for ir_name in ir_resources {
            if !wit_resource_names.iter().any(|n| n == ir_name) {
                diags.push(format!(
                    "{side_label} `{iface_name}` uses resource `{ir_name}` not declared in WIT interface",
                ));
            }
        }
    }
}

/// Walk interface member functions per `side`:
///
/// * `Side::Export` — iterate the WIT's declared functions and demand
///   each one is present on the IR side with a compatible signature.
/// * `Side::Import` — iterate the IR side's referenced functions and
///   demand each one is declared in the WIT (component may use a
///   subset).
fn check_interface_members(
    ctx: &mut SubtypeCtx<'_>,
    iface_id: wit_parser::InterfaceId,
    iface_name: &str,
    side_label: &str,
    side: Side,
    ir_members: &IrMemberMap<'_>,
    diags: &mut Vec<String>,
) {
    match side {
        Side::Export => {
            let names: Vec<&str> = ctx.resolve.interfaces[iface_id]
                .functions
                .keys()
                .map(String::as_str)
                .collect();
            for fname in names {
                let wit_fn = &ctx.resolve.interfaces[iface_id].functions[fname];
                let Some((ir_fn, ir_locals)) = ir_members.get(fname) else {
                    diags.push(format!(
                        "{side_label} `{iface_name}` missing member func `{fname}`",
                    ));
                    continue;
                };
                if let Some(msg) =
                    compare_func(ctx, wit_fn, ir_locals, ir_fn, fname, "interface member")
                {
                    diags.push(format!("{side_label} `{iface_name}` {msg}"));
                }
            }
        }
        Side::Import => {
            let names: Vec<&str> = ir_members.keys().copied().collect();
            for fname in names {
                let (ir_fn, ir_locals) = ir_members[fname].clone();
                let iface = &ctx.resolve.interfaces[iface_id];
                let Some(wit_fn) = iface.functions.get(fname) else {
                    diags.push(format!(
                        "{side_label} `{iface_name}` uses member func `{fname}` not declared in WIT interface",
                    ));
                    continue;
                };
                if let Some(msg) =
                    compare_func(ctx, wit_fn, &ir_locals, ir_fn, fname, "interface member")
                {
                    diags.push(format!("{side_label} `{iface_name}` {msg}"));
                }
            }
        }
    }
}

/// Compare a WIT [`Function`] with an IR [`FuncType`] via the
/// structural subtype checker in [`crate::subtype`]. Threads the
/// caller-provided [`SubtypeCtx`] so resource identity accumulated by
/// prior comparisons carries into this one.
fn compare_func(
    ctx: &mut SubtypeCtx<'_>,
    wit_fn: &Function,
    ir_locals: &[&TypeDef],
    ir_fn: &FuncType,
    label: &str,
    side: &str,
) -> Option<String> {
    subtype_func(wit_fn, ir_fn, ir_locals, ctx)
        .err()
        .map(|m| format!("{side} `{label}` type mismatch: {}", m.render()))
}

#[cfg(test)]
mod tests {
    //! CLI-level unit tests focused on the pieces of `validate_against`
    //! that don't need a real wasm binary — the missing-deps hint and
    //! the interface-level resource-name cross-check.
    //!
    //! End-to-end coverage that shells out to the compiled binary
    //! lives in `tests/validate_against.rs`.
    use super::*;
    use wasmcm_ir::{
        Component, CoreValType, DefValType, DefinedResource, FuncType, InstanceTypeBody,
        InstanceTypeDecl, ResourceId, ResourceType, TypeBound, TypeDef, TypeIdx, ValType,
    };

    // -- (2c) missing_deps_hint: happy path ---

    #[test]
    fn missing_deps_hint_on_bare_wit_with_uses_produces_actionable_message() {
        let tmp = std::env::temp_dir().join(format!(
            "wasmcm-validate-hint-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos()),
        ));
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("world.wit");
        std::fs::write(
            &path,
            "package fake:demo;\n\
             world w {\n\
                 use wasi:io/poll@0.2.3;\n\
                 use wasi:clocks/wall-clock@0.2.3;\n\
                 export tick: func();\n\
             }\n",
        )
        .unwrap();

        // Simulate the raw wit-parser bail — the exact string wit-parser
        // produces on an unresolved package always contains one of the
        // phrases we probe for. We use the "not found" variant here.
        let raw = "package wasi:io not found among known packages";
        let hint = missing_deps_hint(&path, raw).expect("hint should fire");
        assert!(hint.contains("deps/"), "hint missing deps/ layout: {hint}");
        assert!(hint.contains("wasi:io/poll"), "hint missing use clause: {hint}");
        assert!(hint.contains("wasi:clocks/wall-clock"), "hint missing use clause: {hint}");
        assert!(hint.contains("deps/wasi-io/"), "hint missing dep dir: {hint}");
        assert!(hint.contains("deps/wasi-clocks/"), "hint missing dep dir: {hint}");
    }

    // -- (2c) missing_deps_hint: no-op path — unrelated error should
    //    fall through so the caller still surfaces the raw text ---

    #[test]
    fn missing_deps_hint_returns_none_when_error_string_is_unrelated() {
        let tmp = std::env::temp_dir().join("wasmcm-validate-hint-noop");
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("world.wit");
        std::fs::write(&path, "package fake:demo;\nworld w {}\n").unwrap();
        let raw = "some totally unrelated parse error";
        assert!(missing_deps_hint(&path, raw).is_none());
    }

    // -- (2b) resource identity: WIT declares `resource foo`, IR
    //    exports `resource bar` under the same interface — must be
    //    flagged and both names must appear in the diagnostic. ---

    #[test]
    fn interface_resource_name_mismatch_reports_both_names() {
        // --- IR side: synthetic instance body containing
        //     resource `bar` + a func `use-foo: func(f: borrow<bar>)`.
        let mut component = Component::empty(0);
        let bar_str = component.strings.intern("bar");
        let use_foo_str = component.strings.intern("use-foo");
        let f_param_str = component.strings.intern("f");

        let resource_td = TypeDef::Resource(ResourceType::Defined(DefinedResource {
            id: ResourceId::new(0, 0),
            rep: CoreValType::I32,
            dtor: None,
        }));
        let borrow_td = TypeDef::Defined(DefValType::Borrow(TypeIdx(0)));
        let func_td = TypeDef::Func(FuncType {
            params: Box::new([(f_param_str, ValType::Ref(TypeIdx(1)))]),
            result: None,
            is_async: false,
        });

        let body = InstanceTypeBody {
            decls: Box::new([
                InstanceTypeDecl::Type(Box::new(resource_td)),
                InstanceTypeDecl::Type(Box::new(borrow_td)),
                InstanceTypeDecl::Type(Box::new(func_td)),
                InstanceTypeDecl::Export {
                    name: bar_str,
                    ty: ComponentTypeExtern::Type(TypeBound::Eq(TypeIdx(0))),
                },
                InstanceTypeDecl::Export {
                    name: use_foo_str,
                    ty: ComponentTypeExtern::Func(TypeIdx(2)),
                },
            ]),
        };

        // --- WIT side: interface with `resource foo` and a matching
        //     use-foo func.
        let mut resolve = Resolve::default();
        let _ = resolve
            .push_str(
                "<test>",
                "package t:t;\n\
                 interface x {\n\
                     resource foo;\n\
                     use-foo: func(f: borrow<foo>);\n\
                 }\n\
                 world w {\n\
                     export x;\n\
                 }\n",
            )
            .expect("wit push_str");
        let (iface_id, _) = resolve
            .interfaces
            .iter()
            .find(|(_, i)| i.name.as_deref() == Some("x"))
            .expect("interface x");

        let mut ctx = SubtypeCtx::new(&resolve, &component);
        let diag = compare_interface(&mut ctx, iface_id, &body, "x", Side::Export)
            .expect("resource-name mismatch must produce a diagnostic");
        assert!(diag.contains("foo"), "diag should mention WIT name `foo`: {diag}");
        assert!(diag.contains("bar"), "diag should mention IR name `bar`: {diag}");
        assert!(
            diag.contains("resource"),
            "diag should be labelled a resource mismatch: {diag}",
        );
    }
}

