//! Native Wasmtime Component-Model execution oracle.
//!
//! Provides [`execute_export`], the M3+ ground truth against which
//! `wasmcm-runtime` is differentially compared. This module talks to
//! wasmtime's Component API directly (feature `component-model`) — it is
//! deliberately *separate* from `adapters/wasmtime-core`, which excludes
//! the Component Model per ADR-002. The boundary is preserved by keeping
//! all component-model dependence inside this test-only crate.
//!
//! # M4 scope
//!
//! Extended past M3's twelve scalar arms to cover the aggregate value
//! types the M4 canonical ABI layer handles end-to-end: `string`,
//! `list<T>`, `record`, `tuple`, `flags`, `enum`, `variant`, `option`,
//! `result`. Resources are M6; nested composition M7; async / streams
//! / futures / maps / fixed-length lists remain deferred per the
//! `FeatureSet` story in M1.
//!
//! [`WitValue`] mirrors [`wasmtime::component::Val`]'s vocabulary
//! rather than [`wasmcm_canonical::ComponentValue`] so the oracle
//! remains free of the code being compared against. The
//! `WitValue ↔ Val` conversion lives inside [`execute_export`];
//! `WitValue ↔ ComponentValue` (the other differential edge) lives in
//! the parent crate.

use thiserror::Error;
use wasmtime::component::{Component, Linker, Type, Val};
use wasmtime::{Engine, Store};

/// A Component-Model value the oracle can pass to (or receive back from)
/// a component export.
///
/// The scalar arms are the twelve M3 primitives; the aggregate arms
/// (`Str`, `List`, `Record`, `Tuple`, `Flags`, `Enum`, `Variant`,
/// `Option`, `Result`) are the M4 additions. `Map`, resources, futures,
/// streams, and error-context are intentionally absent — they belong to
/// later milestones.
///
/// NaN bit-patterns are preserved verbatim on entry and exit — the
/// wasmtime component API uses native `f32`/`f64`, which do the same.
/// `PartialEq` is intentionally *not* derived because float equality
/// under NaN semantics is not meaningful here; the parent crate
/// destructures via `match` and compares bit-patterns directly.
#[derive(Debug, Clone)]
pub enum WitValue {
    /// Component-Model `bool`.
    Bool(bool),
    /// Signed 8-bit integer.
    S8(i8),
    /// Unsigned 8-bit integer.
    U8(u8),
    /// Signed 16-bit integer.
    S16(i16),
    /// Unsigned 16-bit integer.
    U16(u16),
    /// Signed 32-bit integer.
    S32(i32),
    /// Unsigned 32-bit integer.
    U32(u32),
    /// Signed 64-bit integer.
    S64(i64),
    /// Unsigned 64-bit integer.
    U64(u64),
    /// 32-bit float. NaN bit-patterns are preserved on entry and exit.
    F32(f32),
    /// 64-bit float. NaN bit-patterns are preserved on entry and exit.
    F64(f64),
    /// Component-Model `char` (any Unicode scalar value).
    Char(char),
    /// Component-Model `string`. UTF-8 by construction on both sides.
    Str(String),
    /// Homogeneous `list<T>`. Element uniformity is a caller obligation
    /// — the oracle does not re-check every element against the list's
    /// declared element type.
    List(Vec<WitValue>),
    /// `record { name₁: T₁, .., nameₙ: Tₙ }`. Field pairs in
    /// declaration order.
    Record(Vec<(String, WitValue)>),
    /// `tuple<T₁, .., Tₙ>`. Elements in declaration order.
    Tuple(Vec<WitValue>),
    /// `flags { label₁, .., labelₙ }` — the labels that are SET.
    Flags(Vec<String>),
    /// `enum { case₁, .., caseₙ }` — the selected case's label.
    Enum(String),
    /// `variant { case₁(t₁)?, .., caseₙ(tₙ)? }` — the selected case
    /// label plus its payload if any.
    Variant {
        /// The selected case's label.
        case: String,
        /// The case's payload value, or `None` for a payload-less case.
        payload: Option<Box<WitValue>>,
    },
    /// `option<T>` — despecialises to `variant { none, some(T) }`.
    Option(Option<Box<WitValue>>),
    /// `result<T, E>` — despecialises to `variant { ok(T)?, err(E)? }`.
    /// Either arm may be payload-less.
    Result(Result<Option<Box<WitValue>>, Option<Box<WitValue>>>),
}

