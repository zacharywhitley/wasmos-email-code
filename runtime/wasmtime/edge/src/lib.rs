//! `wasmos-runtime-wasmtime-edge` — the edge wasmtime adapter for
//! `wasmos-runtime-api`. Backs the edge channel (ADR-0029 §10.2)
//! with whatever wasmtime major has been most recently validated
//! by the wasmos team.
//!
//! Today (2026-08-27) points at wasmtime 48.0.x — the same version
//! the LTS adapter uses — because wasmtime 49 has not yet dropped.
//! The moment wasmtime 49 (or later) ships and is validated, THIS
//! crate's pin bumps first; the LTS crate stays put until an ADR
//! §35 LTS transition workflow moves it.
//!
//! See
//! [`docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md`](../../../../docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md)
//! for the channel model, and the sibling `wasmos-runtime-wasmtime-v48`
//! for the LTS twin.
//!
//! ## Structural relationship to v48
//!
//! At Phase 6 today, this crate is a structural copy of
//! `wasmos-runtime-wasmtime-v48` — every file mirrors its LTS twin
//! module-for-module. This is the ADR §48 architectural test made
//! concrete: adding a second adapter changed nothing above the
//! adapter layer. The conformance suite passes end-to-end through
//! both.
//!
//! When wasmtime 49+ ships and this crate bumps, divergence between
//! the two adapters becomes real. Neither the runtime-api nor the
//! consumer surface changes as that happens.
//!
//! ## Public API surface rule
//!
//! Same as LTS: **no `wasmtime`-owned type may appear in this crate's
//! public API.** Enforced by the ADR §27 `no_wasmtime_in_pub_api`
//! test and the ADR §26 dep-graph check via ADAPTER_ALLOWLIST.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]
// Same `unsafe_code` opt-out rationale as v48 — the one unsafe surface
// is the `Component::deserialize` call in `src/runtime.rs`, guarded
// by an (adapter, runtime, version) triple-check.
#![allow(unsafe_code)]

// Internal-adapter gate — mirrors the v48 adapter (ADR-0029
// §6.5). Consumer source must not name this crate directly;
// depend on `wasmos-runtime-select` instead.
#[cfg(not(feature = "wasmos-facade-authorized"))]
compile_error!(
    "wasmos-runtime-wasmtime-edge is an INTERNAL wasmos adapter crate — the \
     wasmos-runtime abstraction (ADR-0029 §6.5) requires consumer source to \
     contain ZERO adapter-crate names. \n\n\
     If you are building a consumer: depend on `wasmos-runtime-select` \
     (features = [\"wasmtime-edge\"]) and program against `SelectedRuntime` \
     + `wasmos-runtime-api` types re-exported from select. See ADR-0029 \
     §6.5 and `runtime/selector/README.md`.\n\n\
     If you are a wasmos-internal consumer that legitimately needs direct \
     adapter access (differential testing, sibling-adapter re-exports): \
     enable the `wasmos-facade-authorized` feature explicitly in your \
     Cargo.toml with a comment explaining why the facade is not applicable."
);

mod compiled;
mod core_import_ctx;
mod error;
mod host_imports;
mod host_state;
mod instance;
mod preemption;
mod runtime;
mod shared_memory;
mod value;

pub use runtime::WasmtimeEdgeRuntime;

/// The wasmtime crate version this adapter is built against. Bumps
/// whenever the edge channel adopts a new wasmtime major; the LTS
/// crate's version stays put.
pub const WASMTIME_VERSION: &str = "48.0.1";

/// The adapter crate identity string, used for
/// [`wasmos_runtime_api::RuntimeMetadata::adapter`].
pub const ADAPTER_IDENTITY: &str =
    concat!("wasmos-runtime-wasmtime-edge ", env!("CARGO_PKG_VERSION"));
