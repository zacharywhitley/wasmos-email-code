//! Opt-in low-level API surface.
//!
//! This module is the supported low-level embedder path. Items here
//! are re-exports of `HostState`, `caps::*`, `add_all_to_linker`,
//! etc. from the crate root — with two intentions:
//!
//! 1. **Signal by naming.** `wasmos_runtime::internal::HostState`
//!    tells the reader "this is low-level opt-in access, not the
//!    supported top-level embedder API." The top-level API is
//!    `wasmos_runtime::bootstrap::init()` returning a `System`.
//! 2. **Removal-timeline conditional.** Items re-exported here are
//!    `#[deprecated(since = "0.2.0")]`, but the "removal in 2.0"
//!    story is **conditional on** `bootstrap::init()` growing a
//!    `LinkerBuilder<S>` hook — until custom-linker consumers
//!    (`Linker<HostState>` + `Store<HostState>` + hand-picked
//!    `caps::*` invocations) can boot through the supported API,
//!    this module is the ONLY route for them. The 2026-08-18 fork
//!    audit (see wasm-cm `docs/reviews/2026-08-15-structural-review.md`
//!    §"deferral #5") found that all 26 in-tree consumers under
//!    `tests/` and `examples/` fall in that population and cannot
//!    migrate to `init()` today. External callers on the low-level
//!    path should:
//!    - route imports through `wasmos_runtime::internal::X`
//!      (signaling intent), AND
//!    - add `#[allow(deprecated)]` at their use site.
//!
//! Callers who only need the SQL / service-graph surface migrate to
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
//! ## Open question: reconcile the two positions
//!
//! `src/bootstrap.rs` §"builder-path deprecation" and `src/lib.rs`
//! (crate-root docstring) both frame the low-level items as pure
//! deprecation-then-removal. That framing predates the observation
//! that 26 consumers legitimately need them. Two candidate
//! resolutions:
//! - (a) Grow `bootstrap::init()` an optional `LinkerBuilder<S>`
//!   hook so custom-linker consumers can boot through the
//!   supported API; then the low-level items can genuinely retire.
//! - (b) Un-deprecate `internal::*` as the permanent supported
//!   low-level surface; keep the crate-root `#[deprecated]` steers
//!   new callers to `init()`.
//!
//! Not decided; call this out in any 2.0 removal PR.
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
