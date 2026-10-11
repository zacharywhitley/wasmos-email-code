//! `extern "C"` entry points the C++ delegate side calls into.
//!
//! Contract:
//! - `litert_wgsl_compile_op` — takes a null-terminated DSL
//!   source + a serialized argument list (length-prefixed
//!   name+kind entries) + precision + workgroup, returns a
//!   heap-allocated WGSL string (null-terminated).  The C++
//!   side takes ownership via `litert_wgsl_free_string`.
//! - `litert_wgsl_free_string` — releases a string allocated
//!   by this crate.  Called from the C++ side after the WGSL
//!   has been handed to `wgpuDeviceCreateShaderModule`.
//!
//! # Serialization of ArgumentDescriptor list
//!
//! The C++ side passes an array of triples
//! `(name_ptr, name_len, kind_enum, read_only_flag)`.  For
//! the initial slice, we accept only tensor args (kind 0);
//! scalar (1) and buffer (2) land as the C++ side grows to
//! pass them.  Full non-tensor support is available on the
//! Rust side today (see [`crate::compiled`]); the FFI shim is
//! the boundary we simplify.

use std::ffi::{c_char, c_uint, CString};
use std::os::raw::c_int;

use litert_wgsl_codegen::{
    ArgumentDescriptor, ArgumentKind, KernelInput, Precision, SubgroupStrategy,
    Workgroup,
};

/// C-ABI tensor descriptor mirroring
/// [`ArgumentDescriptor`] for the tensor-only surface.  Fields
/// are laid out for MSVC/GCC/Clang C-ABI compatibility.
#[repr(C)]
pub struct FfiTensorDesc {
    /// UTF-8 name, NOT null-terminated.
    pub name_ptr: *const c_char,
    /// Byte length of `name`.
    pub name_len: c_uint,
    /// Element type — `0` = f32, `1` = f16, `2` = f32_f16 (storage).
    pub element_ty: c_int,
    /// Non-zero = read-only, zero = read-write.
    pub read_only: c_int,
}

/// C-ABI compile-op status.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiCompileStatus {
    Ok = 0,
    InvalidInput = 1,
    LowerFailed = 2,
    Internal = 3,
}

/// Compile a single op's DSL to WGSL.  Blocks; single-
/// threaded.
///
/// # Safety
///
/// - `dsl_source` MUST be a valid null-terminated UTF-8 C
///   string.
/// - `tensor_args_ptr` MUST point to `tensor_args_len` valid
///   `FfiTensorDesc` records; each `name_ptr`/`name_len`
///   pair MUST reference valid UTF-8 bytes.
/// - `out_wgsl` MUST be a writable pointer; on `Ok` this
///   receives a `CString` pointer the caller owns via
///   [`litert_wgsl_free_string`].
///
/// The caller SHOULD check the returned [`FfiCompileStatus`]
/// before dereferencing `out_wgsl`.
#[no_mangle]
pub unsafe extern "C" fn litert_wgsl_compile_op(
    dsl_source: *const c_char,
    tensor_args_ptr: *const FfiTensorDesc,
    tensor_args_len: c_uint,
    precision: c_int,
    workgroup_x: c_uint,
    workgroup_y: c_uint,
    workgroup_z: c_uint,
    subgroup_strategy: c_int,
    out_wgsl: *mut *mut c_char,
) -> FfiCompileStatus {
    if dsl_source.is_null() || out_wgsl.is_null() {
        return FfiCompileStatus::InvalidInput;
    }
    *out_wgsl = std::ptr::null_mut();

    // Decode DSL.
    let dsl = match std::ffi::CStr::from_ptr(dsl_source).to_str() {
        Ok(s) => s,
        Err(_) => return FfiCompileStatus::InvalidInput,
    };

    // Decode tensor args.
    let args_slice: &[FfiTensorDesc] = if tensor_args_len == 0 {
        &[]
    } else if tensor_args_ptr.is_null() {
        return FfiCompileStatus::InvalidInput;
    } else {
        std::slice::from_raw_parts(tensor_args_ptr, tensor_args_len as usize)
    };
    let mut args: Vec<ArgumentDescriptor> = Vec::with_capacity(args_slice.len());
    for a in args_slice {
        let name = if a.name_len == 0 {
            String::new()
        } else if a.name_ptr.is_null() {
            return FfiCompileStatus::InvalidInput;
        } else {
            let bytes = std::slice::from_raw_parts(a.name_ptr as *const u8, a.name_len as usize);
            match std::str::from_utf8(bytes) {
                Ok(s) => s.to_owned(),
                Err(_) => return FfiCompileStatus::InvalidInput,
            }
        };
        let element_ty = match a.element_ty {
            0 => "f32".to_owned(),
            1 => "f16".to_owned(),
            2 => "f16".to_owned(), // F32_F16 mode stores as f16.
            _ => return FfiCompileStatus::InvalidInput,
        };
        args.push(ArgumentDescriptor {
            name,
            kind: ArgumentKind::Tensor { element_ty },
            read_only: a.read_only != 0,
        });
    }

    // Decode precision.
    let precision = match precision {
        0 => Precision::F32,
        1 => Precision::F16,
        2 => Precision::F32F16,
        _ => return FfiCompileStatus::InvalidInput,
    };

    // Decode subgroup strategy.
    let subgroup = match subgroup_strategy {
        0 => SubgroupStrategy::SharedMemFallback,
        1 => SubgroupStrategy::NativeSubgroups,
        _ => return FfiCompileStatus::InvalidInput,
    };

    let input = KernelInput {
        dsl_source: dsl,
        arguments: &args,
        precision,
        workgroup: Workgroup::new(workgroup_x, workgroup_y, workgroup_z),
        subgroup,
    };

    match litert_wgsl_codegen::compile_kernel(&input) {
        Ok(wgsl) => match CString::new(wgsl) {
            Ok(cs) => {
                *out_wgsl = cs.into_raw();
                FfiCompileStatus::Ok
            }
            Err(_) => FfiCompileStatus::Internal,
        },
        Err(_) => FfiCompileStatus::LowerFailed,
    }
}

