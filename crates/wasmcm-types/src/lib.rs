//! Component Model types and canonical ABI layout math.
//!
//! Owns:
//!   - `deftype` / `defvaltype` / `functype` / `componenttype` / `instancetype` / `resourcetype`
//!   - despecialization (tuple → record, option/result/enum → variant)
//!   - `alignment(T)` / `element-size(T)` / `flatten(T)`
//!   - `MAX_FLAT_PARAMS` / `MAX_FLAT_RESULTS` thresholds
//!   - type-identity comparison (structural for non-resource; generative for resource)
//!
//! Does NOT own execution — this crate is pure data + math. See
//! `wasmcm-canonical` for the lift/lower runtime.
//!
//! Status: stub. Milestone 1 populates this alongside the parser.
