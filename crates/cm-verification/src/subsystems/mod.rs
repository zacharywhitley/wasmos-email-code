//! Per-subsystem conformance adapters.
//!
//! The CM-verification facility is subsystem-neutral: the core
//! machinery (manifest loading, TLC runner, trace schema, report
//! writer) does not know anything about resources, components, or
//! FortuneCookie. Each subsystem that participates in the campaign
//! lives here, exporting an abstraction function α mapping concrete
//! implementation state to abstract model state, plus Level-1
//! (state), Level-2 (transition), and (where applicable) Level-3
//! (history) conformance checkers.
//!
//! The one-way FV-009 dependency rule still holds: a subsystem
//! adapter here may depend on the subsystem's production crates as
//! path deps, but no production crate may depend on this one.
//!
//! Adapters are grouped under this module so the shared facility can
//! grow new subsystems (FortuneCookie, WasmMachine, TegmentumIAM,
//! `wasmcm`) without disturbing the core.

pub mod fc_admission;
pub mod fortunecookie;
