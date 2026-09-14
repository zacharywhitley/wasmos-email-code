//! `Runtime<E>` mint cluster — the three host-callback-handle mint
//! variants plus the interleaved `synthesize_lift_to_lower_adapter`.
//!
//! Originally extracted from `runtime_impl.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4;
//! subsequently split into per-fn siblings under `mint/` per the
//! second-pass structural review followup (same pattern applied to
//! `runtime_instance/` and `exports/`).
//!
//! Facade only — every mint function lives in a sibling module below.
//! Sibling ordering below preserves the original `runtime_impl.rs`
//! source order so `git blame -L` cross-references stay stable:
//!
//! - [`with_local`] — `mint_host_callback_handle_with_local`
//!   (~590 LOC) — scalar / memfree-aggregate canon-lower trampoline
//!   mint. Holdout-3 widening lives here.
//! - [`synth_lift_lower`] — `synthesize_lift_to_lower_adapter`
//!   (~695 LOC) — canon-lift bridge synthesis, interleaved between
//!   the mint variants in the original file order because
//!   canon-lower shim generation reaches for it mid-mint.
//! - [`memfull`] — `mint_host_callback_handle_memfull` (~785 LOC) —
//!   memory-mode canon-lower trampoline mint (holdout-3 memory-mode
//!   path).
//! - [`async_mint`] — `mint_host_callback_handle_async` (~290 LOC) —
//!   M12e async-callback trampoline mint. (Filename `async_mint`
//!   rather than `async` because `async` is a reserved keyword in
//!   `mod` declarations.)
//!
//! All four fns are `pub(crate)` and each sibling re-opens
//! `impl<E: HostEngine> Runtime<E>` for its single function so the
//! call-site surface stays unchanged.

mod async_mint;
mod memfull;
mod synth_lift_lower;
mod with_local;