impl WitValue {
    /// Short human-readable name for the variant, used in error messages.
    fn label(&self) -> &'static str {
        match self {
            WitValue::Bool(_) => "bool",
            WitValue::S8(_) => "s8",
            WitValue::U8(_) => "u8",
            WitValue::S16(_) => "s16",
            WitValue::U16(_) => "u16",
            WitValue::S32(_) => "s32",
            WitValue::U32(_) => "u32",
            WitValue::S64(_) => "s64",
            WitValue::U64(_) => "u64",
            WitValue::F32(_) => "f32",
            WitValue::F64(_) => "f64",
            WitValue::Char(_) => "char",
            WitValue::Str(_) => "string",
            WitValue::List(_) => "list",
            WitValue::Record(_) => "record",
            WitValue::Tuple(_) => "tuple",
            WitValue::Flags(_) => "flags",
            WitValue::Enum(_) => "enum",
            WitValue::Variant { .. } => "variant",
            WitValue::Option(_) => "option",
            WitValue::Result(_) => "result",
        }
    }
}

/// Errors raised by [`execute_export`].
///
/// The variants form a small taxonomy that lets differential tests fail
/// with an actionable classification instead of an opaque wasmtime string:
///
/// * [`Self::Compile`] — the bytes are not a valid component (or use a
///   feature this build of wasmtime does not support).
/// * [`Self::Instantiate`] — decoded fine but instantiation failed (most
///   likely because the component imports something the oracle
///   deliberately does not provide — imports are empty here).
/// * [`Self::MissingExport`] — the named function is not present on the
///   instance's root, or is present but is not a lifted function.
/// * [`Self::TypeMismatch`] — the caller's [`WitValue`] arguments or
///   the export's result types fall outside the oracle's supported
///   subset, or don't line up with the function's signature. A bug in
///   the *test* / oracle call, not the guest.
/// * [`Self::RuntimeTrap`] — the guest trapped during execution.
/// * [`Self::Wasmtime`] — opaque wrapper for any other wasmtime error.
#[derive(Debug, Error)]
pub enum OracleError {
    /// Component bytes failed to compile.
    #[error("compile failed: {0}")]
    Compile(String),
    /// Component compiled but could not be instantiated.
    #[error("instantiate failed: {0}")]
    Instantiate(String),
    /// The named export is not present on the instance's root, or is not
    /// a lifted function.
    #[error("export {0:?} not found on component root")]
    MissingExport(String),
    /// Caller-supplied argument types (or the export's return types)
    /// are outside the oracle's supported subset or don't match the
    /// function's signature.
    #[error("type mismatch: {0}")]
    TypeMismatch(String),
    /// Guest code trapped during execution.
    #[error("runtime trap: {0}")]
    RuntimeTrap(String),
    /// Opaque wrapper for any wasmtime error that does not fit the
    /// buckets above.
    #[error("wasmtime error: {0}")]
    Wasmtime(String),
}

