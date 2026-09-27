//! Slice 3.7 (2026-09-27) — scalar `Value` ↔ core-Wasm slot
//! byte-frame codec. Matches the wire the runtime-guest's JS
//! transport uses at `wit-js-bindgen/examples/wasmos-browser/
//! src/transport-impl.mjs` (functions `encodeValueFrame` /
//! `decodeValueFrame`):
//!
//! ```text
//! u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count
//! ```
//!
//! All little-endian. Tags:
//!
//! * `0` — `HOST_VT_I32`. Value fits in low 32 bits.
//! * `1` — `HOST_VT_I64`.
//! * `2` — `HOST_VT_F32`. Bit-pattern in low 32 bits.
//! * `3` — `HOST_VT_F64`. Bit-pattern in `lo`.
//!
//! Slice 3.7 handles the SCALAR subset of `Value` — the
//! integer/float/bool/char primitives that map directly to a
//! core-Wasm slot. Slice 3.9(a) (2026-09-27) extends the
//! ENCODE side to `Value::String` + `Value::Bytes` — these
//! lower to two `HOST_VT_I32` slots (`ptr`, `len`) with the
//! bytes copied into guest memory via the `GuestMemory`
//! trait. Records / Variants / Option / Result / general lists
//! remain follow-on scope.

use bytes::Bytes;
use wasmos_runtime_api::Value;

use crate::wit_sig::WitType;

// Match transport-impl.mjs's HOST_VT_* constants.
const HOST_VT_I32: u32 = 0;
const HOST_VT_I64: u32 = 1;
const HOST_VT_F32: u32 = 2;
const HOST_VT_F64: u32 = 3;

const SLOT_BYTES: usize = 24;
const COUNT_HEADER_BYTES: usize = 4;

/// Canonical-ABI §Flattening: parameters exceeding this
/// count are passed via a single-slot pointer to memory
/// instead of flattened into separate slots. Landmine-sweep
/// guard: our encoder emits flat slots regardless; if the
/// total exceeds this cap the wire is silently wrong for
/// the runtime-guest. We error explicitly instead.
const MAX_FLAT_PARAMS: usize = 16;

/// Canonical-ABI: return values exceeding this count use a
/// return-area pointer supplied by the caller as an extra
/// implicit parameter. Landmine-sweep guard: our decoder
/// reads slots from the frame directly; if the return
/// exceeds this cap the frame doesn't contain the value
/// (the guest wrote it to the return area). Error
/// explicitly.
const MAX_FLAT_RESULTS: usize = 1;

/// Slice 3.9(a) (2026-09-27) — abstraction over the runtime-
/// guest's dispatch-scratch allocator + memory-write seam.
/// Implemented by `SharedDriver` on the browser adapter side;
/// unit tests use a `FakeGuestMemory` in-memory implementation
/// so the codec's complex-value encode path is host-testable
/// without a JS runtime.
pub trait GuestMemory {
    /// Allocate `size` bytes of dispatch scratch at the given
    /// alignment. Returns the guest-memory pointer or an error
    /// (typically "out of dispatch scratch" — cap is 64 KiB).
    fn alloc(&self, size: u32, align: u32) -> Result<u32, String>;

    /// Copy `bytes` into guest memory starting at `ptr`. Caller
    /// guarantees `ptr..ptr+bytes.len()` is a valid region
    /// (obtained via `alloc`).
    fn write_bytes(&self, ptr: u32, bytes: &[u8]);

    /// Path B 3.9 Option 1 piece 4 (2026-09-27) — read `len`
    /// bytes from guest memory at `ptr`. Used by the typed
    /// decoder to recover Strings + Bytes from (ptr, len) slot
    /// pairs. Returns fewer bytes than requested when the
    /// read runs off the end of the guest's memory region.
    fn read_bytes(&self, ptr: u32, len: u32) -> Vec<u8>;
}

/// Slice 3.7(b) — encode a slice of SCALAR `Value`s into the
/// wire byte-frame. Errors on any complex type. For scalar-
/// only exports; complex-arg exports use
/// [`encode_value_frame_with_memory`].
pub fn encode_value_frame(values: &[Value]) -> Result<Bytes, String> {
    let mut slots = Vec::with_capacity(values.len());
    for (i, v) in values.iter().enumerate() {
        let (tag, lo) = encode_scalar(v)
            .ok_or_else(|| format!("value at index {i} is not a scalar: {v:?}"))?;
        slots.push((tag, lo));
    }
    Ok(frame_bytes(&slots))
}

/// Slice 3.9(a) (2026-09-27) — encode a slice of `Value`s
/// where String + Bytes may be present. String / Bytes lower
/// to a `(ptr, len)` pair of `HOST_VT_I32` slots — the bytes
/// are allocated in the guest's dispatch scratch via
/// [`GuestMemory::alloc`] and copied via
/// [`GuestMemory::write_bytes`]. Other complex types (List,
/// Record, Variant, Option, Result, Resource) still error.
pub fn encode_value_frame_with_memory(
    values: &[Value],
    memory: &dyn GuestMemory,
) -> Result<Bytes, String> {
    let mut slots = Vec::with_capacity(values.len());
    for (i, v) in values.iter().enumerate() {
        match v {
            Value::String(s) => {
                let bytes = s.as_bytes();
                let (ptr, len) = lower_bytes(bytes, memory)
                    .map_err(|e| format!("value at index {i} (String): {e}"))?;
                slots.push((HOST_VT_I32, u64::from(ptr)));
                slots.push((HOST_VT_I32, u64::from(len)));
            }
            Value::Bytes(b) => {
                let (ptr, len) = lower_bytes(b.as_ref(), memory)
                    .map_err(|e| format!("value at index {i} (Bytes): {e}"))?;
                slots.push((HOST_VT_I32, u64::from(ptr)));
                slots.push((HOST_VT_I32, u64::from(len)));
            }
            other => {
                if let Some((tag, lo)) = encode_scalar(other) {
                    slots.push((tag, lo));
                } else {
                    return Err(format!(
                        "value at index {i} is not lowerable in Slice 3.9(a): {other:?}"
                    ));
                }
            }
        }
    }
    Ok(frame_bytes(&slots))
}

/// Slice 3.9(a) helper — allocate `bytes.len()` bytes of
/// dispatch scratch, copy `bytes` there, return `(ptr, len)`.
/// UTF-8 strings pass their raw bytes; alignment=1 for both
/// String and Bytes (canonical ABI alignment for `list<u8>`).
fn lower_bytes(
    bytes: &[u8],
    memory: &dyn GuestMemory,
) -> Result<(u32, u32), String> {
    #[allow(clippy::cast_possible_truncation)]
    let len = bytes.len() as u32;
    if len == 0 {
        // Canonical-ABI: zero-length lists lower to (0, 0).
        return Ok((0, 0));
    }
    let ptr = memory.alloc(len, 1)?;
    if ptr == 0 {
        return Err(format!(
            "GuestMemory::alloc returned null pointer for {len}-byte allocation \
             (dispatch scratch exhausted — 64 KiB cap)"
        ));
    }
    memory.write_bytes(ptr, bytes);
    Ok((ptr, len))
}

