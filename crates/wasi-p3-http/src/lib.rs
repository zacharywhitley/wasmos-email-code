//! `wasi:http@0.3.0` — shape scaffold.
//!
//! **This crate is intentionally near-empty.** Unlike the other
//! `wasi-p3-*` bare siblings (clocks, random, cli, filesystem,
//! sockets), `wasi:http` has no equivalent host-primitive leaves it
//! can sandwich over. `wasip2:host/primitives` ships zero HTTP-shaped
//! ops today, and §5.4 signoff on `docs/wasip3-plan.md` keeps
//! host-primitives sync-only — HTTP is handled entirely by the `-cm`
//! layer through the `wasmos:runtime/http` capability instead of
//! through host-primitives.
//!
//! Rather than fabricate a redundant sync-C shim over host-primitive
//! leaves that don't exist, this crate stands as:
//!
//! - a **roster placeholder** so the Phase-3 plan matrix is
//!   complete (docs/wasip3-plan.md §3),
//! - a **doc pointer** to `wasi-p3-http-cm`, which is the actual
//!   componentized implementation guests should depend on,
//! - a **future landing spot** if host-primitives ever grows HTTP
//!   leaves (unlikely per §5.4; a socket-based re-implementation of
//!   HTTP inside `wasi-p3-http-cm` on top of `wasi-p3-sockets` is
//!   the more likely direction).
//!
//! ## What to use instead
//!
//! - Guest wants to make HTTP requests: pull in `wasi-p3-http-cm` as
//!   a componentized dependency and compose it into your world; the
//!   `-cm` crate wraps `wasi:http@0.3.0` around a
//!   `wasmos:runtime/http` capability provided by the embedder.
//! - Guest wants to *serve* HTTP: `wasi-p3-http-cm` implements the
//!   `wasi:http/handler` interface; the embedder wires the
//!   `wasmos:runtime/http` request-in / response-out flow.
//!
//! See `wasi-p3-http-cm/src/lib.rs` for the componentized
//! implementation, and `docs/http-handler-impl.md` for the ADR-0003
//! two-route audit that led to this split.