/// Release a WGSL string previously returned via
/// [`litert_wgsl_compile_op`]'s `out_wgsl`.
///
/// # Safety
///
/// `ptr` MUST be a value that came from
/// [`litert_wgsl_compile_op`]'s `out_wgsl` pointee AND MUST NOT
/// have been freed already.  Passing a foreign pointer is UB.
#[no_mangle]
pub unsafe extern "C" fn litert_wgsl_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn compile_op_via_ffi_returns_wgsl() {
        let dsl = CString::new(concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  args.dst.Write(INIT_FLT4v4(0.0, 0.0, 0.0, 0.0), X, 0, 0);\n",
            "}\n",
        ))
        .unwrap();
        let dst_name = "dst";
        let arg = FfiTensorDesc {
            name_ptr: dst_name.as_ptr() as *const c_char,
            name_len: dst_name.len() as c_uint,
            element_ty: 0,
            read_only: 0,
        };
        let mut out: *mut c_char = std::ptr::null_mut();
        let status = unsafe {
            litert_wgsl_compile_op(
                dsl.as_ptr(),
                &arg,
                1,
                0,     // precision F32
                64, 1, 1,
                0,     // SharedMemFallback
                &mut out,
            )
        };
        assert_eq!(status, FfiCompileStatus::Ok);
        assert!(!out.is_null());
        let wgsl = unsafe { std::ffi::CStr::from_ptr(out).to_str().unwrap() };
        assert!(wgsl.contains("@compute @workgroup_size(64, 1, 1)"));
        assert!(wgsl.contains("textureStore(dst_tex,"));
        unsafe { litert_wgsl_free_string(out) };
    }

    #[test]
    fn compile_op_null_source_returns_invalid_input() {
        let mut out: *mut c_char = std::ptr::null_mut();
        let status = unsafe {
            litert_wgsl_compile_op(
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                1, 1, 1,
                0,
                &mut out,
            )
        };
        assert_eq!(status, FfiCompileStatus::InvalidInput);
        assert!(out.is_null());
    }

    #[test]
    fn compile_op_null_out_ptr_returns_invalid_input() {
        let dsl = CString::new("MAIN_FUNCTION($0) {}\n").unwrap();
        let status = unsafe {
            litert_wgsl_compile_op(
                dsl.as_ptr(),
                std::ptr::null(),
                0,
                0,
                1, 1, 1,
                0,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(status, FfiCompileStatus::InvalidInput);
    }

    #[test]
    fn compile_op_bad_precision_rejected() {
        let dsl = CString::new("MAIN_FUNCTION($0) {}\n").unwrap();
        let mut out: *mut c_char = std::ptr::null_mut();
        let status = unsafe {
            litert_wgsl_compile_op(
                dsl.as_ptr(),
                std::ptr::null(),
                0,
                99, // invalid precision
                1, 1, 1,
                0,
                &mut out,
            )
        };
        assert_eq!(status, FfiCompileStatus::InvalidInput);
    }

    #[test]
    fn compile_op_zero_args_ok_when_ptr_null() {
        // Zero-arg ops (rare — a source-less kernel that runs
        // for its side effects) should be accepted with a
        // null args_ptr.
        let dsl = CString::new("MAIN_FUNCTION($0) {}\n").unwrap();
        let mut out: *mut c_char = std::ptr::null_mut();
        let status = unsafe {
            litert_wgsl_compile_op(
                dsl.as_ptr(),
                std::ptr::null(),
                0,
                0,
                1, 1, 1,
                0,
                &mut out,
            )
        };
        assert_eq!(status, FfiCompileStatus::Ok);
        assert!(!out.is_null());
        unsafe { litert_wgsl_free_string(out) };
    }

    #[test]
    fn free_string_null_is_safe() {
        unsafe { litert_wgsl_free_string(std::ptr::null_mut()) };
    }
}
