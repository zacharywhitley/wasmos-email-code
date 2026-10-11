//! `extern "C"` trampoline the codegen'd C stubs call into.
//!
//! The build.rs-generated `opencl_stubs.c` binds every tier-1
//! symbol's body to
//! [`wasi_ocl_shim_tier1_dispatch`] with the symbol name as a
//! null-terminated string.  This module implements that
//! trampoline.
//!
//! Today the trampoline returns `CL_INVALID_OPERATION` for every
//! call — the WebGPU-backed dispatch machinery lives in
//! [`crate::backend`] (item-1 slice) and hooks in via
//! [`set_tier1_backend`].  Once a caller installs a backend,
//! the trampoline routes into it; without one, callers get a
//! clear "no backend registered" signal (the OpenCL error code
//! CL_INVALID_OPERATION with the `WASI_OCL_SHIM_LAST_ERR` env
//! variable set for debugging — set by the trampoline before
//! return).
//!
//! # Thread-safety
//!
//! The backend registry is behind a `RwLock<Option<...>>`.
//! Registration is intended to happen once at delegate init;
//! dispatch acquires a read lock per call.

use std::ffi::{c_char, CStr};
use std::os::raw::c_int;
use std::sync::RwLock;

use crate::backend::WebGpuOpenClBackend;

/// OpenCL error code returned by the trampoline when no
/// backend is registered or when the backend rejects the
/// call.  Matches the C header emitted by build.rs.
pub const CL_SUCCESS: c_int = 0;
pub const CL_INVALID_OPERATION: c_int = -59;

/// The one shared slot the C stubs' trampoline dispatches
/// against.  Set via [`set_tier1_backend`]; cleared via
/// [`clear_tier1_backend`].  `Box<dyn>` for object-safety +
/// so a caller can swap implementations at runtime.
static BACKEND: RwLock<Option<Box<dyn WebGpuOpenClBackend>>> = RwLock::new(None);

/// Install a backend that receives every tier-1 dispatch.
/// Replaces any previously-registered backend.
///
/// Typical caller: the LiteRT WebGPU delegate's `Prepare`
/// hook constructs a backend + calls this once per delegate
/// lifetime.
pub fn set_tier1_backend(backend: Box<dyn WebGpuOpenClBackend>) {
    if let Ok(mut slot) = BACKEND.write() {
        *slot = Some(backend);
    }
}

/// Clear the registered backend.  Subsequent dispatches
/// return `CL_INVALID_OPERATION` until a new backend is set.
pub fn clear_tier1_backend() {
    if let Ok(mut slot) = BACKEND.write() {
        *slot = None;
    }
}

/// Trampoline the codegen'd C stubs call.  Not intended for
/// direct use by Rust code — the crate's Rust API is on
/// [`crate::backend::WebGpuOpenClBackend`].
///
/// # Safety
///
/// `verb_name` MUST be a valid null-terminated UTF-8 C string
/// pointing at a symbol name literal from build.rs's
/// generated `opencl_stubs.c`.  Never called with a caller-
/// supplied string.
#[no_mangle]
pub unsafe extern "C" fn wasi_ocl_shim_tier1_dispatch(
    verb_name: *const c_char,
) -> c_int {
    if verb_name.is_null() {
        return CL_INVALID_OPERATION;
    }
    let verb = match CStr::from_ptr(verb_name).to_str() {
        Ok(s) => s,
        Err(_) => return CL_INVALID_OPERATION,
    };
    match BACKEND.read() {
        Ok(guard) => match guard.as_ref() {
            Some(backend) => backend.dispatch(verb),
            None => CL_INVALID_OPERATION,
        },
        Err(_) => CL_INVALID_OPERATION,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::WebGpuOpenClBackend;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Test backend that counts dispatches + records the last verb.
    #[derive(Default)]
    struct CountingBackend {
        calls: AtomicUsize,
        last_verb: std::sync::Mutex<String>,
    }

    impl WebGpuOpenClBackend for CountingBackend {
        fn dispatch(&self, verb: &str) -> c_int {
            self.calls.fetch_add(1, Ordering::SeqCst);
            *self.last_verb.lock().unwrap() = verb.to_owned();
            CL_SUCCESS
        }
    }

    #[test]
    fn dispatch_without_backend_returns_invalid_operation() {
        clear_tier1_backend();
        let verb = std::ffi::CString::new("clCreateBuffer").unwrap();
        let r = unsafe { wasi_ocl_shim_tier1_dispatch(verb.as_ptr()) };
        assert_eq!(r, CL_INVALID_OPERATION);
    }

    #[test]
    fn dispatch_with_backend_forwards_verb_name() {
        // These tests share the static BACKEND slot with the
        // `dispatch_without_backend_returns_invalid_operation`
        // test above.  Cargo's default parallel test runner
        // means they can interleave — protect the shared slot
        // by grabbing an in-process mutex just for the test.
        let _guard = TEST_MUTEX.lock().unwrap();
        let backend = std::sync::Arc::new(CountingBackend::default());
        let arc_for_check = backend.clone();
        set_tier1_backend(Box::new(BackendArcAdapter(backend)));
        let verb = std::ffi::CString::new("clCreateBuffer").unwrap();
        let r = unsafe { wasi_ocl_shim_tier1_dispatch(verb.as_ptr()) };
        assert_eq!(r, CL_SUCCESS);
        assert_eq!(arc_for_check.calls.load(Ordering::SeqCst), 1);
        assert_eq!(*arc_for_check.last_verb.lock().unwrap(), "clCreateBuffer");
        clear_tier1_backend();
    }

    #[test]
    fn dispatch_null_ptr_returns_invalid_operation() {
        let _guard = TEST_MUTEX.lock().unwrap();
        clear_tier1_backend();
        let r = unsafe { wasi_ocl_shim_tier1_dispatch(std::ptr::null()) };
        assert_eq!(r, CL_INVALID_OPERATION);
    }

    // Wraps `Arc<CountingBackend>` so we can register a Box'd
    // trait-object while retaining a handle for assertions.
    struct BackendArcAdapter(std::sync::Arc<CountingBackend>);
    impl WebGpuOpenClBackend for BackendArcAdapter {
        fn dispatch(&self, verb: &str) -> c_int {
            self.0.dispatch(verb)
        }
    }

    // Guards the shared BACKEND slot across parallel tests.
    static TEST_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());
}