/// Load and execute a component through wasmtime's native Component API.
///
/// Returns the results of calling `func_name` with `args`. This is the
/// M3+/M4+ ground truth against which `wasmcm-runtime` is compared.
/// Aggregate value types (`string`, `list<T>`, `record`, `tuple`,
/// `flags`, `enum`, `variant`, `option`, `result`) are supported per
/// M4 scope; resources / futures / streams / error-context / map yield
/// [`OracleError::TypeMismatch`].
///
/// The instantiating linker has **no imports** — the fixtures the
/// differential sweep targets are self-contained. Components that
/// import anything will fail with [`OracleError::Instantiate`].
///
/// # Errors
///
/// See [`OracleError`] for the classification of failures.
pub fn execute_export(
    bytes: &[u8],
    func_name: &str,
    args: &[WitValue],
) -> Result<Vec<WitValue>, OracleError> {
    // Component-model is enabled by default on the wasmtime Config once
    // the `component-model` feature is compiled in, so a bare default
    // Engine is enough.
    let engine = Engine::default();
    let component = Component::new(&engine, bytes)
        .map_err(|e| OracleError::Compile(format!("{e:#}")))?;

    let linker: Linker<()> = Linker::new(&engine);
    let mut store = Store::new(&engine, ());

    let instance = linker
        .instantiate(&mut store, &component)
        .map_err(|e| OracleError::Instantiate(format!("{e:#}")))?;

    let func = instance
        .get_func(&mut store, func_name)
        .ok_or_else(|| OracleError::MissingExport(func_name.to_string()))?;

    // Snapshot the function type into owned form so we can drop the
    // `ComponentFunc` (which borrows the store) before the mutable
    // `func.call(&mut store, ...)` below.
    let (params, result_types): (Vec<(String, Type)>, Vec<Type>) = {
        let ty = func.ty(&store);
        (
            ty.params().map(|(n, t)| (n.to_string(), t)).collect(),
            ty.results().collect(),
        )
    };

    if params.len() != args.len() {
        return Err(OracleError::TypeMismatch(format!(
            "expected {} argument(s), got {}",
            params.len(),
            args.len()
        )));
    }

    // Lower WitValues into wasmtime Vals, checking each against the
    // function's declared parameter type as we go.
    let mut vals: Vec<Val> = Vec::with_capacity(args.len());
    for (i, (arg, (name, ty))) in args.iter().zip(params.iter()).enumerate() {
        let v = wit_to_val(arg, ty).map_err(|msg| {
            OracleError::TypeMismatch(format!("argument {i} `{name}`: {msg}"))
        })?;
        vals.push(v);
    }

    // Refuse to run against result types the oracle does not support
    // — that's beyond current-milestone scope.
    for (i, ty) in result_types.iter().enumerate() {
        if !is_supported_result_type(ty) {
            return Err(OracleError::TypeMismatch(format!(
                "result {i}: unsupported type `{}` outside M4 scope",
                type_label(ty)
            )));
        }
    }

    // `func.call` overwrites the slot values but the SLOTS must be
    // pre-sized to the number of results. The initial `Val::Bool(false)`
    // is a placeholder that will be replaced by wasmtime.
    let mut result_slots: Vec<Val> = (0..result_types.len()).map(|_| Val::Bool(false)).collect();
    func.call(&mut store, &vals, &mut result_slots)
        .map_err(|e| classify_call_error(&e))?;
    // NB: `Func::post_return` is deprecated in wasmtime 47 — `Func::call`
    // now performs post-return internally. Do not call it here.

    let mut out: Vec<WitValue> = Vec::with_capacity(result_slots.len());
    for (i, v) in result_slots.into_iter().enumerate() {
        let s = val_to_wit(&v).map_err(|msg| {
            OracleError::TypeMismatch(format!("result {i}: {msg}"))
        })?;
        out.push(s);
    }
    Ok(out)
}

/// Classify a `wasmtime`-returned error into an [`OracleError`] bucket.
/// Traps get their own variant so tests can assert on them; everything
/// else falls through to the opaque wrapper. `wasmtime::Error` is
/// wasmtime's own boxed error type (`anyhow::Error`-shaped) and exposes
/// `downcast_ref`.
fn classify_call_error(e: &wasmtime::Error) -> OracleError {
    if let Some(trap) = e.downcast_ref::<wasmtime::Trap>() {
        return OracleError::RuntimeTrap(trap.to_string());
    }
    OracleError::Wasmtime(format!("{e:#}"))
}

/// Result types the oracle refuses at M4: resources, futures, streams,
/// error-context, and `map<K,V>` (the value-type equivalents). Every
/// other `Type` arm — scalar and aggregate alike — is fair game.
fn is_supported_result_type(ty: &Type) -> bool {
    !matches!(
        ty,
        Type::Own(_)
            | Type::Borrow(_)
            | Type::Future(_)
            | Type::Stream(_)
            | Type::ErrorContext
            | Type::Map(_)
    )
}

