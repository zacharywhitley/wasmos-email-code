//! §63 CLI + §64 Planner-diagnostics rendering.
//!
//! Pure text-shape emitters — nothing writes stdout here; the
//! caller collects the string, colorizes if it wants, and
//! prints. Keeps the adapter free of any TTY or terminal
//! detection dependency.

use crate::{
    scoring::{pick_lowest_score, CandidateCost, ScoringPolicy},
    ComponentMetadata, DeviceDescriptor,
};

/// Row of the `cognition engines` table.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnginesRow {
    /// Engine short name — `"openvino"`, `"ort"`, `"tvm"`.
    pub engine: String,
    /// Whether the engine reports itself available on this
    /// host (typically `list_available_devices()` returning at
    /// least one device).
    pub available: bool,
    /// Device short-names the engine advertises — `"cpu,gpu,npu"`.
    pub devices: Vec<String>,
}

/// Render the `cognition engines` output. Uses simple
/// fixed-width columns; no ANSI codes.
pub fn render_engines_table(rows: &[EnginesRow]) -> String {
    let mut out = String::new();
    out.push_str("ENGINE       AVAILABLE    DEVICES\n");
    for row in rows {
        let engine = pad_right(&row.engine, 12);
        let avail = pad_right(if row.available { "yes" } else { "no" }, 12);
        let devices = row.devices.join(",");
        out.push_str(&format!("{engine} {avail} {devices}\n"));
    }
    out
}

/// Render the `cognition engine openvino` detail output.
pub fn render_engine_detail(metadata: &ComponentMetadata, devices: &[DeviceDescriptor]) -> String {
    let mut out = String::new();
    out.push_str(&format!("{}\n", metadata.name));
    out.push_str(&format!("Runtime: {}\n", metadata.runtime_version));
    out.push_str("Devices:\n");
    for d in devices {
        out.push_str(&format!("  {}\n", d.engine_device));
    }
    out
}

/// One row of a planner-diagnostics `explain` alternative.
#[derive(Clone, Debug, PartialEq)]
pub struct AlternativeRow {
    /// Label for the row — `"OpenVINO / CPU"`, `"ORT / CPU"`.
    pub label: String,
    /// Latency in milliseconds — usually the perf-DB median.
    pub latency_ms: f64,
}

/// Planner-explain result — the caller populates this and
/// [`render_planner_explain`] emits the §64 example shape.
#[derive(Clone, Debug, PartialEq)]
pub struct ExplainResult {
    /// The engine/device the planner chose (`"OpenVINO / NPU"`).
    pub selected: String,
    /// Multi-line reason block. Each entry is one line.
    pub reasons: Vec<String>,
    /// Alternatives the planner considered, ordered from
    /// closest to furthest — every entry other than `selected`.
    pub alternatives: Vec<AlternativeRow>,
}

/// Render the §64 planner-explain output.
pub fn render_planner_explain(result: &ExplainResult) -> String {
    let mut out = String::new();
    out.push_str("Selected:\n");
    out.push_str(&format!("  {}\n", result.selected));
    out.push('\n');
    out.push_str("Reason:\n");
    for r in &result.reasons {
        out.push_str(&format!("  {r}\n"));
    }
    out.push('\n');
    out.push_str("Alternatives:\n");
    for alt in &result.alternatives {
        // Match the spec's example: "OpenVINO / CPU     9.0 ms"
        out.push_str(&format!("  {:<18} {:>6.1} ms\n", alt.label, alt.latency_ms));
    }
    out
}

/// Given a set of candidate costs and a scoring policy, render
/// a planner-explain result. `labels` lines up with `costs`.
///
/// Returns `None` when the candidate set is empty.
pub fn explain_selection(
    labels: &[&str],
    costs: &[CandidateCost],
    policy: &ScoringPolicy,
    reasons: Vec<String>,
) -> Option<ExplainResult> {
    if labels.is_empty() || labels.len() != costs.len() {
        return None;
    }
    let candidates: Vec<(&str, CandidateCost)> =
        labels.iter().copied().zip(costs.iter().copied()).collect();
    let winner = pick_lowest_score(&candidates, policy)?;
    let alternatives: Vec<AlternativeRow> = candidates
        .iter()
        .filter(|(name, _)| *name != *winner)
        .map(|(name, cost)| AlternativeRow {
            label: name.to_string(),
            latency_ms: cost.execution_cost,
        })
        .collect();
    Some(ExplainResult {
        selected: winner.to_string(),
        reasons,
        alternatives,
    })
}

