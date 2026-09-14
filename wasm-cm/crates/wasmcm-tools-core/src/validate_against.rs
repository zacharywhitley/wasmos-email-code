//! `wasmcm validate --against <world.wit> <component.wasm>` — check
//! that a component satisfies a declared WIT world.
//!
//! Extracted from `wasmcm-cli/src/validate_against.rs`. The
//! path-and-`push_path`-driven wrapper (plus the filesystem-flavored
//! "missing deps/" hint) stay in the CLI; the pure walker and its
//! diagnostic assembly live here so the `wasmcm-tools-guest` component
//! can offer `validate-against` over `wasmos:tools/introspection`.
//!
//! # Model
//!
//! Callers supply a component-byte slice plus either self-contained
//! WIT-source text (via [`validate_against_source`]) or a pre-parsed
//! [`Resolve`] + [`WorldId`] (via [`validate_against_resolve`]). The
//! walker iterates the world's imports/exports, finds the matching
//! component-side extern by exact name, and hands each pair to
//! [`crate::subtype::subtype_func`] for the structural check.
//!
//! Extra imports/exports on the component side are *not* an error —
//! world satisfaction is subtype-style: the component must provide at
//! least what the world declared.

use wasmcm_ir::{
    Component, ComponentTypeExtern, Export, ExternName, ExternType, FuncType, Import,
    InstanceTypeBody, InstanceTypeDecl, SortIdx, TypeDef,
};
use wit_parser::{Function, Resolve, WorldId, WorldItem};

use crate::ir_helpers::{resolve_func, resolve_instance_body, resolve_scoped};
use crate::subtype::{subtype_func, Ctx as SubtypeCtx};

/// Errors returned by [`validate_against_source`] /
/// [`validate_against_resolve`].
///
/// The CLI's own path-based wrapper wraps this in a superset enum
/// that adds `Io`; the guest maps each variant to its `Display`
/// output for the `result<_, string>` return.
#[derive(thiserror::Error, Debug)]
pub enum AgainstError {
    /// Component parse failed.
    #[error(transparent)]
    Parse(#[from] wasmcm_parser::ParseError),
    /// `wit-parser` failed to parse the `--against` source.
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

/// Parse both sides from bytes/text and check the component satisfies
/// the WIT-declared world.
///
/// The WIT source must be *self-contained* — [`Resolve::push_str`]
/// does not touch the filesystem. Sources with `use ns:pkg/…` clauses
/// must be assembled on the caller's side (or use the CLI's
/// path-based wrapper, which calls [`Resolve::push_path`] and honors
/// a sibling `deps/` tree).
///
/// # Errors
///
/// * [`AgainstError::Parse`] — component parse failed.
/// * [`AgainstError::WitParse`] — WIT parse failed.
/// * [`AgainstError::WitWorld`] — no unique world could be selected.
/// * [`AgainstError::Mismatch`] — one or more world-satisfaction
///   diagnostics were produced.
pub fn validate_against_source(
    component_bytes: &[u8],
    wit_source: &str,
) -> Result<(), AgainstError> {
    let component = wasmcm_parser::parse(component_bytes)?;
    let mut resolve = Resolve::default();
    let pkg_id = resolve
        .push_str("<input>", wit_source)
        .map_err(|e| AgainstError::WitParse(format!("{e:#}")))?;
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

/// Variant that takes an already-parsed [`Resolve`] and [`WorldId`] —
/// used by the CLI wrapper so its `push_path` (with `deps/` tree
/// support) can stay in the CLI while the walker sits here.
///
/// # Errors
///
/// * [`AgainstError::Parse`] — component parse failed.
/// * [`AgainstError::Mismatch`] — world-satisfaction diagnostics.
pub fn validate_against_resolve(
    component_bytes: &[u8],
    resolve: &Resolve,
    world_id: WorldId,
) -> Result<(), AgainstError> {
    let component = wasmcm_parser::parse(component_bytes)?;
    let issues = compare_world(resolve, world_id, &component);
    if issues.is_empty() {
        Ok(())
    } else {
        Err(AgainstError::Mismatch(issues))
    }
}

/// Walk both sides of the world and produce a flat diagnostic list.
///
/// A single [`SubtypeCtx`] is threaded across every extern so
/// resource-identity bindings accumulate.
#[must_use]
pub fn compare_world(resolve: &Resolve, world_id: WorldId, c: &Component) -> Vec<String> {
    let mut out = Vec::new();
    let world = &resolve.worlds[world_id];
    let mut ctx = SubtypeCtx::new(resolve, c);

    for (key, item) in &world.imports {
        let name = resolve.name_world_key(key);
        match find_component_import(c, &name) {
            None => out.push(format!("missing import `{name}`")),
            Some(imp) => {
                if let Some(mismatch) =
                    compare_extern(&mut ctx, item, Some(&imp.ty), None, &name, Side::Import)
                {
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

/// Which side of the world → component check we're on.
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

fn find_component_import<'a>(c: &'a Component, name: &str) -> Option<&'a Import> {
    c.imports.iter().find(|i| extern_name_eq(&i.name, name))
}

fn find_component_export<'a>(c: &'a Component, name: &str) -> Option<&'a Export> {
    c.exports.iter().find(|e| extern_name_eq(&e.name, name))
}

fn extern_name_eq(n: &ExternName, target: &str) -> bool {
    n.name.as_ref() == target
}

/// Kind-check and (for interfaces / funcs) structural-shape-check a
/// single WIT world item against a component-side extern.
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
/// interface. Direction (`Side::Export` vs `Side::Import`) flips
/// which side is required to be a superset of the other.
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
    check_resource_names(
        ctx,
        iface_id,
        iface_name,
        side_label,
        side,
        &ir_resources,
        &mut diags,
    );
    check_interface_members(
        ctx,
        iface_id,
        iface_name,
        side_label,
        side,
        &ir_members,
        &mut diags,
    );

    if diags.is_empty() {
        None
    } else {
        Some(diags.join("; "))
    }
}

type IrMember<'a> = (&'a FuncType, Vec<&'a TypeDef>);
type IrMemberMap<'a> = std::collections::HashMap<&'a str, IrMember<'a>>;
type IrResourceSet<'a> = std::collections::HashSet<&'a str>;

/// Walk an [`InstanceTypeBody`] in wire order, collecting exported
/// funcs (with local-type scope) and exported resource names.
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
    //! Interface-level resource-name cross-check — mirrors the test
    //! that lived in `wasmcm-cli/src/validate_against.rs` before the
    //! extraction.
    use super::*;
    use wasmcm_ir::{
        Component, CoreValType, DefValType, DefinedResource, FuncType, InstanceTypeBody,
        InstanceTypeDecl, ResourceId, ResourceType, TypeBound, TypeDef, TypeIdx, ValType,
    };

    #[test]
    fn interface_resource_name_mismatch_reports_both_names() {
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
        assert!(
            diag.contains("foo"),
            "diag should mention WIT name `foo`: {diag}"
        );
        assert!(
            diag.contains("bar"),
            "diag should mention IR name `bar`: {diag}"
        );
        assert!(
            diag.contains("resource"),
            "diag should be labelled a resource mismatch: {diag}",
        );
    }
}
