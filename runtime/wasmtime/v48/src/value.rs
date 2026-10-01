//! Value marshalling between [`wasmos_runtime_api::Value`] and
//! [`wasmtime::component::Val`].
//!
//! The one file in the LTS adapter where `wasmtime::component::Val`
//! is named. Every dynamic-invoke code path in the workspace
//! (Phase 0 inventory found 93 sites in `wasmos-runtime/src/conversions.rs`
//! alone) eventually funnels through here after Phase 4.
//!
//! ## Homogeneous vs heterogeneous lists
//!
//! Wasmtime's `Val::List` carries a `Vec<Val>` — no element-type
//! constraint at the value level; the WIT type check catches
//! heterogeneous lists later. We preserve that behaviour: an
//! `api::Value::List` translates element-by-element without a
//! same-variant check.

use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value};
use wasmtime::component::{Type, Val};

use crate::host_state::AdapterHostState;

/// Translate a portable [`Value`] into a wasmtime component [`Val`].
///
/// The wasmtime side of a `call_export` call — every arg on the way
/// in gets lowered here.
///
/// End-to-end proof of the borrow keep-alive path lives in the
/// `z3-wasm` reactor smoke: 15 z3 opaque types are WIT resources,
/// the same `own<Z3_context>` handle is threaded through hundreds of
/// `borrow<z3-context>` params across a full solve, and all nine
/// smoke phases succeed. See
/// `~/git/z3-wasm/host/smoke/src/main.rs::phase3_propagator_full_surface`.
///
/// The `state` argument is the store's [`AdapterHostState`], needed
/// only for `Value::Resource { store_id, handle_id }` marshalling.
/// The `target` argument, when supplied, is the wasmtime component
/// [`Type`] of the parameter this value is being lowered into. It
/// only affects handle-consumption semantics:
///
///   * `Type::Own(_)`  — consume via `take_resource` (single-consume,
///     matching pre-Phase-6 behaviour).
///   * `Type::Borrow(_)` — keep-alive lower via `peek_resource`. The
///     store entry survives, so the same `Value::Resource` can be
///     lowered into subsequent `borrow<T>` positions without tripping
///     the double-consume error. Wasmtime's canonical ABI does the
///     right thing on its side (see `ResourceAny::lower_to_index`).
///   * `None` — fall back to single-consume, preserving the old
///     signature for callers that don't have a param-type available
///     (host imports, nested collections whose element type is not
///     yet plumbed through). Callers that DO have a type should pass
///     it so `borrow<T>` params work correctly.
pub(crate) fn value_to_wasmtime(
    value: &Value,
    state: &mut AdapterHostState,
    target: Option<&Type>,
) -> RuntimeResult<Val> {
    // For nested collections, dig the appropriate child type out of `target`
    // so borrow-shaped element types propagate. When the shape doesn't line
    // up (unlikely in practice, but not impossible for `Value::Variant`
    // constructed by hand), we pass None and fall back to take_resource.
    let elem_target = |target: Option<&Type>| -> Option<Type> {
        match target {
            Some(Type::List(lt)) => Some(lt.ty()),
            _ => None,
        }
    };
    let tuple_target = |target: Option<&Type>, i: usize| -> Option<Type> {
        match target {
            Some(Type::Tuple(tt)) => tt.types().nth(i),
            _ => None,
        }
    };
    let option_target = |target: Option<&Type>| -> Option<Type> {
        match target {
            Some(Type::Option(ot)) => Some(ot.ty()),
            _ => None,
        }
    };
    let result_target = |target: Option<&Type>, ok: bool| -> Option<Type> {
        match target {
            Some(Type::Result(rt)) => {
                if ok {
                    rt.ok()
                } else {
                    rt.err()
                }
            }
            _ => None,
        }
    };
    let record_field_target = |target: Option<&Type>, name: &str| -> Option<Type> {
        match target {
            Some(Type::Record(rt)) => rt.fields().find(|f| f.name == name).map(|f| f.ty),
            _ => None,
        }
    };
    Ok(match value {
        Value::Unit => Val::Tuple(Vec::new()),
        Value::Bool(b) => Val::Bool(*b),
        Value::S8(v) => Val::S8(*v),
        Value::S16(v) => Val::S16(*v),
        Value::S32(v) => Val::S32(*v),
        Value::S64(v) => Val::S64(*v),
        Value::U8(v) => Val::U8(*v),
        Value::U16(v) => Val::U16(*v),
        Value::U32(v) => Val::U32(*v),
        Value::U64(v) => Val::U64(*v),
        Value::F32(v) => Val::Float32(*v),
        Value::F64(v) => Val::Float64(*v),
        Value::Char(c) => Val::Char(*c),
        Value::String(s) => Val::String(s.clone()),
        Value::List(elems) => {
            let etype = elem_target(target);
            let mut out = Vec::with_capacity(elems.len());
            for v in elems {
                out.push(value_to_wasmtime(v, state, etype.as_ref())?);
            }
            Val::List(out)
        }
        Value::Bytes(bytes) => {
            // Phase 6.2.b — byte-payload specialisation. Wasmtime
            // has no byte-optimized Val variant (wasmtime itself
            // uses `Val::List(Vec<Val>)` for `list<u8>`); we still
            // pay the per-element allocation on the wasmtime side
            // but callers avoid it in the wasmos-runtime-api layer,
            // which is where large payloads (compose:dynlink invoke,
            // future serialised RPC) actually flow.
            Val::List(bytes.iter().map(|b| Val::U8(*b)).collect())
        }
        Value::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                let ftype = record_field_target(target, name);
                out.push((name.clone(), value_to_wasmtime(val, state, ftype.as_ref())?));
            }
            Val::Record(out)
        }
        Value::Tuple(elems) => {
            let mut out = Vec::with_capacity(elems.len());
            for (i, v) in elems.iter().enumerate() {
                let etype = tuple_target(target, i);
                out.push(value_to_wasmtime(v, state, etype.as_ref())?);
            }
            Val::Tuple(out)
        }
        Value::Variant {
            discriminant,
            payload,
        } => {
            let inner = match payload {
                None => None,
                // Variant payload types are per-case; wasmtime's Type::Variant
                // exposes cases() but resolving the right case here requires
                // looking up by discriminant. Fall back to None; borrow<T>
                // inside a variant is not currently in scope for the reactor.
                Some(v) => Some(Box::new(value_to_wasmtime(v, state, None)?)),
            };
            Val::Variant(discriminant.clone(), inner)
        }
        Value::Enum(name) => Val::Enum(name.clone()),
        Value::Option(inner) => match inner {
            None => Val::Option(None),
            Some(v) => {
                let itype = option_target(target);
                Val::Option(Some(Box::new(value_to_wasmtime(v, state, itype.as_ref())?)))
            }
        },
        Value::Result(r) => match r {
            Ok(None) => Val::Result(Ok(None)),
            Ok(Some(v)) => {
                let itype = result_target(target, true);
                Val::Result(Ok(Some(Box::new(value_to_wasmtime(
                    v,
                    state,
                    itype.as_ref(),
                )?))))
            }
            Err(None) => Val::Result(Err(None)),
            Err(Some(v)) => {
                let itype = result_target(target, false);
                Val::Result(Err(Some(Box::new(value_to_wasmtime(
                    v,
                    state,
                    itype.as_ref(),
                )?))))
            }
        },
        Value::Flags(names) => Val::Flags(names.clone()),
        Value::Resource {
            store_id,
            handle_id,
        } => {
            // Own vs Borrow dispatch: for a borrow-shaped target, peek
            // (keep-alive) so subsequent lowers of the same handle still
            // succeed. For own-shaped or unknown targets, keep the pre-
            // Phase-6 single-consume behaviour.
            let ra = if matches!(target, Some(Type::Borrow(_))) {
                state.peek_resource(*store_id, *handle_id).ok_or_else(|| {
                    RuntimeError::msg(format!(
                        "Value::Resource {{ store_id: {store_id}, handle_id: {handle_id} }} \
                         not registered in this store (borrow lower) — cross-store misuse or \
                         a handle that was already consumed by an earlier own<T> lower"
                    ))
                })?
            } else {
                state.take_resource(*store_id, *handle_id).ok_or_else(|| {
                    RuntimeError::msg(format!(
                        "Value::Resource {{ store_id: {store_id}, handle_id: {handle_id} }} \
                         not registered in this store — either a cross-store misuse (store_id \
                         mismatch) or a double-consume (handle_id already taken by an earlier \
                         lowering)"
                    ))
                })?
            };
            Val::Resource(ra)
        }
        // Phase 5.3 — the preview3-adjacent Val flavours the
        // adapter used to reject with `unmodelled`. Map +
        // FixedLengthList are structural (no handle state); the
        // three opaque handles (ErrorContext, Future, Stream)
        // use the same id-mediated indirection as Value::Resource
        // above.
        Value::Map(entries) => {
            // wasmtime::component::Type doesn't expose map key/value types
            // via a public accessor we can easily thread through here; the
            // downstream target-plumbing is a follow-up. Map arguments are
            // rare in wasi:*/z3-shaped APIs, so pass None for now.
            let mut out = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                out.push((
                    value_to_wasmtime(k, state, None)?,
                    value_to_wasmtime(v, state, None)?,
                ));
            }
            Val::Map(out)
        }
        Value::FixedLengthList(elems) => {
            let mut out = Vec::with_capacity(elems.len());
            for v in elems {
                out.push(value_to_wasmtime(v, state, None)?);
            }
            Val::FixedLengthList(out)
        }
        Value::ErrorContext {
            store_id,
            handle_id,
        } => state
            .take_error_context(*store_id, *handle_id)
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "Value::ErrorContext {{ store_id: {store_id}, handle_id: {handle_id} }} \
                     not registered in this store — cross-store misuse or double-consume"
                ))
            })?,
        Value::Future {
            store_id,
            handle_id,
        } => state.take_future(*store_id, *handle_id).ok_or_else(|| {
            RuntimeError::msg(format!(
                "Value::Future {{ store_id: {store_id}, handle_id: {handle_id} }} \
                     not registered in this store — cross-store misuse or double-consume"
            ))
        })?,
        Value::Stream {
            store_id,
            handle_id,
        } => state.take_stream(*store_id, *handle_id).ok_or_else(|| {
            RuntimeError::msg(format!(
                "Value::Stream {{ store_id: {store_id}, handle_id: {handle_id} }} \
                     not registered in this store — cross-store misuse or double-consume"
            ))
        })?,
    })
}

