//! FC-0031 §46 Required V1 Invariants — mechanical test suite.
//!
//! Every V1 Invariant (I1 through I12) has one dedicated test in
//! `tests/fc0031_v1_invariants.rs`. The crate holds no runtime code;
//! its purpose is to bind together the substrate + integration
//! crates FC-0031 §43 defines so §46's "should not be considered
//! complete until these invariants are mechanically tested" clause
//! has a single owner.
//!
//! Each test names the invariant it enforces (`i1_stable_semantics`
//! through `i12_asynchrony`) so a failure in CI points at the
//! spec section directly.