/// Short human-readable name for a `Type`, used only in error messages.
fn type_label(ty: &Type) -> &'static str {
    match ty {
        Type::Bool => "bool",
        Type::S8 => "s8",
        Type::U8 => "u8",
        Type::S16 => "s16",
        Type::U16 => "u16",
        Type::S32 => "s32",
        Type::U32 => "u32",
        Type::S64 => "s64",
        Type::U64 => "u64",
        Type::Float32 => "f32",
        Type::Float64 => "f64",
        Type::Char => "char",
        Type::String => "string",
        Type::List(_) => "list",
        Type::Map(_) => "map",
        Type::Record(_) => "record",
        Type::Tuple(_) => "tuple",
        Type::Variant(_) => "variant",
        Type::Enum(_) => "enum",
        Type::Option(_) => "option",
        Type::Result(_) => "result",
        Type::Flags(_) => "flags",
        Type::Own(_) => "own",
        Type::Borrow(_) => "borrow",
        Type::Future(_) => "future",
        Type::Stream(_) => "stream",
        Type::ErrorContext => "error-context",
        // wasmtime 48 added `FixedLengthList` — component-model
        // "list<T, N>" shape. Not in the M4 differential vocabulary.
        Type::FixedLengthList(_) => "fixed-length-list",
    }
}

/// Lower a [`WitValue`] into a `wasmtime::component::Val`, checking the
/// expected `Type` on the way. The aggregate arms recurse to build the
/// wasmtime shape a leaf at a time; we do NOT try to match field-name
/// or case-name against the declared type here — wasmtime's own
/// `Func::call` type-checks the assembled `Val` before dispatching, so
/// any structural mismatch surfaces as a `Wasmtime` error rather than
/// silently succeeding.
#[allow(clippy::too_many_lines)] // one arm per Type/WitValue pair is the whole point
fn wit_to_val(v: &WitValue, expected: &Type) -> Result<Val, String> {
    match (v, expected) {
        (WitValue::Bool(x), Type::Bool) => Ok(Val::Bool(*x)),
        (WitValue::S8(x), Type::S8) => Ok(Val::S8(*x)),
        (WitValue::U8(x), Type::U8) => Ok(Val::U8(*x)),
        (WitValue::S16(x), Type::S16) => Ok(Val::S16(*x)),
        (WitValue::U16(x), Type::U16) => Ok(Val::U16(*x)),
        (WitValue::S32(x), Type::S32) => Ok(Val::S32(*x)),
        (WitValue::U32(x), Type::U32) => Ok(Val::U32(*x)),
        (WitValue::S64(x), Type::S64) => Ok(Val::S64(*x)),
        (WitValue::U64(x), Type::U64) => Ok(Val::U64(*x)),
        (WitValue::F32(x), Type::Float32) => Ok(Val::Float32(*x)),
        (WitValue::F64(x), Type::Float64) => Ok(Val::Float64(*x)),
        (WitValue::Char(x), Type::Char) => Ok(Val::Char(*x)),
        (WitValue::Str(s), Type::String) => Ok(Val::String(s.clone())),
        (WitValue::List(elems), Type::List(list_ty)) => {
            let elem_ty = list_ty.ty();
            let mut out = Vec::with_capacity(elems.len());
            for (i, e) in elems.iter().enumerate() {
                out.push(
                    wit_to_val(e, &elem_ty)
                        .map_err(|m| format!("list[{i}]: {m}"))?,
                );
            }
            Ok(Val::List(out))
        }
        (WitValue::Record(fields), Type::Record(rec_ty)) => {
            let mut expected_fields: std::collections::BTreeMap<String, Type> =
                std::collections::BTreeMap::new();
            for f in rec_ty.fields() {
                expected_fields.insert(f.name.to_string(), f.ty);
            }
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                let ty = expected_fields
                    .get(name)
                    .ok_or_else(|| format!("record field `{name}` not in type"))?;
                let v = wit_to_val(val, ty)
                    .map_err(|m| format!("record field `{name}`: {m}"))?;
                out.push((name.clone(), v));
            }
            Ok(Val::Record(out))
        }
        (WitValue::Tuple(elems), Type::Tuple(tup_ty)) => {
            let types: Vec<Type> = tup_ty.types().collect();
            if elems.len() != types.len() {
                return Err(format!(
                    "tuple arity mismatch: value has {}, type has {}",
                    elems.len(),
                    types.len()
                ));
            }
            let mut out = Vec::with_capacity(elems.len());
            for (i, (e, ty)) in elems.iter().zip(types.iter()).enumerate() {
                out.push(
                    wit_to_val(e, ty)
                        .map_err(|m| format!("tuple[{i}]: {m}"))?,
                );
            }
            Ok(Val::Tuple(out))
        }
        (WitValue::Flags(set), Type::Flags(_)) => Ok(Val::Flags(set.clone())),
        (WitValue::Enum(case), Type::Enum(_)) => Ok(Val::Enum(case.clone())),
        (WitValue::Variant { case, payload }, Type::Variant(var_ty)) => {
            let case_ty = var_ty
                .cases()
                .find(|c| c.name == case)
                .ok_or_else(|| format!("variant case `{case}` not in type"))?;
            let payload_val = match (payload, case_ty.ty) {
                (None, None) => None,
                (Some(p), Some(pty)) => Some(Box::new(
                    wit_to_val(p, &pty)
                        .map_err(|m| format!("variant `{case}` payload: {m}"))?,
                )),
                (Some(_), None) => {
                    return Err(format!(
                        "variant case `{case}` is payload-less but a payload was supplied"
                    ));
                }
                (None, Some(_)) => {
                    return Err(format!(
                        "variant case `{case}` has a payload but none was supplied"
                    ));
                }
            };
            Ok(Val::Variant(case.clone(), payload_val))
        }
        (WitValue::Option(opt), Type::Option(opt_ty)) => {
            let inner_ty = opt_ty.ty();
            let inner = opt
                .as_deref()
                .map(|p| wit_to_val(p, &inner_ty).map(Box::new))
                .transpose()
                .map_err(|m| format!("option payload: {m}"))?;
            Ok(Val::Option(inner))
        }
        (WitValue::Result(r), Type::Result(res_ty)) => {
            let ok_ty = res_ty.ok();
            let err_ty = res_ty.err();
            let lowered = match r {
                Ok(inner) => match (inner, ok_ty.as_ref()) {
                    (None, None) => Ok(None),
                    (Some(p), Some(pty)) => Ok(Some(Box::new(
                        wit_to_val(p, pty)
                            .map_err(|m| format!("result ok payload: {m}"))?,
                    ))),
                    (Some(_), None) => {
                        return Err(
                            "result ok arm is payload-less but a payload was supplied".into()
                        );
                    }
                    (None, Some(_)) => {
                        return Err(
                            "result ok arm has a payload but none was supplied".into(),
                        );
                    }
                },
                Err(inner) => match (inner, err_ty.as_ref()) {
                    (None, None) => Err(None),
                    (Some(p), Some(pty)) => Err(Some(Box::new(
                        wit_to_val(p, pty)
                            .map_err(|m| format!("result err payload: {m}"))?,
                    ))),
                    (Some(_), None) => {
                        return Err(
                            "result err arm is payload-less but a payload was supplied"
                                .into(),
                        );
                    }
                    (None, Some(_)) => {
                        return Err(
                            "result err arm has a payload but none was supplied".into(),
                        );
                    }
                },
            };
            Ok(Val::Result(lowered))
        }
        (val, ty) => Err(format!(
            "expected `{}`, got `{}`",
            type_label(ty),
            val.label()
        )),
    }
}

