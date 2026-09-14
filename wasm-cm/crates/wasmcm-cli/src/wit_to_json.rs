//! `wasmcm wit-to-json` — parse WIT source (from stdin or a file
//! path) and emit the same JSON manifest schema as `inspect --wit
//! --format=json`.
//!
//! The intended consumer is the Java `WitIntrospector.fromWitSource`
//! helper: Java shells out to this subcommand instead of linking
//! `wit-parser` into the JVM. That keeps the Rust CLI as the sole
//! owner of `wit-parser` and lets Java express expected-world specs
//! in raw WIT text, not just the `WorldManifest` DTO.
//!
//! # Input modes
//!
//! * `--input=stdin` — read WIT source verbatim from stdin, feed it
//!   through [`wit_parser::Resolve::push_str`]. This does *not*
//!   touch the filesystem, so transitive `use` clauses across
//!   packages will not resolve (see limitations).
//! * `--input=<path>` — delegate to [`wit_parser::Resolve::push_path`],
//!   which honors a `deps/` tree next to the file.
//!
//! # World selection
//!
//! `--world <name>` picks a specific world; omitted, the module
//! defers to [`wit_parser::Resolve::select_world`] with `None` — that
//! succeeds when the package contains exactly one world and errors
//! otherwise with a listing.
//!
//! # Output
//!
//! Byte-for-shape identical to what `inspect --wit --format=json`
//! emits for the equivalent component:
//!
//! ```json
//! {
//!   "world":   "<world name from the WIT>",
//!   "package": "<ns:pkg[@ver]>",
//!   "imports": [{"name": "…", "kind": "instance|func|type", "signature": "…"}],
//!   "exports": [ ... same shape ... ]
//! }
//! ```
//!
//! Signature strings intentionally mirror the IR-side renderer in
//! `wit.rs` so a round-trip diff (WIT → JSON via this path, wasm →
//! JSON via `inspect --wit --format=json`) has a fighting chance of
//! being textually equal for the primitive-func / simple-interface
//! surface both renderers agree on.
//!
//! # Limitations
//!
//! The stdin form only accepts *self-contained* WIT: any `use`
//! clause pulling from a sibling package will fail during
//! [`wit_parser::Resolve::push_str`] because there is no filesystem
//! lookup path. Callers with a WIT tree that has transitive `use`
//! deps should pass `--input=<file-in-a-tree>` (the file's parent
//! `deps/` will be searched by wit-parser) or use the existing
//! `validate --against <wit-tree>` flow that already accepts a
//! directory root.

use std::io::Read;
use std::path::PathBuf;

use wit_parser::Resolve;

use wasmcm_tools_core::wit_source_json;

/// Argument container for [`run`] — mirrors the CLI flag grammar
/// (`--input=stdin` | `--input=<path>`).
pub enum Input {
    Stdin,
    Path(PathBuf),
}

/// Error surface for `wit-to-json`. Kept separate from `WitError` /
/// `AgainstError` so the exit-code mapping in `main.rs` can route
/// each independently.
#[derive(thiserror::Error, Debug)]
pub enum WitToJsonError {
    /// File read (or stdin drain) failed.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// `wit-parser` rejected the source text.
    #[error("wit parse: {0}")]
    WitParse(String),
    /// `wit-parser` succeeded but no unique world could be selected —
    /// typically "package has more than one world; pass `--world`".
    #[error("wit world: {0}")]
    WorldSelect(String),
}

/// Public entry point: parse the requested input, select a world,
/// and print the JSON manifest to stdout.
///
/// Both branches delegate the JSON shape to
/// [`wasmcm_tools_core::wit_source_json`]. The `Input::Stdin` branch
/// uses [`wasmcm_tools_core::wit_source_to_json`] end-to-end (no
/// filesystem needed). The `Input::Path` branch runs `push_path`
/// itself — the CLI wants the `deps/` tree lookup — then hands the
/// resolved [`Resolve`] + [`wit_parser::WorldId`] to
/// [`wit_source_json::emit_json`] so both paths share the same
/// signature-rendering pass.
pub fn run(input: Input, world_choice: Option<&str>) -> Result<(), WitToJsonError> {
    match input {
        Input::Stdin => {
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            let json = wasmcm_tools_core::wit_source_to_json(&buf, world_choice)?;
            println!("{json}");
            Ok(())
        }
        Input::Path(path) => {
            let mut resolve = Resolve::default();
            let (pkg_id, _sources) = resolve
                .push_path(&path)
                .map_err(|e| WitToJsonError::WitParse(format!("{e:#}")))?;
            let world_id = resolve
                .select_world(&[pkg_id], world_choice)
                .map_err(|e| WitToJsonError::WorldSelect(format!("{e:#}")))?;
            let json = wit_source_json::emit_json(&resolve, world_id);
            println!("{json}");
            Ok(())
        }
    }
}

// `wasmcm_tools_core::WitSourceError` mirrors the two non-IO variants
// this module needs to expose; lift each explicitly so future variants
// on either side surface as compile errors.
impl From<wasmcm_tools_core::WitSourceError> for WitToJsonError {
    fn from(e: wasmcm_tools_core::WitSourceError) -> Self {
        match e {
            wasmcm_tools_core::WitSourceError::WitParse(m) => WitToJsonError::WitParse(m),
            wasmcm_tools_core::WitSourceError::WorldSelect(m) => WitToJsonError::WorldSelect(m),
        }
    }
}

#[cfg(test)]
mod tests {
    // Rendering coverage moved to
    // `wasmcm-tools-core/src/wit_source_json.rs` unit tests. The CLI
    // side just delegates; the tests that used to live here were
    // exercising `emit_json` — same code, one hop away.
}
