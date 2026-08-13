//! M10 R3 marshal plan — precompiled per-binding lift / lower.
//!
//! # Why
//!
//! ADR-004 shipped the R1 generator with an honest flat-passthrough
//! adapter body and R2 wired the runtime cache + fallback + bench
//! harness. The R2 bench showed the generated-adapter path was slower
//! than the interpreter because the interpreter's per-call cost lives
//! *upstream* of the flat wire — inside
//! [`crate::marshal::lower_flat_value`] and [`crate::marshal::lift_flat_value`],
//! which walk the [`wasmcm_ir::FuncType`] recursively, hit
//! `types_by_idx` on every `TypeIdx` reference, and allocate a fresh
//! `Vec<CoreValue>` per call. The adapter body being a passthrough is
//! optimal for the covered arms — see [ADR-007] — but the runtime's
//! own marshaller was still paying interpreter cost.
//!
//! [ADR-007]: ../../../../docs/decisions/ADR-007-r3-call-in-shape.md
//!
//! This module is R3's answer. At bind time we walk the resolved
//! `FuncType` **once** and compile it into a [`MarshalPlan`] — an
//! ordered leaf-op sequence that the call-time hot path executes
//! iteratively: no recursion, no `TypeIdx` resolution, no label
//! resolution, no intermediate `Vec<CoreFlatType>` for the flat
//! sequence. When the plan is present the runtime uses it in place of
//! the interpreter walker; when it isn't (memory-mode, variant /
//! option / result payload arms, or an unresolved ref) the interpreter
//! path stays authoritative.
//!
//! # Covered surface at R3
//!
//! The R3 plan covers exactly the arms whose canonical-ABI flat form
//! is a bit-identical passthrough — i.e. the arms for which the
//! emitted adapter body is already optimal:
//!
//! - Scalars: `bool`, `s8..u64`, `f32`, `f64`, `char`.
//! - Aggregate: `record`, `tuple`, `flags`, `enum`.
//! - Resource handles: `own<T>`, `borrow<T>`.
//!
//! Every other arm — `string`, `list<T>`, `variant`, `option`,
//! `result`, `error-context`, deferred families — falls back to the
//! interpreter path. [`MarshalPlan::try_build`] returns `None` for
//! those shapes so the caller can pattern-match cleanly.
//!
//! # Wire contract
//!
//! - `lower_via_plan` takes an argument slice `&[ComponentValue]` and
//!   produces `Vec<Value>` in the exact flat sequence the adapter (or
//!   the core func) expects. It never touches guest memory (memory-mode
//!   shapes are rejected at plan-build time).
//! - `lift_via_plan` takes the flat `&[Value]` results and folds them
//!   back into a single [`ComponentValue`] matching the func's
//!   declared result type.
//!
//! # `no_std`
//!
//! Compiles under `#![no_std]` with `extern crate alloc`. Uses
//! `alloc::vec::Vec` and `alloc::string::String`; no `HashSet` (the
//! canon spec caps `flags` at 32 labels, so linear-scan lookup is
//! bounded per-call).

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use wasmcm_canonical::{
    coerce_lift, coerce_lower, flatten, flatten_variant, CanonError, ComponentValue,
    CoreFlatType, CoreValue,
};
use wasmcm_host_api::Value;
use wasmcm_ir::{
    Component, DefValType, FuncType, PrimValType, RecordField, TypeIdx, ValType, VariantCase,
};

use crate::marshal::ResourceCtx;
use crate::{resolve_type_def, RuntimeError};

// Only `resolve_type_def` is used from `crate::`; `ValType` /
// `DefValType` are re-exported through wasmcm_ir so the plan builder
// can pattern-match without pulling anything from the runtime's own
// module tree.

/// A single leaf operation on the lowering path.
///
/// The plan compiles a func type's argument tree into a linear list of
/// `LowerOp`s. The runtime executes them one after another, extracting
/// each leaf from the [`ComponentValue`] tree via the address chain
/// baked into the containing structural ops.
#[derive(Debug, Clone)]
enum LeafKind {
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
    /// Flags — labels resolved once at plan-build time. On lower we
    /// scan the value's set for each label to compute the packed
    /// discriminant. Flat width is one `i32` for 1..=32 labels (the
    /// only shape the canon spec supports today; 0-label flags are
    /// validator-rejected).
    Flags(Box<[String]>),
    /// Enum — case labels resolved once at plan-build time. On lower
    /// we linear-scan the label to compute the discriminant. Flat width
    /// is one `i32`.
    Enum(Box<[String]>),
    /// `own<T>` — the target resource typeidx. On lower we translate
    /// the [`wasmcm_canonical::ResourceHandle`] to its underlying rep
    /// via the [`ResourceCtx`]; on lift we mint a fresh handle in the
    /// same table.
    Own(TypeIdx),
    /// `borrow<T>` — see `Own`. Lift is unsupported at M6 and stays
    /// unsupported at R3 (per the parent interpreter path, which surfaces
    /// a clean `Unsupported`); the plan builder still accepts the arm on
    /// the lower side because guests routinely pass borrows into host
    /// callbacks.
    Borrow(TypeIdx),
}

/// One case's plan-time metadata inside a [`PlanOp::Variant`] frame.
///
/// All three subfields are precomputed at bind time:
///
/// - `label` — the case's declared name, interned once (avoids the
///   interpreter's per-call `resolve_labels` walk).
/// - `payload_flats` — the case's own flat-type sequence. Drives
///   [`wasmcm_canonical::coerce_lift`] / [`wasmcm_canonical::coerce_lower`]
///   per slot against the joined type at the same position.
/// - `payload_ops` — the nested plan for the payload's structural
///   shape. `None` for payload-less cases (e.g. `variant.none`).
#[derive(Debug, Clone)]
struct VariantCasePlan {
    label: String,
    payload_flats: Box<[CoreFlatType]>,
    payload_ops: Option<Box<[PlanOp]>>,
}

/// Which caller-visible shape a [`PlanOp::Variant`] frame despecialises
/// out of.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum VariantShape {
    /// A `variant` declared in the component type table — the
    /// caller / callee see [`ComponentValue::Variant`] directly.
    Variant,
    /// An `option<T>` — despecialises to `variant { none, some(T) }`.
    /// The lift path re-wraps as [`ComponentValue::Option`]; the
    /// lower path unwraps it back into a synthesised
    /// [`ComponentValue::Variant`] for dispatch.
    Option,
    /// A `result<T, E>` — despecialises to
    /// `variant { ok(T)?, err(E)? }`.
    Result,
}

/// One tree-shaped structural entry in the plan's op sequence.
///
/// `Leaf` is a primitive read/write; the two `Enter*` variants open
/// an aggregate frame the runtime walks until it sees the matching
/// `Leave`. Record frames carry their declared field labels so the
/// lift path can emit a `ComponentValue::Record` with the correct
/// names in one pass — no post-lift `apply_result_labels` walk.
///
/// [`PlanOp::Variant`] is *self-contained*: it does not use the
/// `Enter/Leave` bracketing because the join-slot layout makes the
/// consumed / produced flat width dependent on the *joined* form,
/// not on individual case ops. Each variant frame carries its cases'
/// full plan-time metadata inline and dispatches on the discriminant
/// at execution time.
#[derive(Debug, Clone)]
enum PlanOp {
    Leaf(LeafKind),
    /// Enter a `record` — the next N ops are its fields, in
    /// declaration order. `labels[i]` is the label for field `i`;
    /// interned once at plan-build time.
    EnterRecord { labels: Box<[String]> },
    /// Enter a `tuple` — the next `element_count` ops are its
    /// elements, in declaration order.
    EnterTuple { element_count: usize },
    /// Leave the current aggregate frame. Balanced with `EnterRecord`
    /// / `EnterTuple` at plan-build time.
    Leave,
    /// A `variant` / `option` / `result` frame. The M10 R3.1
    /// join-of-payloads path. Consumes / produces
    /// `joined_flats.len()` flat slots — one discriminant plus the
    /// joined payload region. Each case's slot-by-slot coercion runs
    /// through [`wasmcm_canonical::coerce_lift`] /
    /// [`wasmcm_canonical::coerce_lower`] against the precomputed
    /// `payload_flats`, matching
    /// [`wasmcm_canonical::flat_lift_variant`] /
    /// [`wasmcm_canonical::flat_lower_variant`] at the bit level.
    Variant {
        cases: Box<[VariantCasePlan]>,
        joined_flats: Box<[CoreFlatType]>,
        shape: VariantShape,
    },
}

