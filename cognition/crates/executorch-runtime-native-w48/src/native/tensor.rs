//! WIT ↔ ExecuTorch tensor conversion.
//!
//! - `f16_bits_from_wit` / `f16_bits_to_wit` — pure bit-cast between
//!   WIT `list<u16>` IEEE-754 binary16 payloads and `half::f16`.
//! - `TypedTensorPtr` — small enum erasing `TensorPtr<'static, View<T>>`
//!   over the 6-arm scalar-type contract so a `Vec` can hold
//!   heterogeneous inputs.
//! - `wit_to_tensor_ptr` / `tensor_ptr_to_evalue` — build an EValue that
//!   borrows from a caller-kept `TypedTensorPtr`.
//! - `evalue_to_wit` — snapshot an output EValue back into WIT bytes.

use executorch::evalue::EValue;
use executorch::ndarray;
use executorch::tensor::{ScalarType, TensorPtr, View};
use half::f16;

use super::runtime;

/// Reinterpret a `Vec<u16>` of IEEE-754 binary16 bit patterns as
/// `Vec<half::f16>`. Pure bit-cast (via `f16::from_bits`) — no
/// numeric conversion, no rounding.
///
/// Pulled out of [`wit_to_tensor_ptr`] into its own helper so it
/// can be exercised by unit tests without linking against the
/// ExecuTorch C++ runtime (which `TensorPtr::from_array` needs).
pub fn f16_bits_from_wit(bits: Vec<u16>) -> Vec<f16> {
    bits.into_iter().map(f16::from_bits).collect()
}

/// Reinterpret a slice of `half::f16` values as `Vec<u16>` of
/// IEEE-754 binary16 bit patterns. Pure bit-cast (via
/// `f16::to_bits`) — no numeric conversion, no rounding.
///
/// Pulled out of [`evalue_to_wit`] into its own helper so it can
/// be exercised by unit tests without linking against the
/// ExecuTorch C++ runtime.
pub fn f16_bits_to_wit(vals: &[f16]) -> Vec<u16> {
    vals.iter().map(|x| x.to_bits()).collect()
}

/// Plain-Rust alias of [`TypedTensorPtr`] exposed for the
/// Rust-native `ExecutorchSession::run` path.  Same variants
/// as the WIT-side ptr; the naming split is documentation
/// only.
pub(crate) type TypedTensorPtrPlain = TypedTensorPtr;

/// Convert a [`crate::native::RunTensor`] to a
/// [`TypedTensorPtrPlain`].  Same construction as
/// `wit_to_tensor_ptr` but reads from the plain-Rust struct.
pub(crate) fn plain_to_tensor_ptr(
    tensor: &crate::native::RunTensor,
) -> Result<TypedTensorPtrPlain, String> {
    let shape_usize: Vec<usize> = tensor.shape.iter().map(|&d| d as usize).collect();
    let shape_dim = ndarray::IxDyn(&shape_usize);
    use crate::native::RunElementType as R;
    match tensor.element_type {
        R::F32 => {
            let vec: Vec<f32> = bytemuck_cast_f32(&tensor.data)?;
            build_ptr!(vec, shape_dim, Float32)
        }
        R::F16 => {
            // Read u16 IEEE-754 binary16 bit patterns then bit-cast.
            let u16_vec: Vec<u16> = bytemuck_cast_u16(&tensor.data)?;
            let f16_vec = f16_bits_from_wit(u16_vec);
            build_ptr!(f16_vec, shape_dim, Float16)
        }
        R::I32 => {
            let vec: Vec<i32> = bytemuck_cast_i32(&tensor.data)?;
            build_ptr!(vec, shape_dim, Int32)
        }
        R::I64 => {
            let vec: Vec<i64> = bytemuck_cast_i64(&tensor.data)?;
            build_ptr!(vec, shape_dim, Int64)
        }
        R::U8 => build_ptr!(tensor.data.clone(), shape_dim, Uint8),
        R::I8 => {
            // i8 vs u8: reinterpret bytes without a copy is
            // fine because both are 1-byte + trivially
            // convertible.  We do go through a Vec<i8> for the
            // TypedTensorPtr contract.
            let vec: Vec<i8> = tensor.data.iter().map(|b| *b as i8).collect();
            build_ptr!(vec, shape_dim, Int8)
        }
    }
}

