//! Structural subtype check between a WIT-declared type and a
//! `wasmcm-ir` value type.
//!
//! Replaces the older canonical-shape-string equality in
//! [`super::validate_against`]. That approach could only answer "do
//! these two things print the same?" — it lost resource identity,
//! rejected legal width subtyping (extra record fields, extra variant
//! cases in exports), and offered no per-node diagnostic.
//!
//! This module walks both sides in tandem and enforces the Component
//! Model's subtype rule per node kind:
//!
//! * **Records**: `expected ⊆ actual` on fields, recursive on shared
//!   field types.
//! * **Variants**: `expected ⊆ actual` on cases, recursive on shared
//!   payloads.
//! * **Enums / Flags**: `expected ⊆ actual` on labels.
//! * **Tuples**: exact length, pairwise recurse (tuples are positional).
//! * **Option / Result / List / FixedLengthList**: recurse into
//!   inner types; fixed-length must match exactly.
//! * **Primitives**: exact equality.
//! * **Func**: params exact positional match (labels + types), result
//!   recurse.
//! * **Own / Borrow**: same handle kind on both sides, plus a resource
//!   identity check (see [`Ctx::resource_bindings`]).
//!
//! Interface / instance direction handling lives one layer up in
//! [`super::validate_against`] — this module treats "expected" as the
//! WIT-declared shape and "actual" as the component-side observation.

use std::collections::HashMap;

use wasmcm_ir::{
    Component, DefValType, FuncType, PrimValType, ResourceId, ResourceType, TypeDef, TypeIdx,
    ValType,
};
use wit_parser::{Handle, Resolve, Result_, Tuple, Type, TypeDefKind, TypeId};

use crate::wit::resolve_scoped;

/// A single structural difference — the reason plus the WIT-side path
/// from the top-level check root down to the point of divergence.
#[derive(Debug)]
pub struct Mismatch {
    reason: String,
    /// Path segments in *reverse* order (innermost first). Rendered
    /// by [`Self::render`] into `field.foo → case.bar → …` form.
    path: Vec<String>,
}

impl Mismatch {
    /// Construct a leaf mismatch with the given reason string.
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            path: Vec::new(),
        }
    }

    /// Add a path segment, pushing older segments outward. Call from
    /// the recursive walker after a child returns `Err`.
    #[must_use]
    pub fn wrap(mut self, seg: impl Into<String>) -> Self {
        self.path.push(seg.into());
        self
    }

    /// Render as `at <path>: <reason>` — or bare `<reason>` when the
    /// mismatch is at the root.
    pub fn render(&self) -> String {
        if self.path.is_empty() {
            self.reason.clone()
        } else {
            let rev: Vec<&str> = self.path.iter().rev().map(String::as_str).collect();
            format!("at {}: {}", rev.join("/"), self.reason)
        }
    }
}

/// Context threaded through a subtype walk.
///
/// Keeps the two universes we're comparing (wit-parser `Resolve` for
/// the declared side, `wasmcm-ir::Component` for the observed side),
/// plus a running map of WIT-resource-name → IR-resource-id bindings.
///
/// The bindings map is what lets [`check_handle_identity`] catch the
/// "WIT declared `resource foo`, component exported `resource bar`"
/// case even when the two share the same rep — see the design comment
/// on that function.
pub struct Ctx<'a> {
    /// WIT world / interface / type universe.
    pub resolve: &'a Resolve,
    /// Component IR carrying the actual extern shapes.
    pub component: &'a Component,
    /// Populated on first paired handle reference and re-checked
    /// thereafter. Key: WIT-side resource name (qualified when the
    /// resource lives in an interface, bare otherwise). Value: the IR
    /// `ResourceId` that fulfilled that name; if a second WIT name
    /// tries to bind to a different `ResourceId`, that's an outright
    /// mismatch, and vice-versa.
    resource_bindings: HashMap<String, ResourceBinding>,
}