fn pad_right(s: &str, width: usize) -> String {
    if s.len() >= width {
        s.to_string()
    } else {
        let mut out = String::with_capacity(width);
        out.push_str(s);
        for _ in s.len()..width {
            out.push(' ');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engines_table_headers_present() {
        let rows = vec![
            EnginesRow {
                engine: "ort".into(),
                available: true,
                devices: vec!["cpu".into()],
            },
            EnginesRow {
                engine: "openvino".into(),
                available: true,
                devices: vec!["cpu".into(), "gpu".into(), "npu".into()],
            },
        ];
        let out = render_engines_table(&rows);
        assert!(out.starts_with("ENGINE       AVAILABLE    DEVICES\n"));
        assert!(out.contains("ort"));
        assert!(out.contains("openvino"));
        assert!(out.contains("cpu,gpu,npu"));
    }

    #[test]
    fn engine_detail_has_name_and_devices() {
        let m = ComponentMetadata::for_this_build().with_runtime_version("2026.3.1");
        let devs = vec![
            DeviceDescriptor::from_raw("CPU"),
            DeviceDescriptor::from_raw("GPU.0"),
        ];
        let out = render_engine_detail(&m, &devs);
        assert!(out.contains("OpenVINO"));
        assert!(out.contains("Runtime: 2026.3.1"));
        assert!(out.contains("  CPU\n"));
        assert!(out.contains("  GPU.0\n"));
    }

    #[test]
    fn planner_explain_renders_expected_shape() {
        let result = ExplainResult {
            selected: "OpenVINO / NPU".into(),
            reasons: vec![
                "model supports OpenVINO".into(),
                "NPU available".into(),
                "compiled artifact cached".into(),
                "latency profile: 6.2 ms".into(),
                "power policy: preferred".into(),
            ],
            alternatives: vec![
                AlternativeRow {
                    label: "OpenVINO / CPU".into(),
                    latency_ms: 9.0,
                },
                AlternativeRow {
                    label: "ORT / CPU".into(),
                    latency_ms: 12.1,
                },
            ],
        };
        let out = render_planner_explain(&result);
        assert!(out.contains("Selected:\n  OpenVINO / NPU"));
        assert!(out.contains("Reason:"));
        assert!(out.contains("Alternatives:"));
        assert!(out.contains("OpenVINO / CPU"));
        assert!(out.contains("9.0 ms"));
    }

    #[test]
    fn explain_selection_picks_lowest_score() {
        let labels = &["ORT/CPU", "OV/CPU", "OV/NPU"];
        let costs = &[
            CandidateCost {
                execution_cost: 12.4,
                ..Default::default()
            },
            CandidateCost {
                execution_cost: 8.9,
                ..Default::default()
            },
            CandidateCost {
                execution_cost: 6.1,
                ..Default::default()
            },
        ];
        let result = explain_selection(
            labels,
            costs,
            &ScoringPolicy::interactive(),
            vec!["interactive intent — pick lowest latency".into()],
        )
        .unwrap();
        assert_eq!(result.selected, "OV/NPU");
        assert_eq!(result.alternatives.len(), 2);
        let out = render_planner_explain(&result);
        assert!(out.contains("OV/NPU"));
        assert!(out.contains("ORT/CPU"));
    }

    #[test]
    fn explain_selection_returns_none_on_empty() {
        let result = explain_selection(&[], &[], &ScoringPolicy::balanced(), vec![]);
        assert!(result.is_none());
    }

    #[test]
    fn explain_selection_returns_none_on_length_mismatch() {
        let result = explain_selection(
            &["a"],
            &[
                CandidateCost::default(),
                CandidateCost::default(),
            ],
            &ScoringPolicy::balanced(),
            vec![],
        );
        assert!(result.is_none());
    }
}
