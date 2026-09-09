//! Plain-text summary emission for a parsed Component Model binary
//! (the `wasmcm inspect <component.wasm>` — no `--wit` — output shape).
//!
//! Extracted from `wasmcm-cli/src/main.rs`'s `print_summary` +
//! `print_name_group` chain. Behavior is byte-identical to the
//! historical CLI output.
//!
//! # Path label
//!
//! The first line reads `component <path-label>`. The native CLI
//! renders `<path-label>` from the input file path; the guest has no
//! path context and passes a fixed placeholder. The parity test uses
//! the CLI's `inspect --label=<component>` flag to force both sides
//! to the same first line.
//!
//! # Byte count
//!
//! `size: N bytes` reflects the input byte-slice length — an
//! externally-observable quantity that the guest can compute from its
//! `Vec<u8>` param, so both sides always agree.

use core::fmt::Write as _;

use wasmcm_ir::Component;

use crate::component_json::InspectError;

/// Parse a Component Model binary and return the plain-text summary
/// string. Same shape as `wasmcm inspect <component.wasm>`.
///
/// `path_label` becomes the trailing token on the first line
/// (`component <path-label>`). Pass a filesystem path from the CLI,
/// or a stable placeholder like `"<component>"` from the guest.
///
/// # Errors
///
/// Returns [`InspectError::Parse`] if [`wasmcm_parser::parse`] fails.
pub fn inspect_component_summary(bytes: &[u8], path_label: &str) -> Result<String, InspectError> {
    let component = wasmcm_parser::parse(bytes)?;
    Ok(render_summary(path_label, bytes.len(), &component))
}

/// Emit the summary body for an already-parsed component. Pure
/// function on the IR so unit tests can exercise it without parsing.
#[must_use]
pub fn render_summary(path_label: &str, size: usize, c: &Component) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "component {path_label}");

    write_name_group(
        &mut out,
        "imports",
        c.imports.iter().map(|i| i.name.name.as_ref()),
    );
    write_name_group(
        &mut out,
        "exports",
        c.exports.iter().map(|e| e.name.name.as_ref()),
    );

    let nested = c.components.len();
    let _ = writeln!(out, "  core-modules: {}", c.core_modules.len());
    let _ = writeln!(out, "  nested-components: {nested}");
    let _ = writeln!(out, "  canonical-functions: {}", c.canon.len());
    let _ = writeln!(out, "  types: {}", c.types.len());
    let _ = writeln!(out, "  size: {size} bytes");
    out
}

fn write_name_group<'a, I>(out: &mut String, label: &str, names: I)
where
    I: IntoIterator<Item = &'a str>,
{
    let mut collected: Vec<&str> = names.into_iter().collect();
    collected.sort_unstable();
    let n = collected.len();
    if n == 0 {
        let _ = writeln!(out, "  {label}: 0");
        return;
    }
    let _ = writeln!(out, "  {label} ({n}):");
    for name in collected {
        let _ = writeln!(out, "    {name}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_component_summary_shape() {
        let c = Component::empty(0);
        let out = render_summary("<component>", 42, &c);
        assert!(out.starts_with("component <component>\n"));
        assert!(out.contains("imports: 0"));
        assert!(out.contains("exports: 0"));
        assert!(out.contains("size: 42 bytes"));
    }
}