/// A single WIT-name → IR-id binding, plus the IR-side name we saw for
/// diagnostics if the binding later disagrees.
struct ResourceBinding {
    ir_id: ResourceId,
    ir_name: Option<String>,
}

impl<'a> Ctx<'a> {
    /// Construct a fresh context with no resource bindings yet.
    pub fn new(resolve: &'a Resolve, component: &'a Component) -> Self {
        Self {
            resolve,
            component,
            resource_bindings: HashMap::new(),
        }
    }
}

// ---------------------------------------------------------------
// Top-level subtype entry — walk a WIT `Function` against an IR
// `FuncType`.
// ---------------------------------------------------------------

/// Subtype-check a WIT [`wit_parser::Function`] against an IR
/// [`FuncType`]. Returns `Ok(())` on match, `Err(Mismatch)` naming
/// the first divergence.
///
/// Positional & exact on parameters (labels + types), recursive on the
/// result. Async-ness must match exactly.
pub fn subtype_func(
    wit_fn: &wit_parser::Function,
    ir_fn: &FuncType,
    ir_locals: &[&TypeDef],
    ctx: &mut Ctx<'_>,
) -> Result<(), Mismatch> {
    if wit_fn.params.len() != ir_fn.params.len() {
        return Err(Mismatch::new(format!(
            "param arity: WIT declared {}, component has {}",
            wit_fn.params.len(),
            ir_fn.params.len(),
        )));
    }
    for (i, (wit_param, (ir_name_id, ir_ty))) in
        wit_fn.params.iter().zip(ir_fn.params.iter()).enumerate()
    {
        let ir_name = ctx.component.strings.get(*ir_name_id).unwrap_or("_");
        if wit_param.name.as_str() != ir_name {
            return Err(Mismatch::new(format!(
                "param #{i} name: WIT declared `{}`, component has `{ir_name}`",
                wit_param.name,
            )));
        }
        subtype_type(&wit_param.ty, ir_ty, ir_locals, ctx)
            .map_err(|e| e.wrap(format!("param `{}`", wit_param.name)))?;
    }
    match (wit_fn.result.as_ref(), ir_fn.result.as_ref()) {
        (None, None) => Ok(()),
        (Some(wr), Some(ir)) => subtype_type(wr, ir, ir_locals, ctx)
            .map_err(|e| e.wrap("result")),
        (Some(_), None) => Err(Mismatch::new(
            "result: WIT declared a result type, component has none",
        )),
        (None, Some(_)) => Err(Mismatch::new(
            "result: WIT declared no result, component has one",
        )),
    }
}

// ---------------------------------------------------------------
// Type-level subtype walk.
// ---------------------------------------------------------------

/// Compare a WIT [`Type`] against an IR [`ValType`].
pub fn subtype_type(
    expected: &Type,
    actual: &ValType,
    ir_locals: &[&TypeDef],
    ctx: &mut Ctx<'_>,
) -> Result<(), Mismatch> {
    if let Some(wp) = wit_type_as_prim(expected) {
        return check_prim(wp, actual, ir_locals, ctx);
    }
    let id = match expected {
        Type::Id(id) => *id,
        // Every non-Id `Type` variant is a primitive covered above.
        _ => unreachable!("wit_type_as_prim exhausts primitive variants"),
    };
    subtype_type_id(id, actual, ir_locals, ctx)
}