macro_rules! build_ptr {
    ($vec:expr, $shape_dim:expr, $variant:ident) => {{
        let arr = ndarray::Array::from_shape_vec($shape_dim.clone(), $vec)
            .map_err(|e| format!("plain input: shape/data mismatch: {e}"))?;
        let ptr = TensorPtr::from_array(arr).map_err(|e| {
            format!("plain input: TensorPtr::from_array failed: {e:?}")
        })?;
        Ok(TypedTensorPtr::$variant(ptr))
    }};
}
pub(crate) use build_ptr;

fn bytemuck_cast_f32(bytes: &[u8]) -> Result<Vec<f32>, String> {
    if bytes.len() % 4 != 0 {
        return Err(format!("f32 input bytes {} not divisible by 4", bytes.len()));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

fn bytemuck_cast_u16(bytes: &[u8]) -> Result<Vec<u16>, String> {
    if bytes.len() % 2 != 0 {
        return Err(format!("f16 input bytes {} not divisible by 2", bytes.len()));
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect())
}

fn bytemuck_cast_i32(bytes: &[u8]) -> Result<Vec<i32>, String> {
    if bytes.len() % 4 != 0 {
        return Err(format!("i32 input bytes {} not divisible by 4", bytes.len()));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

fn bytemuck_cast_i64(bytes: &[u8]) -> Result<Vec<i64>, String> {
    if bytes.len() % 8 != 0 {
        return Err(format!("i64 input bytes {} not divisible by 8", bytes.len()));
    }
    Ok(bytes
        .chunks_exact(8)
        .map(|c| i64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]))
        .collect())
}

/// Build an [`EValue`] borrowing from a
/// [`TypedTensorPtrPlain`].  Rust-native counterpart of
/// [`tensor_ptr_to_evalue`].
pub(crate) fn plain_tensor_ptr_to_evalue<'a>(t: &'a TypedTensorPtrPlain) -> EValue<'a> {
    tensor_ptr_to_evalue(t)
}

