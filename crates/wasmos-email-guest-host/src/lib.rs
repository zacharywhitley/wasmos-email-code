//! Wasmtime-driven inspection of the
//! `wasmos-email-guest-reference` component.
//!
//! Loads the guest `.wasm` through the wasmtime `Component`
//! loader, enumerates the imported interface names, and returns
//! the list. The runtime-side linking of the actual
//! `wasmos:email/*` interfaces is a wasmtime integration pass that
//! requires the full host wiring tree (the host state must
//! implement `wasi` plus the five email interfaces plus
//! bindgen-generated traits). This crate establishes the
//! pre-link witness: wasmtime loads the component and identifies
//! its imports; the test asserts the expected set appears.

#![warn(missing_docs)]

pub mod invoke;
pub mod scenario;
pub use invoke::{invoke_list_accounts, LocalSummary, MinimalHost};
pub use scenario::{run_scenario, Script, ScriptedEvent, ScriptedMailbox};

use std::path::Path;

use anyhow::Result;
use wasmtime::component::{Component, ComponentExportIndex};
use wasmtime::component::types::ComponentItem;
use wasmtime::{Config, Engine};

/// Names of interfaces the component declares as imports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentImports {
    /// Interface names in the form `ns:pkg/iface@ver`.
    pub interfaces: Vec<String>,
}

impl ComponentImports {
    /// `true` when the given interface id (`ns:pkg/iface@ver`) is
    /// in the import set.
    pub fn imports(&self, id: &str) -> bool {
        self.interfaces.iter().any(|s| s == id)
    }
}

/// Load the guest component and return the enumerated imports.
/// Fails if `path` is not a valid component or if wasmtime can't
/// decode it.
pub fn inspect_imports(path: &Path) -> Result<ComponentImports> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config)?;
    let component = Component::from_file(&engine, path)?;
    let ct = component.component_type();
    let mut interfaces = Vec::new();
    for (name, item) in ct.imports(&engine) {
        match item {
            ComponentItem::ComponentInstance(_) => {
                interfaces.push(name.to_owned());
            }
            _ => {}
        }
    }
    interfaces.sort();
    interfaces.dedup();
    Ok(ComponentImports { interfaces })
}

/// Helper: silence an unused ComponentExportIndex usage; reserved
/// for the follow-on wiring pass.
#[allow(dead_code)]
fn _export_marker() -> Option<ComponentExportIndex> {
    None
}