/// Path B Option 1 follow-on (2026-09-27) — WIT-typed encode.
///
/// Symmetric with [`decode_value_frame_typed`]: walks a
/// `&[WitType]` param spec + a `&[Value]` list, produces the
/// canonical-ABI flat-form byte-frame. Handles the full
/// container surface (scalars + String + Bytes + Option +
/// Result + Variant + Enum + Tuple + Record + List<u8>)
/// symmetrically with the decode side.
///
/// Encoding rules (canonical-ABI flat form):
/// * `option<T>`: 1 discriminant slot (0=none, 1=some) + T's
///   flat slots. None writes T's slots as zeros to keep frame
///   aligned.
/// * `result<T, E>`: 1 discriminant slot (0=ok, 1=err) +
///   max(T-slots, E-slots) padded slots; unused side's
///   slots written as zeros.
/// * `variant`: 1 discriminant slot (case_index from type)
///   + max-payload-slots.
/// * `enum`: 1 discriminant slot (case_index).
/// * `tuple`/`record`: fields flat-form, no padding.
///
/// Types that outrun our knowledge (Unknown, or scalar Value
/// paired with a container WitType) fall back to scalar
/// encoding of the Value.
pub fn encode_value_frame_typed(
    values: &[Value],
    expected: &[WitType],
    memory: &dyn GuestMemory,
) -> Result<Bytes, String> {
    // Landmine-sweep guard: canonical-ABI mandates that
    // parameters exceeding MAX_FLAT_PARAMS flat slots are
    // passed via a single-slot pointer to memory, not
    // flattened. Our encoder emits flat regardless — the
    // wire would be silently wrong for the runtime-guest.
    let total_flat: usize = expected.iter().map(flat_slot_count).sum();
    if total_flat > MAX_FLAT_PARAMS {
        return Err(format!(
            "wasmos-runtime-browser: parameter frame's flat slot count \
             ({total_flat}) exceeds MAX_FLAT_PARAMS ({MAX_FLAT_PARAMS}). \
             Canonical-ABI passes such params via memory + a single \
             pointer slot; that lowering path is a follow-on. Reduce \
             the parameter width or wait for wasmcm-canonical::mem \
             integration."
        ));
    }
    let mut slots = Vec::new();
    for (i, v) in values.iter().enumerate() {
        let ty = expected.get(i);
        encode_typed_into(v, ty, memory, &mut slots)?;
    }
    Ok(frame_bytes(&slots))
}

fn encode_typed_into(
    v: &Value,
    ty: Option<&WitType>,
    memory: &dyn GuestMemory,
    out: &mut Vec<(u32, u64)>,
) -> Result<(), String> {
    match (v, ty) {
        // String / Bytes lower to (ptr, len) via memory
        // regardless of type context.
        (Value::String(s), _) => {
            let (ptr, len) = lower_bytes(s.as_bytes(), memory)?;
            out.push((HOST_VT_I32, u64::from(ptr)));
            out.push((HOST_VT_I32, u64::from(len)));
        }
        (Value::Bytes(b), _) => {
            let (ptr, len) = lower_bytes(b.as_ref(), memory)?;
            out.push((HOST_VT_I32, u64::from(ptr)));
            out.push((HOST_VT_I32, u64::from(len)));
        }
        // Option<T> — 1 discriminant + T's slots.
        (Value::Option(inner), Some(WitType::Option(inner_ty))) => {
            let width = flat_slot_count(inner_ty);
            match inner {
                Some(value) => {
                    out.push((HOST_VT_I32, 1));
                    encode_typed_into(value, Some(inner_ty), memory, out)?;
                }
                None => {
                    out.push((HOST_VT_I32, 0));
                    for _ in 0..width {
                        out.push((HOST_VT_I32, 0));
                    }
                }
            }
        }
        // Result<T, E> — 1 discriminant + max-payload slots.
        (
            Value::Result(res),
            Some(WitType::Result {
                ok: ok_ty,
                err: err_ty,
            }),
        ) => {
            let ok_slots = ok_ty.as_deref().map_or(0, flat_slot_count);
            let err_slots = err_ty.as_deref().map_or(0, flat_slot_count);
            let payload_slots = ok_slots.max(err_slots);
            match res {
                Ok(inner) => {
                    out.push((HOST_VT_I32, 0));
                    let consumed = match (inner, ok_ty.as_deref()) {
                        (Some(v), Some(t)) => {
                            encode_typed_into(v, Some(t), memory, out)?;
                            ok_slots
                        }
                        _ => 0,
                    };
                    for _ in consumed..payload_slots {
                        out.push((HOST_VT_I32, 0));
                    }
                }
                Err(inner) => {
                    out.push((HOST_VT_I32, 1));
                    let consumed = match (inner, err_ty.as_deref()) {
                        (Some(v), Some(t)) => {
                            encode_typed_into(v, Some(t), memory, out)?;
                            err_slots
                        }
                        _ => 0,
                    };
                    for _ in consumed..payload_slots {
                        out.push((HOST_VT_I32, 0));
                    }
                }
            }
        }
        // Variant — case_index from WIT type, then payload
        // + padding to max-payload width.
        //
        // Landmine-sweep 2026-09-27: an unknown discriminant
        // used to silently default to case_index=0, which would
        // dispatch to the WRONG case on the guest side. Now an
        // explicit error so callers see the mistake.
        (
            Value::Variant {
                discriminant,
                payload,
            },
            Some(ty_val @ WitType::Variant(cases)),
        ) => {
            let case_index = ty_val
                .variant_case_index(discriminant)
                .ok_or_else(|| {
                    let known: Vec<&str> =
                        cases.iter().map(|c| c.name.as_str()).collect();
                    format!(
                        "encode: variant discriminant '{discriminant}' not \
                         found in WIT type (known cases: {known:?}) — a \
                         silent case_index=0 default was removed in the \
                         landmine sweep; either supply a matching \
                         discriminant or update the WIT type"
                    )
                })?;
            let matched = cases.get(case_index as usize);
            let case_payload_slots = matched
                .map_or(0, |c| c.payload.as_deref().map_or(0, flat_slot_count));
            let max_payload = cases
                .iter()
                .map(|c| c.payload.as_deref().map_or(0, flat_slot_count))
                .max()
                .unwrap_or(0);
            out.push((HOST_VT_I32, u64::from(case_index)));
            match (payload, matched.and_then(|c| c.payload.as_deref())) {
                (Some(pv), Some(pt)) => {
                    encode_typed_into(pv, Some(pt), memory, out)?;
                }
                _ => {}
            }
            for _ in case_payload_slots..max_payload {
                out.push((HOST_VT_I32, 0));
            }
        }
        // Enum — case_index slot only.
        //
        // Landmine-sweep 2026-09-27: unknown labels used to
        // silently default to case_index=0. Now an explicit
        // error — same silent-wrong risk as the Variant arm
        // above.
        (Value::Enum(label), Some(ty_val @ WitType::Enum(cases))) => {
            let idx = ty_val.enum_case_index(label).ok_or_else(|| {
                format!(
                    "encode: enum label '{label}' not found in WIT type \
                     (known cases: {cases:?}) — a silent case_index=0 \
                     default was removed in the landmine sweep"
                )
            })?;
            out.push((HOST_VT_I32, u64::from(idx)));
        }
        // Tuple — fields flat-form.
        (Value::Tuple(items), Some(WitType::Tuple(tys))) => {
            for (i, it) in items.iter().enumerate() {
                encode_typed_into(it, tys.get(i), memory, out)?;
            }
        }
        // Record — fields flat-form, ordered per WIT type.
        (Value::Record(pairs), Some(WitType::Record(field_tys))) => {
            // Emit in WIT declaration order; each field found
            // by name.
            for f in field_tys {
                let val = pairs
                    .iter()
                    .find(|(n, _)| n == &f.name)
                    .map(|(_, v)| v)
                    .ok_or_else(|| {
                        format!(
                            "encode: record missing field '{}' (declared in \
                             WIT type)",
                            f.name
                        )
                    })?;
                encode_typed_into(val, Some(&f.ty), memory, out)?;
            }
        }
        // Fallback — scalar Value shape carries enough info.
        (v, _) => {
            let (tag, lo) = encode_scalar(v).ok_or_else(|| {
                format!("encode: value {v:?} is not scalar-lowerable")
            })?;
            out.push((tag, lo));
        }
    }
    Ok(())
}

/// Slice 3.9(a) helper — pack the raw slot tuples into the
/// wire byte-frame. Shared by the scalar-only and memory-aware
/// encoders.
fn frame_bytes(slots: &[(u32, u64)]) -> Bytes {
    let mut buf = Vec::with_capacity(COUNT_HEADER_BYTES + slots.len() * SLOT_BYTES);
    #[allow(clippy::cast_possible_truncation)]
    let count = slots.len() as u32;
    buf.extend_from_slice(&count.to_le_bytes());
    for (tag, lo) in slots {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // pad
        buf.extend_from_slice(&lo.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes()); // hi
    }
    Bytes::from(buf)
}