/// A compiled per-func marshal plan.
///
/// Built at bind time by [`Self::try_build`] from a resolved
/// [`FuncType`]. Executed on the hot path by [`lower_via_plan`] /
/// [`lift_via_plan`].
#[derive(Debug, Clone)]
pub(crate) struct MarshalPlan {
    /// One structural op sequence per param — kept partitioned so the
    /// runtime can zip against `&[ComponentValue]` without a separate
    /// arg-boundary marker in the op stream.
    params: Vec<Vec<PlanOp>>,
    /// Op sequence for the (single) result, or `None` if the func
    /// returns no result. Same shape as `params`.
    result: Option<Vec<PlanOp>>,
    /// Pre-computed flat width of all params combined — sized
    /// `Vec<Value>` at call time in one allocation.
    params_flat_width: usize,
    /// Pre-computed flat width of the result, if any.
    result_flat_width: usize,
}

impl MarshalPlan {
    /// Attempt to build a plan for this func type. Returns `None` when
    /// the shape is outside the R3 covered surface (see the module
    /// docstring). Errors surface only for genuinely broken IR (e.g.
    /// an unresolvable [`TypeIdx`]).
    pub(crate) fn try_build(
        component: &Component,
        func_ty: &FuncType,
    ) -> Result<Option<Self>, RuntimeError> {
        // R3 is synchronous; async funcs never make it this far, but
        // guard defensively.
        if func_ty.is_async {
            return Ok(None);
        }
        let mut params = Vec::with_capacity(func_ty.params.len());
        let mut params_flat_width = 0usize;
        for (_, vt) in &func_ty.params {
            let Some(ops) = try_build_val_ops(component, vt)? else {
                return Ok(None);
            };
            params_flat_width = params_flat_width.saturating_add(count_flat_slots(&ops));
            params.push(ops);
        }
        let (result, result_flat_width) = match &func_ty.result {
            None => (None, 0usize),
            Some(vt) => {
                let Some(ops) = try_build_val_ops(component, vt)? else {
                    return Ok(None);
                };
                let w = count_flat_slots(&ops);
                (Some(ops), w)
            }
        };
        Ok(Some(Self {
            params,
            result,
            params_flat_width,
            result_flat_width,
        }))
    }

    /// The compiled flat-param width. Used by the R3 dispatch to size
    /// the outgoing `Vec<Value>` in one allocation.
    #[allow(dead_code)]
    pub(crate) const fn params_flat_width(&self) -> usize {
        self.params_flat_width
    }

    /// The compiled flat-result width.
    #[allow(dead_code)]
    pub(crate) const fn result_flat_width(&self) -> usize {
        self.result_flat_width
    }
}

/// Try to compile ops for one [`ValType`]. Returns `Ok(None)` if the
/// shape falls outside the R3 covered surface.
fn try_build_val_ops(
    component: &Component,
    vt: &ValType,
) -> Result<Option<Vec<PlanOp>>, RuntimeError> {
    let mut out = Vec::new();
    if !push_val_ops(component, vt, &mut out)? {
        return Ok(None);
    }
    Ok(Some(out))
}

fn push_val_ops(
    component: &Component,
    vt: &ValType,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    match vt {
        ValType::Prim(p) => Ok(push_prim_op(*p, out)),
        ValType::Ref(idx) => {
            let td = resolve_type_def(component, *idx).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "plan builder: type index {} outside the type space",
                    idx.0
                ))
            })?;
            let wasmcm_ir::TypeDef::Defined(dvt) = td else {
                return Ok(false);
            };
            push_def_ops(component, dvt, out)
        }
    }
}

fn push_prim_op(p: PrimValType, out: &mut Vec<PlanOp>) -> bool {
    let leaf = match p {
        PrimValType::Bool => LeafKind::Bool,
        PrimValType::S8 => LeafKind::S8,
        PrimValType::U8 => LeafKind::U8,
        PrimValType::S16 => LeafKind::S16,
        PrimValType::U16 => LeafKind::U16,
        PrimValType::S32 => LeafKind::S32,
        PrimValType::U32 => LeafKind::U32,
        PrimValType::S64 => LeafKind::S64,
        PrimValType::U64 => LeafKind::U64,
        PrimValType::F32 => LeafKind::F32,
        PrimValType::F64 => LeafKind::F64,
        PrimValType::Char => LeafKind::Char,
        // Memory-mode arms — plan refuses so the interpreter path
        // handles them.
        PrimValType::String | PrimValType::ErrorContext => return false,
    };
    out.push(PlanOp::Leaf(leaf));
    true
}

fn push_def_ops(
    component: &Component,
    dvt: &DefValType,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(push_prim_op(*p, out)),
        DefValType::Record(fields) => push_record_ops(component, fields, out),
        DefValType::Tuple(elements) => push_tuple_ops(component, elements, out),
        DefValType::Flags(labels) => {
            let mut resolved = Vec::with_capacity(labels.len());
            for id in labels {
                let s = component.strings.get(*id).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan: string table missing an interned flag label".into(),
                    )
                })?;
                resolved.push(s.to_string());
            }
            out.push(PlanOp::Leaf(LeafKind::Flags(resolved.into_boxed_slice())));
            Ok(true)
        }
        DefValType::Enum(cases) => {
            let mut resolved = Vec::with_capacity(cases.len());
            for id in cases {
                let s = component.strings.get(*id).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan: string table missing an interned enum case label".into(),
                    )
                })?;
                resolved.push(s.to_string());
            }
            out.push(PlanOp::Leaf(LeafKind::Enum(resolved.into_boxed_slice())));
            Ok(true)
        }
        DefValType::Own(target) => {
            out.push(PlanOp::Leaf(LeafKind::Own(*target)));
            Ok(true)
        }
        DefValType::Borrow(target) => {
            out.push(PlanOp::Leaf(LeafKind::Borrow(*target)));
            Ok(true)
        }
        // M10 R3.1: variant / option / result now build to a
        // `PlanOp::Variant` frame; the case-flats and joined types
        // are resolved once here at bind time so the executor only
        // pays for discriminant dispatch + per-slot coercion at
        // call time.
        DefValType::Variant(cases) => {
            push_variant_ops(component, cases, VariantShape::Variant, out)
        }
        DefValType::Option(inner) => push_option_ops(component, inner, out),
        DefValType::Result { ok, err } => {
            push_result_ops(component, ok.as_deref(), err.as_deref(), out)
        }
        // Everything else — memory-mode aggregates (`list`), and
        // deferred families — the plan refuses so the interpreter
        // takes over.
        DefValType::List(_)
        | DefValType::Stream(_)
        | DefValType::Future(_)
        | DefValType::Map { .. }
        | DefValType::FixedLengthList { .. }
        | DefValType::ErrorContext => Ok(false),
    }
}

/// Build a [`PlanOp::Variant`] for a named `variant` from the
/// component's type table. Any case whose payload the R3 plan can't
/// cover (e.g. a `string` payload inside a variant case) surfaces as
/// `Ok(false)` — the parent then rewinds via the same channel and
/// the interpreter takes over.
fn push_variant_ops(
    component: &Component,
    cases: &[VariantCase],
    shape: VariantShape,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    let mut case_plans: Vec<VariantCasePlan> = Vec::with_capacity(cases.len());
    let mut case_flats_owned: Vec<Option<Vec<CoreFlatType>>> = Vec::with_capacity(cases.len());
    for c in cases {
        let label = component
            .strings
            .get(c.name)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan: string table missing an interned variant case label".into(),
                )
            })?
            .to_string();
        let (payload_ops, payload_flats) = match &c.ty {
            None => (None, Vec::new()),
            Some(vt) => {
                let Some(ops) = try_build_val_ops(component, vt)? else {
                    return Ok(false);
                };
                let flats = flatten_vt_local(component, vt)?;
                (Some(ops.into_boxed_slice()), flats)
            }
        };
        case_flats_owned.push(if payload_ops.is_some() {
            Some(payload_flats.clone())
        } else {
            None
        });
        case_plans.push(VariantCasePlan {
            label,
            payload_flats: payload_flats.into_boxed_slice(),
            payload_ops,
        });
    }
    let borrowed: Vec<Option<&[CoreFlatType]>> =
        case_flats_owned.iter().map(|o| o.as_deref()).collect();
    let joined_flats = flatten_variant(&borrowed);
    out.push(PlanOp::Variant {
        cases: case_plans.into_boxed_slice(),
        joined_flats: joined_flats.into_boxed_slice(),
        shape,
    });
    Ok(true)
}

