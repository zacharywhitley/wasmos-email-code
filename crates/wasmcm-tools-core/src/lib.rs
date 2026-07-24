//! Portable library extraction of the `wasmcm inspect --wit
//! --format=json` and `wasmcm wit-to-json` subcommands.
//!
//! Historically the JSON-manifest emission logic lived in `wasmcm-cli`
//! itself. Under pillar 2 ("fold host work into guest Wasm") and
//! ADR-006's tiny-native-surface directive we extract it here so both:
//!
//! * the native binary in `crates/wasmcm-cli/src/main.rs`, and
//! * the guest component in `hosts/wasmcm-tools-guest/src/lib.rs`
//!
//! can share the exact same rendering pass. The two consumers see
//! byte-identical output for the same input — the parity test in the
//! guest crate asserts this against the sibling `wasi-p2-clocks`
//! fixture.
//!
//! # Public surface
//!
//! * [`inspect_component_json`] — given a Component Model binary as a
//!   byte slice, parse it and emit the JSON manifest string.
//! * [`wit_source_to_json`] — given a WIT-source string, parse it and
//!   emit the same JSON manifest string.
//!
//! Both return owned strings; the callers pick their own I/O paths
//! (native CLI writes to stdout, guest returns via a `wit_bindgen`
//! export).
//!
//! # Schema
//!
//! Rendered JSON matches the shape historically produced by
//! `wasmcm inspect --wit --format=json`:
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
//! `wit-parser` is std-based but the entry points we call
//! (`Resolve::push_str`, `Resolve::select_world`) touch only in-memory
//! strings; there is no filesystem or thread requirement.

pub mod component_json;
pub mod wit_source_json;

pub use component_json::{inspect_component_json, InspectError};
pub use wit_source_json::{wit_source_to_json, WitSourceError};

/// The default world name emitted when the caller does not supply one.
///
/// The Component Model binary has no first-class world name in the
/// wire format; the native CLI historically derived one from the input
/// file's basename (`wasi_p2_clocks.component.wasm` → `clocks`) for
/// text output. The library takes a placeholder-first stance for JSON:
/// callers that know a better name pass it in via the `world_name`
/// parameter; the guest, which has no path context, uses this default.
pub const DEFAULT_WORLD_NAME: &str = "root";

/// Package placeholder emitted by [`inspect_component_json`]. Component
/// Model binaries carry no first-class package name; both callers
/// agree on `root:component` so cross-format diffs stay stable.
pub const PLACEHOLDER_PACKAGE: &str = "root:component";
