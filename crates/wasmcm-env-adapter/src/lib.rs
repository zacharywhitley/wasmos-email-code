//! Trap-on-unshadowed adapter that satisfies the raw
//! `env.wasmcm_host_call_v2` extern at componentize time.
//!
//! The adapter is a WAT source shipped alongside this crate at
//! `env-adapter.wat`. The canonical build path is `just
//! build-env-adapter`, which runs `wasm-tools parse` to emit
//! `dist/env-adapter.wasm`; `just build-runtime-guest` then passes
//! it to `wasm-tools component new` via
//! `--adapt env=dist/env-adapter.wasm`.
//!
//! This crate carries no Rust code — the empty `lib.rs` exists so
//! the WAT source lives in a first-class workspace member with a
//! `Cargo.toml`, a README-shaped module docstring, and a home for
//! any future adapter-side tests. See `env-adapter.wat` for the
//! adapter's actual body + rationale.
//!
//! See:
//!
//! - `docs/decisions/ADR-017-trampoline-inline-per-import-seam.md`
//!   §"Update 2026-08-19" for the componentize follow-up that this
//!   adapter closes.
//! - `docs/reviews/2026-08-15-structural-review.md` rec #5 for the
//!   failure-mode reasoning that motivated relighting the flip.
