//! Explicit type-equality helpers.
//!
//! Two funcs, split deliberately, because the two questions have
//! different answers on resources:
//!
//! - [`structural_eq`] is *despecialised structural equality* — the
//!   Component Model's rule for non-resource types (`record { x: u32 }`
//!   in two places = same type). It bottoms out in [`resource_eq`]
//!   when a resource-typed subterm is compared, so it also does the
//!   right thing on `own<T>` / `borrow<T>` chains.
//! - [`resource_eq`] tests *resource identity* — two
//!   `ResourceType::Defined` bodies with equal `rep` / `dtor` but
//!   different [`crate::ResourceId`]s are distinct types. Imported
//!   abstract resources are compared by their bound.
//!
//! Derived `PartialEq` on [`crate::TypeDef`] would silently give the
//! wrong answer for resources, so it is deliberately not derived (see
//! the note on [`crate::TypeDef`]).

use crate::string_table::{StringId, StringTable};
use crate::types::{
    ComponentTypeDecl, ComponentTypeExtern, CoreType, DefValType, InstanceTypeDecl, ResourceType,
    TypeDef, ValType,
};

/// A pair of universes each `TypeDef` lives in — the string table for
/// label vocabulary comparison, and the type-space for cross-`TypeIdx`
/// lookup on `Ref` / `Own` / `Borrow` chains.
///
/// For the common "both types are in the same component" case, both
/// halves point at the same slices.
#[derive(Copy, Clone)]
pub struct EqUniverse<'a> {
    /// Universe backing the left side of the comparison.
    pub left: TypeUniverse<'a>,
    /// Universe backing the right side.
    pub right: TypeUniverse<'a>,
}

/// One side of an [`EqUniverse`].
#[derive(Copy, Clone)]
pub struct TypeUniverse<'a> {
    /// String table the labels on this side were interned against.
    pub strings: &'a StringTable,
    /// Type space the `TypeIdx` references on this side resolve into.
    pub types: &'a [TypeDef],
}

impl<'a> EqUniverse<'a> {
    /// Convenience: both sides come from the same component.
    #[must_use]
    pub fn same(strings: &'a StringTable, types: &'a [TypeDef]) -> Self {
        let side = TypeUniverse { strings, types };
        Self {
            left: side,
            right: side,
        }
    }
}

/// Structural (despecialised) equality on [`TypeDef`].
///
/// Returns `true` iff `left` and `right` describe the same type under
/// the Component Model's structural rule. Resources take part via
/// [`resource_eq`] — two `Own(T)`/`Borrow(T)` chains are equal iff
/// their referent resource types are `resource_eq`.
#[must_use]
pub fn structural_eq(left: &TypeDef, right: &TypeDef, universe: &EqUniverse<'_>) -> bool {
    match (left, right) {
        (TypeDef::Defined(lx), TypeDef::Defined(rx)) => defvaltype_eq(lx, rx, universe),
        (TypeDef::Func(lf), TypeDef::Func(rf)) => {
            lf.is_async == rf.is_async
                && lf.params.len() == rf.params.len()
                && lf.params.iter().zip(rf.params.iter()).all(|(lp, rp)| {
                    label_eq(lp.0, rp.0, universe) && valtype_eq(&lp.1, &rp.1, universe)
                })
                && option_valtype_eq(lf.result.as_ref(), rf.result.as_ref(), universe)
        }
        // Component/instance-type body equality is a spec-heavy topic
        // (order-insensitive on some declarations, order-sensitive on
        // others). M1 stays wire-order-sensitive — good enough for
        // round-trip tests; the validator has the last word on subtype
        // checks. Now that decls carry real bodies (parser review
        // finding #1), we walk them explicitly instead of relying on a
        // derived `PartialEq` that no longer exists on `TypeDef`.
        (TypeDef::Component(lc), TypeDef::Component(rc)) => {
            component_body_decls_eq(&lc.decls, &rc.decls, universe)
        }
        (TypeDef::Instance(li), TypeDef::Instance(ri)) => {
            instance_body_decls_eq(&li.decls, &ri.decls, universe)
        }
        (TypeDef::Resource(lr), TypeDef::Resource(rr)) => resource_type_eq(lr, rr),
        _ => false,
    }
}

