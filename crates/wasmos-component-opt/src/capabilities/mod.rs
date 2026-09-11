//! Capability analysis (§20).
//!
//! Classifies every component import as *reachable* (some external
//! export depends on it) or *unreachable* (an unused capability the
//! host is forced to grant). Backs `component-opt capabilities`.

use serde::{Deserialize, Serialize};

use crate::ir::{Component, ComponentTypeRef, TypeBounds};
use crate::passes::dce::compute_reachable;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityReport {
    pub imports: Vec<CapabilityEntry>,
    pub totals: CapabilityTotals,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct CapabilityTotals {
    pub reachable: u32,
    pub unreachable: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityEntry {
    pub id: u32,
    pub name: String,
    pub kind: String,
    pub reachable: bool,
}

pub fn analyze(c: &Component) -> CapabilityReport {
    use crate::ir::ArenaId;
    let live = compute_reachable(c);
    let mut entries = Vec::with_capacity(c.imports.len());
    let mut totals = CapabilityTotals::default();
    for (id, imp) in c.imports.iter() {
        let reachable = live.imports.contains(&id);
        if reachable {
            totals.reachable += 1;
        } else {
            totals.unreachable += 1;
        }
        entries.push(CapabilityEntry {
            id: id.index(),
            name: imp.name.clone(),
            kind: describe_kind(&imp.type_ref).to_string(),
            reachable,
        });
    }
    CapabilityReport {
        imports: entries,
        totals,
    }
}

fn describe_kind(t: &ComponentTypeRef) -> &'static str {
    match t {
        ComponentTypeRef::Module(_) => "module",
        ComponentTypeRef::Func(_) => "func",
        ComponentTypeRef::Value(_) => "value",
        ComponentTypeRef::Type(TypeBounds::Eq(_)) => "type (eq)",
        ComponentTypeRef::Type(TypeBounds::SubResource) => "type (sub-resource)",
        ComponentTypeRef::Instance(_) => "instance",
        ComponentTypeRef::Component(_) => "component",
    }
}

pub fn render_text(report: &CapabilityReport) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "Required component imports\n");
    for e in &report.imports {
        if e.reachable {
            let _ = writeln!(out, "  {} ({})", e.name, e.kind);
        }
    }
    let _ = writeln!(out, "\nUnreachable component imports\n");
    for e in &report.imports {
        if !e.reachable {
            let _ = writeln!(out, "  {} ({})", e.name, e.kind);
        }
    }
    let _ = writeln!(
        out,
        "\nSummary: {} required, {} unreachable of {} total",
        report.totals.reachable,
        report.totals.unreachable,
        report.totals.reachable + report.totals.unreachable
    );
    out
}