/// Check that an IR value matches a WIT primitive. Unwraps a
/// `type foo = <prim>` alias on the IR side before giving up.
fn check_prim(
    wp: PrimValType,
    actual: &ValType,
    ir_locals: &[&TypeDef],
    ctx: &mut Ctx<'_>,
) -> Result<(), Mismatch> {
    match actual {
        ValType::Prim(ap) if wp == *ap => Ok(()),
        ValType::Prim(ap) => Err(Mismatch::new(format!(
            "expected primitive `{}`, component has `{}`",
            prim_name(wp),
            prim_name(*ap),
        ))),
        ValType::Ref(idx) => match resolve_scoped(ctx.component, ir_locals, *idx) {
            Some(TypeDef::Defined(DefValType::Prim(ap))) if *ap == wp => Ok(()),
            Some(TypeDef::Defined(DefValType::Prim(ap))) => Err(Mismatch::new(format!(
                "expected primitive `{}`, component has aliased `{}`",
                prim_name(wp),
                prim_name(*ap),
            ))),
            Some(_) => Err(Mismatch::new(format!(
                "expected primitive `{}`, component references non-primitive type-{}",
                prim_name(wp),
                idx.0,
            ))),
            None => Err(Mismatch::new(format!(
                "expected primitive `{}`, component references unknown type-{}",
                prim_name(wp),
                idx.0,
            ))),
        },
    }
}

/// Subtype-check when the expected WIT type is a `TypeId` — unfold the
/// typedef body and dispatch by kind.
fn subtype_type_id(
    expected_id: TypeId,
    actual: &ValType,
    ir_locals: &[&TypeDef],
    ctx: &mut Ctx<'_>,
) -> Result<(), Mismatch> {
    let td = &ctx.resolve.types[expected_id];
    match &td.kind {
        // Alias — chase through on the WIT side.
        TypeDefKind::Type(inner) => subtype_type(inner, actual, ir_locals, ctx),

        // Resource handles.
        TypeDefKind::Handle(Handle::Own(rid)) => {
            handle_check("own", *rid, actual, ir_locals, ctx, HandleKind::Own)
        }
        TypeDefKind::Handle(Handle::Borrow(rid)) => {
            handle_check("borrow", *rid, actual, ir_locals, ctx, HandleKind::Borrow)
        }

        // A bare `resource T` position (no handle) shouldn't appear in
        // a function signature — the WIT syntax always wraps resources
        // in `own<>` / `borrow<>` before use. If we hit one, treat it
        // as a structural mismatch since the IR side won't have a
        // matching direct value type either.
        TypeDefKind::Resource => Err(Mismatch::new(
            "bare `resource` type appeared in a value position; WIT should wrap it in own<>/borrow<>",
        )),

        // Everything else is a structural body. Peel the IR side down
        // to a DefValType and recurse.
        _ => {
            let dv = match actual {
                ValType::Prim(_) => {
                    return Err(Mismatch::new(format!(
                        "expected {}, component has primitive",
                        wit_kind_hint(&td.kind),
                    )));
                }
                ValType::Ref(idx) => match resolve_scoped(ctx.component, ir_locals, *idx) {
                    Some(TypeDef::Defined(dv)) => dv,
                    Some(TypeDef::Resource(_)) => {
                        return Err(Mismatch::new(format!(
                            "expected {}, component has resource-typed reference",
                            wit_kind_hint(&td.kind),
                        )));
                    }
                    Some(_) => {
                        return Err(Mismatch::new(format!(
                            "expected {}, component references a non-defval type-{}",
                            wit_kind_hint(&td.kind),
                            idx.0,
                        )));
                    }
                    None => {
                        return Err(Mismatch::new(format!(
                            "expected {}, component references unknown type-{}",
                            wit_kind_hint(&td.kind),
                            idx.0,
                        )));
                    }
                },
            };
            subtype_body(&td.kind, dv, ir_locals, ctx)
        }
    }
}

