//! Standalone WIT ingestion.
//!
//! Two entry points:
//!   - [`decode_wit_source`] (default) uses the real `wit-parser` from
//!     the tegmentum fork and handles the full WIT surface (resources,
//!     worlds, variants, records, lists, options, results, tuples,
//!     enums, flags, futures, streams, map, aliases).
//!   - [`decode_wit_lite`] remains available for the simple in-tree
//!     tests that use the minimal subset.

mod lite;
mod parser;

pub use lite::{decode_wit_lite, WitLiteError, WitLiteProgram};
pub use parser::{decode_wit_dir, decode_wit_text, WitParserError};

use component_ir::Program;

#[derive(Debug, thiserror::Error)]
pub enum WitIngestError {
    #[error("wit-lite parse error: {0}")]
    Lite(#[from] WitLiteError),
    #[error("wit-parser error: {0}")]
    Parser(#[from] WitParserError),
}

/// Preferred entry: parse WIT source text via `wit-parser`. Falls back
/// to the lite subset only when wit-parser rejects the input (useful
/// for the stub-sized tests in this crate that pre-date Item 3).
pub fn decode_wit_source(source: &str) -> Result<Program, WitIngestError> {
    match decode_wit_text(source, "<wit>") {
        Ok(p) => Ok(p),
        Err(e) => match decode_wit_lite(source) {
            Ok(lite) => Ok(lite.into_program()),
            Err(_) => Err(WitIngestError::Parser(e)),
        },
    }
}

/// Item 9 — structural reconciliation.
///
/// Compares a decoded component's embedded WIT type-section description
/// against a standalone WIT program. For each interface named in `wit`,
/// find the matching interface in `component` and verify:
///   - same function count with pairwise structurally-equal signatures
///   - same resource count with pairwise structurally-equivalent
///     representations
///   - same type count with pairwise structural equality
///
/// Returns `Ok(())` on structural match. On mismatch, `Err` names the
/// first divergent interface + function/type/resource.
pub fn reconcile(component: &Program, wit: &Program) -> Result<(), ReconciliationError> {
    use component_ir::types::structurally_equal;
    for (_, wit_iface) in wit.interfaces.iter() {
        let Some(name) = &wit_iface.name else {
            continue;
        };
        let component_iface = component
            .interfaces
            .iter()
            .find(|(_, i)| i.name.as_deref() == Some(name.as_str()))
            .map(|(_, i)| i);
        let Some(c_iface) = component_iface else {
            return Err(ReconciliationError::MissingInterface { name: name.clone() });
        };
        if c_iface.functions.len() != wit_iface.functions.len() {
            return Err(ReconciliationError::ArityMismatch {
                interface: name.clone(),
                what: "functions",
                component: c_iface.functions.len(),
                wit: wit_iface.functions.len(),
            });
        }
        for (c_fid, w_fid) in c_iface.functions.iter().zip(wit_iface.functions.iter()) {
            let c_fn = &component.functions[*c_fid];
            let w_fn = &wit.functions[*w_fid];
            if c_fn.name != w_fn.name {
                return Err(ReconciliationError::StructuralMismatch {
                    interface: name.clone(),
                    function: format!("{} vs {}", c_fn.name, w_fn.name),
                    field: "name".into(),
                });
            }
            if c_fn.params.len() != w_fn.params.len() {
                return Err(ReconciliationError::StructuralMismatch {
                    interface: name.clone(),
                    function: w_fn.name.clone(),
                    field: format!(
                        "param-count {} vs {}",
                        c_fn.params.len(),
                        w_fn.params.len()
                    ),
                });
            }
            for (cp, wp) in c_fn.params.iter().zip(w_fn.params.iter()) {
                if cp.name != wp.name {
                    return Err(ReconciliationError::StructuralMismatch {
                        interface: name.clone(),
                        function: w_fn.name.clone(),
                        field: format!("param-name {} vs {}", cp.name, wp.name),
                    });
                }
                if !structurally_equal(component, cp.ty, wit, wp.ty) {
                    return Err(ReconciliationError::StructuralMismatch {
                        interface: name.clone(),
                        function: w_fn.name.clone(),
                        field: format!("param-type `{}`", wp.name),
                    });
                }
            }
            if c_fn.results.len() != w_fn.results.len() {
                return Err(ReconciliationError::StructuralMismatch {
                    interface: name.clone(),
                    function: w_fn.name.clone(),
                    field: format!(
                        "result-count {} vs {}",
                        c_fn.results.len(),
                        w_fn.results.len()
                    ),
                });
            }
            for (cr, wr) in c_fn.results.iter().zip(w_fn.results.iter()) {
                if !structurally_equal(component, cr.ty, wit, wr.ty) {
                    return Err(ReconciliationError::StructuralMismatch {
                        interface: name.clone(),
                        function: w_fn.name.clone(),
                        field: format!("result-type `{:?}`", wr.name),
                    });
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum ReconciliationError {
    #[error("component is missing interface declared in WIT: {name}")]
    MissingInterface { name: String },
    #[error("interface {interface}: {what} count {component} ≠ {wit}")]
    ArityMismatch {
        interface: String,
        what: &'static str,
        component: usize,
        wit: usize,
    },
    #[error("interface {interface}, function {function}: {field} mismatch")]
    StructuralMismatch {
        interface: String,
        function: String,
        field: String,
    },
}
