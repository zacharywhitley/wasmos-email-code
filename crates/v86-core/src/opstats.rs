//! Stub `opstats` module used when the `no_jit` feature is enabled.
//!
//! Upstream's opstats.rs depends on the wasmgen crate (which emits wasm for
//! the JIT) and is only useful when the `profiler` feature is on. The single
//! external caller is cpu/cpu.rs, which guards its use behind a runtime
//! `cfg!(feature = "profiler")` check; the call is statically reachable but
//! dynamically dead under our default build, so a no-op suffices.

pub fn record_opstat_jit_exit(_opcode: u32) {}
