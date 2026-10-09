//! FC-FV formal-conformance test suite.
//!
//! This crate exists to host the plan-specified
//! `tests/formal-conformance/fortunecookie/` layout from
//! `docs/design/fortunecookie-formal-verification-plan.md` §4. All
//! real test logic lives under `tests/`:
//!
//! - `tests/level_1_state.rs` — Level 1 (state) conformance.
//! - `tests/level_2_transition.rs` — Level 2 (transition).
//! - `tests/level_3_history.rs` — Level 3 (history).
//!
//! The abstraction function α + the checkers themselves live in
//! `cm-verification::subsystems::fortunecookie`; this crate re-uses
//! them so the plan's path exists on disk without duplicating the
//! adapter logic.