fn component_body_decls_eq(
    left: &[ComponentTypeDecl],
    right: &[ComponentTypeDecl],
    uni: &EqUniverse<'_>,
) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right.iter())
            .all(|(ld, rd)| component_decl_eq(ld, rd, uni))
}

fn instance_body_decls_eq(
    left: &[InstanceTypeDecl],
    right: &[InstanceTypeDecl],
    uni: &EqUniverse<'_>,
) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right.iter())
            .all(|(ld, rd)| instance_decl_eq(ld, rd, uni))
}

fn component_decl_eq(
    left: &ComponentTypeDecl,
    right: &ComponentTypeDecl,
    uni: &EqUniverse<'_>,
) -> bool {
    match (left, right) {
        (ComponentTypeDecl::CoreType(lt), ComponentTypeDecl::CoreType(rt)) => {
            core_type_eq(lt, rt)
        }
        (ComponentTypeDecl::Type(lt), ComponentTypeDecl::Type(rt)) => {
            structural_eq(lt, rt, uni)
        }
        (
            ComponentTypeDecl::Import { name: ln, ty: lty },
            ComponentTypeDecl::Import { name: rn, ty: rty },
        )
        | (
            ComponentTypeDecl::Export { name: ln, ty: lty },
            ComponentTypeDecl::Export { name: rn, ty: rty },
        ) => label_eq(*ln, *rn, uni) && component_type_extern_eq(lty, rty, uni),
        (ComponentTypeDecl::Alias(la), ComponentTypeDecl::Alias(ra)) => la == ra,
        _ => false,
    }
}

fn instance_decl_eq(
    left: &InstanceTypeDecl,
    right: &InstanceTypeDecl,
    uni: &EqUniverse<'_>,
) -> bool {
    match (left, right) {
        (InstanceTypeDecl::CoreType(lt), InstanceTypeDecl::CoreType(rt)) => {
            core_type_eq(lt, rt)
        }
        (InstanceTypeDecl::Type(lt), InstanceTypeDecl::Type(rt)) => {
            structural_eq(lt, rt, uni)
        }
        (InstanceTypeDecl::Alias(la), InstanceTypeDecl::Alias(ra)) => la == ra,
        (
            InstanceTypeDecl::Export { name: ln, ty: lty },
            InstanceTypeDecl::Export { name: rn, ty: rty },
        ) => label_eq(*ln, *rn, uni) && component_type_extern_eq(lty, rty, uni),
        _ => false,
    }
}

fn component_type_extern_eq(
    left: &ComponentTypeExtern,
    right: &ComponentTypeExtern,
    _uni: &EqUniverse<'_>,
) -> bool {
    // ComponentTypeExtern still derives PartialEq — its indices are
    // opaque `TypeIdx` / `CoreTypeIdx` values that only compare
    // meaningfully within their enclosing componenttype scope, and
    // wire-order equality of the raw indices is what round-trip callers
    // want. Cross-universe reference-following is left for a targeted
    // future pass (the top-level `TypeDef` walk already recurses via
    // `structural_eq` on the inline `Type` variant, which is where the
    // interesting comparison lives).
    left == right
}

fn core_type_eq(left: &CoreType, right: &CoreType) -> bool {
    // CoreType only carries `CoreValType`s and lengths — derived
    // equality is correct.
    left == right
}

/// Identity equality for resources — the Component-Model
/// generativity rule.
///
/// Both `left` and `right` must be `TypeDef::Resource(..)`; anything
/// else returns `false`.
#[must_use]
pub fn resource_eq(left: &TypeDef, right: &TypeDef) -> bool {
    match (left, right) {
        (TypeDef::Resource(lr), TypeDef::Resource(rr)) => resource_type_eq(lr, rr),
        _ => false,
    }
}