/// Build a [`PlanOp::Variant`] for an `option<T>` — despecialises
/// to `variant { none, some(T) }`. Case labels are the fixed strings
/// `"none"` / `"some"` per the canonical spec (matching the
/// interpreter's [`wasmcm_canonical::option_to_variant`] wrapping).
fn push_option_ops(
    component: &Component,
    inner: &ValType,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    let Some(inner_ops) = try_build_val_ops(component, inner)? else {
        return Ok(false);
    };
    let inner_flats = flatten_vt_local(component, inner)?;
    let cases: Vec<VariantCasePlan> = alloc::vec![
        VariantCasePlan {
            label: "none".into(),
            payload_flats: Box::new([]),
            payload_ops: None,
        },
        VariantCasePlan {
            label: "some".into(),
            payload_flats: inner_flats.clone().into_boxed_slice(),
            payload_ops: Some(inner_ops.into_boxed_slice()),
        },
    ];
    let per_case: [Option<&[CoreFlatType]>; 2] = [None, Some(inner_flats.as_slice())];
    let joined_flats = flatten_variant(&per_case);
    out.push(PlanOp::Variant {
        cases: cases.into_boxed_slice(),
        joined_flats: joined_flats.into_boxed_slice(),
        shape: VariantShape::Option,
    });
    Ok(true)
}

/// Build a [`PlanOp::Variant`] for a `result<T, E>` — despecialises
/// to `variant { ok(T)?, err(E)? }`. Both sides are independently
/// `Option<ValType>`; all four presence-arm combos are valid.
fn push_result_ops(
    component: &Component,
    ok: Option<&ValType>,
    err: Option<&ValType>,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    let (ok_ops, ok_flats) = match ok {
        None => (None, Vec::new()),
        Some(vt) => {
            let Some(o) = try_build_val_ops(component, vt)? else {
                return Ok(false);
            };
            (Some(o.into_boxed_slice()), flatten_vt_local(component, vt)?)
        }
    };
    let (err_ops, err_flats) = match err {
        None => (None, Vec::new()),
        Some(vt) => {
            let Some(o) = try_build_val_ops(component, vt)? else {
                return Ok(false);
            };
            (Some(o.into_boxed_slice()), flatten_vt_local(component, vt)?)
        }
    };
    let ok_case = VariantCasePlan {
        label: "ok".into(),
        payload_flats: ok_flats.clone().into_boxed_slice(),
        payload_ops: ok_ops,
    };
    let err_case = VariantCasePlan {
        label: "err".into(),
        payload_flats: err_flats.clone().into_boxed_slice(),
        payload_ops: err_ops,
    };
    let per_case: [Option<&[CoreFlatType]>; 2] = [
        if ok.is_some() { Some(ok_flats.as_slice()) } else { None },
        if err.is_some() { Some(err_flats.as_slice()) } else { None },
    ];
    let joined_flats = flatten_variant(&per_case);
    out.push(PlanOp::Variant {
        cases: alloc::vec![ok_case, err_case].into_boxed_slice(),
        joined_flats: joined_flats.into_boxed_slice(),
        shape: VariantShape::Result,
    });
    Ok(true)
}

/// A trimmed reproduction of [`crate::marshal::flatten_vt`] scoped
/// to the value families the plan builder itself handles.
///
/// The marshal one is `pub(crate)`; re-deriving here with the
/// canonical crate's public helpers keeps this module dependency-slim
/// and its test surface focused on the plan's own logic. Any shape
/// the plan already refuses (e.g. `stream`) also surfaces here as
/// `RuntimeError::Unsupported` — that's fine because the caller has
/// already gated on `try_build_val_ops` returning `Some(...)` before
/// this helper runs.
fn flatten_vt_local(
    component: &Component,
    vt: &ValType,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    match vt {
        ValType::Prim(p) => Ok(flatten(p)),
        ValType::Ref(idx) => {
            let td = resolve_type_def(component, *idx).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "plan: unresolved type index {} in variant payload flatten",
                    idx.0
                ))
            })?;
            let wasmcm_ir::TypeDef::Defined(dvt) = td else {
                return Err(RuntimeError::Unsupported(
                    "plan: variant payload references a non-defvaltype".into(),
                ));
            };
            flatten_def_local(component, dvt)
        }
    }
}

fn flatten_def_local(
    component: &Component,
    dvt: &DefValType,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    use wasmcm_canonical::{flatten_enum, flatten_flags, flatten_record, flatten_tuple};
    #[allow(clippy::cast_possible_truncation)]
    match dvt {
        DefValType::Prim(p) => Ok(flatten(p)),
        DefValType::Record(fields) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(fields.len());
            for f in fields {
                flats.push(flatten_vt_local(component, &f.ty)?);
            }
            Ok(flatten_record(flats.iter().map(Vec::as_slice)))
        }
        DefValType::Tuple(elements) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(elements.len());
            for e in elements {
                flats.push(flatten_vt_local(component, e)?);
            }
            Ok(flatten_tuple(flats.iter().map(Vec::as_slice)))
        }
        DefValType::Flags(labels) => Ok(flatten_flags(labels.len() as u32)),
        DefValType::Enum(cases) => Ok(flatten_enum(cases.len() as u32)),
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(alloc::vec![CoreFlatType::I32]),
        DefValType::Variant(cases) => {
            let mut per: Vec<Option<Vec<CoreFlatType>>> = Vec::with_capacity(cases.len());
            for c in cases {
                per.push(match &c.ty {
                    None => None,
                    Some(vt) => Some(flatten_vt_local(component, vt)?),
                });
            }
            let borrowed: Vec<Option<&[CoreFlatType]>> =
                per.iter().map(|o| o.as_deref()).collect();
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Option(inner) => {
            let inner_flat = flatten_vt_local(component, inner)?;
            let per: [Option<&[CoreFlatType]>; 2] = [None, Some(&inner_flat)];
            Ok(flatten_variant(&per))
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt_local(component, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local(component, v)?),
            };
            let per: [Option<&[CoreFlatType]>; 2] = [ok_flat.as_deref(), err_flat.as_deref()];
            Ok(flatten_variant(&per))
        }
        other => Err(RuntimeError::Unsupported(alloc::format!(
            "plan: flatten unsupported for {other:?}",
        ))),
    }
}

fn push_record_ops(
    component: &Component,
    fields: &[RecordField],
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    let mut labels: Vec<String> = Vec::with_capacity(fields.len());
    for f in fields {
        let s = component.strings.get(f.name).ok_or_else(|| {
            RuntimeError::Unsupported(
                "plan: string table missing an interned record field label".into(),
            )
        })?;
        labels.push(s.to_string());
    }
    out.push(PlanOp::EnterRecord {
        labels: labels.into_boxed_slice(),
    });
    for f in fields {
        if !push_val_ops(component, &f.ty, out)? {
            return Ok(false);
        }
    }
    out.push(PlanOp::Leave);
    Ok(true)
}

fn push_tuple_ops(
    component: &Component,
    elements: &[ValType],
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    out.push(PlanOp::EnterTuple {
        element_count: elements.len(),
    });
    for e in elements {
        if !push_val_ops(component, e, out)? {
            return Ok(false);
        }
    }
    out.push(PlanOp::Leave);
    Ok(true)
}

/// Count how many flat `Value` slots this op sequence emits when
/// lowered / lifted. Precomputed once at plan-build time.
///
/// Op-family widths:
/// - [`PlanOp::Leaf`] contributes exactly one slot (the leaf reads /
///   writes one [`Value`] in every arm — scalars, own, borrow).
/// - [`PlanOp::EnterRecord`] / [`PlanOp::EnterTuple`] / [`PlanOp::Leave`]
///   are structural — the payload's own leaf ops sit inside the
///   brackets and get counted directly.
/// - [`PlanOp::Variant`] is *self-contained* (see [`PlanOp`]'s doc):
///   its width is `joined_flats.len()` — one discriminant slot plus
///   the joined payload region. The per-case coercion at execute time
///   walks this same joined width, so counting `joined_flats.len()`
///   here matches the wire the R3.1 variant path lifts / lowers.
fn count_flat_slots(ops: &[PlanOp]) -> usize {
    let mut n = 0usize;
    for op in ops {
        match op {
            PlanOp::Leaf(_) => n = n.saturating_add(1),
            PlanOp::Variant { joined_flats, .. } => {
                n = n.saturating_add(joined_flats.len());
            }
            PlanOp::EnterRecord { .. }
            | PlanOp::EnterTuple { .. }
            | PlanOp::Leave => {}
        }
    }
    n
}

// -----------------------------------------------------------------------------
// Execution — lower.
// -----------------------------------------------------------------------------

/// Execute the plan's lower path over `args`, producing the flat
/// `Vec<Value>` the adapter or core func expects.
///
/// This is the R3 replacement for [`crate::marshal::lower_flat_value`]
/// on the plan-covered surface. Behaviour is identical to the
/// interpreter path — the R3 win is a shorter code path per call
/// (no `flatten_vt` recursion, no `resolve_labels` string allocation,
/// no intermediate `Vec<CoreValue>` before conversion to `Value`).
pub(crate) fn lower_via_plan(
    plan: &MarshalPlan,
    args: &[ComponentValue],
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<Value>, RuntimeError> {
    if args.len() != plan.params.len() {
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "plan-params arity matches arg count",
            found: "arg count differs from plan-params",
        }));
    }
    let mut out = Vec::with_capacity(plan.params_flat_width);
    for (ops, arg) in plan.params.iter().zip(args.iter()) {
        lower_one(ops, arg, &mut out, resources)?;
    }
    Ok(out)
}