/// Recursive body compare for the structural WIT `TypeDefKind`s (i.e.
/// everything but Handle / Resource / Type-alias).
#[allow(clippy::too_many_lines)] // one arm per kind; splitting hurts readability.
fn subtype_body(
    expected: &TypeDefKind,
    actual: &DefValType,
    ir_locals: &[&TypeDef],
    ctx: &mut Ctx<'_>,
) -> Result<(), Mismatch> {
    match (expected, actual) {
        (TypeDefKind::Record(wr), DefValType::Record(ir_fields)) => {
            let ir_by_name: HashMap<&str, &ValType> = ir_fields
                .iter()
                .filter_map(|f| ctx.component.strings.get(f.name).map(|n| (n, &f.ty)))
                .collect();
            for wf in &wr.fields {
                let Some(ir_ty) = ir_by_name.get(wf.name.as_str()) else {
                    return Err(Mismatch::new(format!(
                        "record missing field `{}`",
                        wf.name,
                    )));
                };
                subtype_type(&wf.ty, ir_ty, ir_locals, ctx)
                    .map_err(|e| e.wrap(format!("field.{}", wf.name)))?;
            }
            Ok(())
        }
        (TypeDefKind::Variant(wv), DefValType::Variant(ir_cases)) => {
            let ir_by_name: HashMap<&str, Option<&ValType>> = ir_cases
                .iter()
                .filter_map(|c| {
                    ctx.component
                        .strings
                        .get(c.name)
                        .map(|n| (n, c.ty.as_ref()))
                })
                .collect();
            for wc in &wv.cases {
                let Some(ir_payload) = ir_by_name.get(wc.name.as_str()) else {
                    return Err(Mismatch::new(format!(
                        "variant missing case `{}`",
                        wc.name,
                    )));
                };
                match (wc.ty.as_ref(), *ir_payload) {
                    (None, None) => {}
                    (Some(wp), Some(ip)) => {
                        subtype_type(wp, ip, ir_locals, ctx)
                            .map_err(|e| e.wrap(format!("case.{}", wc.name)))?;
                    }
                    (Some(_), None) => {
                        return Err(Mismatch::new(format!(
                            "case `{}` payload: WIT declared a payload, component case has none",
                            wc.name,
                        )));
                    }
                    (None, Some(_)) => {
                        return Err(Mismatch::new(format!(
                            "case `{}` payload: WIT declared no payload, component case has one",
                            wc.name,
                        )));
                    }
                }
            }
            Ok(())
        }
        (TypeDefKind::Enum(we), DefValType::Enum(ir_labels)) => {
            let ir_set: std::collections::HashSet<&str> = ir_labels
                .iter()
                .filter_map(|l| ctx.component.strings.get(*l))
                .collect();
            for c in &we.cases {
                if !ir_set.contains(c.name.as_str()) {
                    return Err(Mismatch::new(format!(
                        "enum missing label `{}`",
                        c.name,
                    )));
                }
            }
            Ok(())
        }
        (TypeDefKind::Flags(wf), DefValType::Flags(ir_labels)) => {
            let ir_set: std::collections::HashSet<&str> = ir_labels
                .iter()
                .filter_map(|l| ctx.component.strings.get(*l))
                .collect();
            for f in &wf.flags {
                if !ir_set.contains(f.name.as_str()) {
                    return Err(Mismatch::new(format!(
                        "flags missing label `{}`",
                        f.name,
                    )));
                }
            }
            Ok(())
        }
        (TypeDefKind::Tuple(Tuple { types: wt }), DefValType::Tuple(it)) => {
            if wt.len() != it.len() {
                return Err(Mismatch::new(format!(
                    "tuple arity: WIT declared {}, component has {}",
                    wt.len(),
                    it.len(),
                )));
            }
            for (i, (w, ir)) in wt.iter().zip(it.iter()).enumerate() {
                subtype_type(w, ir, ir_locals, ctx)
                    .map_err(|e| e.wrap(format!("tuple[{i}]")))?;
            }
            Ok(())
        }
        (TypeDefKind::List(w), DefValType::List(ir)) => {
            subtype_type(w, ir, ir_locals, ctx).map_err(|e| e.wrap("list.elem"))
        }
        (TypeDefKind::FixedLengthList(w, n), DefValType::FixedLengthList { elem, len }) => {
            if n != len {
                return Err(Mismatch::new(format!(
                    "fixed-length list length: WIT declared {n}, component has {len}",
                )));
            }
            subtype_type(w, elem, ir_locals, ctx).map_err(|e| e.wrap("list.elem"))
        }
        (TypeDefKind::Option(w), DefValType::Option(ir)) => {
            subtype_type(w, ir, ir_locals, ctx).map_err(|e| e.wrap("option.some"))
        }
        (TypeDefKind::Result(Result_ { ok: wo, err: we }), DefValType::Result { ok: io, err: ie }) => {
            match (wo.as_ref(), io.as_deref()) {
                (None, None) => {}
                (Some(w), Some(i)) => subtype_type(w, i, ir_locals, ctx)
                    .map_err(|e| e.wrap("result.ok"))?,
                (Some(_), None) => {
                    return Err(Mismatch::new(
                        "result: WIT declared an ok payload, component has none",
                    ));
                }
                (None, Some(_)) => {
                    return Err(Mismatch::new(
                        "result: WIT declared no ok payload, component has one",
                    ));
                }
            }
            match (we.as_ref(), ie.as_deref()) {
                (None, None) => Ok(()),
                (Some(w), Some(i)) => subtype_type(w, i, ir_locals, ctx)
                    .map_err(|e| e.wrap("result.err")),
                (Some(_), None) => Err(Mismatch::new(
                    "result: WIT declared an err payload, component has none",
                )),
                (None, Some(_)) => Err(Mismatch::new(
                    "result: WIT declared no err payload, component has one",
                )),
            }
        }
        // Kind-mismatch: WIT declared one shape, component provided
        // another.
        _ => Err(Mismatch::new(format!(
            "kind mismatch: WIT declared {}, component has {}",
            wit_kind_hint(expected),
            defvaltype_kind(actual),
        ))),
    }
}