fn resource_type_eq(left: &ResourceType, right: &ResourceType) -> bool {
    match (left, right) {
        (ResourceType::Defined(lx), ResourceType::Defined(rx)) => lx.id == rx.id,
        (ResourceType::Imported(lb), ResourceType::Imported(rb)) => lb == rb,
        _ => false,
    }
}

fn defvaltype_eq(left: &DefValType, right: &DefValType, uni: &EqUniverse<'_>) -> bool {
    use DefValType::{
        Borrow, Enum, ErrorContext, FixedLengthList, Flags, Future, List, Map, Option as OptT,
        Own, Prim, Record, Result as ResT, Stream, Tuple, Variant,
    };
    match (left, right) {
        (Prim(lp), Prim(rp)) => lp == rp,
        (Record(lr), Record(rr)) => {
            lr.len() == rr.len()
                && lr.iter().zip(rr.iter()).all(|(lf, rf)| {
                    label_eq(lf.name, rf.name, uni) && valtype_eq(&lf.ty, &rf.ty, uni)
                })
        }
        (Variant(lv), Variant(rv)) => {
            lv.len() == rv.len()
                && lv.iter().zip(rv.iter()).all(|(lc, rc)| {
                    label_eq(lc.name, rc.name, uni)
                        && option_valtype_eq(lc.ty.as_ref(), rc.ty.as_ref(), uni)
                        && lc.refines == rc.refines
                })
        }
        (List(lt), List(rt)) | (OptT(lt), OptT(rt)) => valtype_eq(lt, rt, uni),
        (Tuple(lt), Tuple(rt)) => {
            lt.len() == rt.len()
                && lt.iter().zip(rt.iter()).all(|(lv, rv)| valtype_eq(lv, rv, uni))
        }
        (Flags(lf), Flags(rf)) | (Enum(lf), Enum(rf)) => {
            lf.len() == rf.len()
                && lf.iter()
                    .zip(rf.iter())
                    .all(|(la, rb)| label_eq(*la, *rb, uni))
        }
        (
            ResT { ok: lo, err: le },
            ResT { ok: ro, err: re },
        ) => {
            option_valtype_eq(lo.as_deref(), ro.as_deref(), uni)
                && option_valtype_eq(le.as_deref(), re.as_deref(), uni)
        }
        (Own(lx), Own(rx)) | (Borrow(lx), Borrow(rx)) => match (
            uni.left.types.get(lx.0 as usize),
            uni.right.types.get(rx.0 as usize),
        ) {
            (Some(lt), Some(rt)) => resource_eq(lt, rt),
            _ => false,
        },
        (Stream(lo), Stream(ro)) | (Future(lo), Future(ro)) => {
            option_valtype_eq(lo.as_deref(), ro.as_deref(), uni)
        }
        (
            Map { key: lk, val: lv },
            Map { key: rk, val: rv },
        ) => valtype_eq(lk, rk, uni) && valtype_eq(lv, rv, uni),
        (
            FixedLengthList { elem: le, len: ll },
            FixedLengthList { elem: re, len: rl },
        ) => ll == rl && valtype_eq(le, re, uni),
        (ErrorContext, ErrorContext) => true,
        _ => false,
    }
}

fn valtype_eq(left: &ValType, right: &ValType, uni: &EqUniverse<'_>) -> bool {
    match (left, right) {
        (ValType::Prim(lp), ValType::Prim(rp)) => lp == rp,
        (ValType::Ref(lt), ValType::Ref(rt)) => {
            match (
                uni.left.types.get(lt.0 as usize),
                uni.right.types.get(rt.0 as usize),
            ) {
                (Some(lty), Some(rty)) => structural_eq(lty, rty, uni),
                _ => false,
            }
        }
        _ => false,
    }
}

fn option_valtype_eq(left: Option<&ValType>, right: Option<&ValType>, uni: &EqUniverse<'_>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(lv), Some(rv)) => valtype_eq(lv, rv, uni),
        _ => false,
    }
}

fn label_eq(left: StringId, right: StringId, uni: &EqUniverse<'_>) -> bool {
    match (uni.left.strings.get(left), uni.right.strings.get(right)) {
        (Some(ls), Some(rs)) => ls == rs,
        _ => false,
    }
}
