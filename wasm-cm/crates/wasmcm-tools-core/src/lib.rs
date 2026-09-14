//! Portable library extraction of the `wasmcm` CLI's inspection,
//! validation, and WIT-satisfaction subcommands.
//!
//! Under pillar 2 ("fold host work into guest Wasm") and ADR-006's
//! tiny-native-surface directive, these routines live in a single
//! `wasm32-unknown-unknown`-clean crate so both:
//!
//! * the native binary in `crates/wasmcm-cli/src/main.rs`, and
//! * the guest component in `hosts/wasmcm-tools-guest/src/lib.rs`
//!
//! can share the exact same computation. Both consumers see
//! byte-identical output for the same input — the parity tests in the
//! guest crate assert this against the sibling `wasi-p2-clocks`
//! fixture.
//!
//! # Public surface
//!
//! * [`inspect_component_json`] — component bytes → JSON manifest.
//! * [`inspect_component_text`] — component bytes → WIT source text.
//! * [`inspect_component_summary`] — component bytes → plain-text
//!   summary (imports/exports/section counts).
//! * [`wit_source_to_json`] — WIT source string → JSON manifest.
//! * [`validate::validate_bytes`] — plain component validation
//!   (bail on first error).
//! * [`validate_against::validate_against_source`] — component + WIT
//!   source → subtype satisfaction check.
//! * [`validate_against::validate_against_resolve`] — same, but with
//!   a pre-parsed `Resolve` (the CLI uses this to keep its
//!   `push_path` + `deps/` tree resolution outside the guest).
//! * [`subtype`] — the structural walker underlying the two
//!   `validate_against` entry points; public so a downstream tool
//!   could drive it directly.
//!
//! # Schema (introspection)
//!
//! The JSON manifest shape:
//!
//! ```json
//! {
//!   "world":   "<world name — placeholder or caller-supplied>",
//!   "package": "root:component" | "<ns:pkg[@ver]>",
//!   "imports": [{"name": "…", "kind": "…", "signature": "…"}],
//!   "exports": [ ... same shape ... ]
//! }
//! ```
//!
//! # Portability
//!
//! Compiles on `wasm32-unknown-unknown` — `wasmcm-parser`,
//! `wasmcm-validator`, and `wasmcm-ir` are already `no_std`.
//! `wit-parser` is std-based but the entry points we call touch only
//! in-memory strings; there is no filesystem or thread requirement.

pub mod component_json;
pub mod component_summary;
pub mod component_text;
pub mod ir_helpers;
pub mod subtype;
pub mod validate;
pub mod validate_against;
pub mod wit_source_json;

pub use component_json::{inspect_component_json, InspectError};
pub use component_summary::inspect_component_summary;
pub use component_text::inspect_component_text;
pub use validate::validate_bytes;
pub use validate_against::AgainstError;
pub use wit_source_json::{wit_source_to_json, WitSourceError};

/// The default world name emitted when the caller does not supply one.
///
/// The Component Model binary has no first-class world name in the
/// wire format; the native CLI historically derived one from the input
/// file's basename (`wasi_p2_clocks.component.wasm` → `clocks`) for
/// text output. The library takes a placeholder-first stance: callers
/// that know a better name pass it in via the `world_name` parameter;
/// the guest, which has no path context, uses this default.
pub const DEFAULT_WORLD_NAME: &str = "root";

/// Package placeholder emitted by [`inspect_component_json`] /
/// [`inspect_component_text`]. Component Model binaries carry no
/// first-class package name; both callers agree on `root:component`
/// so cross-format diffs stay stable.
pub const PLACEHOLDER_PACKAGE: &str = "root:component";

/// Fixed placeholder for `component <label>` when the caller has no
/// filesystem path to supply — the guest uses this so its
/// summary-form output has a stable first line.
pub const DEFAULT_COMPONENT_LABEL: &str = "<component>";
