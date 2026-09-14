//! Corpus survey: walk a directory of `.wasm` files, run the inspector
//! on each, aggregate what's there, and emit a report.
//!
//! This is the tooling side of the Phase 0 deliverable (§46):
//! `reports/component-model-corpus.md`. Aggregation is deterministic
//! (sorted paths, sorted keys) so the output is reproducible.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::inspect::{
    human_bytes, inspect as inspect_bytes, CanonicalCounts, CustomSectionInfo, SectionCounts,
    UnitKind, UnitReport,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorpusReport {
    pub root: String,
    pub files_scanned: usize,
    pub successful: usize,
    pub failed: usize,
    pub entries: Vec<CorpusEntry>,
    pub aggregate: CorpusAggregate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorpusEntry {
    pub path: String,
    pub file_size: u64,
    #[serde(flatten)]
    pub outcome: CorpusOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum CorpusOutcome {
    Ok { report: UnitReport },
    Error { error: String },
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct CorpusAggregate {
    pub components: u32,
    pub modules: u32,
    pub component_versions: BTreeMap<String, u32>,
    pub module_versions: BTreeMap<String, u32>,
    pub max_nesting_depth: u32,
    pub total_nested_modules: u64,
    pub total_nested_components: u64,
    pub summed_sections: SectionCounts,
    pub summed_canonicals: CanonicalCounts,
    pub custom_section_names: BTreeSet<String>,
    pub unknown_section_ids: BTreeSet<u8>,
    pub total_bytes_scanned: u64,
    pub total_embedded_core_bytes: u64,
}

pub fn survey_dir(root: &Path) -> Result<CorpusReport> {
    let files =
        find_wasm_files(root).with_context(|| format!("failed to walk {}", root.display()))?;

    let mut entries = Vec::with_capacity(files.len());
    let mut aggregate = CorpusAggregate::default();
    let mut successful = 0usize;
    let mut failed = 0usize;

    for path in &files {
        let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or_default();
        aggregate.total_bytes_scanned += file_size;

        let entry = match std::fs::read(path)
            .with_context(|| format!("failed to read {}", path.display()))
            .and_then(|bytes| inspect_bytes(&bytes))
        {
            Ok(report) => {
                successful += 1;
                fold_into_aggregate(&mut aggregate, &report, 0);
                CorpusEntry {
                    path: relative_display(root, path),
                    file_size,
                    outcome: CorpusOutcome::Ok { report },
                }
            }
            Err(e) => {
                failed += 1;
                CorpusEntry {
                    path: relative_display(root, path),
                    file_size,
                    outcome: CorpusOutcome::Error {
                        error: format!("{e:#}"),
                    },
                }
            }
        };
        entries.push(entry);
    }

    Ok(CorpusReport {
        root: root.display().to_string(),
        files_scanned: files.len(),
        successful,
        failed,
        entries,
        aggregate,
    })
}

fn find_wasm_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read = std::fs::read_dir(&dir)
            .with_context(|| format!("failed to read directory {}", dir.display()))?;
        for entry in read {
            let entry = entry?;
            let ft = entry.file_type()?;
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("wasm"))
                    .unwrap_or(false)
            {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn relative_display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn fold_into_aggregate(agg: &mut CorpusAggregate, unit: &UnitReport, depth: u32) {
    let version_key = format!("0x{:04x}", unit.version);
    match unit.kind {
        UnitKind::Component => {
            agg.components += 1;
            *agg.component_versions.entry(version_key).or_default() += 1;
        }
        UnitKind::Module => {
            agg.modules += 1;
            *agg.module_versions.entry(version_key).or_default() += 1;
        }
    }
    if depth > agg.max_nesting_depth {
        agg.max_nesting_depth = depth;
    }
    agg.total_nested_modules += unit.nested_modules.len() as u64;
    agg.total_nested_components += unit.nested_components.len() as u64;
    if depth == 0 && unit.kind == UnitKind::Component {
        agg.total_embedded_core_bytes += unit.core_module_bytes();
    }
    sum_sections(&mut agg.summed_sections, &unit.sections);
    sum_canonicals(&mut agg.summed_canonicals, &unit.canonicals);
    for CustomSectionInfo { name, .. } in &unit.custom_sections {
        agg.custom_section_names.insert(name.clone());
    }
    for id in &unit.unknown_section_ids {
        agg.unknown_section_ids.insert(*id);
    }
    for m in &unit.nested_modules {
        fold_into_aggregate(agg, m, depth + 1);
    }
    for c in &unit.nested_components {
        fold_into_aggregate(agg, c, depth + 1);
    }
}

fn sum_sections(a: &mut SectionCounts, b: &SectionCounts) {
    a.core_types += b.core_types;
    a.core_imports += b.core_imports;
    a.core_functions += b.core_functions;
    a.core_tables += b.core_tables;
    a.core_memories += b.core_memories;
    a.core_globals += b.core_globals;
    a.core_tags += b.core_tags;
    a.core_exports += b.core_exports;
    a.core_start_present |= b.core_start_present;
    a.core_elements += b.core_elements;
    if b.core_data_count.is_some() {
        a.core_data_count = Some(a.core_data_count.unwrap_or(0) + b.core_data_count.unwrap_or(0));
    }
    a.core_data_segments += b.core_data_segments;
    a.core_function_bodies += b.core_function_bodies;

    a.component_core_types += b.component_core_types;
    a.component_core_instances += b.component_core_instances;
    a.component_types += b.component_types;
    a.component_imports += b.component_imports;
    a.component_exports += b.component_exports;
    a.component_instances += b.component_instances;
    a.component_aliases += b.component_aliases;
    a.component_canonicals += b.component_canonicals;
    a.component_start_present |= b.component_start_present;
    a.component_nested_modules += b.component_nested_modules;
    a.component_nested_components += b.component_nested_components;
}

fn sum_canonicals(a: &mut CanonicalCounts, b: &CanonicalCounts) {
    a.lifts += b.lifts;
    a.lowers += b.lowers;
    a.resource_new += b.resource_new;
    a.resource_drop += b.resource_drop;
    a.resource_rep += b.resource_rep;
    a.async_or_thread_ops += b.async_or_thread_ops;
    a.other += b.other;
}

pub fn format_markdown(report: &CorpusReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Component Model Corpus Report");
    let _ = writeln!(out);
    let _ = writeln!(out, "- Root: `{}`", report.root);
    let _ = writeln!(out, "- Files scanned: {}", report.files_scanned);
    let _ = writeln!(
        out,
        "- Successful: {} / {}",
        report.successful, report.files_scanned
    );
    let _ = writeln!(out, "- Failed: {}", report.failed);
    let _ = writeln!(
        out,
        "- Total bytes scanned: {}",
        human_bytes(report.aggregate.total_bytes_scanned)
    );
    let _ = writeln!(out);

    let a = &report.aggregate;
    let _ = writeln!(out, "## Aggregate");
    let _ = writeln!(out);
    let _ = writeln!(out, "| Metric | Value |");
    let _ = writeln!(out, "|---|---|");
    let _ = writeln!(
        out,
        "| Files successfully inspected | {} |",
        report.successful
    );
    let _ = writeln!(out, "| Components (roots + nested) | {} |", a.components);
    let _ = writeln!(out, "| Modules (roots + nested) | {} |", a.modules);
    let _ = writeln!(out, "| Max nesting depth | {} |", a.max_nesting_depth);
    let _ = writeln!(
        out,
        "| Nested modules (total) | {} |",
        a.total_nested_modules
    );
    let _ = writeln!(
        out,
        "| Nested components (total) | {} |",
        a.total_nested_components
    );
    let _ = writeln!(
        out,
        "| Embedded core bytes (across roots) | {} |",
        human_bytes(a.total_embedded_core_bytes)
    );
    let _ = writeln!(out);

    let s = &a.summed_sections;
    let _ = writeln!(out, "## Section totals (across all units)");
    let _ = writeln!(out);
    let _ = writeln!(out, "| Section | Count |");
    let _ = writeln!(out, "|---|---|");
    for (label, n) in [
        ("core: types", s.core_types),
        ("core: imports", s.core_imports),
        ("core: functions", s.core_functions),
        ("core: function bodies", s.core_function_bodies),
        ("core: tables", s.core_tables),
        ("core: memories", s.core_memories),
        ("core: globals", s.core_globals),
        ("core: tags", s.core_tags),
        ("core: exports", s.core_exports),
        ("core: elements", s.core_elements),
        ("core: data segments", s.core_data_segments),
        ("component: types", s.component_types),
        ("component: imports", s.component_imports),
        ("component: exports", s.component_exports),
        ("component: instances", s.component_instances),
        ("component: core instances", s.component_core_instances),
        ("component: core types", s.component_core_types),
        ("component: aliases", s.component_aliases),
        ("component: canonicals", s.component_canonicals),
        ("component: nested modules", s.component_nested_modules),
        (
            "component: nested components",
            s.component_nested_components,
        ),
    ] {
        if n > 0 {
            let _ = writeln!(out, "| {label} | {n} |");
        }
    }
    let _ = writeln!(out);

    let c = &a.summed_canonicals;
    if c.total() > 0 {
        let _ = writeln!(out, "## Canonical-function totals");
        let _ = writeln!(out);
        let _ = writeln!(out, "| Kind | Count |");
        let _ = writeln!(out, "|---|---|");
        for (label, n) in [
            ("lifts", c.lifts),
            ("lowers", c.lowers),
            ("resource.new", c.resource_new),
            ("resource.drop", c.resource_drop),
            ("resource.rep", c.resource_rep),
            (
                "async / thread / stream / future / waitable / etc.",
                c.async_or_thread_ops,
            ),
            ("other", c.other),
        ] {
            if n > 0 {
                let _ = writeln!(out, "| {label} | {n} |");
            }
        }
        let _ = writeln!(out);
    }

    if !a.custom_section_names.is_empty() {
        let _ = writeln!(out, "## Custom section names observed");
        let _ = writeln!(out);
        for name in &a.custom_section_names {
            let _ = writeln!(out, "- `{name}`");
        }
        let _ = writeln!(out);
    }

    if !a.unknown_section_ids.is_empty() {
        let _ = writeln!(out, "## Unknown section IDs observed");
        let _ = writeln!(out);
        for id in &a.unknown_section_ids {
            let _ = writeln!(out, "- `0x{id:02x}`");
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "## Per-file");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "| File | Kind | Version | Size | Imports | Exports | Lifts | Lowers | Nested Modules | Error |"
    );
    let _ = writeln!(out, "|---|---|---|---|---|---|---|---|---|---|");
    for entry in &report.entries {
        match &entry.outcome {
            CorpusOutcome::Ok { report } => {
                let (imports, exports) = match report.kind {
                    UnitKind::Component => (
                        report.sections.component_imports,
                        report.sections.component_exports,
                    ),
                    UnitKind::Module => {
                        (report.sections.core_imports, report.sections.core_exports)
                    }
                };
                let _ = writeln!(
                    out,
                    "| `{}` | {} | 0x{:04x} | {} | {} | {} | {} | {} | {} | |",
                    entry.path,
                    report.kind,
                    report.version,
                    human_bytes(entry.file_size),
                    imports,
                    exports,
                    report.canonicals.lifts,
                    report.canonicals.lowers,
                    report.sections.component_nested_modules,
                );
            }
            CorpusOutcome::Error { error } => {
                let short = error.lines().next().unwrap_or("");
                let _ = writeln!(
                    out,
                    "| `{}` | ? | ? | {} | ? | ? | ? | ? | ? | {} |",
                    entry.path,
                    human_bytes(entry.file_size),
                    escape_pipe(short)
                );
            }
        }
    }

    out
}

fn escape_pipe(s: &str) -> String {
    s.replace('|', "\\|")
}