/// Convert an output EValue back to a plain-Rust
/// [`crate::native::RunTensor`].  Same pipeline as
/// `evalue_to_wit`; the output bytes are copied out to a
/// caller-owned Vec so subsequent `Module::execute` calls
/// can invalidate the ExecuTorch-side storage safely.
pub(crate) fn evalue_to_plain(
    idx: usize,
    ev: &EValue<'_>,
) -> Result<crate::native::RunTensor, String> {
    use crate::native::{RunElementType as R, RunTensor};
    // Delegate to the WIT-side conversion then translate the
    // result to the plain-Rust shape.
    let wit = evalue_to_wit(idx, ev).map_err(|e| format!("{e:?}"))?;
    // WIT shape is `list<u32>`; RunTensor uses `Vec<u64>` for
    // parity with cognition_runtime::TensorShape.  Widen.
    let shape: Vec<u64> = wit.shape.iter().map(|d| *d as u64).collect();
    let (element_type, data) = match wit.data {
        runtime::TensorData::Float32(v) => {
            let mut bytes = Vec::with_capacity(v.len() * 4);
            for x in &v {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
            (R::F32, bytes)
        }
        runtime::TensorData::Float16(v) => {
            let mut bytes = Vec::with_capacity(v.len() * 2);
            for x in &v {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
            (R::F16, bytes)
        }
        runtime::TensorData::Int32(v) => {
            let mut bytes = Vec::with_capacity(v.len() * 4);
            for x in &v {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
            (R::I32, bytes)
        }
        runtime::TensorData::Int64(v) => {
            let mut bytes = Vec::with_capacity(v.len() * 8);
            for x in &v {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
            (R::I64, bytes)
        }
        runtime::TensorData::Uint8(v) => (R::U8, v),
        runtime::TensorData::Int8(v) => (R::I8, v.iter().map(|x| *x as u8).collect()),
    };
    Ok(RunTensor { element_type, shape, data })
}

/// One typed [`TensorPtr`], erased to a small enum so a Vec can
/// hold heterogeneous typed inputs. Needed because `TensorPtr<'a, D>`
/// is generic and can't live in a Vec directly.
pub(super) enum TypedTensorPtr {
    Float32(TensorPtr<'static, View<f32>>),
    Float16(TensorPtr<'static, View<f16>>),
    Int32(TensorPtr<'static, View<i32>>),
    Int64(TensorPtr<'static, View<i64>>),
    Uint8(TensorPtr<'static, View<u8>>),
    Int8(TensorPtr<'static, View<i8>>),
}

/// Convert a WIT `runtime::Tensor` to a [`TypedTensorPtr`]. The
/// caller keeps the returned ptr alive for the duration of the
/// `EValue` it will be borrowed into.
pub(super) fn wit_to_tensor_ptr(
    idx: usize,
    tensor: runtime::Tensor,
) -> Result<TypedTensorPtr, runtime::RuntimeError> {
    let shape_usize: Vec<usize> = tensor.shape.iter().map(|&d| d as usize).collect();
    let shape_dim = ndarray::IxDyn(&shape_usize);

    macro_rules! build {
        ($vec:expr, $variant:ident) => {{
            let arr = ndarray::Array::from_shape_vec(shape_dim.clone(), $vec).map_err(|e| {
                runtime::RuntimeError::InvalidInput(format!(
                    "input #{idx} ({}): shape/data mismatch: {e}",
                    stringify!($variant)
                ))
            })?;
            let ptr = TensorPtr::from_array(arr).map_err(|e| {
                runtime::RuntimeError::InvalidInput(format!(
                    "input #{idx} ({}): TensorPtr::from_array failed: {e:?}",
                    stringify!($variant)
                ))
            })?;
            TypedTensorPtr::$variant(ptr)
        }};
    }

    Ok(match tensor.data {
        runtime::TensorData::Float32(v) => build!(v, Float32),
        // WIT delivers f16 as `list<u16>` — each u16 is the IEEE-754
        // binary16 bit pattern. Reinterpret each element as
        // `half::f16` (which is `#[repr(transparent)]` over `u16`)
        // via `f16::from_bits`. This is a bit-cast, not a numeric
        // conversion — no rounding, no precision loss, just relabeling
        // the bytes so `TensorPtr::from_array` sees a `f16`-typed
        // ndarray whose scalar type maps to `ScalarType::Half`.
        runtime::TensorData::Float16(v) => {
            let f16_vec: Vec<f16> = f16_bits_from_wit(v);
            build!(f16_vec, Float16)
        }
        runtime::TensorData::Int32(v) => build!(v, Int32),
        runtime::TensorData::Int64(v) => build!(v, Int64),
        runtime::TensorData::Uint8(v) => build!(v, Uint8),
        runtime::TensorData::Int8(v) => build!(v, Int8),
    })
}

/// Build an [`EValue`] borrowing from a [`TypedTensorPtr`]. The
/// EValue's lifetime is tied to the ptr, so both must stay in the
/// same scope during `Module::execute`.
pub(super) fn tensor_ptr_to_evalue<'a>(t: &'a TypedTensorPtr) -> EValue<'a> {
    match t {
        TypedTensorPtr::Float32(p) => EValue::new(p),
        TypedTensorPtr::Float16(p) => EValue::new(p),
        TypedTensorPtr::Int32(p) => EValue::new(p),
        TypedTensorPtr::Int64(p) => EValue::new(p),
        TypedTensorPtr::Uint8(p) => EValue::new(p),
        TypedTensorPtr::Int8(p) => EValue::new(p),
    }
}

/// Convert an `EValue` output back to a WIT `runtime::Tensor`.
/// Reads the scalar type off the tensor and dispatches into the
/// appropriate `runtime::TensorData` arm. Uses `as_data_ptr` +
/// `numel` to snapshot the tensor's data as a `Vec<T>` before the
/// underlying storage is invalidated (ExecuTorch owns the output
/// storage; we copy it out to match the WIT bytes-owned contract).
pub(super) fn evalue_to_wit(
    idx: usize,
    ev: &EValue<'_>,
) -> Result<runtime::Tensor, runtime::RuntimeError> {
    let tensor_any = ev.as_tensor();
    // `sizes()` returns `&[i32]` (SizesType = i32); WIT wants u32.
    let shape: Vec<u32> = tensor_any
        .sizes()
        .iter()
        .map(|&d| d as u32)
        .collect();
    let stype = tensor_any.scalar_type();
    let numel = tensor_any.numel();

    macro_rules! extract {
        ($ty:ty, $arm:ident) => {{
            let typed = tensor_any.into_typed::<$ty>();
            let ptr: *const $ty = typed.as_data_ptr();
            // SAFETY: `numel` elements of `$ty` live at `ptr` for
            // the borrow of `ev`. We copy into an owned Vec before
            // returning, so no reference outlives the EValue.
            let slice: &[$ty] = unsafe { std::slice::from_raw_parts(ptr, numel) };
            runtime::TensorData::$arm(slice.to_vec())
        }};
    }

    let data = match stype {
        ScalarType::Float => extract!(f32, Float32),
        // Reverse of the `wit_to_tensor_ptr` cast: read `half::f16`
        // values from the output tensor, `to_bits()` each back to
        // its u16 IEEE-754 bit pattern, and package as
        // `TensorData::Float16(Vec<u16>)` — the shape the WIT
        // `float16(list<u16>)` arm demands.
        ScalarType::Half => {
            let typed = tensor_any.into_typed::<f16>();
            let ptr: *const f16 = typed.as_data_ptr();
            // SAFETY: `numel` elements of `f16` live at `ptr` for
            // the borrow of `ev`. We copy into an owned Vec before
            // returning, so no reference outlives the EValue.
            let slice: &[f16] = unsafe { std::slice::from_raw_parts(ptr, numel) };
            runtime::TensorData::Float16(f16_bits_to_wit(slice))
        }
        ScalarType::Int => extract!(i32, Int32),
        ScalarType::Long => extract!(i64, Int64),
        ScalarType::Byte => extract!(u8, Uint8),
        ScalarType::Char => extract!(i8, Int8),
        other => {
            return Err(runtime::RuntimeError::Unsupported(format!(
                "output #{idx}: scalar type {other:?} not in the 6-arm \
                 joint tensor-data contract (see WIT docstring on \
                 `tensor-data`)"
            )));
        }
    };

    Ok(runtime::Tensor { shape, data })
}

#[cfg(test)]
mod tests {
    use super::super::runtime;
    use super::{f16_bits_from_wit, f16_bits_to_wit};
    use half::f16;

    // ── float16 bit-cast helpers ────────────────────────────────────
    //
    // These exercise the pure Rust bit-cast that sits between the WIT
    // `float16(list<u16>)` variant and `half::f16` (== `executorch::
    // scalar::f16` with the `half` feature). No ExecuTorch link
    // required — matches the discipline of the surrounding tests.

    /// Reference IEEE-754 binary16 bit patterns. From the wiki and
    /// the `half` crate's own tests. Locked here so a future half-crate
    /// bump can't silently change the meaning of the WIT boundary.
    const F16_ONE: u16 = 0x3C00; // 1.0
    const F16_NEG_TWO: u16 = 0xC000; // -2.0
    const F16_ZERO: u16 = 0x0000; // +0.0
    const F16_NEG_ZERO: u16 = 0x8000; // -0.0
    const F16_INF: u16 = 0x7C00; // +Inf
    const F16_NEG_INF: u16 = 0xFC00; // -Inf
    const F16_QNAN: u16 = 0x7E00; // a quiet NaN
    const F16_MIN_SUBNORMAL: u16 = 0x0001; // 5.96e-8, smallest positive subnormal

    #[test]
    fn f16_bits_from_wit_reads_reference_values() {
        // Cover normal / negative / zero / subnormal — no Inf/NaN
        // here because we assert numeric equality; those are covered
        // in the roundtrip test below.
        let bits = vec![F16_ONE, F16_NEG_TWO, F16_ZERO, F16_MIN_SUBNORMAL];
        let vals = f16_bits_from_wit(bits);
        assert_eq!(vals.len(), 4);
        assert_eq!(vals[0], f16::from_f32(1.0));
        assert_eq!(vals[1], f16::from_f32(-2.0));
        assert_eq!(vals[2], f16::from_f32(0.0));
        // Smallest positive subnormal: 2^-24 ≈ 5.96e-8.
        assert!(vals[3] > f16::from_f32(0.0));
        assert_eq!(vals[3].to_bits(), F16_MIN_SUBNORMAL);
    }

    #[test]
    fn f16_bits_to_wit_writes_reference_values() {
        let vals = [
            f16::from_f32(1.0),
            f16::from_f32(-2.0),
            f16::from_f32(0.0),
            f16::from_bits(F16_MIN_SUBNORMAL),
        ];
        let bits = f16_bits_to_wit(&vals);
        assert_eq!(bits, vec![F16_ONE, F16_NEG_TWO, F16_ZERO, F16_MIN_SUBNORMAL]);
    }

    #[test]
    fn f16_bits_roundtrip_preserves_all_wire_patterns() {
        // Roundtrip covers every "interesting" bit pattern including
        // negative zero, both infinities, and a NaN — `from_bits` /
        // `to_bits` must be exact inverses on ALL 2^16 patterns
        // (they're documented as such on `half::f16`), so this is
        // asserting a lossless bit-cast.
        let originals: Vec<u16> = vec![
            F16_ZERO,
            F16_NEG_ZERO,
            F16_ONE,
            F16_NEG_TWO,
            F16_INF,
            F16_NEG_INF,
            F16_QNAN,
            F16_MIN_SUBNORMAL,
            0xFFFF, // all-ones (a NaN in another encoding)
            0x0400, // smallest positive normal
        ];
        let vals = f16_bits_from_wit(originals.clone());
        let back = f16_bits_to_wit(&vals);
        assert_eq!(back, originals);
    }

    #[test]
    fn f16_bits_roundtrip_over_full_u16_space() {
        // The strong version of the above: every one of the 2^16
        // patterns must survive from_bits → to_bits unchanged. Cheap
        // (64 KB of u16s + one map pass); worth having so a wire-
        // corruption regression can't sneak through.
        for raw in 0u16..=u16::MAX {
            let v = f16::from_bits(raw);
            assert_eq!(v.to_bits(), raw, "roundtrip failed for 0x{raw:04X}");
        }
    }

    #[test]
    fn f16_bits_empty_vec_roundtrips() {
        // Guard the empty-input path — a scalar (0-D) tensor with
        // shape [] has 0 elements when we hit numel() during output
        // extraction. The helpers must handle Vec::new()/&[] cleanly
        // without dividing by zero, panicking, or allocating stale
        // capacity.
        let empty_bits: Vec<u16> = Vec::new();
        let vals = f16_bits_from_wit(empty_bits);
        assert!(vals.is_empty());
        let bits = f16_bits_to_wit(&vals);
        assert!(bits.is_empty());
    }

    #[test]
    fn float16_arm_is_present_on_tensor_data_wit_variant() {
        // Type-level smoke: the WIT `tensor-data` variant HAS a
        // `Float16(Vec<u16>)` arm. Prior to this crate wiring f16,
        // constructing the arm compiled but the runtime returned
        // `Unsupported` on it. Now that we accept it, keep a
        // compile-time check that the arm shape hasn't drifted (WIT
        // regeneration could change it to a different scalar type).
        let _ = runtime::TensorData::Float16(vec![F16_ONE, F16_ZERO]);
    }
}