fn lower_one(
    ops: &[PlanOp],
    root: &ComponentValue,
    out: &mut Vec<Value>,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    // A single work stack of frames. Each frame either has an owned
    // Vec (for record-shaped aggregates, where we need to copy field
    // values out of the `Vec<(String, ComponentValue)>` structure) or
    // borrows a slice (for tuple-shaped, where `ComponentValue::Tuple`
    // stores a `Vec<ComponentValue>` directly).
    //
    // Note: to keep the hot loop straight-line, we treat the incoming
    // `root` as an initial one-shot frame — `LowerFrame::Single(root)`
    // — so subsequent op-handling never needs to check "am I at the
    // top level or nested?".
    let mut stack: Vec<LowerFrame<'_>> = Vec::new();
    stack.push(LowerFrame::Single(root));

    for op in ops {
        match op {
            PlanOp::EnterRecord { labels } => {
                let target = next_lower_target(&mut stack)?;
                let ComponentValue::Record(fields) = target else {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record",
                        found: target.kind_str(),
                    }));
                };
                if fields.len() != labels.len() {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record with declared field count",
                        found: "record with mismatched field count",
                    }));
                }
                let owned: Vec<ComponentValue> =
                    fields.iter().map(|(_, v)| v.clone()).collect();
                stack.push(LowerFrame::Owned { values: owned, cursor: 0 });
            }
            PlanOp::EnterTuple { element_count } => {
                let target = next_lower_target(&mut stack)?;
                let ComponentValue::Tuple(elements) = target else {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "tuple",
                        found: target.kind_str(),
                    }));
                };
                if elements.len() != *element_count {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "tuple with declared element count",
                        found: "tuple with mismatched element count",
                    }));
                }
                // Tuple field values are shape-identical to the owned
                // path; keep the frame representation uniform to avoid
                // a per-op discriminant check on `.next()`.
                let owned: Vec<ComponentValue> = elements.clone();
                stack.push(LowerFrame::Owned { values: owned, cursor: 0 });
            }
            PlanOp::Leave => {
                stack.pop();
            }
            PlanOp::Leaf(kind) => {
                let target_owned = next_lower_target_owned(&mut stack)?;
                lower_leaf(kind, &target_owned, out, resources)?;
            }
            PlanOp::Variant {
                cases,
                joined_flats,
                shape,
            } => {
                let target_owned = next_lower_target_owned(&mut stack)?;
                lower_variant(cases, joined_flats, *shape, &target_owned, out, resources)?;
            }
        }
    }
    Ok(())
}

/// Lower a `PlanOp::Variant` frame: unwrap the caller's value into a
/// canonical variant view, look up the case by label, lower the
/// payload with the per-case nested plan ops, coerce each slot up to
/// the joined type via [`coerce_lower`], and pad any joined tail slots
/// this case doesn't fill. Mirrors
/// [`wasmcm_canonical::flat_lower_variant`] exactly at the bit level.
fn lower_variant(
    cases: &[VariantCasePlan],
    joined_flats: &[CoreFlatType],
    shape: VariantShape,
    value: &ComponentValue,
    out: &mut Vec<Value>,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    let variant = shape_to_variant_view(shape, value)?;
    let ComponentValue::Variant {
        case, payload, ..
    } = &variant
    else {
        // shape_to_variant_view always returns a Variant view; a
        // mismatch here means the helper's own invariant broke.
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "variant view",
            found: variant.kind_str(),
        }));
    };
    let case_idx = cases
        .iter()
        .position(|c| c.label == *case)
        .ok_or_else(|| RuntimeError::Canonical(CanonError::UnknownVariantCase(case.clone())))?;
    let case_plan = &cases[case_idx];

    // Discriminant slot.
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    out.push(Value::I32(case_idx as i32));

    // Payload — lower with the per-case nested plan, then coerce each
    // slot up to the joined type.
    let raw_payload: Vec<Value> = match (payload.as_deref(), case_plan.payload_ops.as_deref()) {
        (None, None) => Vec::new(),
        (Some(pv), Some(ops)) => {
            let mut buf: Vec<Value> = Vec::with_capacity(case_plan.payload_flats.len());
            lower_one(ops, pv, &mut buf, resources)?;
            buf
        }
        (Some(_), None) => {
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "payload-less variant case",
                found: "variant case with payload",
            }));
        }
        (None, Some(_)) => {
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "variant case with payload",
                found: "payload-less variant value",
            }));
        }
    };
    if raw_payload.len() != case_plan.payload_flats.len() {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: case_plan.payload_flats.len(),
            found: raw_payload.len(),
        }));
    }
    // Coerce case-slot → joined-slot per position.
    for (i, raw) in raw_payload.into_iter().enumerate() {
        let case_ty = case_plan.payload_flats[i];
        let joined_ty = joined_flats[1 + i];
        let coerced = coerce_lower(case_ty, joined_ty, value_to_core(raw)?)?;
        out.push(core_to_value(coerced));
    }
    // Pad any remaining joined tail slots this case's payload doesn't
    // reach — the wire always carries `joined_flats.len()` slots.
    for joined_ty in &joined_flats[1 + case_plan.payload_flats.len()..] {
        out.push(core_to_value(zero_of_core(*joined_ty)));
    }
    Ok(())
}

/// Unwrap the caller-visible `ComponentValue::Option` / `::Result` /
/// `::Variant` into a canonical `ComponentValue::Variant` view so the
/// lower path can dispatch on case label uniformly.
fn shape_to_variant_view(
    shape: VariantShape,
    value: &ComponentValue,
) -> Result<ComponentValue, RuntimeError> {
    match shape {
        VariantShape::Variant => match value {
            ComponentValue::Variant { .. } => Ok(value.clone()),
            other => Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "variant",
                found: other.kind_str(),
            })),
        },
        VariantShape::Option => match value {
            ComponentValue::Option(_) => Ok(wasmcm_canonical::option_to_variant(value)?),
            other => Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "option",
                found: other.kind_str(),
            })),
        },
        VariantShape::Result => match value {
            ComponentValue::Result(_) => Ok(wasmcm_canonical::result_to_variant(value)?),
            other => Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "result",
                found: other.kind_str(),
            })),
        },
    }
}

/// Convert a flat host [`Value`] slot to the canonical [`CoreValue`]
/// slot the [`coerce_lift`] / [`coerce_lower`] helpers expect. The
/// canonical ABI flat vocabulary is a strict subset of `Value`'s
/// seven arms, so any `V128 / FuncRef / ExternRef` on the flat wire
/// is a genuine layout bug.
fn value_to_core(v: Value) -> Result<CoreValue, RuntimeError> {
    match v {
        Value::I32(x) => Ok(CoreValue::I32(x)),
        Value::I64(x) => Ok(CoreValue::I64(x)),
        Value::F32(x) => Ok(CoreValue::F32(x)),
        Value::F64(x) => Ok(CoreValue::F64(x)),
        Value::V128(_) | Value::FuncRef(_) | Value::ExternRef(_) => Err(RuntimeError::Canonical(
            CanonError::TypeMismatch {
                expected: "canonical flat scalar",
                found: "non-flat core value",
            },
        )),
    }
}

const fn core_to_value(v: CoreValue) -> Value {
    match v {
        CoreValue::I32(x) => Value::I32(x),
        CoreValue::I64(x) => Value::I64(x),
        CoreValue::F32(x) => Value::F32(x),
        CoreValue::F64(x) => Value::F64(x),
    }
}

/// A zero of the given core flat type — used to pad joined tail slots
/// on the lower side when the selected case's payload is shorter than
/// the joined flat sequence.
const fn zero_of_core(t: CoreFlatType) -> CoreValue {
    match t {
        CoreFlatType::I32 => CoreValue::I32(0),
        CoreFlatType::I64 => CoreValue::I64(0),
        CoreFlatType::F32 => CoreValue::F32(0.0),
        CoreFlatType::F64 => CoreValue::F64(0.0),
    }
}

/// A lowering-side frame — either a one-shot pointer into the incoming
/// root value (initial frame only) or an owned aggregate we
/// materialised out of the parent value.
enum LowerFrame<'a> {
    Single(&'a ComponentValue),
    Owned {
        values: Vec<ComponentValue>,
        cursor: usize,
    },
}