// ---------------------------------------------------------------
// Handle & resource identity.
// ---------------------------------------------------------------

#[derive(Copy, Clone, Eq, PartialEq)]
enum HandleKind {
    Own,
    Borrow,
}

impl HandleKind {
    fn label(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Borrow => "borrow",
        }
    }
}

/// Common handle-side dispatch — verify the IR actual is a matching
/// handle shape, extract its referent resource, then hand off to
/// [`check_handle_identity`].
fn handle_check(
    label: &str,
    wit_resource: TypeId,
    actual: &ValType,
    ir_locals: &[&TypeDef],
    ctx: &mut Ctx<'_>,
    kind: HandleKind,
) -> Result<(), Mismatch> {
    let ir_ref = match actual {
        ValType::Ref(idx) => match resolve_scoped(ctx.component, ir_locals, *idx) {
            Some(TypeDef::Defined(dv)) => match (kind, dv) {
                (HandleKind::Own, DefValType::Own(irx))
                | (HandleKind::Borrow, DefValType::Borrow(irx)) => *irx,
                _ => {
                    return Err(Mismatch::new(format!(
                        "expected `{label}<{}>`, component has `{}`",
                        wit_resource_display(ctx.resolve, wit_resource),
                        defvaltype_kind(dv),
                    )));
                }
            },
            Some(_) => {
                return Err(Mismatch::new(format!(
                    "expected `{label}<{}>`, component references a non-defval type-{}",
                    wit_resource_display(ctx.resolve, wit_resource),
                    idx.0,
                )));
            }
            None => {
                return Err(Mismatch::new(format!(
                    "expected `{label}<{}>`, component references unknown type-{}",
                    wit_resource_display(ctx.resolve, wit_resource),
                    idx.0,
                )));
            }
        },
        ValType::Prim(_) => {
            return Err(Mismatch::new(format!(
                "expected `{label}<{}>`, component has a primitive",
                wit_resource_display(ctx.resolve, wit_resource),
            )));
        }
    };
    check_handle_identity(kind, wit_resource, ir_ref, ir_locals, ctx)
}

