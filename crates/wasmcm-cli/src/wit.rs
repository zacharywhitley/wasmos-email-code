//! `wasmcm inspect --wit` — render a component's declared world as
//! WIT source text.
//!
//! The heavy lifting (both the JSON and text emitters, plus every
//! shared IR-walk helper) lives in [`wasmcm_tools_core`] so the
//! `wasmcm-tools-guest` component and the native CLI share a single
//! source of truth. This module is now a thin path-and-basename
//! wrapper: it reads the file, derives a plausible world name from
//! its basename, and forwards to the tools-core entry points.
//!
//! # Kebab-case sanitization
//!
//! Basename → world name goes through [`world_name_from_path`]:
//!
//! * strip `.component.wasm` / `.wasm` suffix,
//! * pick the last `_`-delimited segment
//!   (`wasi_p2_clocks` → `clocks`),
//! * round-trip via
//!   [`wasmcm_tools_core::component_text::valid_kebab`], falling back
//!   to [`wasmcm_tools_core::component_text::sanitize_kebab`] on
//!   rejection.

use std::path::Path;

/// Public entry point: read `path`, parse it, and print WIT source
/// derived from the component's declared world to stdout.
///
/// `world_override` — when `Some`, forces the WIT `world <name> { .. }`
/// line to the caller-supplied name (used by the guest parity test
/// so its default-world output matches ours byte-for-byte). When
/// `None`, the world name derives from the input file's basename.
///
/// # Errors
///
/// Returns a [`WitError`] on IO failures or if the underlying
/// [`wasmcm_parser::parse`] call fails.
pub fn print_wit(path: &Path, world_override: Option<&str>) -> Result<(), WitError> {
    let bytes = std::fs::read(path)?;
    let world_name = match world_override {
        Some(n) => n.to_owned(),
        None => world_name_from_path(path),
    };
    let source = wasmcm_tools_core::inspect_component_text(&bytes, Some(&world_name))?;
    print!("{source}");
    Ok(())
}

/// JSON sibling of [`print_wit`]. Emits a compact manifest with the
/// same import/export naming/kind/signature information the text
/// renderer carries, but as JSON — suitable for cross-language
/// consumers (see `adapters/endive/…/WitIntrospector`) that shouldn't
/// have to link `wit-parser` themselves.
///
/// Delegates to [`wasmcm_tools_core::inspect_component_json`] so the
/// native binary and the `wasmcm-tools-guest` component (which
/// exports the same routine over `wasmos:tools/introspection`) can
/// never disagree on the JSON shape.
///
/// # Errors
///
/// Same as [`print_wit`].
pub fn print_wit_json(path: &Path, world_override: Option<&str>) -> Result<(), WitError> {
    let bytes = std::fs::read(path)?;
    let world_name = match world_override {
        Some(n) => n.to_owned(),
        None => world_name_from_path(path),
    };
    let json = wasmcm_tools_core::inspect_component_json(&bytes, Some(&world_name))?;
    println!("{json}");
    Ok(())
}

/// Error surface for `--wit` emission.
///
/// Kept `pub(crate)`-visible for the parent [`crate::WasmcmError`]
/// wrapper to `From`-lift.
#[derive(thiserror::Error, Debug)]
pub enum WitError {
    /// Underlying `wasmcm_parser::parse` failed.
    #[error(transparent)]
    Parse(#[from] wasmcm_parser::ParseError),
    /// File read failed.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

// `wasmcm_tools_core::InspectError` currently wraps only a parser
// error, but we lift it via its own arm so future variants can grow
// without silent aliasing.
impl From<wasmcm_tools_core::InspectError> for WitError {
    fn from(e: wasmcm_tools_core::InspectError) -> Self {
        match e {
            wasmcm_tools_core::InspectError::Parse(p) => WitError::Parse(p),
        }
    }
}

/// Derive a plausible world name from the input file's basename.
///
/// `wasi_p2_clocks.component.wasm` → `clocks`; falls back to `root`
/// if no useful stem is available.
pub(crate) fn world_name_from_path(path: &Path) -> String {
    let stem = path.file_name().and_then(|s| s.to_str()).unwrap_or("root");
    // Strip `.component.wasm` / `.wasm` suffixes.
    let stem = stem
        .strip_suffix(".component.wasm")
        .or_else(|| stem.strip_suffix(".wasm"))
        .unwrap_or(stem);
    // `wasi_p2_clocks` → last underscore-delimited segment.
    let short = stem.rsplit('_').next().unwrap_or(stem);
    if wasmcm_tools_core::component_text::valid_kebab(short) {
        short.to_owned()
    } else {
        wasmcm_tools_core::component_text::sanitize_kebab(short)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn kebab_from_stem() {
        assert_eq!(
            world_name_from_path(&PathBuf::from("wasi_p2_clocks.component.wasm")),
            "clocks"
        );
        assert_eq!(world_name_from_path(&PathBuf::from("foo.wasm")), "foo");
        assert_eq!(
            world_name_from_path(&PathBuf::from("Something-Weird!.wasm")),
            "something-weird"
        );
    }
}