/// Peek the next value to hand to an Enter* op — used only for the
/// aggregate-typed leaf handling where we need to inspect the shape
/// without consuming the frame. Returns a reference borrowed from the
/// stack; the caller must not further borrow the stack until it drops
/// this reference.
fn next_lower_target<'a>(
    stack: &'a mut Vec<LowerFrame<'_>>,
) -> Result<&'a ComponentValue, RuntimeError> {
    let top = stack.last_mut().ok_or(RuntimeError::Canonical(
        CanonError::TypeMismatch {
            expected: "plan cursor: at least one active frame",
            found: "plan cursor: exhausted",
        },
    ))?;
    match top {
        LowerFrame::Single(v) => {
            // Steal the reference — after consuming, the caller's op
            // will push a new frame (Enter*) so this frame is done
            // being consumed anyway. Retain a duplicate reference on
            // the stack so the borrow checker keeps it live.
            let vr: &ComponentValue = v;
            Ok(vr)
        }
        LowerFrame::Owned { values, cursor } => {
            if *cursor >= values.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "plan cursor: field index within bounds",
                    found: "plan cursor: out of bounds",
                }));
            }
            let idx = *cursor;
            *cursor = cursor.saturating_add(1);
            Ok(&values[idx])
        }
    }
}

/// Same as [`next_lower_target`] but returns an owned clone so the
/// call site can free the stack borrow before dispatching to
/// [`lower_leaf`] (which needs `&mut ResourceCtx`). This is only
/// per-leaf, not per-aggregate, so the clone cost is bounded by the
/// leaf's own size — for the R3 covered surface the largest is a
/// `Vec<String>` inside `ComponentValue::Flags`, which is rare.
fn next_lower_target_owned(
    stack: &mut Vec<LowerFrame<'_>>,
) -> Result<ComponentValue, RuntimeError> {
    let top = stack.last_mut().ok_or(RuntimeError::Canonical(
        CanonError::TypeMismatch {
            expected: "plan cursor: at least one active frame",
            found: "plan cursor: exhausted",
        },
    ))?;
    match top {
        LowerFrame::Single(v) => Ok((*v).clone()),
        LowerFrame::Owned { values, cursor } => {
            if *cursor >= values.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "plan cursor: field index within bounds",
                    found: "plan cursor: out of bounds",
                }));
            }
            let idx = *cursor;
            *cursor = cursor.saturating_add(1);
            Ok(values[idx].clone())
        }
    }
}

// `lower_leaf` and `lift_leaf` are one big per-arm match; splitting
// them into per-family helpers would obscure the "one branch per
// wire-type" reading and doesn't reduce cyclomatic complexity.
#[allow(clippy::too_many_lines)]
fn lower_leaf(
    kind: &LeafKind,
    v: &ComponentValue,
    out: &mut Vec<Value>,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    match kind {
        LeafKind::Bool => {
            let ComponentValue::Bool(x) = v else {
                return Err(mismatch("bool", v));
            };
            out.push(Value::I32(i32::from(*x)));
        }
        LeafKind::S8 => {
            let ComponentValue::S8(x) = v else {
                return Err(mismatch("s8", v));
            };
            out.push(Value::I32(i32::from(*x)));
        }
        LeafKind::U8 => {
            let ComponentValue::U8(x) = v else {
                return Err(mismatch("u8", v));
            };
            out.push(Value::I32(i32::from(*x)));
        }
        LeafKind::S16 => {
            let ComponentValue::S16(x) = v else {
                return Err(mismatch("s16", v));
            };
            out.push(Value::I32(i32::from(*x)));
        }
        LeafKind::U16 => {
            let ComponentValue::U16(x) = v else {
                return Err(mismatch("u16", v));
            };
            out.push(Value::I32(i32::from(*x)));
        }
        LeafKind::S32 => {
            let ComponentValue::S32(x) = v else {
                return Err(mismatch("s32", v));
            };
            out.push(Value::I32(*x));
        }
        LeafKind::U32 => {
            let ComponentValue::U32(x) = v else {
                return Err(mismatch("u32", v));
            };
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(*x as i32));
        }
        LeafKind::S64 => {
            let ComponentValue::S64(x) = v else {
                return Err(mismatch("s64", v));
            };
            out.push(Value::I64(*x));
        }
        LeafKind::U64 => {
            let ComponentValue::U64(x) = v else {
                return Err(mismatch("u64", v));
            };
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I64(*x as i64));
        }
        LeafKind::F32 => {
            let ComponentValue::F32(x) = v else {
                return Err(mismatch("f32", v));
            };
            out.push(Value::F32(*x));
        }
        LeafKind::F64 => {
            let ComponentValue::F64(x) = v else {
                return Err(mismatch("f64", v));
            };
            out.push(Value::F64(*x));
        }
        LeafKind::Char => {
            let ComponentValue::Char(c) = v else {
                return Err(mismatch("char", v));
            };
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(u32::from(*c) as i32));
        }
        LeafKind::Flags(labels) => {
            let ComponentValue::Flags(set) = v else {
                return Err(mismatch("flags", v));
            };
            // Pack set-labels into a single i32 word. Labels the value
            // names that aren't declared surface as TypeMismatch. R3
            // caps at 32 labels per canon spec — anything wider would
            // require multi-slot output, which the plan doesn't accept.
            if labels.len() > 32 {
                return Err(RuntimeError::Unsupported(
                    "plan: flags with more than 32 labels not covered at R3".into(),
                ));
            }
            let mut bits: u32 = 0;
            for label in set {
                let mut hit = false;
                for (i, decl) in labels.iter().enumerate() {
                    if decl == label {
                        bits |= 1u32 << i;
                        hit = true;
                        break;
                    }
                }
                if !hit {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "flag label declared by type",
                        found: "flag label not in declared set",
                    }));
                }
            }
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(bits as i32));
        }
        LeafKind::Enum(cases) => {
            let ComponentValue::Enum { case, .. } = v else {
                return Err(mismatch("enum", v));
            };
            let mut idx: Option<usize> = None;
            for (i, decl) in cases.iter().enumerate() {
                if decl == case {
                    idx = Some(i);
                    break;
                }
            }
            let idx = idx.ok_or(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "enum case declared by type",
                found: "enum case not in declared list",
            }))?;
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            out.push(Value::I32(idx as i32));
        }
        // Wall 15: plan-executor's lower emits the handle's raw i32
        // (standard Canonical-ABI wire), matching the interpreter's
        // `wire_of_by_id` path in `marshal.rs`. See
        // `ResourceCtx::wire_of` for the M6-vs-STD reconciliation.
        LeafKind::Own(target) => {
            let ComponentValue::Own(handle) = v else {
                return Err(mismatch("own", v));
            };
            let raw =
                resources.wire_of_pub(*target, *handle, crate::marshal::WireKind::Own)?;
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(raw as i32));
        }
        LeafKind::Borrow(target) => {
            let ComponentValue::Borrow(handle) = v else {
                return Err(mismatch("borrow", v));
            };
            let raw =
                resources.wire_of_pub(*target, *handle, crate::marshal::WireKind::Borrow)?;
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(raw as i32));
        }
    }
    Ok(())
}

fn mismatch(expected: &'static str, found: &ComponentValue) -> RuntimeError {
    RuntimeError::Canonical(CanonError::TypeMismatch {
        expected,
        found: found.kind_str(),
    })
}

// -----------------------------------------------------------------------------
// Execution — lift.
// -----------------------------------------------------------------------------

/// Execute the plan's lift path over `host_results`, producing a
/// single [`ComponentValue`] matching the func's declared result type.
/// Returns `None` if the plan has no result — caller then produces
/// an empty result vec.
pub(crate) fn lift_via_plan(
    plan: &MarshalPlan,
    host_results: &[Value],
    resources: &mut ResourceCtx<'_>,
) -> Result<Option<ComponentValue>, RuntimeError> {
    let Some(result_ops) = plan.result.as_ref() else {
        if !host_results.is_empty() {
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "no-result func returns zero flat values",
                found: "extra flat values on the return wire",
            }));
        }
        return Ok(None);
    };
    if host_results.len() != plan.result_flat_width {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: plan.result_flat_width,
            found: host_results.len(),
        }));
    }
    let mut cursor = 0usize;
    let v = lift_one(result_ops, host_results, &mut cursor, resources)?;
    debug_assert_eq!(cursor, host_results.len(), "plan lift cursor unbalanced");
    Ok(Some(v))
}

fn lift_one(
    ops: &[PlanOp],
    host_results: &[Value],
    cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    // Iterate ops with a cursor. On EnterRecord/Tuple we recurse
    // through a small helper that builds the child list up to the
    // matching Leave. This is not the tightest possible loop but
    // matches lower_one's shape and stays readable.
    let mut i = 0usize;
    lift_step(ops, &mut i, host_results, cursor, resources)
}

