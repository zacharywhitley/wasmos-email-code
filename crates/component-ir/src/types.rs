//! CSIR Component-Model type system (design-doc §12, §13).
//!
//! Compound types are arena-allocated and reusable by `TypeId`;
//! primitives are inline cases (not interned — the arena would just be
//! deduplication noise for the printer). Resources are *nominal*:
//! every `Resource` allocation returns a fresh `ResourceId` regardless
//! of structural shape (§13). The verifier enforces that `own<T>` /
//! `borrow<T>` reference live resources.

use crate::ids::{ResourceId, TypeId};
use crate::program::Program;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrimitiveType {
    Bool,
    S8,
    U8,
    S16,
    U16,
    S32,
    U32,
    S64,
    U64,
    F32,
    F64,
    Char,
    String,
    ErrorContext,
}

impl PrimitiveType {
    pub fn as_str(self) -> &'static str {
        match self {
            PrimitiveType::Bool => "bool",
            PrimitiveType::S8 => "s8",
            PrimitiveType::U8 => "u8",
            PrimitiveType::S16 => "s16",
            PrimitiveType::U16 => "u16",
            PrimitiveType::S32 => "s32",
            PrimitiveType::U32 => "u32",
            PrimitiveType::S64 => "s64",
            PrimitiveType::U64 => "u64",
            PrimitiveType::F32 => "f32",
            PrimitiveType::F64 => "f64",
            PrimitiveType::Char => "char",
            PrimitiveType::String => "string",
            PrimitiveType::ErrorContext => "error-context",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: TypeId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    pub name: String,
    pub ty: Option<TypeId>,
    pub refines: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Primitive(PrimitiveType),
    List(TypeId),
    FixedLengthList(TypeId, u32),
    Map(TypeId, TypeId),
    Tuple(Vec<TypeId>),
    Record(Vec<Field>),
    Variant(Vec<Case>),
    Enum(Vec<String>),
    Flags(Vec<String>),
    Option(TypeId),
    Result {
        ok: Option<TypeId>,
        err: Option<TypeId>,
    },
    Own(ResourceId),
    Borrow(ResourceId),
    Future(Option<TypeId>),
    Stream(Option<TypeId>),
    /// Reference to an interface's own type — produced by the binary
    /// front-end when a `ComponentTypeRef::Type { bounds: Eq(id), .. }`
    /// equates one type to another in a nested type scope. The verifier
    /// treats this as a transparent alias.
    Alias(TypeId),
}

/// Structural equality of two CSIR types from potentially different
/// `Program`s. Alias chains are followed; nominal resource identity is
/// treated as a name-only match (resources from distinct programs
/// cannot share a `ResourceId`, so the comparator checks representations
/// and resource names/counts instead).
///
/// Returns `true` iff the two types describe the same WIT shape.
pub fn structurally_equal(a: &Program, a_ty: TypeId, b: &Program, b_ty: TypeId) -> bool {
    structurally_equal_inner(a, a_ty, b, b_ty, &mut std::collections::HashSet::new())
}

fn structurally_equal_inner(
    a: &Program,
    a_ty: TypeId,
    b: &Program,
    b_ty: TypeId,
    seen: &mut std::collections::HashSet<(u32, u32)>,
) -> bool {
    // Cycle guard: if we've already asked this pair, assume true to
    // avoid infinite recursion on cyclic alias chains.
    if !seen.insert((a_ty.as_u32(), b_ty.as_u32())) {
        return true;
    }
    let (Some(a_t), Some(b_t)) = (a.types.get(a_ty), b.types.get(b_ty)) else {
        return false;
    };
    // Follow alias chains transparently.
    let a_t = match a_t {
        Type::Alias(target) => return structurally_equal_inner(a, *target, b, b_ty, seen),
        other => other,
    };
    let b_t = match b_t {
        Type::Alias(target) => return structurally_equal_inner(a, a_ty, b, *target, seen),
        other => other,
    };
    match (a_t, b_t) {
        (Type::Primitive(p1), Type::Primitive(p2)) => p1 == p2,
        (Type::List(x), Type::List(y)) => structurally_equal_inner(a, *x, b, *y, seen),
        (Type::FixedLengthList(x, n1), Type::FixedLengthList(y, n2)) => {
            n1 == n2 && structurally_equal_inner(a, *x, b, *y, seen)
        }
        (Type::Option(x), Type::Option(y)) => structurally_equal_inner(a, *x, b, *y, seen),
        (Type::Map(k1, v1), Type::Map(k2, v2)) => {
            structurally_equal_inner(a, *k1, b, *k2, seen)
                && structurally_equal_inner(a, *v1, b, *v2, seen)
        }
        (Type::Tuple(xs), Type::Tuple(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| structurally_equal_inner(a, *x, b, *y, seen))
        }
        (Type::Record(fs), Type::Record(gs)) => {
            fs.len() == gs.len()
                && fs.iter().zip(gs.iter()).all(|(f, g)| {
                    f.name == g.name && structurally_equal_inner(a, f.ty, b, g.ty, seen)
                })
        }
        (Type::Variant(cs), Type::Variant(ds)) => {
            cs.len() == ds.len()
                && cs.iter().zip(ds.iter()).all(|(c, d)| {
                    c.name == d.name
                        && c.refines == d.refines
                        && match (c.ty, d.ty) {
                            (Some(x), Some(y)) => structurally_equal_inner(a, x, b, y, seen),
                            (None, None) => true,
                            _ => false,
                        }
                })
        }
        (Type::Enum(ls1), Type::Enum(ls2)) => ls1 == ls2,
        (Type::Flags(ls1), Type::Flags(ls2)) => ls1 == ls2,
        (
            Type::Result { ok: ok1, err: er1 },
            Type::Result { ok: ok2, err: er2 },
        ) => {
            let ok_ok = match (ok1, ok2) {
                (Some(x), Some(y)) => structurally_equal_inner(a, *x, b, *y, seen),
                (None, None) => true,
                _ => false,
            };
            let err_ok = match (er1, er2) {
                (Some(x), Some(y)) => structurally_equal_inner(a, *x, b, *y, seen),
                (None, None) => true,
                _ => false,
            };
            ok_ok && err_ok
        }
        (Type::Own(r1), Type::Own(r2)) | (Type::Borrow(r1), Type::Borrow(r2)) => {
            // Nominal identity across programs: compare representations
            // and the resource's recorded name (if any).
            let (Some(res1), Some(res2)) = (a.resources.get(*r1), b.resources.get(*r2)) else {
                return false;
            };
            res1.representation == res2.representation && res1.name == res2.name
        }
        (Type::Future(x), Type::Future(y)) | (Type::Stream(x), Type::Stream(y)) => match (x, y) {
            (Some(a_in), Some(b_in)) => structurally_equal_inner(a, *a_in, b, *b_in, seen),
            (None, None) => true,
            _ => false,
        },
        _ => false,
    }
}
