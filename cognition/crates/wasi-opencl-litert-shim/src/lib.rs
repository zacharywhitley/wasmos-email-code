//! Path C — OpenCL API surface shim for LiteRT's `cl/` GPU
//! delegate, layered over `browser:webgpu@0.9.0`.
//!
//! # Scope
//!
//! LiteRT's `tflite/delegates/gpu/cl/` delegate calls 118
//! distinct OpenCL symbols (enumerated via `rg` on
//! `~/git/LiteRT/tflite/delegates/gpu/cl/`; count captured
//! 2026-09-09).  This crate provides a Rust-side
//! implementation of that surface, tiered by which subset of
//! LiteRT actually needs each verb:
//!
//! - **Tier 1** — verbs the tier-1 MobileNetV2 op set exercises
//!   (see `docs/litert-cl-kernel-inventory.md` for the op list).
//!   These get real WebGPU-backed implementations.
//! - **Tier 2** — verbs LiteRT uses but not on the MobileNetV2
//!   critical path (SVM, sub-devices, kernel work-group
//!   introspection, program build info).  These trap with
//!   [`OpenClShimError::Untranslated`] naming the verb + a
//!   short pointer at the missing implementation.
//! - **Tier 3** — verbs LiteRT never actually calls on any
//!   op path (`clCreateFromEGLImageKHR`, `clSVMAlloc`,
//!   `clUnloadCompiler`, extension-loader trampolines).
//!   These are declared as `#[deprecated]` shells that trap
//!   with a "not planned" message.
//!
//! Every symbol appears in the [`api`] module either as a real
//! implementation (tier 1), a trap-stub (tier 2), or an
//! unimplemented shell (tier 3).  A caller who wants to link
//! LiteRT's cl/ delegate against this crate gets a complete
//! symbol table at link time; only calls into tier-2 / tier-3
//! trap at runtime, and the trap message names the calling
//! verb so a downstream issue is traceable.
//!
//! # Why this is Path C, not Path E
//!
//! Path E's `litert-wgsl-codegen` directly emits WGSL from
//! LiteRT's DSL — one layer of translation.  This crate
//! (Path C) accepts LiteRT's already-lowered OpenCL C
//! kernel strings (via `clCreateProgramWithSource`) and
//! translates at the API level — two layers.  Ships as a
//! fallback for callers who genuinely need to link against
//! LiteRT's cl/ delegate binary rather than rebuild the
//! delegate to consume WGSL directly.

pub mod api;
pub mod backend;
pub mod dispatch;
pub mod ffi;
pub mod tier;

pub use api::Symbol;
pub use backend::{TrapAllBackend, WebGpuOpenClBackend};
pub use dispatch::TrivialTier1Backend;
pub use ffi::{
    clear_tier1_backend, set_tier1_backend, wasi_ocl_shim_tier1_dispatch,
    CL_INVALID_OPERATION, CL_SUCCESS,
};
pub use tier::{Tier, TIER_1_SYMBOLS, TIER_2_SYMBOLS, TIER_3_SYMBOLS};

/// Errors raised by trapping stubs.  Kept narrow so callers
/// can `match` on the tier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenClShimError {
    /// A tier-2 verb was called before its WebGPU translation
    /// landed.  The `verb` names the OpenCL symbol; `pointer`
    /// names where the missing implementation would live.
    Untranslated {
        verb: &'static str,
        pointer: &'static str,
    },
    /// A tier-3 verb was called that this shim will never
    /// implement (SVM, GL/EGL sharing, extension trampolines).
    /// Callers hitting this need to either avoid the LiteRT
    /// path that reaches this verb OR pick Path E instead.
    NotPlanned {
        verb: &'static str,
        rationale: &'static str,
    },
}

impl std::fmt::Display for OpenClShimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Untranslated { verb, pointer } => write!(
                f,
                "opencl-shim: {verb} not yet translated to WebGPU ({pointer})"
            ),
            Self::NotPlanned { verb, rationale } => write!(
                f,
                "opencl-shim: {verb} is out of scope for this shim ({rationale})"
            ),
        }
    }
}

impl std::error::Error for OpenClShimError {}
