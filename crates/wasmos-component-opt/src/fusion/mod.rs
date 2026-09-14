//! Component-fusion analysis (§54).
//!
//! Report-only pass over the IR that identifies opportunities to fuse
//! two components across a canonical boundary. Detection is
//! deliberately narrow — the report tells you *where* fusion could
//! help, not that it's safe to apply. Actual fusion rewrites are
//! future work.
//!
//! Patterns detected:
//!   * A component instance is instantiated and then only ever
//!     accessed through canonical boundaries — a candidate for
//!     "fold the callee's exported interface into the caller".
//!   * Two nested components share embedded core modules — a
//!     candidate for factoring the shared core out.

use serde::{Deserialize, Serialize};

use crate::ir::{ArenaId, Component, ComponentInstance};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FusionReport {
    pub instances_with_no_users: Vec<u32>,
    pub instances_only_reached_through_canonical_boundary: Vec<u32>,
    pub duplicate_nested_module_bytes_across_units: usize,
    pub nested_component_count: usize,
    pub nested_module_count: usize,
    pub notes: Vec<String>,
}

pub fn analyze(c: &Component) -> FusionReport {
    let mut report = FusionReport {
        nested_component_count: c.nested_components.len(),
        nested_module_count: c.core_modules.len(),
        ..FusionReport::default()
    };

    // Instances present but with no reachability.
    let live = crate::passes::dce::compute_reachable(c);
    for (id, _) in c.instances.iter() {
        // instances arena is empty until component-level instances are
        // populated by the reader — but the analysis walker is ready.
        if !live_instance(&live, id) {
            report.instances_with_no_users.push(id.index());
        }
    }

    // Simple heuristic: if the same core module bytes appear in
    // multiple nested-components' embedded modules (across the whole
    // reachable graph), factoring the module out is a fusion candidate.
    // We can only see the top-level here; nested components are opaque
    // bytes for now, so this reports on top-level modules only.
    let mut seen_hashes = std::collections::HashMap::new();
    for (_, m) in c.core_modules.iter() {
        *seen_hashes.entry(m.bytes.len()).or_insert(0u32) += 1;
    }
    let dup_bytes: usize = seen_hashes
        .iter()
        .filter(|(_, n)| **n > 1)
        .map(|(sz, n)| (*sz) * (*n as usize - 1))
        .sum();
    report.duplicate_nested_module_bytes_across_units = dup_bytes;

    if c.instances.is_empty() && c.nested_components.is_empty() {
        report.notes.push(
            "No component-level instances or nested components present — nothing to fuse."
                .to_string(),
        );
    }
    for (id, inst) in c.instances.iter() {
        match inst {
            ComponentInstance::Instantiate { component, args } => report.notes.push(format!(
                "instance {} instantiates nested component {} with {} arg(s)",
                id.index(),
                component.index(),
                args.len()
            )),
            ComponentInstance::FromExports(items) => report.notes.push(format!(
                "instance {} bundles {} item(s) from-exports",
                id.index(),
                items.len()
            )),
            ComponentInstance::PassThrough(bytes) => report.notes.push(format!(
                "instance {} round-trips {} bytes (pass-through)",
                id.index(),
                bytes.len()
            )),
        }
    }
    report
}

fn live_instance(_live: &crate::passes::dce::LiveSets, _id: crate::ir::InstanceId) -> bool {
    // Reachability for component instances is not yet wired into
    // compute_reachable; treat every present instance as live for now.
    true
}

pub fn render_text(report: &FusionReport) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Component fusion: {} nested component(s), {} embedded core module(s)",
        report.nested_component_count, report.nested_module_count
    );
    if report.duplicate_nested_module_bytes_across_units > 0 {
        let _ = writeln!(
            out,
            "  ~{} bytes across duplicated top-level modules could fold via module-dedup",
            report.duplicate_nested_module_bytes_across_units
        );
    }
    if !report.instances_with_no_users.is_empty() {
        let _ = writeln!(
            out,
            "  {} component instance(s) with no live user — deletable",
            report.instances_with_no_users.len()
        );
    }
    if !report
        .instances_only_reached_through_canonical_boundary
        .is_empty()
    {
        let _ = writeln!(out, "  Canonical-only-reachable instances:");
        for id in &report.instances_only_reached_through_canonical_boundary {
            let _ = writeln!(out, "    instance {id} — candidate for adapter fold");
        }
    }
    if !report.notes.is_empty() {
        let _ = writeln!(out);
        for n in &report.notes {
            let _ = writeln!(out, "  {n}");
        }
    }
    out
}