/// Lift a `wasmtime::component::Val` back into a [`WitValue`]. Any
/// `Val` variant outside the M4 vocabulary (resources / futures /
/// streams / maps / error-context) surfaces as an oracle
/// `TypeMismatch`.
fn val_to_wit(v: &Val) -> Result<WitValue, String> {
    match v {
        Val::Bool(b) => Ok(WitValue::Bool(*b)),
        Val::S8(x) => Ok(WitValue::S8(*x)),
        Val::U8(x) => Ok(WitValue::U8(*x)),
        Val::S16(x) => Ok(WitValue::S16(*x)),
        Val::U16(x) => Ok(WitValue::U16(*x)),
        Val::S32(x) => Ok(WitValue::S32(*x)),
        Val::U32(x) => Ok(WitValue::U32(*x)),
        Val::S64(x) => Ok(WitValue::S64(*x)),
        Val::U64(x) => Ok(WitValue::U64(*x)),
        Val::Float32(x) => Ok(WitValue::F32(*x)),
        Val::Float64(x) => Ok(WitValue::F64(*x)),
        Val::Char(c) => Ok(WitValue::Char(*c)),
        Val::String(s) => Ok(WitValue::Str(s.clone())),
        Val::List(elems) => {
            let out: Result<Vec<WitValue>, String> =
                elems.iter().map(val_to_wit).collect();
            Ok(WitValue::List(out?))
        }
        Val::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), val_to_wit(val)?));
            }
            Ok(WitValue::Record(out))
        }
        Val::Tuple(elems) => {
            let out: Result<Vec<WitValue>, String> =
                elems.iter().map(val_to_wit).collect();
            Ok(WitValue::Tuple(out?))
        }
        Val::Flags(labels) => Ok(WitValue::Flags(labels.clone())),
        Val::Enum(name) => Ok(WitValue::Enum(name.clone())),
        Val::Variant(case, payload) => Ok(WitValue::Variant {
            case: case.clone(),
            payload: match payload {
                Some(p) => Some(Box::new(val_to_wit(p)?)),
                None => None,
            },
        }),
        Val::Option(opt) => {
            let inner = match opt {
                Some(p) => Some(Box::new(val_to_wit(p)?)),
                None => None,
            };
            Ok(WitValue::Option(inner))
        }
        Val::Result(r) => {
            let out = match r {
                Ok(None) => Ok(None),
                Ok(Some(p)) => Ok(Some(Box::new(val_to_wit(p)?))),
                Err(None) => Err(None),
                Err(Some(p)) => Err(Some(Box::new(val_to_wit(p)?))),
            };
            Ok(WitValue::Result(out))
        }
        Val::Map(_)
        | Val::Resource(_)
        | Val::Future(_)
        | Val::Stream(_)
        | Val::ErrorContext(_)
        // wasmtime 48 added FixedLengthList — outside M4 scope.
        | Val::FixedLengthList(_) => {
            Err("Val variant outside M4 scope (map/resource/future/stream/error-context/fixed-length-list)".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Absolute path to `tests/fixtures/<name>/component.wasm`.
    fn fixture(name: &str) -> PathBuf {
        // Manifest dir is `tests/differential`; fixtures live in `tests/fixtures`.
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("differential crate has a parent (`tests/`)")
            .join("fixtures")
            .join(name)
            .join("component.wasm")
    }

    #[test]
    fn oracle_add_u32() {
        let bytes = std::fs::read(fixture("01-scalar"))
            .expect("read 01-scalar/component.wasm");
        let out = execute_export(
            &bytes,
            "add",
            &[WitValue::U32(2), WitValue::U32(3)],
        )
        .expect("execute add(2,3)");
        assert_eq!(out.len(), 1, "add returns exactly one result");
        match out[0] {
            WitValue::U32(5) => {}
            ref other => panic!("expected U32(5), got {other:?}"),
        }
    }

    #[test]
    fn oracle_missing_export() {
        let bytes = std::fs::read(fixture("01-scalar"))
            .expect("read 01-scalar/component.wasm");
        let err = execute_export(&bytes, "does-not-exist", &[])
            .expect_err("missing export should error");
        match err {
            OracleError::MissingExport(ref name) if name == "does-not-exist" => {}
            other => panic!(
                "expected MissingExport(\"does-not-exist\"), got {other:?}"
            ),
        }
    }

    #[test]
    fn oracle_type_mismatch() {
        let bytes = std::fs::read(fixture("01-scalar"))
            .expect("read 01-scalar/component.wasm");
        // `add` is `func(u32, u32) -> u32`; passing bools must be
        // classified as TypeMismatch, not wrapped as a generic wasmtime
        // error and not run as a call.
        let err = execute_export(
            &bytes,
            "add",
            &[WitValue::Bool(true), WitValue::Bool(false)],
        )
        .expect_err("bool args for u32 params should error");
        match err {
            OracleError::TypeMismatch(_) => {}
            other => panic!("expected TypeMismatch, got {other:?}"),
        }

        // Arg-count mismatch is also TypeMismatch.
        let err = execute_export(&bytes, "add", &[WitValue::U32(1)])
            .expect_err("one arg for two-arg func should error");
        match err {
            OracleError::TypeMismatch(ref msg) if msg.contains("expected 2") => {}
            other => panic!("expected TypeMismatch(expected 2 ...), got {other:?}"),
        }
    }
}