fn lift_step(
    ops: &[PlanOp],
    op_cursor: &mut usize,
    host_results: &[Value],
    slot_cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let op = &ops[*op_cursor];
    *op_cursor = op_cursor.saturating_add(1);
    match op {
        PlanOp::Leaf(kind) => lift_leaf(kind, host_results, slot_cursor, resources),
        PlanOp::EnterRecord { labels } => {
            // Declared field labels are cached inside the plan at
            // build time — the lift path emits `ComponentValue::Record`
            // with correct names in one pass; no post-lift walk needed.
            let mut fields = Vec::with_capacity(labels.len());
            for label in labels {
                let v = lift_step(ops, op_cursor, host_results, slot_cursor, resources)?;
                fields.push((label.clone(), v));
            }
            match &ops[*op_cursor] {
                PlanOp::Leave => *op_cursor = op_cursor.saturating_add(1),
                _ => {
                    return Err(RuntimeError::Unsupported(
                        "plan: unbalanced EnterRecord / Leave".into(),
                    ))
                }
            }
            Ok(ComponentValue::Record(fields))
        }
        PlanOp::EnterTuple { element_count } => {
            let mut elems = Vec::with_capacity(*element_count);
            for _ in 0..*element_count {
                let v = lift_step(ops, op_cursor, host_results, slot_cursor, resources)?;
                elems.push(v);
            }
            match &ops[*op_cursor] {
                PlanOp::Leave => *op_cursor = op_cursor.saturating_add(1),
                _ => {
                    return Err(RuntimeError::Unsupported(
                        "plan: unbalanced EnterTuple / Leave".into(),
                    ))
                }
            }
            Ok(ComponentValue::Tuple(elems))
        }
        PlanOp::Leave => Err(RuntimeError::Unsupported(
            "plan: stray Leave without matching Enter".into(),
        )),
        PlanOp::Variant {
            cases,
            joined_flats,
            shape,
        } => lift_variant(cases, joined_flats, *shape, host_results, slot_cursor, resources),
    }
}

/// Lift a `PlanOp::Variant` frame: consume `joined_flats.len()`
/// slots, dispatch on the discriminant, coerce each payload slot
/// from joined-type down to case-flat-type via [`coerce_lift`], and
/// recursively lift the case's payload through its nested plan.
/// Reshapes the synthesised variant back into
/// [`ComponentValue::Option`] / [`::Result`] when the frame was
/// built from an `option<T>` / `result<T, E>` shape.
fn lift_variant(
    cases: &[VariantCasePlan],
    joined_flats: &[CoreFlatType],
    shape: VariantShape,
    host_results: &[Value],
    slot_cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let start = *slot_cursor;
    let end = start
        .checked_add(joined_flats.len())
        .ok_or(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: joined_flats.len(),
            found: 0,
        }))?;
    if end > host_results.len() {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: joined_flats.len(),
            found: host_results.len().saturating_sub(start),
        }));
    }
    // The wire always carries exactly `joined_flats.len()` slots for
    // this variant; advance the outer cursor past the whole region
    // even if the selected case reads a shorter prefix.
    *slot_cursor = end;

    let disc = match host_results[start] {
        Value::I32(x) => x,
        ref other => {
            let _ = other;
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "i32 variant discriminant",
                found: "non-i32 discriminant slot",
            }));
        }
    };
    #[allow(clippy::cast_sign_loss)]
    let disc_u = disc as u32;
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    if disc_u >= n_cases {
        return Err(RuntimeError::Canonical(CanonError::InvalidVariantCase {
            discriminant: disc_u,
            cases: n_cases,
        }));
    }
    let case_idx = disc_u as usize;
    let case_plan = &cases[case_idx];

    // Payload — coerce each slot back to the case's own flat type,
    // then recursively lift through the nested plan.
    let payload_val: Option<ComponentValue> = match case_plan.payload_ops.as_deref() {
        None => None,
        Some(ops) => {
            let payload_start = start + 1;
            let mut coerced: Vec<Value> = Vec::with_capacity(case_plan.payload_flats.len());
            for (i, ft) in case_plan.payload_flats.iter().enumerate() {
                let joined_ty = joined_flats[1 + i];
                let raw = value_to_core(host_results[payload_start + i])?;
                let c = coerce_lift(joined_ty, *ft, raw)?;
                coerced.push(core_to_value(c));
            }
            // The nested lift consumes exactly `payload_flats.len()`
            // slots from a private cursor over `coerced`.
            let mut inner_cursor = 0usize;
            let v = lift_one(ops, &coerced, &mut inner_cursor, resources)?;
            debug_assert_eq!(
                inner_cursor,
                case_plan.payload_flats.len(),
                "variant payload lift cursor unbalanced"
            );
            Some(v)
        }
    };

    let variant = ComponentValue::Variant {
        case: case_plan.label.clone(),
        case_index: disc_u,
        payload: payload_val.map(Box::new),
    };
    match shape {
        VariantShape::Variant => Ok(variant),
        VariantShape::Option => Ok(wasmcm_canonical::variant_to_option(variant)?),
        VariantShape::Result => Ok(wasmcm_canonical::variant_to_result(variant)?),
    }
}

