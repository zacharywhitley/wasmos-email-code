//! Library surface for `tegmentum-daemon`.
//!
//! The binary is a thin CLI shim; the pieces that other crates (test
//! harnesses, `tegmentumctl`) need — token minting, session registry,
//! per-connection server loop — live here.

pub mod audit;
pub mod paths;
pub mod server;
pub mod session;
pub mod token;
