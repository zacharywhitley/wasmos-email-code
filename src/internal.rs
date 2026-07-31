//! Opt-in low-level API surface.
//!
//! This module is the canonical migration target for the pre-init()
//! embedder path. Items here are re-exports of what previously
//! lived at the crate root — `HostState`, `caps::*`,
//! `add_all_to_linker`, etc. — with two intentions:
//!
//! 1. **Signal by naming.** `wasmos_runtime::internal::HostState`
//!    tells the reader "this is low-level opt-in access, not the
//!    supported embedder API." The supported API is
//!    `wasmos_runtime::bootstrap::init()` returning a `System`.
//! 2. **Removal target.** Items re-exported here are
//!    `#[deprecated(since = "0.2.0")]` and scheduled for removal in
//!    wasmos-runtime 2.0. External callers who need the low-level
//!    path will:
//!    - update their imports from `wasmos_runtime::X` to
//!      `wasmos_runtime::internal::X` (signaling intent), AND
//!    - add `#[allow(deprecated)]` at their use site (silencing the
//!      warning until they migrate to init() or ship their own
//!      compat crate).
//!
//! Callers who don't need the low-level path migrate to
//! `bootstrap::init()`:
//!
//! ```no_run
//! # async fn demo() -> Result<(), wasmos_runtime::bootstrap::InitError> {
//! let system = wasmos_runtime::bootstrap::init().await?;
//! // system.sql() / system.description() etc.
//! # Ok(())
//! # }
//! ```
//!
//! ## Why not physically move the definitions?
//!
//! wasmos-runtime's lib.rs is ~5000 lines of intricately
//! interoperating bindgen! + Host trait impls + HostState state.
//! Physically relocating the definitions into `internal.rs` is a
//! refactor several times larger than the deprecation signal
//! itself. The re-export pattern here gets the signal + timeline
//! into place today; the physical relocation can land alongside
//! the 2.0 removal, when the code is coming out anyway.

#[allow(deprecated)]
pub use crate::{
    add_all_to_linker, add_to_linker, GuestData, GuestStoreState, HostData, HostState,
};

#[allow(deprecated)]
pub use crate::caps;