/// Translate a wasmtime component [`Val`] back into a portable
/// [`Value`]. Adapter-facing — every return value from a
/// `call_export` gets lifted here.
///
/// The dual of [`value_to_wasmtime`]; the two round-trip cleanly for
/// every non-resource shape.
pub(crate) fn wasmtime_to_value(val: &Val, state: &mut AdapterHostState) -> RuntimeResult<Value> {
    Ok(match val {
        Val::Bool(b) => Value::Bool(*b),
        Val::S8(v) => Value::S8(*v),
        Val::S16(v) => Value::S16(*v),
        Val::S32(v) => Value::S32(*v),
        Val::S64(v) => Value::S64(*v),
        Val::U8(v) => Value::U8(*v),
        Val::U16(v) => Value::U16(*v),
        Val::U32(v) => Value::U32(*v),
        Val::U64(v) => Value::U64(*v),
        Val::Float32(v) => Value::F32(*v),
        Val::Float64(v) => Value::F64(*v),
        Val::Char(c) => Value::Char(*c),
        Val::String(s) => Value::String(s.clone()),
        Val::List(elems) => {
            // Phase 6.2.b — detect the `list<u8>` shape and gather
            // to `Value::Bytes` in preference to
            // `Value::List(Vec<Value::U8>)`. The check is O(n) but
            // covers a fast path that all-U8 lists take; mixed lists
            // fall through to per-element lift.
            //
            // The `!elems.is_empty()` guard skips the Bytes route
            // for the empty case: an empty `list<T>` where T is
            // NOT u8 (a record, a variant, a nested list, …) has
            // no U8 elements to trigger the check, yet vacuously
            // passes `iter().all(U8)`. Without the guard, that
            // empty list would canonicalise to `Value::Bytes(b"")`
            // which downstream `WitBridge<Vec<Record>>::from_value`
            // rejects (it expects Value::List). The Bytes-typed
            // consumer path (WitBridge<Bytes>) accepts an empty
            // Value::List(vec![]) as a matching empty payload, so
            // the empty case round-trips cleanly through the List
            // route in both directions.
            if !elems.is_empty() && elems.iter().all(|v| matches!(v, Val::U8(_))) {
                let mut buf = Vec::with_capacity(elems.len());
                for v in elems {
                    if let Val::U8(b) = v {
                        buf.push(*b);
                    }
                }
                Value::Bytes(buf.into())
            } else {
                let mut out = Vec::with_capacity(elems.len());
                for v in elems {
                    out.push(wasmtime_to_value(v, state)?);
                }
                Value::List(out)
            }
        }
        Val::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), wasmtime_to_value(val, state)?));
            }
            Value::Record(out)
        }
        Val::Tuple(elems) if elems.is_empty() => Value::Unit,
        Val::Tuple(elems) => {
            let mut out = Vec::with_capacity(elems.len());
            for v in elems {
                out.push(wasmtime_to_value(v, state)?);
            }
            Value::Tuple(out)
        }
        Val::Variant(discriminant, payload) => Value::Variant {
            discriminant: discriminant.clone(),
            payload: match payload {
                None => None,
                Some(v) => Some(Box::new(wasmtime_to_value(v, state)?)),
            },
        },
        Val::Enum(name) => Value::Enum(name.clone()),
        Val::Option(inner) => Value::Option(match inner {
            None => None,
            Some(v) => Some(Box::new(wasmtime_to_value(v, state)?)),
        }),
        Val::Result(r) => Value::Result(match r {
            Ok(None) => Ok(None),
            Ok(Some(v)) => Ok(Some(Box::new(wasmtime_to_value(v, state)?))),
            Err(None) => Err(None),
            Err(Some(v)) => Err(Some(Box::new(wasmtime_to_value(v, state)?))),
        }),
        Val::Flags(names) => Value::Flags(names.clone()),
        Val::Resource(ra) => {
            // Phase 5.2 — id-mediated resource marshal (lift half).
            // Register the wasmtime handle in the store's table and
            // emit `Value::Resource { store_id, handle_id }`. The
            // handle stays live in `state.resources` until a
            // subsequent value_to_wasmtime consumes it (or the store
            // drops).
            let (store_id, handle_id) = state.register_resource(*ra);
            Value::Resource {
                store_id,
                handle_id,
            }
        }
        // Phase 5.3 — preview3-adjacent Val flavours. Two are
        // structural (Map + FixedLengthList); three are opaque
        // handles that use the same id-mediated indirection as
        // Value::Resource (register_* in the lift half, take_* in
        // the lower half).
        Val::Map(entries) => {
            let mut out = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                out.push((wasmtime_to_value(k, state)?, wasmtime_to_value(v, state)?));
            }
            Value::Map(out)
        }
        Val::FixedLengthList(elems) => {
            let mut out = Vec::with_capacity(elems.len());
            for v in elems {
                out.push(wasmtime_to_value(v, state)?);
            }
            Value::FixedLengthList(out)
        }
        Val::ErrorContext(_) => {
            // Store the whole `Val` (see host_state.rs field comment
            // for why the inner `ErrorContextAny` type is unnameable
            // outside wasmtime).
            let (store_id, handle_id) = state.register_error_context(val.clone());
            Value::ErrorContext {
                store_id,
                handle_id,
            }
        }
        Val::Future(_) => {
            let (store_id, handle_id) = state.register_future(val.clone());
            Value::Future {
                store_id,
                handle_id,
            }
        }
        Val::Stream(_) => {
            let (store_id, handle_id) = state.register_stream(val.clone());
            Value::Stream {
                store_id,
                handle_id,
            }
        }
    })
}

