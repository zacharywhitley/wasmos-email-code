//! JSON emission for a parsed Component Model binary.
//!
//! The walker helpers (`emit_instance_body`, `emit_func_sig`,
//! `render_valtype`, `render_defvaltype`, `prim_name`,
//! `extern_name_ref`, `resolve_*`) live in
//! [`crate::ir_helpers`] — shared by the JSON emitter here and the
//! text emitter in [`crate::component_text`]. Behavior is
//! byte-identical to the historical CLI output.
//!
//! Coverage matches the CLI: primitive types, records, variants,
//! enums, flags, tuples, list, option, result, own/borrow. Deferred
//! `defvaltype`s (`stream`, `future`, `map`, `fixed-length list`,
//! `error-context` in valtype position) render as `/* unsupported: */`
//! comments — the caller is expected to consume `features_used` off
//! the IR to flag them.

use wasmcm_ir::{Component, Export, ExternType, Import};

use crate::ir_helpers::{
    emit_func_sig, emit_instance_body, extern_name_ref, resolve_func, resolve_instance_body,
};
use crate::{DEFAULT_WORLD_NAME, PLACEHOLDER_PACKAGE};

/// Errors returned by [`inspect_component_json`].
#[derive(thiserror::Error, Debug)]
pub enum InspectError {
    /// Wrapped `wasmcm_parser::parse` failure.
    #[error(transparent)]
    Parse(#[from] wasmcm_parser::ParseError),
}

/// Parse a Component Model binary and emit its declared world as the
/// JSON manifest string.
///
/// `world_name` is threaded into the top-level `"world"` field; pass
/// `None` to use [`DEFAULT_WORLD_NAME`]. The parity test in the guest
/// crate calls with `None`; the native CLI passes the file-basename-
/// derived name.
///
/// # Errors
///
/// Returns [`InspectError::Parse`] if [`wasmcm_parser::parse`] fails.
pub fn inspect_component_json(
    bytes: &[u8],
    world_name: Option<&str>,
) -> Result<String, InspectError> {
    let component = wasmcm_parser::parse(bytes)?;
    let name = world_name.unwrap_or(DEFAULT_WORLD_NAME);
    Ok(emit_json(name, &component))
}

/// Emit the JSON manifest for an already-parsed component. Pure
/// function on the IR so it can be exercised without hitting the
/// parser.
#[must_use]
pub fn emit_json(world_name: &str, c: &Component) -> String {
    let imports: Vec<ExternEntry> = c.imports.iter().map(|i| classify_import(c, i)).collect();
    let exports: Vec<ExternEntry> = c.exports.iter().map(|e| classify_export(c, e)).collect();

    let value = serde_json::json!({
        "world": world_name,
        "package": PLACEHOLDER_PACKAGE,
        "imports": imports.iter().map(entry_to_json).collect::<Vec<_>>(),
        "exports": exports.iter().map(entry_to_json).collect::<Vec<_>>(),
    });
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| String::from("{}"))
}

/// Structured description of a single top-level extern (`import` or
/// `export` at world scope).
struct ExternEntry {
    name: String,
    kind: &'static str,
    signature: String,
}

fn entry_to_json(e: &ExternEntry) -> serde_json::Value {
    serde_json::json!({
        "name": e.name,
        "kind": e.kind,
        "signature": e.signature,
    })
}

fn classify_import(c: &Component, imp: &Import) -> ExternEntry {
    let name = extern_name_ref(&imp.name);
    match &imp.ty {
        ExternType::Instance(idx) => {
            let signature = match resolve_instance_body(c, *idx) {
                Some(body) => {
                    let mut buf = String::new();
                    buf.push_str("interface {\n");
                    emit_instance_body(&mut buf, c, body, "  ");
                    buf.push('}');
                    buf
                }
                None => String::from("interface {}"),
            };
            ExternEntry {
                name,
                kind: "instance",
                signature,
            }
        }
        ExternType::Func(idx) => {
            let signature = match resolve_func(c, *idx) {
                Some(f) => {
                    let mut sig = String::from("func");
                    emit_func_sig(&mut sig, c, &[], f);
                    sig
                }
                None => String::from("func()"),
            };
            ExternEntry {
                name,
                kind: "func",
                signature,
            }
        }
        ExternType::Type(_) => ExternEntry {
            name,
            kind: "type",
            signature: String::from("type"),
        },
        ExternType::Component(_) => ExternEntry {
            name,
            kind: "component",
            signature: String::from("component"),
        },
        ExternType::CoreModule(_) => ExternEntry {
            name,
            kind: "core-module",
            signature: String::from("core-module"),
        },
        ExternType::Value(_) => ExternEntry {
            name,
            kind: "value",
            signature: String::from("value"),
        },
    }
}

fn classify_export(c: &Component, exp: &Export) -> ExternEntry {
    let name = extern_name_ref(&exp.name);
    match exp.ascribed.as_ref() {
        Some(ExternType::Instance(idx)) => {
            let signature = match resolve_instance_body(c, *idx) {
                Some(body) => {
                    let mut buf = String::new();
                    buf.push_str("interface {\n");
                    emit_instance_body(&mut buf, c, body, "  ");
                    buf.push('}');
                    buf
                }
                None => String::from("interface {}"),
            };
            ExternEntry {
                name,
                kind: "instance",
                signature,
            }
        }
        Some(ExternType::Func(idx)) => {
            let signature = match resolve_func(c, *idx) {
                Some(f) => {
                    let mut sig = String::from("func");
                    emit_func_sig(&mut sig, c, &[], f);
                    sig
                }
                None => String::from("func()"),
            };
            ExternEntry {
                name,
                kind: "func",
                signature,
            }
        }
        Some(ExternType::Type(_)) => ExternEntry {
            name,
            kind: "type",
            signature: String::from("type"),
        },
        Some(ExternType::Component(_)) => ExternEntry {
            name,
            kind: "component",
            signature: String::from("component"),
        },
        Some(ExternType::CoreModule(_)) => ExternEntry {
            name,
            kind: "core-module",
            signature: String::from("core-module"),
        },
        Some(ExternType::Value(_)) => ExternEntry {
            name,
            kind: "value",
            signature: String::from("value"),
        },
        None => ExternEntry {
            name,
            kind: "unknown",
            signature: String::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_component_json_shape() {
        let c = Component::empty(0);
        let out = emit_json("root", &c);
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        assert_eq!(parsed["world"], "root");
        assert_eq!(parsed["package"], "root:component");
        assert_eq!(parsed["imports"].as_array().unwrap().len(), 0);
        assert_eq!(parsed["exports"].as_array().unwrap().len(), 0);
    }
}
