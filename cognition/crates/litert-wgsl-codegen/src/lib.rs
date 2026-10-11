//! Path E: WGSL codegen backend for LiteRT's GPU-op DSL.
//!
//! Mirrors `tflite/delegates/gpu/cl/cl_operation.cc`'s
//! `GetCommonOpenCLDefines` but emits WGSL analogues instead of
//! OpenCL C.  Feed a kernel's DSL source through
//! [`lower_to_wgsl`] with a chosen [`Precision`] and get back a
//! WGSL shader string ready for
//! `wgpuDeviceCreateShaderModule`.
//!
//! # DSL background
//!
//! LiteRT authors GPU op kernels in a small macro-preprocessor
//! DSL (`MAIN_FUNCTION`, `GLOBAL_ID_0`, `FLT4`,
//! `args.<tensor>.Read(...)`).  See
//! `docs/litert-cl-kernel-inventory.md` for the architectural
//! finding.  Each backend supplies its own `#define`s that lower
//! the DSL to that target's kernel language.  This crate is the
//! WGSL branch.
//!
//! # Scope
//!
//! - **Landed:** macro substitution table for the [`Precision`]
//!   modes (F32, F16, F32_F16) covering thread-indexing,
//!   barriers, element-type macros, init helpers.
//! - **Not yet landed:** argument-descriptor codegen (§E.2 —
//!   `args.<tensor>.Read/Write` → `textureLoad/textureStore`),
//!   subgroup-op fallback (blocker enumerated in the inventory
//!   doc), fp16 storage flag gating.
//!
//! # Concurrency + reentrancy
//!
//! The lowering is a pure function on string input — no shared
//! state, no locking.  Every call yields the same output for
//! the same input, so callers may parallelize by op.

pub mod args;
pub mod defines;
pub mod lower;
pub mod pipeline;

pub use args::{
    binding_offset, emit_bindings, rewrite_arg_calls, set_workgroup_size,
    ArgumentDescriptor, ArgumentKind, TENSOR_DIMS_STRUCT,
};
pub use defines::{
    wgsl_common_defines, wgsl_common_defines_with, wgsl_shader_header,
    wgsl_shader_header_with, Precision, SubgroupStrategy,
};
pub use lower::{lower_to_wgsl, lower_to_wgsl_with, LowerError};
pub use pipeline::{compile_kernel, KernelInput, PipelineError, Workgroup};