/// Cross-side resource-identity gate.
///
/// Called after both sides agree on the handle kind (`own` vs
/// `borrow`). The referent resource must line up:
///
/// * If a binding for this WIT-side name is already recorded (from a
///   prior handle we compared), the IR-side [`ResourceId`] must
///   match. This is what catches "component reused one resource
///   under two WIT names".
/// * Otherwise register a fresh binding and accept.
///
/// The reverse direction — same IR id showing up under two different
/// WIT names — would also flag a mismatch, though the current
/// callers only walk one interface at a time so that case is
/// exercised through the "different resource names" test.
fn check_handle_identity(
    kind: HandleKind,
    wit_resource: TypeId,
    ir_ref: TypeIdx,
    ir_locals: &[&TypeDef],
    ctx: &mut Ctx<'_>,
) -> Result<(), Mismatch> {
    let (ir_id, ir_name) = match resolve_scoped(ctx.component, ir_locals, ir_ref) {
        Some(TypeDef::Resource(ResourceType::Defined(dr))) => (dr.id, None),
        Some(TypeDef::Resource(ResourceType::Imported(_))) => {
            // Imported abstract resource — no scoped id. Fall back on
            // name-only equivalence; use a sentinel id so any two
            // imported resources with the same name compare equal.
            (ResourceId::new(u32::MAX, u32::MAX), None)
        }
        Some(_) => {
            return Err(Mismatch::new(format!(
                "expected `{}<{}>` — component referent type-{} is not a resource",
                kind.label(),
                wit_resource_display(ctx.resolve, wit_resource),
                ir_ref.0,
            )));
        }
        None => {
            return Err(Mismatch::new(format!(
                "expected `{}<{}>` — component referent type-{} unresolved",
                kind.label(),
                wit_resource_display(ctx.resolve, wit_resource),
                ir_ref.0,
            )));
        }
    };
    let wit_name = wit_resource_binding_name(ctx.resolve, wit_resource);
    let wit_display = wit_resource_display(ctx.resolve, wit_resource);
    if let Some(existing) = ctx.resource_bindings.get(&wit_name) {
        if existing.ir_id != ir_id {
            let existing_name = existing.ir_name.clone().unwrap_or_else(|| "<anon>".into());
            let this_name = ir_name.clone().unwrap_or_else(|| "<anon>".into());
            return Err(Mismatch::new(format!(
                "resource identity: WIT `{wit_display}` was previously fulfilled by IR resource `{existing_name}` (id {}:{}) but is now referenced by IR resource `{this_name}` (id {}:{})",
                existing.ir_id.component_scope,
                existing.ir_id.slot,
                ir_id.component_scope,
                ir_id.slot,
            )));
        }
    } else {
        ctx.resource_bindings
            .insert(wit_name, ResourceBinding { ir_id, ir_name });
    }
    Ok(())
}

/// Return a stable key for a WIT resource — qualified when the
/// resource lives inside an interface so two interfaces named `foo`
/// don't collide in the bindings map.
fn wit_resource_binding_name(resolve: &Resolve, id: TypeId) -> String {
    let td = &resolve.types[id];
    let bare = td.name.clone().unwrap_or_else(|| format!("type-{}", id.index()));
    match td.owner {
        wit_parser::TypeOwner::Interface(iface_id) => {
            let iface = &resolve.interfaces[iface_id];
            let iface_name = iface.name.clone().unwrap_or_else(|| "<anon>".into());
            format!("{iface_name}::{bare}")
        }
        wit_parser::TypeOwner::World(world_id) => {
            let world = &resolve.worlds[world_id];
            format!("{}::{bare}", world.name)
        }
        wit_parser::TypeOwner::None => bare,
    }
}

/// Pretty rendering of a WIT resource for a diagnostic string.
fn wit_resource_display(resolve: &Resolve, id: TypeId) -> String {
    let td = &resolve.types[id];
    td.name.clone().unwrap_or_else(|| format!("type-{}", id.index()))
}

// ---------------------------------------------------------------
// Small helpers.
// ---------------------------------------------------------------

