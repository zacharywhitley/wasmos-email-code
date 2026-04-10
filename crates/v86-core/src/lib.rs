//! Interpreter-only re-export of v86's Rust CPU core for the wasip2 build.
//!
//! Source files are pulled from vendor/v86/src/rust/ via `#[path]` so the
//! submodule stays pristine. Under the default `no_jit` feature, the jit,
//! jit_instructions, codegen, control_flow, analysis, wasmgen, cpu_context,
//! opstats, and top-level modrm modules are omitted entirely; two local stub
//! modules (src/jit.rs, src/opstats.rs) provide the minimal API surface that
//! the interpreter-facing files (cpu/cpu.rs, cpu/memory.rs, cpu/string.rs)
//! still reference.
//!
//! Two codegen tables (gen::interpreter and gen::interpreter0f) are checked
//! in under generated/ and refreshed by scripts/regen-tables.sh; upstream's
//! Node.js generator is only invoked when the submodule SHA is bumped.

#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

#[macro_use]
#[path = "../../../vendor/v86/src/rust/dbg.rs"]
pub mod dbg;

#[macro_use]
#[path = "../../../vendor/v86/src/rust/paging.rs"]
pub mod paging;

#[path = "../../../vendor/v86/src/rust/config.rs"]
pub mod config;

#[path = "../../../vendor/v86/src/rust/page.rs"]
pub mod page;

#[path = "../../../vendor/v86/src/rust/prefix.rs"]
pub mod prefix;

#[path = "../../../vendor/v86/src/rust/profiler.rs"]
pub mod profiler;

#[path = "../../../vendor/v86/src/rust/regs.rs"]
pub mod regs;

#[path = "../../../vendor/v86/src/rust/softfloat.rs"]
pub mod softfloat;

#[path = "../../../vendor/v86/src/rust/state_flags.rs"]
pub mod state_flags;

#[path = "../../../vendor/v86/src/rust/zstd.rs"]
mod zstd;

#[path = "../../../vendor/v86/src/rust/cpu/mod.rs"]
pub mod cpu;

#[path = "../../../vendor/v86/src/rust/js_api.rs"]
pub mod js_api;

#[cfg(feature = "no_jit")]
pub mod gen;

#[cfg(feature = "no_jit")]
pub mod jit;

#[cfg(feature = "no_jit")]
mod opstats;
