//! Host-side mirrors of the `wasmos:identity/types` WIT contract.
//!
//! Native Rust code that needs to move these types across API boundaries
//! without going through wit-bindgen generated shapes should depend on
//! this crate. The WIT package under `../wit/` remains the source of truth;
//! this crate is intentionally minimal in Slice B and concretises as later
//! slices materialise consumers.