// (formerly `fn unmodelled(...)` — removed in Phase 5.3 when every
// wasmtime `Val` flavour became reachable via the marshal path.
// Historical `unmodelled` sites: Map, FixedLengthList, ErrorContext,
// Future, Stream — now all handled above.)

#[cfg(test)]
mod tests {
    //! Phase 5.3 — direct marshal coverage for the preview3-adjacent
    //! `Val` flavours. Two of the five are structural (Map +
    //! FixedLengthList) and get a full round-trip check here without
    //! needing a running guest — cargo-component's wit-parser doesn't
    //! yet accept preview3 WIT surface, so a fixture-level test would
    //! require pipeline plumbing that's out of scope for this phase.
    //! The three opaque handles (ErrorContext, Future, Stream) cannot
    //! be constructed from outside the wasmtime crate (their inner
    //! `*Any` types live behind `mod values`); we cover the
    //! store-id-guard rejection path — a synthetic
    //! `Value::{ErrorContext,Future,Stream}` marshalled into an empty
    //! store must return a clean "not registered" error, proving the
    //! take_* wiring is reachable and the guard fires.
    use super::*;
    use crate::host_state::AdapterHostState;
    use wasmos_runtime_api::config::ExecutionLimits;
    use wasmtime::component::Val;

    fn state() -> AdapterHostState {
        AdapterHostState::build(None, ExecutionLimits::default(), None, None, None)
            .expect("empty-env AdapterHostState builds")
    }

