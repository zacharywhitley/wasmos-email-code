//! Cross-engine correctness harness for Cognition — spec §53.
//!
//! This crate has no public API.  Its purpose is to host
//! integration tests that load the same model artifact through
//! multiple `cognition_runtime::Engine` adapters and assert
//! parity across engines.
//!
//! The tests live under `tests/`.  Feature-gated per-engine-pair
//! so a workspace without OpenVINO installed can still build
//! this crate without failing on `--features real-runtime`
//! propagation.  See `Cargo.toml` for the current feature map.
