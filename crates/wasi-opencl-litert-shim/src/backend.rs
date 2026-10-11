//! Backend trait — the seam between the codegen'd C stubs
//! and a real WebGPU-backed OpenCL implementation.
//!
//! Item 1's follow-on slice fills in concrete backends;
//! this module ships the trait shape + registration API so
//! item 2's build.rs codegen has something to route into.
//!
//! # Contract
//!
//! `dispatch(verb)` receives the tier-1 OpenCL symbol name
//! (`"clCreateBuffer"`, `"clEnqueueNDRangeKernel"`, ...) as a
//! bare `&str` and returns a `cl_int` result code (0 =
//! `CL_SUCCESS`, negative = a `CL_*_ERROR` from the OpenCL
//! spec).
//!
//! Today the API is verb-name-only; a real backend needs
//! access to the arguments the C caller passed.  A follow-on
//! extends the trait to receive a raw `va_list` or a
//! symbol-specific typed struct — see item 1's design notes
//! in `docs/wasi-nn-litert-webgpu-scoping.md` for the shape.
//! The verb-name-only surface is enough to prove the
//! trampoline wiring end-to-end.

use std::os::raw::c_int;

/// Backend trait — implement this to receive tier-1 OpenCL
/// dispatch from the codegen'd C stubs.
///
/// # Object-safety
///
/// `dyn WebGpuOpenClBackend` is required so
/// [`crate::ffi::set_tier1_backend`] can hold a
/// `Box<dyn WebGpuOpenClBackend>`.  Every method uses only
/// object-safe types.
///
/// # Send + Sync
///
/// Required for the shared `RwLock<Option<Box<dyn ...>>>`
/// slot behind [`crate::ffi::set_tier1_backend`].
pub trait WebGpuOpenClBackend: Send + Sync {
    /// Handle one dispatch.  Returns a `cl_int` result code.
    /// The trampoline forwards this value verbatim to the C
    /// caller.
    fn dispatch(&self, verb: &str) -> c_int;
}

/// A trap-all backend — returns `CL_INVALID_OPERATION` for
/// every dispatch and records the last verb in an internal
/// slot for tests to inspect.  Useful for wiring smoke tests
/// where the caller just wants to prove the trampoline
/// forwards the right symbol name.
#[derive(Default)]
pub struct TrapAllBackend {
    last_verb: std::sync::Mutex<Option<String>>,
    calls: std::sync::atomic::AtomicUsize,
}

impl TrapAllBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the last verb this backend saw (or `None` if
    /// no dispatch has fired yet).
    pub fn last_verb(&self) -> Option<String> {
        self.last_verb.lock().unwrap().clone()
    }

    /// Total dispatches this backend has seen.
    pub fn call_count(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl WebGpuOpenClBackend for TrapAllBackend {
    fn dispatch(&self, verb: &str) -> c_int {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *self.last_verb.lock().unwrap() = Some(verb.to_owned());
        crate::ffi::CL_INVALID_OPERATION
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trap_all_backend_records_dispatches() {
        let b = TrapAllBackend::new();
        assert_eq!(b.call_count(), 0);
        assert_eq!(b.last_verb(), None);
        let r = b.dispatch("clCreateBuffer");
        assert_eq!(r, crate::ffi::CL_INVALID_OPERATION);
        assert_eq!(b.call_count(), 1);
        assert_eq!(b.last_verb(), Some("clCreateBuffer".into()));
    }

    #[test]
    fn trap_all_backend_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TrapAllBackend>();
    }
}
