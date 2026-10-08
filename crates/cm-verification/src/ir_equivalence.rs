//! Component IR equivalence checking (phase-later stub).
//!
//! Carries the `VerificationContract` metadata and the Z3-backed
//! `EquivalenceChecker` trait for `component-opt` passes. Lands with
//! FV-WP10/WP11.
//!
//! Design doc §8 is the full specification. The current empty
//! module anchors the public path so passes can start declaring
//! contract metadata ahead of the solver backend.
