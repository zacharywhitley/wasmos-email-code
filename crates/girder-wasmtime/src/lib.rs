//! Wasmtime 44 integration (DESIGN.md §10).
//!
//! Phase 0 scaffold only. Each module is a placeholder for the milestone that
//! fills it; nothing here touches the Wasmtime API yet (the §10.1 pin is
//! recorded in the workspace but wired in at M0 — see crate `Cargo.toml`).

#![forbid(unsafe_code)]

/// Engine/`Config` builder: `async_support`, `epoch_interruption`, pooling
/// allocator, `memory_init_cow`, component-model; shared-mem/multi-mem enabled
/// for the SIR path only (§10.1, §10.4, §13.3). Filled in M0 (config) / M3
/// (SIR knobs).
pub mod config {
    // TODO(M0): Wasmtime `Config`/`Engine` construction (§10.4).
}

/// Compile-once / instantiate-cheap: `Component`/`Module` are `Send + Sync`
/// and shared immutably; per-actor cost is instantiation (§10.4).
pub mod instantiate {
    // TODO(M0): component compile + per-actor instantiation.
}

/// Bindings for `wit/actor.wit` (`turn-actor` / `loop-actor`) and the
/// host-async import surface (§5.4, §10.3, S0).
pub mod world {
    // TODO(M0): generate/implement `girder:actor` host imports.
}

/// Core-module SIR flavor: `SharedMemory` + multi-memory wiring (§13.3, S1).
pub mod sir {
    // TODO(M3): SIR allocation/seal/refcount + memory-1 import.
}
