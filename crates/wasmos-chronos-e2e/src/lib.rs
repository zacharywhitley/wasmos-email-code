//! End-to-end integration tests for `wasmos-chronos`.
//!
//! This crate exists to hold tests that drive the full
//! `wasmos_runtime::sql::SqlService` pipeline against Chronos.
//! Keeping it separate from `wasmos-chronos` proper avoids pulling
//! `wasmos-runtime` (and its transitive workspace deps) into the
//! primary crate's dev-dep tree, which would trigger a full
//! workspace rebuild on every `cargo test -p wasmos-chronos`.
//!
//! Tests live under `tests/`. No library code lives here — this is
//! a test-fixture crate.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::doc_markdown)]