    #[test]
    fn map_round_trip() {
        // Val::Map(Vec<(Val, Val)>) — a two-entry (string -> u32)
        // shape, mirroring what a WIT `map<string, u32>` return
        // would carry.
        let orig = Val::Map(vec![
            (Val::String("alpha".into()), Val::U32(1)),
            (Val::String("beta".into()), Val::U32(2)),
        ]);
        let mut s = state();
        let lifted = wasmtime_to_value(&orig, &mut s).expect("lift ok");
        // Portable shape matches.
        assert_eq!(
            lifted,
            Value::Map(vec![
                (Value::String("alpha".into()), Value::U32(1)),
                (Value::String("beta".into()), Value::U32(2)),
            ])
        );
        // Round trip back into wasmtime.
        let lowered = value_to_wasmtime(&lifted, &mut s, None).expect("lower ok");
        // Byte-for-byte equal to the input Val::Map.
        match lowered {
            Val::Map(entries) => {
                assert_eq!(entries.len(), 2);
                assert!(matches!(&entries[0].0, Val::String(k) if k == "alpha"));
                assert!(matches!(&entries[0].1, Val::U32(1)));
                assert!(matches!(&entries[1].0, Val::String(k) if k == "beta"));
                assert!(matches!(&entries[1].1, Val::U32(2)));
            }
            other => panic!("expected Val::Map, got {other:?}"),
        }
    }

