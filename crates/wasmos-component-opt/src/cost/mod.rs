//! Cost model (§55).
//!
//! Provides a `CostModel` trait plus three default implementations —
//! size, startup, and capability — so passes and pipelines can pick
//! among legal rewrites deterministically. Metabolix (§56) plugs in
//! above this trait.
//!
//! The models here are deliberately simple and rule-based. A
//! learning-based cost model is future work; the trait boundary is
//! what matters for the plan.

use serde::{Deserialize, Serialize};

use crate::ir::{Component, ComponentFunc, CoreFunc};

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    /// Encoded component size in bytes.
    pub binary_size: usize,
    /// Sum of embedded core-module bytes.
    pub core_module_bytes: usize,
    /// Number of external imports.
    pub imports: usize,
    /// Number of external exports.
    pub exports: usize,
    /// Number of canonical operations (lifts + lowers).
    pub canonical_ops: usize,
    /// Number of nested modules and components.
    pub nested_units: usize,
    /// Heuristic startup cost: instances plus half of aliases.
    pub startup_estimate: f64,
    /// Reachable-capability count from the capability analyzer.
    pub reachable_capabilities: usize,
}

pub trait CostModel {
    fn name(&self) -> &'static str;
    fn score(&self, c: &Component) -> Cost;
    /// Scalar that a pipeline can minimize.
    fn scalar(&self, cost: &Cost) -> f64;
}

pub struct SizeCostModel;
impl CostModel for SizeCostModel {
    fn name(&self) -> &'static str {
        "size"
    }
    fn score(&self, c: &Component) -> Cost {
        base_cost(c)
    }
    fn scalar(&self, cost: &Cost) -> f64 {
        cost.binary_size as f64
    }
}

pub struct StartupCostModel;
impl CostModel for StartupCostModel {
    fn name(&self) -> &'static str {
        "startup"
    }
    fn score(&self, c: &Component) -> Cost {
        base_cost(c)
    }
    fn scalar(&self, cost: &Cost) -> f64 {
        cost.startup_estimate
    }
}

pub struct CapabilityCostModel;
impl CostModel for CapabilityCostModel {
    fn name(&self) -> &'static str {
        "capability"
    }
    fn score(&self, c: &Component) -> Cost {
        base_cost(c)
    }
    fn scalar(&self, cost: &Cost) -> f64 {
        cost.reachable_capabilities as f64
    }
}

fn base_cost(c: &Component) -> Cost {
    let binary_size = crate::encode(c).map(|b| b.len()).unwrap_or(0);
    let core_module_bytes: usize = c.core_modules.iter().map(|(_, m)| m.bytes.len()).sum();
    let canonical_ops: usize = c
        .component_funcs
        .iter()
        .filter(|(_, cf)| matches!(cf, ComponentFunc::Lift(_)))
        .count()
        + c.core_funcs
            .iter()
            .filter(|(_, cf)| matches!(cf, CoreFunc::Lower(_)))
            .count();
    let nested_units = c.core_modules.len() + c.nested_components.len();
    let startup_estimate =
        c.core_instances.len() as f64 + (c.aliases.len() as f64) * 0.5 + canonical_ops as f64;
    let live = crate::passes::dce::compute_reachable(c);
    let reachable_capabilities = live.imports.len();
    Cost {
        binary_size,
        core_module_bytes,
        imports: c.imports.len(),
        exports: c.exports.len(),
        canonical_ops,
        nested_units,
        startup_estimate,
        reachable_capabilities,
    }
}

pub fn render_text(name: &str, cost: &Cost, scalar: f64) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "Cost model: {name}");
    let _ = writeln!(out);
    let _ = writeln!(out, "  binary bytes:                {}", cost.binary_size);
    let _ = writeln!(
        out,
        "  embedded core-module bytes:  {}",
        cost.core_module_bytes
    );
    let _ = writeln!(out, "  imports:                     {}", cost.imports);
    let _ = writeln!(out, "  exports:                     {}", cost.exports);
    let _ = writeln!(out, "  canonical ops (lift+lower):  {}", cost.canonical_ops);
    let _ = writeln!(out, "  nested units:                {}", cost.nested_units);
    let _ = writeln!(
        out,
        "  startup estimate:            {:.2}",
        cost.startup_estimate
    );
    let _ = writeln!(
        out,
        "  reachable capabilities:      {}",
        cost.reachable_capabilities
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "  scalar to minimize:          {scalar:.2}");
    out
}
