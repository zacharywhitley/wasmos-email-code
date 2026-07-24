//! Text (WIT source) emission for a parsed Component Model binary.
//!
//! Extracted from `wasmcm-cli/src/wit.rs` (the `emit` / `emit_import`
//! / `emit_export` chain). The instance-body walker plus every
//! value-type / func-signature helper has been factored out to
//! [`crate::ir_helpers`] and is shared with the JSON emitter — so the
//! two renderers now agree on nested-type shapes by construction.
//!
//! # Public surface
//!
//! * [`inspect_component_text`] — parse a component binary and return
//!   the WIT source string.
//! * [`emit`] — pure function on the IR, exposed so the CLI can reuse
//!   it after doing its own basename-derived world-name computation.
//!
//! # Kebab-case sanitization
//!
//! [`sanitize_kebab`] is public because the CLI's basename-derived
//! world name has to go through the same normalization before it lands
//! in the WIT `world <name> { .. }` line — otherwise a bad basename
//! would emit a WIT file that fails to round-trip through a parser.

use core::fmt::Write as _;

use wasmcm_ir::{Component, Export, ExternType, Import, TypeDef};

use crate::ir_helpers::{
    emit_func_sig, emit_instance_body, extern_name_ref, resolve_instance_body, resolve_type,
};
use crate::InspectError;

/// Parse a Component Model binary and emit the WIT source text for
/// its declared world.
///
/// `world_name` is threaded into the `world <name> { .. }` line;
/// pass `None` to use [`crate::DEFAULT_WORLD_NAME`]. The parity test
/// in the guest crate calls with `None`; the native CLI passes the
/// file-basename-derived name.
///
/// # Errors
///
/// Returns [`InspectError::Parse`] if [`wasmcm_parser::parse`] fails.
pub fn inspect_component_text(
    bytes: &[u8],
    world_name: Option<&str>,
) -> Result<String, InspectError> {
    let component = wasmcm_parser::parse(bytes)?;
    let name = world_name.unwrap_or(crate::DEFAULT_WORLD_NAME);
    Ok(emit(name, &component))
}

/// Emit the full WIT source document as a `String` — pure function on
/// the IR so it can be exercised by unit tests without an on-disk
/// fixture.
#[must_use]
pub fn emit(world_name: &str, c: &Component) -> String {
    let mut out = String::new();
    // Package header: `root:component` is a valid, distinctive
    // placeholder — the wasm has no package name of its own to steal.
    let _ = writeln!(out, "package root:component;");
    let _ = writeln!(out);

    if c.features_used != wasmcm_ir::FeatureSet::new() {
        // The IR carries a ledger of deferred features seen during
        // parse. Surface them as a comment so a reader knows why some
        // items may be missing from the body.
        let _ = writeln!(out, "// features-used: {:?}", c.features_used);
    }

    let _ = writeln!(out, "world {world_name} {{");

    for imp in &c.imports {
        emit_import(&mut out, c, imp);
    }
    if !c.imports.is_empty() && !c.exports.is_empty() {
        let _ = writeln!(out);
    }
    for exp in &c.exports {
        emit_export(&mut out, c, exp);
    }

    let _ = writeln!(out, "}}");
    out
}

/// A single top-level `import` line — the body may inline an
/// `interface { .. }` block when the referenced type is an
/// `instancetype`, or degrade to `// unsupported:` on cases we don't
/// cover.
fn emit_import(out: &mut String, c: &Component, imp: &Import) {
    let name = extern_name_ref(&imp.name);
    match &imp.ty {
        ExternType::Instance(idx) => match resolve_instance_body(c, *idx) {
            Some(body) => {
                let _ = writeln!(out, "  import {name}: interface {{");
                emit_instance_body(out, c, body, "    ");
                let _ = writeln!(out, "  }}");
            }
            None => {
                let _ = writeln!(out, "  import {name};");
            }
        },
        ExternType::Func(idx) => match resolve_type(c, *idx) {
            Some(TypeDef::Func(f)) => {
                let mut sig = String::new();
                emit_func_sig(&mut sig, c, &[], f);
                let _ = writeln!(out, "  import {name}: func{sig};");
            }
            _ => {
                let _ = writeln!(out, "  import {name}; // func-type unresolved");
            }
        },
        ExternType::Type(_) | ExternType::Component(_) => {
            let _ = writeln!(
                out,
                "  import {name}; // unsupported: type-import-alias projection"
            );
        }
        ExternType::CoreModule(_) => {
            let _ = writeln!(out, "  import {name}; // unsupported: core-module import");
        }
        ExternType::Value(_) => {
            let _ = writeln!(out, "  import {name}; // unsupported: value import");
        }
    }
}

/// Companion to [`emit_import`] — export lines. Uses the recorded
/// `ascribed` extern-type when present, otherwise falls back on the
/// `target` sort.
fn emit_export(out: &mut String, c: &Component, exp: &Export) {
    let name = extern_name_ref(&exp.name);
    let ty_hint = exp.ascribed.as_ref();
    match ty_hint {
        Some(ExternType::Instance(idx)) => match resolve_instance_body(c, *idx) {
            Some(body) => {
                let _ = writeln!(out, "  export {name}: interface {{");
                emit_instance_body(out, c, body, "    ");
                let _ = writeln!(out, "  }}");
            }
            None => {
                let _ = writeln!(out, "  export {name};");
            }
        },
        Some(ExternType::Func(idx)) => match resolve_type(c, *idx) {
            Some(TypeDef::Func(f)) => {
                let mut sig = String::new();
                emit_func_sig(&mut sig, c, &[], f);
                let _ = writeln!(out, "  export {name}: func{sig};");
            }
            _ => {
                let _ = writeln!(out, "  export {name};");
            }
        },
        Some(ExternType::Type(_) | ExternType::Component(_)) => {
            let _ = writeln!(
                out,
                "  export {name}; // unsupported: type/component projection"
            );
        }
        Some(ExternType::CoreModule(_) | ExternType::Value(_)) => {
            let _ = writeln!(out, "  export {name}; // unsupported: core/value export");
        }
        None => {
            let _ = writeln!(out, "  export {name};");
        }
    }
}

/// Round-trip a proposed WIT identifier through `wit_parser::validate_id`
/// plus a lowercase-kebab guard so the result matches what a downstream
/// parser will accept as a bare identifier.
#[must_use]
pub fn valid_kebab(s: &str) -> bool {
    wit_parser::validate_id(s).is_ok()
        && s.chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
}

/// Normalize an arbitrary basename into a WIT-safe lowercase-kebab
/// identifier. Empties fall back to `"root"`.
#[must_use]
pub fn sanitize_kebab(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "root".into()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_component_emits_a_world_block() {
        let c = Component::empty(0);
        let out = emit("root", &c);
        assert!(out.contains("world root {"));
        assert!(out.contains("package root:component"));
    }

    #[test]
    fn sanitize_kebab_lowercases_and_replaces() {
        assert_eq!(sanitize_kebab("Something-Weird!"), "something-weird");
        assert_eq!(sanitize_kebab(""), "root");
        assert_eq!(sanitize_kebab("---"), "root");
    }
}