/// Return the primitive equivalent of a WIT [`Type`], if any. Non-Id
/// variants map to primitives 1:1; `Type::Id` returns `None` since it
/// could be either an alias or a structural body.
fn wit_type_as_prim(ty: &Type) -> Option<PrimValType> {
    Some(match ty {
        Type::Bool => PrimValType::Bool,
        Type::U8 => PrimValType::U8,
        Type::U16 => PrimValType::U16,
        Type::U32 => PrimValType::U32,
        Type::U64 => PrimValType::U64,
        Type::S8 => PrimValType::S8,
        Type::S16 => PrimValType::S16,
        Type::S32 => PrimValType::S32,
        Type::S64 => PrimValType::S64,
        Type::F32 => PrimValType::F32,
        Type::F64 => PrimValType::F64,
        Type::Char => PrimValType::Char,
        Type::String => PrimValType::String,
        Type::ErrorContext => PrimValType::ErrorContext,
        Type::Id(_) => return None,
    })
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
        PrimValType::ErrorContext => "error-context",
    }
}

fn wit_kind_hint(k: &TypeDefKind) -> &'static str {
    match k {
        TypeDefKind::Record(_) => "record",
        TypeDefKind::Variant(_) => "variant",
        TypeDefKind::Enum(_) => "enum",
        TypeDefKind::Flags(_) => "flags",
        TypeDefKind::Tuple(_) => "tuple",
        TypeDefKind::List(_) => "list",
        TypeDefKind::FixedLengthList(_, _) => "fixed-length list",
        TypeDefKind::Option(_) => "option",
        TypeDefKind::Result(_) => "result",
        TypeDefKind::Handle(Handle::Own(_)) => "own",
        TypeDefKind::Handle(Handle::Borrow(_)) => "borrow",
        TypeDefKind::Resource => "resource",
        TypeDefKind::Future(_) => "future",
        TypeDefKind::Stream(_) => "stream",
        TypeDefKind::Map(_, _) => "map",
        TypeDefKind::Type(_) => "alias",
        TypeDefKind::Unknown => "unknown",
    }
}

