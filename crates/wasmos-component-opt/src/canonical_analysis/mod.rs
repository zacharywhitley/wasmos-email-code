//! Canonical-ABI boundary analysis (§18, §52).
//!
//! Detects and reports patterns worth simplifying at the canonical
//! boundary. Report-only; §53 says rewrites land only after
//! individual patterns are proven equivalent.
//!
//! Patterns currently detected:
//!
//!   * `lower(lift(x))` — a component function is immediately lowered
//!     back to a core function. The core func on the outer side of
//!     the lift and the core func produced by the lower have the
//!     same effective role — potential fusion candidate.
//!   * `lift(lower(x))` — mirror of the above; less common in
//!     practice but reported for symmetry.
//!   * Multiple canonical operations sharing the exact same option
//!     set — a hint that memory/realloc dependencies are aligned and
//!     could share glue.

use serde::{Deserialize, Serialize};

use crate::ir::{
    ArenaId, CanonicalOption, Component, ComponentFunc, ComponentFuncId, CoreFunc, CoreFuncId,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanonicalAnalysisReport {
    pub redundant_lower_of_lift: Vec<RedundantBoundary>,
    pub redundant_lift_of_lower: Vec<RedundantBoundary>,
    pub option_set_clusters: Vec<OptionSetCluster>,
    pub totals: CanonicalTotals,
}

#[derive(Debug, Clone, Default, Copy, Serialize, Deserialize)]
pub struct CanonicalTotals {
    pub lifts: u32,
    pub lowers: u32,
    pub redundant_lower_of_lift: u32,
    pub redundant_lift_of_lower: u32,
    pub distinct_option_signatures: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedundantBoundary {
    pub component_func: u32,
    pub outer_core_func: u32,
    pub inner_core_func: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptionSetCluster {
    pub signature: String,
    pub canonical_ops: u32,
}

pub fn analyze(c: &Component) -> CanonicalAnalysisReport {
    let mut totals = CanonicalTotals::default();
    let mut lower_of_lift: Vec<RedundantBoundary> = Vec::new();
    let mut lift_of_lower: Vec<RedundantBoundary> = Vec::new();
    let mut option_sigs: std::collections::BTreeMap<String, u32> =
        std::collections::BTreeMap::new();

    for (_id, cf) in c.component_funcs.iter() {
        if let ComponentFunc::Lift(l) = cf {
            totals.lifts += 1;
            option_sigs
                .entry(option_signature(&l.options))
                .and_modify(|n| *n += 1)
                .or_insert(1);
        }
    }
    for (_id, cf) in c.core_funcs.iter() {
        if let CoreFunc::Lower(l) = cf {
            totals.lowers += 1;
            option_sigs
                .entry(option_signature(&l.options))
                .and_modify(|n| *n += 1)
                .or_insert(1);
        }
    }

    // lower(lift(x)): find CoreFunc::Lower whose target is a Lift.
    for (lower_cf_id, cf) in c.core_funcs.iter() {
        if let CoreFunc::Lower(l) = cf {
            if let Some(ComponentFunc::Lift(lift)) = c.component_funcs.get(l.func) {
                totals.redundant_lower_of_lift += 1;
                lower_of_lift.push(RedundantBoundary {
                    component_func: l.func.index(),
                    outer_core_func: lift.core_func.index(),
                    inner_core_func: lower_cf_id.index(),
                });
            }
        }
    }

    // lift(lower(x)): find ComponentFunc::Lift whose core_func is a Lower.
    for (comp_cf_id, cf) in c.component_funcs.iter() {
        if let ComponentFunc::Lift(l) = cf {
            if let Some(CoreFunc::Lower(lower)) = c.core_funcs.get(l.core_func) {
                totals.redundant_lift_of_lower += 1;
                lift_of_lower.push(RedundantBoundary {
                    component_func: comp_cf_id.index(),
                    outer_core_func: l.core_func.index(),
                    inner_core_func: comp_lower_inner(c, lower.func),
                });
            }
        }
    }

    let clusters: Vec<OptionSetCluster> = option_sigs
        .into_iter()
        .map(|(signature, n)| OptionSetCluster {
            signature,
            canonical_ops: n,
        })
        .collect();
    totals.distinct_option_signatures = clusters.len() as u32;

    CanonicalAnalysisReport {
        redundant_lower_of_lift: lower_of_lift,
        redundant_lift_of_lower: lift_of_lower,
        option_set_clusters: clusters,
        totals,
    }
}

fn comp_lower_inner(c: &Component, inner_component_func: ComponentFuncId) -> u32 {
    // For the reported chain, prefer the core func that would be
    // materialized if the outer lift were fused away.
    match c.component_funcs.get(inner_component_func) {
        Some(ComponentFunc::Lift(l)) => l.core_func.index(),
        _ => u32::MAX,
    }
}

fn option_signature(options: &[CanonicalOption]) -> String {
    let mut parts: Vec<String> = options
        .iter()
        .map(|o| match o {
            CanonicalOption::Utf8 => "utf8".to_string(),
            CanonicalOption::Utf16 => "utf16".to_string(),
            CanonicalOption::CompactUtf16 => "compact-utf16".to_string(),
            CanonicalOption::Memory(aid) => {
                format!("memory(a{})", crate::ir::AliasId::index(*aid))
            }
            CanonicalOption::Realloc(cf) => format!("realloc(cf{})", CoreFuncId::index(*cf)),
            CanonicalOption::PostReturn(cf) => {
                format!("post-return(cf{})", CoreFuncId::index(*cf))
            }
            CanonicalOption::Async => "async".to_string(),
            CanonicalOption::Callback(cf) => format!("callback(cf{})", CoreFuncId::index(*cf)),
            CanonicalOption::CoreType(ct) => {
                format!("core-type(ct{})", crate::ir::CoreTypeId::index(*ct))
            }
            CanonicalOption::Gc => "gc".to_string(),
        })
        .collect();
    parts.sort();
    if parts.is_empty() {
        "()".to_string()
    } else {
        parts.join(",")
    }
}

pub fn render_text(report: &CanonicalAnalysisReport) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let t = &report.totals;
    let _ = writeln!(
        out,
        "Canonical ABI: {} lift(s), {} lower(s), {} distinct option signature(s)",
        t.lifts, t.lowers, t.distinct_option_signatures
    );
    if t.redundant_lower_of_lift > 0 || t.redundant_lift_of_lower > 0 {
        let _ = writeln!(out, "\nOptimization candidates (report only per §52):");
    } else {
        let _ = writeln!(out, "\nNo redundant boundary patterns detected.");
    }
    for e in &report.redundant_lower_of_lift {
        let _ = writeln!(
            out,
            "  lower(lift(cf{})): outer core func {}, inner core func {}",
            e.component_func, e.outer_core_func, e.inner_core_func
        );
    }
    for e in &report.redundant_lift_of_lower {
        let _ = writeln!(
            out,
            "  lift(lower(cf{})): outer core func {}, inner core func {}",
            e.component_func, e.outer_core_func, e.inner_core_func
        );
    }
    if !report.option_set_clusters.is_empty() {
        let _ = writeln!(out, "\nCanonical-option clusters:");
        for c in &report.option_set_clusters {
            let _ = writeln!(
                out,
                "  {} ops share options: [{}]",
                c.canonical_ops, c.signature
            );
        }
    }
    out
}