    #[test]
    fn fixed_length_list_round_trip() {
        // Distinct from Val::List — same element shape, but the
        // wasmtime variant is different because the WIT canonical
        // ABI treats compile-time-fixed-length lists as their own
        // layout family.
        let orig = Val::FixedLengthList(vec![Val::S32(10), Val::S32(20), Val::S32(30)]);
        let mut s = state();
        let lifted = wasmtime_to_value(&orig, &mut s).expect("lift ok");
        assert_eq!(
            lifted,
            Value::FixedLengthList(vec![Value::S32(10), Value::S32(20), Value::S32(30)])
        );
        let lowered = value_to_wasmtime(&lifted, &mut s, None).expect("lower ok");
        match lowered {
            Val::FixedLengthList(elems) => {
                assert_eq!(elems.len(), 3);
                assert!(matches!(elems[0], Val::S32(10)));
                assert!(matches!(elems[1], Val::S32(20)));
                assert!(matches!(elems[2], Val::S32(30)));
            }
            other => panic!("expected Val::FixedLengthList, got {other:?}"),
        }
    }

    // ── Store-id-guard rejection for the three opaque handles ─────

    #[test]
    fn error_context_missing_id_rejected_cleanly() {
        let mut s = state();
        // Synthetic handle no register ever produced. Even if
        // store_id happens to match, the handle_id lookup misses.
        let bogus = Value::ErrorContext {
            store_id: s.store_id,
            handle_id: 999,
        };
        let err = value_to_wasmtime(&bogus, &mut s, None).unwrap_err();
        assert!(err.to_string().contains("not registered"), "err was: {err}");
        assert!(err.to_string().contains("ErrorContext"), "err was: {err}");
    }

    #[test]
    fn future_missing_id_rejected_cleanly() {
        let mut s = state();
        let bogus = Value::Future {
            store_id: s.store_id,
            handle_id: 999,
        };
        let err = value_to_wasmtime(&bogus, &mut s, None).unwrap_err();
        assert!(err.to_string().contains("not registered"), "err was: {err}");
        assert!(err.to_string().contains("Future"), "err was: {err}");
    }

    #[test]
    fn stream_missing_id_rejected_cleanly() {
        let mut s = state();
        let bogus = Value::Stream {
            store_id: s.store_id,
            handle_id: 999,
        };
        let err = value_to_wasmtime(&bogus, &mut s, None).unwrap_err();
        assert!(err.to_string().contains("not registered"), "err was: {err}");
        assert!(err.to_string().contains("Stream"), "err was: {err}");
    }

    // ── Phase 6.2.b — Value::Bytes marshal ────────────────────────

