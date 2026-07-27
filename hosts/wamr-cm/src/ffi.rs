//! Raw `wamr-sys` FFI helpers for the C API surface that
//! `wamr-rust-sdk` does not wrap today (ADR-013 Blocker 1, path b).
//!
//! ## Status
//!
//! **Skeleton.** The bindings map 1:1 onto the C symbols named in
//! ADR-013's function-by-function table. Each helper takes a
//! `wasm_module_inst_t` (or `wasm_module_t`) raw pointer — no
//! ownership assumptions; callers must hold the parent SDK handle
//! alive across the call.
//!
//! Feature-gated on `wamr`; every function returns
//! [`FfiError::NotBuilt`] under the default build so consumers can
//! still typecheck without dragging in WAMR's C sources.

#![allow(clippy::missing_errors_doc)] // errors are uniform + module-level.

/// Errors returned by the FFI helpers.
#[derive(Debug, thiserror::Error)]
pub enum FfiError {
    /// The crate was built without `--features wamr` — no WAMR C
    /// sources are linked in, so the FFI is unreachable.
    #[error("hosts/wamr-cm built without --features wamr; enable it to reach this surface")]
    NotBuilt,
    /// The underlying WAMR C call returned a null pointer or nonzero
    /// error code.
    #[error("WAMR C call {call} failed: {detail}")]
    WamrCall {
        /// The C-symbol name of the call that failed.
        call: &'static str,
        /// Human-readable detail (may include a WAMR error string).
        detail: String,
    },
    /// Address translation produced an out-of-bounds native pointer or
    /// the callers' offset + length overflowed.
    #[error("out-of-bounds access: offset={offset}, length={length}")]
    OutOfBounds {
        /// Requested byte offset within the module memory.
        offset: u64,
        /// Requested byte length.
        length: u64,
    },
}

/// Read a `length`-byte slice from module-instance memory into a fresh
/// `Vec<u8>`. Uses WAMR's `wasm_runtime_addr_app_to_native` to
/// translate the guest offset into a host pointer.
///
/// # Safety
///
/// Not `unsafe` in the Rust sense — the internal FFI calls are safely
/// wrapped — but callers must ensure `instance_ptr` is a valid
/// `wasm_module_inst_t` that outlives the call. Under `--features wamr`
/// the caller obtains that pointer via
/// `wamr_rust_sdk::instance::Instance::get_inner_instance()`.
#[cfg(feature = "wamr")]
#[allow(unused_variables)]
pub fn memory_read(
    instance_ptr: wamr_sys::wasm_module_inst_t,
    offset: u64,
    length: u64,
) -> Result<Vec<u8>, FfiError> {
    // TODO(ADR-013 Blocker 1): wire `wasm_runtime_addr_app_to_native`
    // + `wasm_runtime_validate_app_addr` here. Sketch:
    //
    //   let start = wasm_runtime_addr_app_to_native(instance_ptr, offset);
    //   if start.is_null() { return Err(FfiError::OutOfBounds{..}); }
    //   let slice = std::slice::from_raw_parts(start as *const u8, length as usize);
    //   Ok(slice.to_vec())
    //
    // Deferred to the follow-up landing of the ADR-013 Blocker 1
    // helpers; the scaffold surfaces the shape so callers can wire
    // against the eventual signature.
    Err(FfiError::WamrCall {
        call: "wasm_runtime_addr_app_to_native",
        detail: "not implemented — ADR-013 Blocker 1 follow-up".into(),
    })
}

/// Default-build stub for [`memory_read`].
#[cfg(not(feature = "wamr"))]
#[allow(unused_variables)]
pub fn memory_read(
    _instance_ptr: *mut core::ffi::c_void,
    _offset: u64,
    _length: u64,
) -> Result<Vec<u8>, FfiError> {
    Err(FfiError::NotBuilt)
}

/// Write bytes into module-instance memory at `offset`. Symmetric to
/// [`memory_read`].
#[cfg(feature = "wamr")]
#[allow(unused_variables)]
pub fn memory_write(
    instance_ptr: wamr_sys::wasm_module_inst_t,
    offset: u64,
    bytes: &[u8],
) -> Result<(), FfiError> {
    Err(FfiError::WamrCall {
        call: "wasm_runtime_addr_app_to_native",
        detail: "not implemented — ADR-013 Blocker 1 follow-up".into(),
    })
}

/// Default-build stub for [`memory_write`].
#[cfg(not(feature = "wamr"))]
#[allow(unused_variables)]
pub fn memory_write(
    _instance_ptr: *mut core::ffi::c_void,
    _offset: u64,
    _bytes: &[u8],
) -> Result<(), FfiError> {
    Err(FfiError::NotBuilt)
}

/// Return the current linear-memory size in wasm pages (64 KiB each).
#[cfg(feature = "wamr")]
#[allow(unused_variables)]
pub fn memory_size_pages(instance_ptr: wamr_sys::wasm_module_inst_t) -> Result<u64, FfiError> {
    Err(FfiError::WamrCall {
        call: "wasm_runtime_get_current_memory_size",
        detail: "not implemented — ADR-013 Blocker 1 follow-up".into(),
    })
}

/// Default-build stub for [`memory_size_pages`].
#[cfg(not(feature = "wamr"))]
#[allow(unused_variables)]
pub fn memory_size_pages(_instance_ptr: *mut core::ffi::c_void) -> Result<u64, FfiError> {
    Err(FfiError::NotBuilt)
}

/// Grow the module-instance memory by `delta_pages` pages. Returns the
/// previous size in pages, or an error if the grow failed.
#[cfg(feature = "wamr")]
#[allow(unused_variables)]
pub fn memory_grow(
    instance_ptr: wamr_sys::wasm_module_inst_t,
    delta_pages: u64,
) -> Result<u64, FfiError> {
    Err(FfiError::WamrCall {
        call: "wasm_runtime_enlarge_memory",
        detail: "not implemented — ADR-013 Blocker 1 follow-up".into(),
    })
}

/// Default-build stub for [`memory_grow`].
#[cfg(not(feature = "wamr"))]
#[allow(unused_variables)]
pub fn memory_grow(
    _instance_ptr: *mut core::ffi::c_void,
    _delta_pages: u64,
) -> Result<u64, FfiError> {
    Err(FfiError::NotBuilt)
}
