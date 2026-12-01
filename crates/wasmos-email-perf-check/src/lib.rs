//! Perf threshold loader + regression comparator. The integration
//! test consumes this module to run the actual benches.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

use std::fs;
use std::path::Path;

use serde::Deserialize;

/// Parsed contents of `conformance/perf-thresholds.toml`.
#[derive(Debug, Clone, Deserialize)]
pub struct Thresholds {
    /// Global regression limits.
    pub limits: Limits,
    /// Per-phase table with named benchmark baselines in milliseconds
    /// or bytes.
    #[serde(flatten)]
    pub phases: std::collections::HashMap<String, std::collections::HashMap<String, u64>>,
}

/// Global regression ceiling.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Limits {
    /// Max percent a measured run may exceed its baseline before
    /// the CI check fails.
    pub max_regression_pct: u32,
}

impl Thresholds {
    /// Load from the canonical path:
    /// `<repo>/conformance/perf-thresholds.toml`. Takes the repo
    /// root as `root`.
    pub fn load_from_root(root: &Path) -> std::io::Result<Self> {
        let path = root.join("conformance").join("perf-thresholds.toml");
        let s = fs::read_to_string(path)?;
        toml::from_str(&s).map_err(std::io::Error::other)
    }

    /// Lookup one baseline. Returns `None` for an unknown key.
    pub fn lookup(&self, phase: &str, metric: &str) -> Option<u64> {
        self.phases.get(phase)?.get(metric).copied()
    }

    /// Return the CI verdict for the given measurement.
    pub fn verdict(&self, phase: &str, metric: &str, measured: u64) -> Verdict {
        let Some(baseline) = self.lookup(phase, metric) else {
            return Verdict::UnknownMetric;
        };
        if baseline == 0 {
            return Verdict::UnknownMetric;
        }
        let ratio_pct = (measured as u128 * 100 / baseline as u128) as u32;
        let allowed = 100 + self.limits.max_regression_pct;
        if ratio_pct > allowed {
            Verdict::Regression {
                baseline,
                measured,
                allowed_pct: allowed,
                observed_pct: ratio_pct,
            }
        } else {
            Verdict::WithinBudget {
                baseline,
                measured,
                observed_pct: ratio_pct,
            }
        }
    }
}

/// Outcome of comparing one measurement against its baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Measurement is within `100 + max_regression_pct` of the
    /// baseline.
    WithinBudget {
        /// Baseline from the TOML.
        baseline: u64,
        /// Measured value.
        measured: u64,
        /// Observed percent (100 = equal to baseline).
        observed_pct: u32,
    },
    /// Measurement exceeded the allowed percent.
    Regression {
        /// Baseline from the TOML.
        baseline: u64,
        /// Measured value.
        measured: u64,
        /// Max percent of the baseline allowed.
        allowed_pct: u32,
        /// Observed percent.
        observed_pct: u32,
    },
    /// No baseline for this `(phase, metric)` tuple.
    UnknownMetric,
}

/// Elevate a vector of verdicts to pass/fail: returns `Ok(())` if
/// no `Regression` appears; otherwise a `Err(...)` carrying the
/// offending list.
pub fn fail_on_any_regression(items: &[(String, Verdict)]) -> Result<(), String> {
    let bad: Vec<&(String, Verdict)> = items
        .iter()
        .filter(|(_, v)| matches!(v, Verdict::Regression { .. }))
        .collect();
    if bad.is_empty() {
        Ok(())
    } else {
        let msgs: Vec<String> = bad
            .iter()
            .map(|(k, v)| format!("{}: {:?}", k, v))
            .collect();
        Err(msgs.join("\n"))
    }
}