    #[test]
    fn bytes_lowers_to_val_list_of_u8() {
        // Down direction: Value::Bytes → Val::List(Vec<Val::U8>).
        // Wasmtime has no byte-optimized Val variant; the adapter's
        // job is to shape-preserve `list<u8>` on the wire.
        use bytes::Bytes;
        let orig = Value::Bytes(Bytes::from_static(b"hello world"));
        let mut s = state();
        let lowered = value_to_wasmtime(&orig, &mut s, None).expect("lower ok");
        match lowered {
            Val::List(elems) => {
                assert_eq!(elems.len(), 11);
                for (got, expected) in elems.iter().zip(b"hello world".iter()) {
                    assert!(matches!(got, Val::U8(b) if b == expected));
                }
            }
            other => panic!("expected Val::List, got {other:?}"),
        }
    }

    #[test]
    fn list_of_u8_lifts_to_value_bytes() {
        // Up direction: Val::List(Vec<Val::U8>) → Value::Bytes.
        // The adapter canonicalises list<u8> on lift so hot-path
        // callers (compose:dynlink/linker.invoke) get a Bytes handle
        // without walking element-by-element to build Vec<u8>.
        let orig = Val::List(vec![Val::U8(1), Val::U8(2), Val::U8(3), Val::U8(255)]);
        let mut s = state();
        let lifted = wasmtime_to_value(&orig, &mut s).expect("lift ok");
        match lifted {
            Value::Bytes(b) => {
                assert_eq!(b.as_ref(), &[1u8, 2, 3, 255]);
            }
            other => panic!("expected Value::Bytes, got {other:?}"),
        }
    }

    #[test]
    fn non_u8_list_stays_value_list() {
        // The gather-to-Bytes heuristic MUST only fire on all-U8
        // lists — a Val::List of any other type (or mixed) stays
        // Value::List with element-wise lift.
        let orig = Val::List(vec![Val::S32(1), Val::S32(2)]);
        let mut s = state();
        let lifted = wasmtime_to_value(&orig, &mut s).expect("lift ok");
        match lifted {
            Value::List(elems) => {
                assert_eq!(elems.len(), 2);
                assert!(matches!(elems[0], Value::S32(1)));
                assert!(matches!(elems[1], Value::S32(2)));
            }
            other => panic!("expected Value::List (not Bytes), got {other:?}"),
        }
    }

    #[test]
    fn empty_list_lifts_to_empty_value_list_not_bytes() {
        // An empty `list<T>` where T is not `u8` (a record, a
        // variant, a nested list) has no U8 elements to disambiguate
        // from `list<u8>`. Vacuously passing `all(matches!(_, U8))`
        // used to canonicalise every empty list into
        // `Value::Bytes(b"")`, which broke `WitBridge<Vec<Record>>`
        // downstream (it rejects Value::Bytes and expects
        // Value::List). The lift path now keeps empty lists as
        // `Value::List(vec![])`; the Bytes-typed consumer path
        // (`WitBridge<Bytes>::from_value` in `runtime/api/src/
        // wit_enum.rs`) accepts an empty `Value::List` too, so
        // Bytes-typed fields still lift empty payloads cleanly.
        let orig = Val::List(vec![]);
        let mut s = state();
        let lifted = wasmtime_to_value(&orig, &mut s).expect("lift ok");
        match lifted {
            Value::List(items) => assert!(items.is_empty()),
            other => panic!("expected Value::List(empty), got {other:?}"),
        }
    }

    #[test]
    fn bytes_round_trip_via_value_list_is_canonical() {
        // Value::List(vec![Value::U8(_), ...]) lowers to the same
        // wire shape as Value::Bytes — and on the way back up,
        // canonicalises to Value::Bytes. This is the documented
        // round-trip behaviour (see Value::Bytes doc comment).
        use bytes::Bytes;
        let list_form = Value::List(vec![Value::U8(0x42), Value::U8(0x00), Value::U8(0xff)]);
        let mut s = state();
        let lowered = value_to_wasmtime(&list_form, &mut s, None).expect("lower ok");
        let lifted = wasmtime_to_value(&lowered, &mut s).expect("lift ok");
        assert_eq!(
            lifted,
            Value::Bytes(Bytes::from_static(&[0x42, 0x00, 0xff]))
        );
    }

    #[test]
    fn cross_store_error_context_rejected() {
        let mut s = state();
        // store_id + 1 — guaranteed to belong to a different (or
        // future) store, so the store-id guard trips first.
        let bogus = Value::ErrorContext {
            store_id: s.store_id.wrapping_add(1),
            handle_id: 0,
        };
        let err = value_to_wasmtime(&bogus, &mut s, None).unwrap_err();
        assert!(err.to_string().contains("cross-store"), "err was: {err}");
    }
}