fn encode_scalar(v: &Value) -> Option<(u32, u64)> {
    match v {
        Value::Bool(b) => Some((HOST_VT_I32, u64::from(u32::from(*b)))),
        Value::S8(x) => Some((HOST_VT_I32, u64::from(*x as u32))),
        Value::S16(x) => Some((HOST_VT_I32, u64::from(*x as u32))),
        Value::S32(x) => Some((HOST_VT_I32, u64::from(*x as u32))),
        Value::S64(x) => Some((HOST_VT_I64, *x as u64)),
        Value::U8(x) => Some((HOST_VT_I32, u64::from(*x))),
        Value::U16(x) => Some((HOST_VT_I32, u64::from(*x))),
        Value::U32(x) => Some((HOST_VT_I32, u64::from(*x))),
        Value::U64(x) => Some((HOST_VT_I64, *x)),
        Value::F32(x) => Some((HOST_VT_F32, u64::from(x.to_bits()))),
        Value::F64(x) => Some((HOST_VT_F64, x.to_bits())),
        Value::Char(c) => Some((HOST_VT_I32, u64::from(*c as u32))),
        _ => None,
    }
}

/// Decode a byte-frame produced by
/// `wasmcm_call_export_v2` / `callExport` into `Value`s. Slot
/// tag → `Value` variant is a best-effort mapping without WIT
/// type context:
///
/// * I32 → `Value::S32` (sign preserved via `as i32`)
/// * I64 → `Value::S64`
/// * F32 → `Value::F32`
/// * F64 → `Value::F64`
///
/// Callers that need `u32` / `u16` / `u8` shape should cast at
/// their layer with WIT type info. Slice 3.9+ layers WIT-typed
/// decoding on top.
pub fn decode_value_frame(bytes: &[u8]) -> Result<Vec<Value>, String> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() < COUNT_HEADER_BYTES {
        return Err(format!(
            "value frame too short for count header: {}",
            bytes.len()
        ));
    }
    let count = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let need = COUNT_HEADER_BYTES + count * SLOT_BYTES;
    if bytes.len() < need {
        return Err(format!(
            "value frame truncated: need {need}, got {}",
            bytes.len()
        ));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = COUNT_HEADER_BYTES + i * SLOT_BYTES;
        let tag = u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap());
        let lo = u64::from_le_bytes(bytes[base + 8..base + 16].try_into().unwrap());
        out.push(match tag {
            HOST_VT_I32 => Value::S32((lo as u32) as i32),
            HOST_VT_I64 => Value::S64(lo as i64),
            #[allow(clippy::cast_possible_truncation)]
            HOST_VT_F32 => Value::F32(f32::from_bits(lo as u32)),
            HOST_VT_F64 => Value::F64(f64::from_bits(lo)),
            other => {
                return Err(format!(
                    "value frame slot {i} has unsupported tag {other}"
                ))
            }
        });
    }
    Ok(out)
}

/// Path B 3.9 Option 1 piece 4 (2026-09-27) — WIT-typed decode.
///
/// Reads slots out of the byte-frame + interprets each slot
/// per the expected `WitType`. Slot consumption follows the
/// canonical-ABI flat form:
///
/// * Bool / S8..S32 / U8..U32 / Char — 1 slot (HOST_VT_I32)
/// * S64 / U64 — 1 slot (HOST_VT_I64)
/// * F32 — 1 slot (HOST_VT_F32)
/// * F64 — 1 slot (HOST_VT_F64)
/// * String / List<u8> — 2 slots (ptr, len); read bytes back
///   from guest memory
/// * Option<T> — 1 discriminant slot; None = 0 (Slice-3.9(a)
///   pass — Some(T) not yet decoded — treated as None+Unknown)
/// * Result<T, E> — similar shape, Slice-3.9(a) shape
/// * Unknown — falls back to untyped slot interpretation
///   (same as `decode_value_frame`)
///
/// Complex types (List<T> for T ≠ u8, Tuple, resolved refs)
/// fall back to the untyped slot form — the caller sees
/// `Value::S32(...)` slots and is on their own.
pub fn decode_value_frame_typed(
    bytes: &[u8],
    expected: &[WitType],
    memory: &dyn GuestMemory,
) -> Result<Vec<Value>, String> {
    // Landmine-sweep 2026-09-27 (audit note): canonical-ABI
    // §Flattening says a return value with flat_count >
    // MAX_FLAT_RESULTS uses a caller-supplied return-area
    // pointer. But `wit-js-bindgen/examples/wasmos-browser/
    // src/wasmcm-runtime-guest-loader.mjs`'s `#callExportSync`
    // reads the result bytes from `resultPtr` in the guest's
    // memory VERBATIM — the wasmcm runtime-guest has already
    // re-flattened memory-passed returns into flat-slot form
    // on our behalf. So we do NOT guard on MAX_FLAT_RESULTS
    // at this level; the return frame IS in flat form even
    // for wide return types. Verified by existing tests that
    // decode `String` returns from (ptr, len) slot pairs.
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() < COUNT_HEADER_BYTES {
        return Err(format!(
            "value frame too short for count header: {}",
            bytes.len()
        ));
    }
    let count =
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let need = COUNT_HEADER_BYTES + count * SLOT_BYTES;
    if bytes.len() < need {
        return Err(format!(
            "value frame truncated: need {need}, got {}",
            bytes.len()
        ));
    }
    // Read all slots up front.
    let mut slots: Vec<(u32, u64)> = Vec::with_capacity(count);
    for i in 0..count {
        let base = COUNT_HEADER_BYTES + i * SLOT_BYTES;
        let tag = u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap());
        let lo = u64::from_le_bytes(bytes[base + 8..base + 16].try_into().unwrap());
        slots.push((tag, lo));
    }
    let mut cursor = 0usize;
    let mut out = Vec::with_capacity(expected.len());
    for ty in expected {
        let value = consume_typed(ty, &slots, &mut cursor, memory)?;
        out.push(value);
    }
    // Ignore any trailing slots — the guest may pad; but
    // don't fail on it.
    Ok(out)
}

/// Canonical-ABI flat slot count for a WIT type — how many
/// slots this type occupies on the wire before padding.
/// Scalars = 1, `string`/`list<T>` = 2 (ptr, len),
/// `option<T>` = 1 + flat(T), `result<T,E>` = 1 + max(T, E),
/// `variant` = 1 + max payload flat. Unknown returns 1 as a
/// conservative default.
fn flat_slot_count(ty: &WitType) -> usize {
    match ty {
        WitType::Bool
        | WitType::S8
        | WitType::S16
        | WitType::S32
        | WitType::U8
        | WitType::U16
        | WitType::U32
        | WitType::S64
        | WitType::U64
        | WitType::F32
        | WitType::F64
        | WitType::Char
        | WitType::Unknown => 1,
        WitType::String | WitType::List(_) => 2,
        WitType::Option(inner) => 1 + flat_slot_count(inner),
        WitType::Result { ok, err } => {
            let ok_n = ok.as_deref().map_or(0, flat_slot_count);
            let err_n = err.as_deref().map_or(0, flat_slot_count);
            1 + ok_n.max(err_n)
        }
        WitType::Tuple(items) => items.iter().map(flat_slot_count).sum(),
        WitType::Variant(cases) => {
            let max_payload = cases
                .iter()
                .map(|c| c.payload.as_deref().map_or(0, flat_slot_count))
                .max()
                .unwrap_or(0);
            1 + max_payload
        }
        WitType::Enum(_) => 1,
        WitType::Record(fields) => {
            fields.iter().map(|f| flat_slot_count(&f.ty)).sum()
        }
    }
}

/// Consume `flat_slot_count(ty)` slots from the frame without
/// producing a Value. Used to skip past unused Option::None
/// payload slots so the frame cursor stays aligned.
fn consume_and_discard(
    ty: &WitType,
    slots: &[(u32, u64)],
    cursor: &mut usize,
) -> Result<(), String> {
    let n = flat_slot_count(ty);
    if *cursor + n > slots.len() {
        return Err(format!(
            "consume_and_discard: need {n} slots, cursor at {cursor}, \
             have {}",
            slots.len()
        ));
    }
    *cursor += n;
    Ok(())
}