#[allow(clippy::too_many_lines)]
fn lift_leaf(
    kind: &LeafKind,
    host_results: &[Value],
    cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let v = host_results.get(*cursor).ok_or_else(|| {
        RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: cursor.saturating_add(1),
            found: host_results.len(),
        })
    })?;
    *cursor = cursor.saturating_add(1);
    match kind {
        LeafKind::Bool => match v {
            Value::I32(x) => Ok(ComponentValue::Bool(*x != 0)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::S8 => match v {
            #[allow(clippy::cast_possible_truncation)]
            Value::I32(x) => Ok(ComponentValue::S8(*x as i8)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::U8 => match v {
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            Value::I32(x) => Ok(ComponentValue::U8(*x as u8)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::S16 => match v {
            #[allow(clippy::cast_possible_truncation)]
            Value::I32(x) => Ok(ComponentValue::S16(*x as i16)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::U16 => match v {
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            Value::I32(x) => Ok(ComponentValue::U16(*x as u16)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::S32 => match v {
            Value::I32(x) => Ok(ComponentValue::S32(*x)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::U32 => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => Ok(ComponentValue::U32(*x as u32)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::S64 => match v {
            Value::I64(x) => Ok(ComponentValue::S64(*x)),
            _ => Err(flat_shape_mismatch("i64", v)),
        },
        LeafKind::U64 => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I64(x) => Ok(ComponentValue::U64(*x as u64)),
            _ => Err(flat_shape_mismatch("i64", v)),
        },
        LeafKind::F32 => match v {
            Value::F32(x) => Ok(ComponentValue::F32(*x)),
            _ => Err(flat_shape_mismatch("f32", v)),
        },
        LeafKind::F64 => match v {
            Value::F64(x) => Ok(ComponentValue::F64(*x)),
            _ => Err(flat_shape_mismatch("f64", v)),
        },
        LeafKind::Char => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let scalar = *x as u32;
                char::from_u32(scalar)
                    .map(ComponentValue::Char)
                    .ok_or(RuntimeError::Canonical(CanonError::InvalidChar(scalar)))
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::Flags(labels) => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let bits = *x as u32;
                let mut set = Vec::new();
                for (i, decl) in labels.iter().enumerate() {
                    if (bits >> i) & 1 == 1 {
                        set.push(decl.clone());
                    }
                }
                Ok(ComponentValue::Flags(set))
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::Enum(cases) => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let idx = *x as u32;
                let case = cases.get(idx as usize).cloned().ok_or(
                    RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "enum discriminant within declared range",
                        found: "enum discriminant out of range",
                    }),
                )?;
                Ok(ComponentValue::Enum {
                    case,
                    case_index: idx,
                })
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        // Wall 15: plan-executor's lift adopts the wire's i32 as
        // either a live STD-canon-ABI handle or a fresh M6-mode rep.
        // See `ResourceCtx::adopt_wire_handle` for the disambiguation.
        LeafKind::Own(target) => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let raw = *x as u32;
                let handle = resources.adopt_wire_handle_pub(*target, raw)?;
                Ok(ComponentValue::Own(handle))
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::Borrow(target) => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let raw = *x as u32;
                let handle = resources.adopt_wire_handle_pub(*target, raw)?;
                Ok(ComponentValue::Borrow(handle))
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
    }
}

fn flat_shape_mismatch(expected: &'static str, v: &Value) -> RuntimeError {
    let _ = v;
    RuntimeError::Canonical(CanonError::TypeMismatch {
        expected,
        found: "non-matching flat slot",
    })
}

// -----------------------------------------------------------------------------
// R3-Lower — guest → host trampoline direction.
// -----------------------------------------------------------------------------
//
// These two helpers mirror `lower_via_plan` / `lift_via_plan` for the
// reverse crossing. The wiring at
// `crate::mint_host_callback_handle_with_local` /
// `crate::mint_host_callback_handle_memfull` (guest → host callback
// trampolines) currently walks `marshal::lift_flat_component_value_memfree`
// / `marshal::lower_flat_component_value_memfree` per aggregate param /
// result — the interpreter tree-walk that R3 already replaced for the
// export direction. The plan-shaped analogs live here so the trampoline
// mint sites can consult a per-trampoline `Option<Arc<MarshalPlan>>` and
// bypass the interpreter walker on the plan-covered surface.
//
// The R3 covered surface applies identically in this direction — the
// same `try_build` returns `Some(plan)` iff every param and (optional)
// result classifies to the R3 scalar / record / tuple / flags / enum /
// variant / option / result / own / borrow subset. Everything else
// (memory-mode `string`, `list<T>`, `stream`, `future`, ...) surfaces as
// `None` and the trampoline stays on the interpreter path unchanged.
//
// Wall 27 (ADR-015) compliance: neither helper acquires the resource
// registry lock for anything but a single leaf op (`own` / `borrow`),
// matching `lower_via_plan` / `lift_via_plan` exactly. The trampoline
// invokes the JS host handler between `lift_params_via_plan` and
// `lower_result_via_plan`; no wasmcm-owned guard survives across that
// dispatch because every `with_registry` scope is contained inside a
// leaf op.

/// Execute the plan's lift path over the flat `guest_params` a `canon
/// lower` trampoline received, producing the `Vec<ComponentValue>` the
/// host callback handler consumes.
///
/// This is the R3-Lower analog of [`lower_via_plan`] — same plan-covered
/// surface, reverse direction. On the export direction the host has a
/// `Vec<ComponentValue>` and needs a flat wire; here the guest handed a
/// flat wire and the host needs a `Vec<ComponentValue>` (one entry per
/// declared param).
///
/// The `guest_params` slice MUST equal `plan.params_flat_width` in
/// length; a mismatch surfaces as [`CanonError::FlatArityMismatch`]
/// because the guest and plan disagree about the trampoline's wire.
pub(crate) fn lift_params_via_plan(
    plan: &MarshalPlan,
    guest_params: &[Value],
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<ComponentValue>, RuntimeError> {
    if guest_params.len() != plan.params_flat_width {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: plan.params_flat_width,
            found: guest_params.len(),
        }));
    }
    let mut out = Vec::with_capacity(plan.params.len());
    let mut slot_cursor = 0usize;
    for ops in &plan.params {
        let mut op_cursor = 0usize;
        let v = lift_step(ops, &mut op_cursor, guest_params, &mut slot_cursor, resources)?;
        // Every param's op sequence is self-contained (its topmost
        // ops open exactly one aggregate frame — or is a single
        // `Leaf` — and the recursive `lift_step` consumes it in one
        // pass). An op-cursor short of `ops.len()` here signals a
        // plan-builder invariant break: a param sequence with a
        // stray tail op past the balanced Enter/Leave brackets.
        debug_assert_eq!(
            op_cursor,
            ops.len(),
            "plan lift_params: per-param op cursor unbalanced ({} of {})",
            op_cursor,
            ops.len()
        );
        out.push(v);
    }
    debug_assert_eq!(
        slot_cursor,
        guest_params.len(),
        "plan lift_params: slot cursor unbalanced across params \
         (consumed {} of {})",
        slot_cursor,
        guest_params.len()
    );
    Ok(out)
}

/// Execute the plan's lower path over the single [`ComponentValue`] the
/// host callback handler produced, yielding the flat wire the guest's
/// `canon lower` trampoline hands back on return.
///
/// This is the R3-Lower analog of [`lift_via_plan`] — same plan-covered
/// surface, reverse direction. On the export direction the plan's
/// result path folded a flat wire into a `ComponentValue`; here the
/// plan's result path unfolds a `ComponentValue` back onto that flat
/// wire.
///
/// Callers MUST NOT invoke this helper for a plan with `result = None`;
/// a no-result func's return path is empty and doesn't need a lower
/// pass at all. If it happens anyway the helper surfaces
/// [`CanonError::TypeMismatch`] rather than silently emitting an empty
/// vec — the trampoline should never reach this branch by construction.
pub(crate) fn lower_result_via_plan(
    plan: &MarshalPlan,
    host_result: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<Value>, RuntimeError> {
    let Some(result_ops) = plan.result.as_deref() else {
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "func with a declared result",
            found: "no-result func handed a value to lower",
        }));
    };
    let mut out = Vec::with_capacity(plan.result_flat_width);
    lower_one(result_ops, host_result, &mut out, resources)?;
    debug_assert_eq!(
        out.len(),
        plan.result_flat_width,
        "plan lower_result: emitted {} slots vs plan.result_flat_width {}",
        out.len(),
        plan.result_flat_width
    );
    Ok(out)
}

// -----------------------------------------------------------------------------
// Tests.
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    //! Round-trip tests for the R3 / R3-Lower plan helpers.
    //!
    //! Each test builds a synthetic [`FuncType`], compiles the plan,
    //! constructs an owned [`InstanceResources`] with an empty registry
    //! (no `own` / `borrow` arms are exercised here — that surface
    //! needs the runtime's resource-table machinery), then walks a
    //! value through both directions:
    //!
    //! - `lower_via_plan` (host → guest params) → `lift_params_via_plan`
    //!   MUST reproduce the input `Vec<ComponentValue>` bit-identically.
    //! - `lower_result_via_plan` (host → guest result) →
    //!   `lift_via_plan` MUST reproduce the input `ComponentValue`
    //!   bit-identically.
    //!
    //! These prove the two direction-pairs are exact inverses on the
    //! plan-covered surface — the invariant that lets the trampoline
    //! mint sites swap `marshal::lift_flat_component_value_memfree` for
    //! `lift_params_via_plan` without changing observable semantics.
    #![allow(clippy::too_many_lines)]

    use super::*;
    use alloc::collections::{BTreeMap, BTreeSet};
    use alloc::string::ToString;
    use alloc::sync::Arc;
    use alloc::vec;
    use wasmcm_ir::{Component, DefValType, FuncType, PrimValType, TypeDef, ValType};

    fn empty_resources() -> crate::InstanceResources {
        let registry: crate::SharedResourceRegistry =
            Arc::new(crate::nospin::Mutex::new(crate::CanonResourceRegistry {
                tables: BTreeMap::new(),
                owner: wasmcm_resources::InstanceOwner::new(0),
                error_contexts: crate::ErrorContextTable::new(),
                futures: crate::FutureTable::default(),
                waitable_sets: crate::WaitableSetTable::default(),
                streams: crate::StreamTable::default(),
            }));
        crate::InstanceResources {
            registry,
            owner: wasmcm_resources::InstanceOwner::new(0),
            type_idx_to_id: Arc::new(BTreeMap::new()),
            types_with_rep_import: Arc::new(BTreeSet::new()),
        }
    }

    /// Build a `FuncType` from raw `(label, ValType)` params + optional
    /// result, using `comp.strings` for label interning so the plan
    /// builder can resolve them at build time.
    fn func_ty(
        comp: &mut Component,
        params: &[(&str, ValType)],
        result: Option<ValType>,
    ) -> FuncType {
        let params_boxed: alloc::boxed::Box<[_]> = params
            .iter()
            .map(|(name, vt)| (comp.strings.intern(name), vt.clone()))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        FuncType {
            params: params_boxed,
            result,
            is_async: false,
        }
    }

    /// Sanity check the invariant every subsequent test relies on:
    /// [`lower_via_plan`] and [`lift_params_via_plan`] agree on the
    /// flat wire for the scalar arm — the smallest possible plan.
    #[test]
    fn scalar_params_round_trip() {
        let mut comp = Component::empty(0);
        let ft = func_ty(
            &mut comp,
            &[
                ("a", ValType::Prim(PrimValType::U32)),
                ("b", ValType::Prim(PrimValType::S64)),
                ("c", ValType::Prim(PrimValType::F32)),
                ("d", ValType::Prim(PrimValType::Bool)),
            ],
            None,
        );
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("scalar plan builds")
            .expect("scalar plan is covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };

        let inputs = vec![
            ComponentValue::U32(0xDEAD_BEEF),
            ComponentValue::S64(-42),
            ComponentValue::F32(3.5),
            ComponentValue::Bool(true),
        ];
        let lowered =
            lower_via_plan(&plan, &inputs, &mut ctx).expect("lower_via_plan on scalars");
        assert_eq!(lowered.len(), plan.params_flat_width());
        let recovered =
            lift_params_via_plan(&plan, &lowered, &mut ctx).expect("lift_params_via_plan");
        assert_eq!(inputs, recovered, "scalar params round-trip must be exact");
    }

    /// Record + tuple + flags + enum round-trip through both
    /// directions — the R3 aggregate surface that R3-Lower must
    /// bit-preserve on the trampoline path.
    #[test]
    fn aggregate_params_round_trip() {
        let mut comp = Component::empty(0);
        // record { x: u32, y: s32 }
        let name_x = comp.strings.intern("x");
        let name_y = comp.strings.intern("y");
        let rec_ty = TypeDef::Defined(DefValType::Record(
            vec![
                wasmcm_ir::RecordField {
                    name: name_x,
                    ty: ValType::Prim(PrimValType::U32),
                },
                wasmcm_ir::RecordField {
                    name: name_y,
                    ty: ValType::Prim(PrimValType::S32),
                },
            ]
            .into_boxed_slice(),
        ));
        comp.types.push(rec_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(0)));
        let rec_idx = TypeIdx(0);
        // tuple<f64, u8>
        let tup_ty = TypeDef::Defined(DefValType::Tuple(
            vec![
                ValType::Prim(PrimValType::F64),
                ValType::Prim(PrimValType::U8),
            ]
            .into_boxed_slice(),
        ));
        comp.types.push(tup_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(1)));
        let tup_idx = TypeIdx(1);
        // flags { r, w, x }
        let flag_r = comp.strings.intern("r");
        let flag_w = comp.strings.intern("w");
        let flag_x = comp.strings.intern("x");
        let flags_ty = TypeDef::Defined(DefValType::Flags(
            vec![flag_r, flag_w, flag_x].into_boxed_slice(),
        ));
        comp.types.push(flags_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(2)));
        let flags_idx = TypeIdx(2);
        // enum { red, green, blue }
        let en_red = comp.strings.intern("red");
        let en_green = comp.strings.intern("green");
        let en_blue = comp.strings.intern("blue");
        let enum_ty = TypeDef::Defined(DefValType::Enum(
            vec![en_red, en_green, en_blue].into_boxed_slice(),
        ));
        comp.types.push(enum_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(3)));
        let enum_idx = TypeIdx(3);

        let ft = func_ty(
            &mut comp,
            &[
                ("r", ValType::Ref(rec_idx)),
                ("t", ValType::Ref(tup_idx)),
                ("f", ValType::Ref(flags_idx)),
                ("e", ValType::Ref(enum_idx)),
            ],
            None,
        );
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("aggregate plan builds")
            .expect("aggregate plan covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };

        let inputs = vec![
            ComponentValue::Record(vec![
                ("x".to_string(), ComponentValue::U32(0x1234_5678)),
                ("y".to_string(), ComponentValue::S32(-99)),
            ]),
            ComponentValue::Tuple(vec![
                ComponentValue::F64(2.718281828),
                ComponentValue::U8(255),
            ]),
            ComponentValue::Flags(vec!["r".to_string(), "x".to_string()]),
            ComponentValue::Enum {
                case: "green".to_string(),
                case_index: 1,
            },
        ];

        let lowered =
            lower_via_plan(&plan, &inputs, &mut ctx).expect("lower_via_plan aggregates");
        assert_eq!(lowered.len(), plan.params_flat_width());
        let recovered =
            lift_params_via_plan(&plan, &lowered, &mut ctx).expect("lift_params_via_plan");
        assert_eq!(inputs, recovered, "aggregate round-trip must be exact");
    }

    /// `option<u32>` params + result — both `some` and `none` arms —
    /// through the R3.1 variant-frame path in both directions.
    #[test]
    fn option_result_round_trips() {
        let mut comp = Component::empty(0);
        let opt_ty = TypeDef::Defined(DefValType::Option(alloc::boxed::Box::new(
            ValType::Prim(PrimValType::U32),
        )));
        comp.types.push(opt_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(0)));
        let opt_idx = TypeIdx(0);
        let ft = func_ty(
            &mut comp,
            &[("in", ValType::Ref(opt_idx))],
            Some(ValType::Ref(opt_idx)),
        );
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("option plan builds")
            .expect("option plan covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };

        // arm — some(x)
        {
            let arg =
                ComponentValue::Option(Some(alloc::boxed::Box::new(ComponentValue::U32(7))));
            let lowered =
                lower_via_plan(&plan, &[arg.clone()], &mut ctx).expect("lower option-some");
            let recovered = lift_params_via_plan(&plan, &lowered, &mut ctx)
                .expect("lift option-some param");
            assert_eq!(recovered, vec![arg.clone()], "option-some param round-trip");
            // Also exercise the result direction.
            let lowered_r =
                lower_result_via_plan(&plan, &arg, &mut ctx).expect("lower option-some result");
            let recovered_r = lift_via_plan(&plan, &lowered_r, &mut ctx)
                .expect("lift option-some result")
                .expect("plan result present");
            assert_eq!(recovered_r, arg, "option-some result round-trip");
        }

        // arm — none
        {
            let arg = ComponentValue::Option(None);
            let lowered =
                lower_via_plan(&plan, &[arg.clone()], &mut ctx).expect("lower option-none");
            let recovered = lift_params_via_plan(&plan, &lowered, &mut ctx)
                .expect("lift option-none param");
            assert_eq!(recovered, vec![arg.clone()]);
            let lowered_r = lower_result_via_plan(&plan, &arg, &mut ctx)
                .expect("lower option-none result");
            let recovered_r = lift_via_plan(&plan, &lowered_r, &mut ctx)
                .expect("lift option-none result")
                .expect("plan result present");
            assert_eq!(recovered_r, arg);
        }
    }

    /// `result<u32, s32>` — both `ok` and `err` arms — through the
    /// R3.1 variant-frame path in both directions.
    #[test]
    fn result_shape_round_trip() {
        let mut comp = Component::empty(0);
        let res_ty = TypeDef::Defined(DefValType::Result {
            ok: Some(alloc::boxed::Box::new(ValType::Prim(PrimValType::U32))),
            err: Some(alloc::boxed::Box::new(ValType::Prim(PrimValType::S32))),
        });
        comp.types.push(res_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(0)));
        let res_idx = TypeIdx(0);
        let ft = func_ty(
            &mut comp,
            &[("in", ValType::Ref(res_idx))],
            Some(ValType::Ref(res_idx)),
        );
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("result plan builds")
            .expect("result plan covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };

        for arg in [
            ComponentValue::Result(Ok(Some(alloc::boxed::Box::new(ComponentValue::U32(11))))),
            ComponentValue::Result(Err(Some(alloc::boxed::Box::new(ComponentValue::S32(-7))))),
        ] {
            let lowered =
                lower_via_plan(&plan, &[arg.clone()], &mut ctx).expect("lower result param");
            let recovered_p = lift_params_via_plan(&plan, &lowered, &mut ctx)
                .expect("lift result param");
            assert_eq!(recovered_p, vec![arg.clone()], "result param round-trip");
            let lowered_r = lower_result_via_plan(&plan, &arg, &mut ctx)
                .expect("lower result result");
            let recovered_r = lift_via_plan(&plan, &lowered_r, &mut ctx)
                .expect("lift result result")
                .expect("plan result present");
            assert_eq!(recovered_r, arg, "result result round-trip");
        }
    }

    /// A no-result func with only params. [`lower_result_via_plan`]
    /// must NOT be called for it — the helper explicitly guards.
    #[test]
    fn lower_result_via_plan_rejects_no_result_plan() {
        let mut comp = Component::empty(0);
        let ft = func_ty(&mut comp, &[("a", ValType::Prim(PrimValType::U32))], None);
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("plan builds")
            .expect("plan covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };
        let err = lower_result_via_plan(&plan, &ComponentValue::U32(0), &mut ctx)
            .expect_err("no-result plan must reject lower_result_via_plan");
        match err {
            RuntimeError::Canonical(CanonError::TypeMismatch { .. }) => {}
            other => panic!("unexpected error variant: {other:?}"),
        }
    }

    /// A wire-arity mismatch on the guest → host lift side must
    /// surface as [`CanonError::FlatArityMismatch`], not a silent
    /// underread that leaves stale values in the flat cursor.
    #[test]
    fn lift_params_via_plan_rejects_wire_arity_mismatch() {
        let mut comp = Component::empty(0);
        let ft = func_ty(
            &mut comp,
            &[
                ("a", ValType::Prim(PrimValType::U32)),
                ("b", ValType::Prim(PrimValType::U32)),
            ],
            None,
        );
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("plan builds")
            .expect("plan covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };
        // Two params of `u32` demand two flat i32 slots. Handing one
        // slot must be rejected up front.
        let too_short = vec![Value::I32(1)];
        let err = lift_params_via_plan(&plan, &too_short, &mut ctx)
            .expect_err("wire-arity mismatch must be rejected");
        match err {
            RuntimeError::Canonical(CanonError::FlatArityMismatch { expected, found }) => {
                assert_eq!(expected, 2);
                assert_eq!(found, 1);
            }
            other => panic!("unexpected error variant: {other:?}"),
        }
    }
}