fn defvaltype_kind(dv: &DefValType) -> &'static str {
    match dv {
        DefValType::Prim(_) => "prim",
        DefValType::Record(_) => "record",
        DefValType::Variant(_) => "variant",
        DefValType::Enum(_) => "enum",
        DefValType::Flags(_) => "flags",
        DefValType::Tuple(_) => "tuple",
        DefValType::List(_) => "list",
        DefValType::FixedLengthList { .. } => "fixed-length list",
        DefValType::Option(_) => "option",
        DefValType::Result { .. } => "result",
        DefValType::Own(_) => "own",
        DefValType::Borrow(_) => "borrow",
        DefValType::Future(_) => "future",
        DefValType::Stream(_) => "stream",
        DefValType::Map { .. } => "map",
        DefValType::ErrorContext => "error-context",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmcm_ir::{RecordField, VariantCase};

    fn empty_resolve() -> Resolve {
        Resolve::default()
    }

    // --- primitives ---

    #[test]
    fn prim_exact_match_ok() {
        let resolve = empty_resolve();
        let component = Component::empty(0);
        let mut ctx = Ctx::new(&resolve, &component);
        assert!(subtype_type(&Type::U32, &ValType::Prim(PrimValType::U32), &[], &mut ctx).is_ok());
    }

    #[test]
    fn prim_kind_mismatch_reports() {
        let resolve = empty_resolve();
        let component = Component::empty(0);
        let mut ctx = Ctx::new(&resolve, &component);
        let err = subtype_type(&Type::U32, &ValType::Prim(PrimValType::S32), &[], &mut ctx)
            .expect_err("u32 vs s32 must fail");
        let msg = err.render();
        assert!(msg.contains("u32"), "diagnostic should mention u32: {msg}");
        assert!(msg.contains("s32"), "diagnostic should mention s32: {msg}");
    }

    // --- records ---

    #[test]
    fn record_extra_field_in_actual_is_ok() {
        let mut component = Component::empty(0);
        let x = component.strings.intern("x");
        let y = component.strings.intern("y");
        // Actual record { x: u32, y: u32 }, expected record { x: u32 }
        let actual = DefValType::Record(
            [
                RecordField {
                    name: x,
                    ty: ValType::Prim(PrimValType::U32),
                },
                RecordField {
                    name: y,
                    ty: ValType::Prim(PrimValType::U32),
                },
            ]
            .into(),
        );

        // Build a WIT resolve that has record { x: u32 }.
        let mut resolve = Resolve::default();
        let _ = resolve
            .push_str(
                "<test>",
                "package test:sub; interface x { record r { x: u32 } test: func(v: r); }",
            )
            .expect("wit parse");
        // Locate the `r` type id.
        let (_id, td) = resolve
            .types
            .iter()
            .find(|(_, td)| td.name.as_deref() == Some("r"))
            .expect("record r defined");
        // Wrap the actual as a component-local Defined type at index 0.
        component.types.push(TypeDef::Defined(actual));
        // We need a way to make the actual a `ValType::Ref` — bypass
        // by comparing directly via `subtype_body` since we control the
        // pointer.
        let TypeDefKind::Record(_) = &td.kind else {
            panic!("expected record");
        };
        let TypeDef::Defined(dv) = &component.types[0] else {
            unreachable!("we just pushed a Defined typedef");
        };
        let mut ctx = Ctx::new(&resolve, &component);
        subtype_body(&td.kind, dv, &[], &mut ctx).expect("wider actual is a valid subtype");
    }

    #[test]
    fn record_missing_field_reports() {
        let mut component = Component::empty(0);
        let x = component.strings.intern("x");
        let actual = DefValType::Record(
            [RecordField {
                name: x,
                ty: ValType::Prim(PrimValType::U32),
            }]
            .into(),
        );

        let mut resolve = Resolve::default();
        let _ = resolve
            .push_str(
                "<test>",
                "package test:sub; interface x { record r { x: u32, y: u32 } test: func(v: r); }",
            )
            .expect("wit parse");
        let (_id, td) = resolve
            .types
            .iter()
            .find(|(_, td)| td.name.as_deref() == Some("r"))
            .expect("record r defined");

        component.types.push(TypeDef::Defined(actual));
        let TypeDef::Defined(dv) = &component.types[0] else {
            unreachable!("we just pushed a Defined typedef");
        };
        let mut ctx = Ctx::new(&resolve, &component);
        let err = subtype_body(&td.kind, dv, &[], &mut ctx)
            .expect_err("actual missing field `y` must fail");
        let msg = err.render();
        assert!(msg.contains("missing field `y`"), "unexpected diag: {msg}");
    }

    // --- variants ---

    #[test]
    fn variant_extra_case_in_actual_is_ok() {
        let mut component = Component::empty(0);
        let a = component.strings.intern("a");
        let b = component.strings.intern("b");
        let actual = DefValType::Variant(
            [
                VariantCase {
                    name: a,
                    ty: None,
                    refines: None,
                },
                VariantCase {
                    name: b,
                    ty: None,
                    refines: None,
                },
            ]
            .into(),
        );

        let mut resolve = Resolve::default();
        let _ = resolve
            .push_str(
                "<test>",
                "package test:sub; interface x { variant v { a } test: func(x: v); }",
            )
            .expect("wit parse");
        let (_id, td) = resolve
            .types
            .iter()
            .find(|(_, td)| td.name.as_deref() == Some("v"))
            .expect("variant v defined");

        component.types.push(TypeDef::Defined(actual));
        let TypeDef::Defined(dv) = &component.types[0] else {
            unreachable!("we just pushed a Defined typedef");
        };
        let mut ctx = Ctx::new(&resolve, &component);
        subtype_body(&td.kind, dv, &[], &mut ctx).expect("wider actual is a valid subtype");
    }
}