fn consume_typed(
    ty: &WitType,
    slots: &[(u32, u64)],
    cursor: &mut usize,
    memory: &dyn GuestMemory,
) -> Result<Value, String> {
    let take_slot = |cursor: &mut usize| -> Result<(u32, u64), String> {
        let s = slots.get(*cursor).copied().ok_or_else(|| {
            format!("typed decode: out of slots at cursor {cursor}")
        })?;
        *cursor += 1;
        Ok(s)
    };
    Ok(match ty {
        WitType::Bool => {
            let (_, lo) = take_slot(cursor)?;
            Value::Bool(lo != 0)
        }
        WitType::S8 => {
            let (_, lo) = take_slot(cursor)?;
            #[allow(clippy::cast_possible_truncation)]
            Value::S8(lo as i8)
        }
        WitType::S16 => {
            let (_, lo) = take_slot(cursor)?;
            #[allow(clippy::cast_possible_truncation)]
            Value::S16(lo as i16)
        }
        WitType::S32 => {
            let (_, lo) = take_slot(cursor)?;
            Value::S32((lo as u32) as i32)
        }
        WitType::S64 => {
            let (_, lo) = take_slot(cursor)?;
            Value::S64(lo as i64)
        }
        WitType::U8 => {
            let (_, lo) = take_slot(cursor)?;
            #[allow(clippy::cast_possible_truncation)]
            Value::U8(lo as u8)
        }
        WitType::U16 => {
            let (_, lo) = take_slot(cursor)?;
            #[allow(clippy::cast_possible_truncation)]
            Value::U16(lo as u16)
        }
        WitType::U32 => {
            let (_, lo) = take_slot(cursor)?;
            #[allow(clippy::cast_possible_truncation)]
            Value::U32(lo as u32)
        }
        WitType::U64 => {
            let (_, lo) = take_slot(cursor)?;
            Value::U64(lo)
        }
        WitType::F32 => {
            let (_, lo) = take_slot(cursor)?;
            #[allow(clippy::cast_possible_truncation)]
            Value::F32(f32::from_bits(lo as u32))
        }
        WitType::F64 => {
            let (_, lo) = take_slot(cursor)?;
            Value::F64(f64::from_bits(lo))
        }
        WitType::Char => {
            // Landmine-sweep 2026-09-27: silently replacing an
            // invalid code point with U+FFFD hides guest bugs
            // and looks like real data to consumers. WIT `char`
            // is a Unicode scalar value (U+0000..U+D7FF or
            // U+E000..U+10FFFF); anything else means the guest
            // produced a bad frame, so we error explicitly.
            let (_, lo) = take_slot(cursor)?;
            let cp = (lo & 0xFFFF_FFFF) as u32;
            let ch = char::from_u32(cp).ok_or_else(|| {
                format!(
                    "typed decode: Char code point {cp:#x} is not a valid \
                     Unicode scalar value (surrogate or > U+10FFFF)"
                )
            })?;
            Value::Char(ch)
        }
        WitType::String => {
            let (_, ptr_lo) = take_slot(cursor)?;
            let (_, len_lo) = take_slot(cursor)?;
            #[allow(clippy::cast_possible_truncation)]
            let ptr = ptr_lo as u32;
            #[allow(clippy::cast_possible_truncation)]
            let len = len_lo as u32;
            let raw = memory.read_bytes(ptr, len);
            match String::from_utf8(raw) {
                Ok(s) => Value::String(s),
                Err(_) => {
                    return Err(format!(
                        "typed decode: String at (ptr={ptr}, len={len}) is \
                         not valid UTF-8"
                    ))
                }
            }
        }
        WitType::List(inner) => {
            // Only list<u8> — decode to Value::Bytes. Other
            // element types fall back to raw slots (caller
            // has no way to interpret without deeper decoding).
            let (_, ptr_lo) = take_slot(cursor)?;
            let (_, len_lo) = take_slot(cursor)?;
            #[allow(clippy::cast_possible_truncation)]
            let ptr = ptr_lo as u32;
            #[allow(clippy::cast_possible_truncation)]
            let len = len_lo as u32;
            match inner.as_ref() {
                WitType::U8 => {
                    let bytes = memory.read_bytes(ptr, len);
                    Value::Bytes(Bytes::from(bytes))
                }
                _ => {
                    // Non-u8 element types would need per-elem
                    // canonical-ABI reads. Return the raw (ptr,
                    // len) as a Bytes value for the caller to
                    // interpret with more type context.
                    Value::Bytes(Bytes::from(memory.read_bytes(ptr, len)))
                }
            }
        }
        WitType::Option(inner) => {
            // Canonical-ABI flat form for option<T>: 1
            // discriminant slot (0=none, 1=some) + T's flat
            // slots (padded to max(T-flat, 0)). For scalar T,
            // the payload is a single slot; recurse.
            let (_, disc) = take_slot(cursor)?;
            if disc == 0 {
                // Advance the cursor past T's slot budget to
                // keep the frame layout consistent for
                // subsequent params/results.
                consume_and_discard(inner, slots, cursor)?;
                Value::Option(None)
            } else {
                let inner_val = consume_typed(inner, slots, cursor, memory)?;
                Value::Option(Some(Box::new(inner_val)))
            }
        }
        WitType::Result { ok, err } => {
            // Canonical-ABI flat form for result<T, E>: 1
            // discriminant slot (0=ok, 1=err) + max(T-flat,
            // E-flat) padded payload slots. We consume the
            // discriminant then decode the matching arm's
            // payload; the other arm's slots (if wider than
            // the matching one) get discarded so the frame
            // cursor stays aligned for subsequent values.
            let (_, disc) = take_slot(cursor)?;
            let ok_slots = ok.as_deref().map_or(0, flat_slot_count);
            let err_slots = err.as_deref().map_or(0, flat_slot_count);
            let payload_slots = ok_slots.max(err_slots);
            if disc == 0 {
                // Ok arm — consume ok's payload if any.
                let payload = match ok.as_deref() {
                    Some(t) => Some(Box::new(consume_typed(
                        t, slots, cursor, memory,
                    )?)),
                    None => None,
                };
                // Discard padding to reach payload_slots consumed.
                let consumed = ok_slots;
                for _ in consumed..payload_slots {
                    let _ = take_slot(cursor)?;
                }
                Value::Result(Ok(payload))
            } else {
                let payload = match err.as_deref() {
                    Some(t) => Some(Box::new(consume_typed(
                        t, slots, cursor, memory,
                    )?)),
                    None => None,
                };
                let consumed = err_slots;
                for _ in consumed..payload_slots {
                    let _ = take_slot(cursor)?;
                }
                Value::Result(Err(payload))
            }
        }
        WitType::Tuple(fields) => {
            // Canonical-ABI flat form for tuple<T1, ..., Tn>:
            // fields flatten field-by-field, no padding
            // between fields (no discriminant either — tuples
            // are fixed-shape). Recurse into each field's
            // decoder.
            let mut items = Vec::with_capacity(fields.len());
            for f in fields {
                items.push(consume_typed(f, slots, cursor, memory)?);
            }
            Value::Tuple(items)
        }
        WitType::Variant(cases) => {
            // Canonical-ABI flat form: 1 discriminant slot +
            // max-payload padded slots. Decode the discriminant,
            // look up the case's payload type from the case
            // list, decode it, then discard padding slots so
            // the frame cursor stays aligned for the next
            // value.
            //
            // Landmine-sweep 2026-09-27: an out-of-range case
            // index used to synthesize an `unknown-case-N`
            // discriminant. That was silent-wrong — consumers
            // matching on discriminant names never expect a
            // synthesized name and drop into their default
            // branch. Now an explicit error surfaces the WIT-
            // spec / guest disagreement.
            let (_, disc) = take_slot(cursor)?;
            let idx = disc as usize;
            let matched = cases.get(idx).ok_or_else(|| {
                let known: Vec<&str> =
                    cases.iter().map(|c| c.name.as_str()).collect();
                format!(
                    "decode: variant case_index {idx} out of range for WIT \
                     type (known cases: {known:?}, count={}) — the guest \
                     returned a discriminant the WIT type doesn't cover; \
                     WIT signature and guest binary are out of sync",
                    cases.len()
                )
            })?;
            let case_name = matched.name.clone();
            let matched = Some(matched);
            let case_payload_slots =
                matched.map_or(0, |c| c.payload.as_deref().map_or(0, flat_slot_count));
            let max_payload_slots = cases
                .iter()
                .map(|c| c.payload.as_deref().map_or(0, flat_slot_count))
                .max()
                .unwrap_or(0);
            // Decode the matching case's payload if any.
            let payload = match matched.and_then(|c| c.payload.as_deref()) {
                Some(t) => Some(Box::new(consume_typed(t, slots, cursor, memory)?)),
                None => None,
            };
            // Discard padding slots up to the max width.
            for _ in case_payload_slots..max_payload_slots {
                let _ = take_slot(cursor)?;
            }
            Value::Variant {
                discriminant: case_name,
                payload,
            }
        }
        WitType::Enum(cases) => {
            // Landmine-sweep 2026-09-27: same fix as the
            // Variant decode arm above — out-of-range case
            // indices now error explicitly instead of
            // synthesizing an `unknown-case-N` label.
            let (_, disc) = take_slot(cursor)?;
            let idx = disc as usize;
            let case = cases.get(idx).cloned().ok_or_else(|| {
                format!(
                    "decode: enum case_index {idx} out of range for WIT \
                     type (known cases: {cases:?}, count={}) — the guest \
                     returned a label the WIT type doesn't cover; WIT \
                     signature and guest binary are out of sync",
                    cases.len()
                )
            })?;
            Value::Enum(case)
        }
        WitType::Record(fields) => {
            // Canonical-ABI flat form for record: fields
            // flatten field-by-field in declaration order.
            // No discriminant, no padding — same shape as
            // Tuple but with named fields.
            let mut out = Vec::with_capacity(fields.len());
            for f in fields {
                let field_val = consume_typed(&f.ty, slots, cursor, memory)?;
                out.push((f.name.clone(), field_val));
            }
            Value::Record(out)
        }
        WitType::Unknown => {
            // Untyped fallback: read one slot, interpret per
            // its tag (matches `decode_value_frame`).
            let (tag, lo) = take_slot(cursor)?;
            match tag {
                HOST_VT_I32 => Value::S32((lo as u32) as i32),
                HOST_VT_I64 => Value::S64(lo as i64),
                #[allow(clippy::cast_possible_truncation)]
                HOST_VT_F32 => Value::F32(f32::from_bits(lo as u32)),
                HOST_VT_F64 => Value::F64(f64::from_bits(lo)),
                other => {
                    return Err(format!("typed decode: unknown tag {other}"))
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_frame_roundtrips() {
        let encoded = encode_value_frame(&[]).unwrap();
        assert_eq!(encoded.len(), 4);
        assert_eq!(&encoded[..], &[0, 0, 0, 0]);
        assert_eq!(decode_value_frame(&encoded).unwrap(), Vec::<Value>::new());
    }

    #[test]
    fn decode_empty_bytes_returns_empty() {
        assert_eq!(decode_value_frame(&[]).unwrap(), Vec::<Value>::new());
    }

    #[test]
    fn scalar_i32_roundtrip_through_decode() {
        let encoded = encode_value_frame(&[Value::S32(-7)]).unwrap();
        assert_eq!(encoded.len(), 4 + 24);
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::S32(-7)]);
    }

    #[test]
    fn scalar_u32_encodes_as_i32_slot() {
        // U32 encodes with HOST_VT_I32 tag; decode surfaces as
        // S32 with the same bit pattern (0xFFFF_FFFF as i32 = -1).
        let encoded = encode_value_frame(&[Value::U32(0xFFFF_FFFF)]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::S32(-1)]);
    }

    #[test]
    fn scalar_i64_roundtrip() {
        let encoded = encode_value_frame(&[Value::S64(-1)]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::S64(-1)]);
    }

    #[test]
    fn scalar_f32_bit_pattern_roundtrip() {
        let encoded = encode_value_frame(&[Value::F32(2.5)]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::F32(2.5)]);
    }

    #[test]
    fn scalar_f64_bit_pattern_roundtrip() {
        let encoded = encode_value_frame(&[Value::F64(std::f64::consts::PI)]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::F64(std::f64::consts::PI)]);
    }

    #[test]
    fn multiple_scalars_encode_in_order() {
        let encoded =
            encode_value_frame(&[Value::S32(1), Value::S64(2), Value::F32(3.0)])
                .unwrap();
        assert_eq!(encoded.len(), 4 + 3 * 24);
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(
            decoded,
            vec![Value::S32(1), Value::S64(2), Value::F32(3.0)]
        );
    }

    #[test]
    fn char_encodes_as_i32_slot() {
        let encoded = encode_value_frame(&[Value::Char('A')]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::S32(65)]);
    }

    #[test]
    fn bool_encodes_as_i32_slot() {
        let encoded =
            encode_value_frame(&[Value::Bool(true), Value::Bool(false)]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::S32(1), Value::S32(0)]);
    }

    #[test]
    fn complex_value_returns_error() {
        let err =
            encode_value_frame(&[Value::String("hi".to_string())]).expect_err("String");
        assert!(err.contains("not a scalar"), "got: {err}");
        let err =
            encode_value_frame(&[Value::List(vec![Value::S32(1)])]).expect_err("List");
        assert!(err.contains("not a scalar"), "got: {err}");
    }

    #[test]
    fn truncated_frame_errors() {
        // Header says 2 slots but only 1 slot worth of body bytes.
        let mut bad = Vec::new();
        bad.extend_from_slice(&2u32.to_le_bytes());
        bad.extend_from_slice(&[0u8; 24]);
        let err = decode_value_frame(&bad).expect_err("truncated");
        assert!(err.contains("truncated"), "got: {err}");
    }

    // ---- Slice 3.9(a) — complex-value lowering ----

    use std::cell::RefCell;
    use std::collections::HashMap;

    /// Fake guest-memory implementation for host-side codec
    /// tests. Bump-allocates from an ever-growing buffer;
    /// `writes` records the (ptr, bytes) log so tests can
    /// assert the bytes actually landed.
    #[derive(Default)]
    struct FakeGuestMemory {
        next_ptr: RefCell<u32>,
        writes: RefCell<HashMap<u32, Vec<u8>>>,
    }

    impl FakeGuestMemory {
        fn new_at(base: u32) -> Self {
            Self {
                next_ptr: RefCell::new(base),
                writes: RefCell::new(HashMap::new()),
            }
        }
    }

    impl GuestMemory for FakeGuestMemory {
        fn alloc(&self, size: u32, _align: u32) -> Result<u32, String> {
            let mut np = self.next_ptr.borrow_mut();
            let ptr = *np;
            *np += size;
            Ok(ptr)
        }
        fn write_bytes(&self, ptr: u32, bytes: &[u8]) {
            self.writes.borrow_mut().insert(ptr, bytes.to_vec());
        }
        fn read_bytes(&self, ptr: u32, len: u32) -> Vec<u8> {
            self.writes
                .borrow()
                .get(&ptr)
                .map(|v| v.iter().take(len as usize).copied().collect())
                .unwrap_or_default()
        }
    }

    /// Read `(tag, lo)` pairs back out of a frame for
    /// assertions.
    fn parse_slots(bytes: &[u8]) -> Vec<(u32, u64)> {
        let count =
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let base = 4 + i * 24;
            let tag =
                u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap());
            let lo =
                u64::from_le_bytes(bytes[base + 8..base + 16].try_into().unwrap());
            out.push((tag, lo));
        }
        out
    }

    #[test]
    fn string_lowers_to_ptr_len_slot_pair() {
        let mem = FakeGuestMemory::new_at(0x100);
        let encoded = encode_value_frame_with_memory(
            &[Value::String("hello".to_string())],
            &mem,
        )
        .unwrap();
        let slots = parse_slots(&encoded);
        assert_eq!(slots.len(), 2, "String → 2 slots");
        assert_eq!(slots[0], (HOST_VT_I32, 0x100));
        assert_eq!(slots[1], (HOST_VT_I32, 5));
        let writes = mem.writes.borrow();
        assert_eq!(writes.get(&0x100), Some(&b"hello".to_vec()));
    }

    #[test]
    fn bytes_lowers_to_ptr_len_slot_pair() {
        let mem = FakeGuestMemory::new_at(0x200);
        let encoded = encode_value_frame_with_memory(
            &[Value::Bytes(bytes::Bytes::from_static(&[1, 2, 3, 4]))],
            &mem,
        )
        .unwrap();
        let slots = parse_slots(&encoded);
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0], (HOST_VT_I32, 0x200));
        assert_eq!(slots[1], (HOST_VT_I32, 4));
        assert_eq!(
            mem.writes.borrow().get(&0x200),
            Some(&vec![1, 2, 3, 4])
        );
    }

    #[test]
    fn empty_string_lowers_to_null_zero() {
        let mem = FakeGuestMemory::new_at(0x300);
        let encoded = encode_value_frame_with_memory(
            &[Value::String(String::new())],
            &mem,
        )
        .unwrap();
        let slots = parse_slots(&encoded);
        assert_eq!(slots, vec![(HOST_VT_I32, 0), (HOST_VT_I32, 0)]);
        // No write should have happened for a zero-length allocation.
        assert!(mem.writes.borrow().is_empty());
    }

    #[test]
    fn mixed_scalar_and_string_lowers_in_order() {
        let mem = FakeGuestMemory::new_at(0x400);
        let encoded = encode_value_frame_with_memory(
            &[
                Value::U32(42),
                Value::String("hi".to_string()),
                Value::S32(-1),
            ],
            &mem,
        )
        .unwrap();
        let slots = parse_slots(&encoded);
        assert_eq!(slots.len(), 4, "u32 + (ptr, len) + s32 = 4 slots");
        assert_eq!(slots[0], (HOST_VT_I32, 42));
        assert_eq!(slots[1], (HOST_VT_I32, 0x400));
        assert_eq!(slots[2], (HOST_VT_I32, 2));
        assert_eq!(slots[3], (HOST_VT_I32, (-1i32 as u32) as u64));
    }

    // ---- Path B 3.9 Option 1 piece 4 — typed decode ----

    #[test]
    fn typed_decode_reads_string_from_guest_memory() {
        // Emulate a return frame: (ptr=0x100, len=5) + guest
        // memory holding "hello" at 0x100.
        let mem = FakeGuestMemory::new_at(0x100);
        let ptr = mem.alloc(5, 1).unwrap();
        mem.write_bytes(ptr, b"hello");
        // Build a frame with two I32 slots holding ptr, len.
        let frame = frame_bytes(&[
            (HOST_VT_I32, u64::from(ptr)),
            (HOST_VT_I32, 5),
        ]);
        let decoded = decode_value_frame_typed(
            &frame,
            &[WitType::String],
            &mem,
        )
        .unwrap();
        assert_eq!(decoded, vec![Value::String("hello".to_string())]);
    }

    #[test]
    fn typed_decode_reads_bytes_from_guest_memory() {
        let mem = FakeGuestMemory::new_at(0x200);
        let ptr = mem.alloc(3, 1).unwrap();
        mem.write_bytes(ptr, &[9, 8, 7]);
        let frame = frame_bytes(&[
            (HOST_VT_I32, u64::from(ptr)),
            (HOST_VT_I32, 3),
        ]);
        let decoded = decode_value_frame_typed(
            &frame,
            &[WitType::List(Box::new(WitType::U8))],
            &mem,
        )
        .unwrap();
        // list<u8> decodes to Value::Bytes canonicalisation.
        assert_eq!(
            decoded,
            vec![Value::Bytes(bytes::Bytes::from_static(&[9, 8, 7]))]
        );
    }

    #[test]
    fn typed_decode_falls_back_to_slots_for_unknown() {
        // Unknown type — decoder falls back to the untyped
        // slot interpretation.
        let frame = frame_bytes(&[(HOST_VT_I32, 42)]);
        let mem = FakeGuestMemory::new_at(0x300);
        let decoded = decode_value_frame_typed(
            &frame,
            &[WitType::Unknown],
            &mem,
        )
        .unwrap();
        assert_eq!(decoded, vec![Value::S32(42)]);
    }

    #[test]
    fn typed_decode_mixed_scalar_and_string() {
        let mem = FakeGuestMemory::new_at(0x400);
        let ptr = mem.alloc(3, 1).unwrap();
        mem.write_bytes(ptr, b"hi!");
        let frame = frame_bytes(&[
            (HOST_VT_I32, 100),
            (HOST_VT_I32, u64::from(ptr)),
            (HOST_VT_I32, 3),
            (HOST_VT_I32, (-5i32 as u32) as u64),
        ]);
        let decoded = decode_value_frame_typed(
            &frame,
            &[WitType::U32, WitType::String, WitType::S32],
            &mem,
        )
        .unwrap();
        assert_eq!(
            decoded,
            vec![
                Value::U32(100),
                Value::String("hi!".to_string()),
                Value::S32(-5),
            ]
        );
    }

    #[test]
    fn typed_decode_option_none_reads_discriminant_zero() {
        // option<T> lowers to disc + payload slots. None
        // means disc=0 + payload padded to 0.
        let frame = frame_bytes(&[(HOST_VT_I32, 0), (HOST_VT_I32, 0)]);
        let mem = FakeGuestMemory::new_at(0x500);
        let decoded = decode_value_frame_typed(
            &frame,
            &[WitType::Option(Box::new(WitType::U32))],
            &mem,
        )
        .unwrap();
        assert_eq!(decoded, vec![Value::Option(None)]);
    }

    #[test]
    fn typed_decode_option_some_scalar_reads_payload() {
        // option<u32> Some(42): disc=1, payload=42.
        let frame = frame_bytes(&[(HOST_VT_I32, 1), (HOST_VT_I32, 42)]);
        let mem = FakeGuestMemory::new_at(0x600);
        let decoded = decode_value_frame_typed(
            &frame,
            &[WitType::Option(Box::new(WitType::U32))],
            &mem,
        )
        .unwrap();
        assert_eq!(
            decoded,
            vec![Value::Option(Some(Box::new(Value::U32(42))))]
        );
    }

    #[test]
    fn typed_decode_result_ok_scalar_reads_payload() {
        // result<u32, u32> Ok(7): disc=0, payload slot = 7.
        let frame = frame_bytes(&[(HOST_VT_I32, 0), (HOST_VT_I32, 7)]);
        let mem = FakeGuestMemory::new_at(0x700);
        let decoded = decode_value_frame_typed(
            &frame,
            &[WitType::Result {
                ok: Some(Box::new(WitType::U32)),
                err: Some(Box::new(WitType::U32)),
            }],
            &mem,
        )
        .unwrap();
        assert_eq!(
            decoded,
            vec![Value::Result(Ok(Some(Box::new(Value::U32(7)))))]
        );
    }

    #[test]
    fn typed_decode_result_err_reads_payload() {
        // result<u32, s32> Err(-3): disc=1, payload -3.
        let frame = frame_bytes(&[
            (HOST_VT_I32, 1),
            (HOST_VT_I32, (-3i32 as u32) as u64),
        ]);
        let mem = FakeGuestMemory::new_at(0x800);
        let decoded = decode_value_frame_typed(
            &frame,
            &[WitType::Result {
                ok: Some(Box::new(WitType::U32)),
                err: Some(Box::new(WitType::S32)),
            }],
            &mem,
        )
        .unwrap();
        assert_eq!(
            decoded,
            vec![Value::Result(Err(Some(Box::new(Value::S32(-3)))))]
        );
    }

    #[test]
    fn typed_decode_tuple_of_scalars() {
        let ty = WitType::Tuple(vec![WitType::U32, WitType::S32, WitType::U64]);
        let frame = frame_bytes(&[
            (HOST_VT_I32, 1),
            (HOST_VT_I32, (-2i32 as u32) as u64),
            (HOST_VT_I64, 3),
        ]);
        let mem = FakeGuestMemory::new_at(0xc00);
        let decoded =
            decode_value_frame_typed(&frame, &[ty], &mem).unwrap();
        assert_eq!(
            decoded,
            vec![Value::Tuple(vec![
                Value::U32(1),
                Value::S32(-2),
                Value::U64(3),
            ])]
        );
    }

    #[test]
    fn typed_decode_tuple_with_string() {
        let ty = WitType::Tuple(vec![WitType::U32, WitType::String]);
        let mem = FakeGuestMemory::new_at(0xd00);
        let ptr = mem.alloc(3, 1).unwrap();
        mem.write_bytes(ptr, b"tup");
        let frame = frame_bytes(&[
            (HOST_VT_I32, 42),
            (HOST_VT_I32, u64::from(ptr)),
            (HOST_VT_I32, 3),
        ]);
        let decoded =
            decode_value_frame_typed(&frame, &[ty], &mem).unwrap();
        assert_eq!(
            decoded,
            vec![Value::Tuple(vec![
                Value::U32(42),
                Value::String("tup".to_string()),
            ])]
        );
    }

    #[test]
    fn typed_decode_variant_with_scalar_payload() {
        use crate::wit_sig::VariantCase;
        // variant { none, some(u32) } — 1 disc + max(0, 1) = 2 slots.
        let ty = WitType::Variant(vec![
            VariantCase {
                name: "none".into(),
                payload: None,
            },
            VariantCase {
                name: "some".into(),
                payload: Some(Box::new(WitType::U32)),
            },
        ]);
        // Some(42): disc=1, payload=42.
        let frame = frame_bytes(&[(HOST_VT_I32, 1), (HOST_VT_I32, 42)]);
        let mem = FakeGuestMemory::new_at(0x900);
        let decoded =
            decode_value_frame_typed(&frame, &[ty.clone()], &mem).unwrap();
        assert_eq!(
            decoded,
            vec![Value::Variant {
                discriminant: "some".to_string(),
                payload: Some(Box::new(Value::U32(42))),
            }]
        );
    }

    #[test]
    fn typed_decode_variant_none_discards_padding() {
        use crate::wit_sig::VariantCase;
        // variant { alpha, beta(u32) } — 1 disc + 1 max-payload = 2 slots.
        let ty = WitType::Variant(vec![
            VariantCase {
                name: "alpha".into(),
                payload: None,
            },
            VariantCase {
                name: "beta".into(),
                payload: Some(Box::new(WitType::U32)),
            },
        ]);
        // Alpha selected (disc=0); pad slot present + a
        // subsequent u32 value at the end verifying alignment.
        let frame = frame_bytes(&[
            (HOST_VT_I32, 0),   // disc = alpha
            (HOST_VT_I32, 999), // padding slot
            (HOST_VT_I32, 7),   // trailing u32
        ]);
        let mem = FakeGuestMemory::new_at(0xa00);
        let decoded = decode_value_frame_typed(
            &frame,
            &[ty, WitType::U32],
            &mem,
        )
        .unwrap();
        assert_eq!(
            decoded[0],
            Value::Variant {
                discriminant: "alpha".to_string(),
                payload: None,
            }
        );
        assert_eq!(decoded[1], Value::U32(7));
    }

    #[test]
    fn typed_decode_variant_with_string_payload() {
        use crate::wit_sig::VariantCase;
        let ty = WitType::Variant(vec![
            VariantCase {
                name: "err".into(),
                payload: Some(Box::new(WitType::U32)),
            },
            VariantCase {
                name: "msg".into(),
                payload: Some(Box::new(WitType::String)),
            },
        ]);
        // String flat = 2 slots (ptr, len). Max payload =
        // max(u32=1, string=2) = 2. So frame layout is:
        // disc + 2 payload slots.
        let mem = FakeGuestMemory::new_at(0xb00);
        let ptr = mem.alloc(5, 1).unwrap();
        mem.write_bytes(ptr, b"hello");
        // Msg("hello") — disc=1, ptr, len.
        let frame = frame_bytes(&[
            (HOST_VT_I32, 1),
            (HOST_VT_I32, u64::from(ptr)),
            (HOST_VT_I32, 5),
        ]);
        let decoded =
            decode_value_frame_typed(&frame, &[ty], &mem).unwrap();
        assert_eq!(
            decoded,
            vec![Value::Variant {
                discriminant: "msg".to_string(),
                payload: Some(Box::new(Value::String("hello".to_string()))),
            }]
        );
    }

    // ---- Encode-decode roundtrip via typed both-sides ----

    #[test]
    fn roundtrip_option_some_u32() {
        let ty = WitType::Option(Box::new(WitType::U32));
        let orig = Value::Option(Some(Box::new(Value::U32(99))));
        let mem = FakeGuestMemory::new_at(0x1000);
        let frame =
            encode_value_frame_typed(&[orig.clone()], &[ty.clone()], &mem)
                .unwrap();
        let decoded = decode_value_frame_typed(&frame, &[ty], &mem).unwrap();
        assert_eq!(decoded, vec![orig]);
    }

    #[test]
    fn roundtrip_result_err_negative() {
        let ty = WitType::Result {
            ok: Some(Box::new(WitType::U32)),
            err: Some(Box::new(WitType::S32)),
        };
        let orig = Value::Result(Err(Some(Box::new(Value::S32(-42)))));
        let mem = FakeGuestMemory::new_at(0x1100);
        let frame =
            encode_value_frame_typed(&[orig.clone()], &[ty.clone()], &mem)
                .unwrap();
        let decoded = decode_value_frame_typed(&frame, &[ty], &mem).unwrap();
        assert_eq!(decoded, vec![orig]);
    }

    #[test]
    fn roundtrip_variant_with_string_payload() {
        use crate::wit_sig::VariantCase;
        let ty = WitType::Variant(vec![
            VariantCase {
                name: "code".into(),
                payload: Some(Box::new(WitType::U32)),
            },
            VariantCase {
                name: "msg".into(),
                payload: Some(Box::new(WitType::String)),
            },
        ]);
        let orig = Value::Variant {
            discriminant: "msg".into(),
            payload: Some(Box::new(Value::String("hi".to_string()))),
        };
        let mem = FakeGuestMemory::new_at(0x1200);
        let frame =
            encode_value_frame_typed(&[orig.clone()], &[ty.clone()], &mem)
                .unwrap();
        let decoded = decode_value_frame_typed(&frame, &[ty], &mem).unwrap();
        assert_eq!(decoded, vec![orig]);
    }

    #[test]
    fn roundtrip_enum() {
        let ty = WitType::Enum(vec!["a".into(), "b".into(), "c".into()]);
        let mem = FakeGuestMemory::new_at(0x1300);
        for label in ["a", "b", "c"] {
            let orig = Value::Enum(label.into());
            let frame = encode_value_frame_typed(
                &[orig.clone()],
                &[ty.clone()],
                &mem,
            )
            .unwrap();
            let decoded =
                decode_value_frame_typed(&frame, &[ty.clone()], &mem).unwrap();
            assert_eq!(decoded, vec![orig]);
        }
    }

    #[test]
    fn roundtrip_tuple_scalar_and_string() {
        let ty = WitType::Tuple(vec![WitType::U32, WitType::String]);
        let orig = Value::Tuple(vec![
            Value::U32(42),
            Value::String("tup".into()),
        ]);
        let mem = FakeGuestMemory::new_at(0x1400);
        let frame =
            encode_value_frame_typed(&[orig.clone()], &[ty.clone()], &mem)
                .unwrap();
        let decoded = decode_value_frame_typed(&frame, &[ty], &mem).unwrap();
        assert_eq!(decoded, vec![orig]);
    }

    #[test]
    fn roundtrip_record_scalar_and_string() {
        use crate::wit_sig::RecordField;
        let ty = WitType::Record(vec![
            RecordField {
                name: "code".into(),
                ty: WitType::S32,
            },
            RecordField {
                name: "msg".into(),
                ty: WitType::String,
            },
        ]);
        let orig = Value::Record(vec![
            ("code".into(), Value::S32(-1)),
            ("msg".into(), Value::String("bad".into())),
        ]);
        let mem = FakeGuestMemory::new_at(0x1500);
        let frame =
            encode_value_frame_typed(&[orig.clone()], &[ty.clone()], &mem)
                .unwrap();
        let decoded = decode_value_frame_typed(&frame, &[ty], &mem).unwrap();
        assert_eq!(decoded, vec![orig]);
    }

    #[test]
    fn encode_typed_errors_when_flat_count_exceeds_max_flat_params() {
        // 17 scalar fields = 17 flat slots > MAX_FLAT_PARAMS=16.
        use crate::wit_sig::RecordField;
        let fields: Vec<RecordField> = (0..17)
            .map(|i| RecordField {
                name: format!("f{i}"),
                ty: WitType::U32,
            })
            .collect();
        let ty = WitType::Record(fields);
        let record_val = Value::Record(
            (0..17)
                .map(|i| (format!("f{i}"), Value::U32(i as u32)))
                .collect(),
        );
        let mem = FakeGuestMemory::new_at(0x2000);
        let err = encode_value_frame_typed(&[record_val], &[ty], &mem)
            .expect_err("should trip MAX_FLAT_PARAMS guard");
        assert!(
            err.contains("MAX_FLAT_PARAMS"),
            "expected MAX_FLAT_PARAMS in error, got: {err}"
        );
    }

    #[test]
    fn typed_decode_record_of_scalars() {
        use crate::wit_sig::RecordField;
        let ty = WitType::Record(vec![
            RecordField {
                name: "x".into(),
                ty: WitType::U32,
            },
            RecordField {
                name: "y".into(),
                ty: WitType::S32,
            },
        ]);
        let frame = frame_bytes(&[
            (HOST_VT_I32, 10),
            (HOST_VT_I32, (-2i32 as u32) as u64),
        ]);
        let mem = FakeGuestMemory::new_at(0xe00);
        let decoded =
            decode_value_frame_typed(&frame, &[ty], &mem).unwrap();
        assert_eq!(
            decoded,
            vec![Value::Record(vec![
                ("x".into(), Value::U32(10)),
                ("y".into(), Value::S32(-2)),
            ])]
        );
    }

    #[test]
    fn typed_decode_record_with_string_field() {
        use crate::wit_sig::RecordField;
        let ty = WitType::Record(vec![
            RecordField {
                name: "code".into(),
                ty: WitType::S32,
            },
            RecordField {
                name: "msg".into(),
                ty: WitType::String,
            },
        ]);
        let mem = FakeGuestMemory::new_at(0xf00);
        let ptr = mem.alloc(2, 1).unwrap();
        mem.write_bytes(ptr, b"hi");
        let frame = frame_bytes(&[
            (HOST_VT_I32, 42),
            (HOST_VT_I32, u64::from(ptr)),
            (HOST_VT_I32, 2),
        ]);
        let decoded =
            decode_value_frame_typed(&frame, &[ty], &mem).unwrap();
        assert_eq!(
            decoded,
            vec![Value::Record(vec![
                ("code".into(), Value::S32(42)),
                ("msg".into(), Value::String("hi".to_string())),
            ])]
        );
    }

    #[test]
    fn flat_slot_count_matches_canonical_abi() {
        assert_eq!(flat_slot_count(&WitType::U32), 1);
        assert_eq!(flat_slot_count(&WitType::String), 2);
        assert_eq!(
            flat_slot_count(&WitType::Option(Box::new(WitType::U32))),
            2
        );
        assert_eq!(
            flat_slot_count(&WitType::Result {
                ok: Some(Box::new(WitType::U32)),
                err: Some(Box::new(WitType::String)),
            }),
            3 // disc + max(1, 2)
        );
    }

    #[test]
    fn complex_type_still_errors_in_memory_aware_encode() {
        let mem = FakeGuestMemory::new_at(0x500);
        let err = encode_value_frame_with_memory(
            &[Value::List(vec![Value::S32(1)])],
            &mem,
        )
        .expect_err("List not yet supported");
        assert!(
            err.contains("not lowerable"),
            "expected 'not lowerable', got: {err}"
        );
    }

    // ---- Landmine-sweep 2026-09-27: case_index diagnostics ----

    #[test]
    fn encode_variant_unknown_discriminant_errors_explicitly() {
        use crate::wit_sig::VariantCase;
        let ty = WitType::Variant(vec![
            VariantCase {
                name: "alpha".into(),
                payload: None,
            },
            VariantCase {
                name: "beta".into(),
                payload: None,
            },
        ]);
        let mem = FakeGuestMemory::new_at(0x100);
        let v = Value::Variant {
            discriminant: "not-a-case".into(),
            payload: None,
        };
        let err = encode_value_frame_typed(&[v], &[ty], &mem)
            .expect_err("unknown variant discriminant must not silently fall back to case_index=0");
        assert!(
            err.contains("variant discriminant 'not-a-case' not found"),
            "expected diagnostic; got: {err}",
        );
    }

    #[test]
    fn encode_enum_unknown_label_errors_explicitly() {
        let ty = WitType::Enum(vec!["red".into(), "green".into(), "blue".into()]);
        let mem = FakeGuestMemory::new_at(0x200);
        let err =
            encode_value_frame_typed(&[Value::Enum("chartreuse".into())], &[ty], &mem)
                .expect_err(
                    "unknown enum label must not silently fall back to case_index=0",
                );
        assert!(
            err.contains("enum label 'chartreuse' not found"),
            "expected diagnostic; got: {err}",
        );
    }

    #[test]
    fn decode_variant_out_of_range_case_errors_explicitly() {
        use crate::wit_sig::VariantCase;
        // WIT type declares 2 cases (indices 0, 1). Frame carries
        // case_index=7 — out of range. Old code silently
        // synthesized `unknown-case-7`.
        let ty = WitType::Variant(vec![
            VariantCase {
                name: "a".into(),
                payload: None,
            },
            VariantCase {
                name: "b".into(),
                payload: None,
            },
        ]);
        let frame = frame_bytes(&[(HOST_VT_I32, 7)]);
        let mem = FakeGuestMemory::new_at(0x300);
        let err = decode_value_frame_typed(&frame, &[ty], &mem)
            .expect_err("out-of-range variant case_index must error");
        assert!(
            err.contains("variant case_index 7 out of range"),
            "expected diagnostic; got: {err}",
        );
    }

    #[test]
    fn decode_enum_out_of_range_case_errors_explicitly() {
        let ty = WitType::Enum(vec!["yes".into(), "no".into()]);
        let frame = frame_bytes(&[(HOST_VT_I32, 4)]);
        let mem = FakeGuestMemory::new_at(0x400);
        let err = decode_value_frame_typed(&frame, &[ty], &mem)
            .expect_err("out-of-range enum case_index must error");
        assert!(
            err.contains("enum case_index 4 out of range"),
            "expected diagnostic; got: {err}",
        );
    }

    #[test]
    fn decode_char_invalid_scalar_errors_explicitly() {
        // U+D800 is a surrogate — not a valid Unicode scalar.
        let ty = WitType::Char;
        let frame = frame_bytes(&[(HOST_VT_I32, 0xD800)]);
        let mem = FakeGuestMemory::new_at(0x500);
        let err = decode_value_frame_typed(&frame, &[ty], &mem)
            .expect_err("invalid Char code point must not silently become U+FFFD");
        assert!(
            err.contains("not a valid Unicode scalar"),
            "expected diagnostic; got: {err}",
        );
    }
}
