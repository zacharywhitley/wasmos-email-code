//! Boot subsystem.
//!
//! This module is the v86-component implementation of the WasmMachine
//! Boot Component Design (see project_boot_component_design.md in the
//! agent's memory store).  It refactors the previous V86_MODE-based
//! match in `main.rs` into a provider-driven model:
//!
//!   * `types`        — typed `BootRequest`, `BootArtifact`, `BootHandoff`,
//!                      `BootDiagnostics`, etc.  Pure data — no I/O,
//!                      no JSON escape hatches, no v86-specific types.
//!   * `provider`     — the `BootProvider` trait every boot strategy
//!                      implements (`metadata` / `validate` / `prepare` /
//!                      `report`).
//!   * `linux_direct` — first concrete provider, the existing
//!                      `linux::load_and_enter` body re-shaped to
//!                      construct a `BootHandoff` instead of mutating
//!                      v86's global pointers directly.
//!   * `manager`      — top-level `run(BootRequest) -> BootHandoff`
//!                      orchestration.  Compile-time `match` on
//!                      provider id; no runtime registry yet.
//!   * `apply`        — the substrate-side bridge that takes a
//!                      `BootHandoff` and writes it into v86-core's
//!                      global pointers.  This is the only file in the
//!                      boot subsystem allowed to depend on v86-core
//!                      internals.
//!
//! Providers do NOT call each other directly.  Chaining is represented
//! as data via `BootStageResult::Chain(NextStageRequest)`, mediated by
//! the boot manager.  See §22.9 of the design doc.

pub mod apply;
pub mod ipxe_script;
pub mod linux_direct;
pub mod manager;
pub mod ovmf;
pub mod pcitest;
pub mod provider;
pub mod seabios;
pub mod spec_boot;
pub mod test_payload;
pub mod types;

#[allow(unused_imports)]
pub use provider::BootProvider;
pub use types::*;
