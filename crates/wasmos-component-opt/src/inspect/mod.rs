//! Structural inspection: walk a component or core module and report
//! what constructs it contains.
//!
//! This is both the Phase 0 corpus survey tool (§46) and the first
//! cut of the Phase 2 `inspect` command (§27, §48). It does not build
//! IR — it streams `wasmparser` payloads and tallies. That keeps it
//! useful before the IR lands and lets it double as an oracle for the
//! IR importer as Phase 1 opens.

use std::fmt::{self, Write as _};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use wasmparser::{CanonicalFunction, Encoding, Parser, Payload};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitKind {
    Module,
    Component,
}

impl fmt::Display for UnitKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UnitKind::Module => f.write_str("core module"),
            UnitKind::Component => f.write_str("component"),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct SectionCounts {
    // Core-module sections
    pub core_types: u32,
    pub core_imports: u32,
    pub core_functions: u32,
    pub core_tables: u32,
    pub core_memories: u32,
    pub core_globals: u32,
    pub core_tags: u32,
    pub core_exports: u32,
    pub core_start_present: bool,
    pub core_elements: u32,
    pub core_data_count: Option<u32>,
    pub core_data_segments: u32,
    pub core_function_bodies: u32,

    // Component-only sections
    pub component_core_types: u32,
    pub component_core_instances: u32,
    pub component_types: u32,
    pub component_imports: u32,
    pub component_exports: u32,
    pub component_instances: u32,
    pub component_aliases: u32,
    pub component_canonicals: u32,
    pub component_start_present: bool,
    pub component_nested_modules: u32,
    pub component_nested_components: u32,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct CanonicalCounts {
    pub lifts: u32,
    pub lowers: u32,
    pub resource_new: u32,
    pub resource_drop: u32,
    pub resource_rep: u32,
    pub async_or_thread_ops: u32,
    pub other: u32,
}

impl CanonicalCounts {
    pub fn total(&self) -> u32 {
        self.lifts
            + self.lowers
            + self.resource_new
            + self.resource_drop
            + self.resource_rep
            + self.async_or_thread_ops
            + self.other
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomSectionInfo {
    pub name: String,
    pub byte_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitReport {
    pub kind: UnitKind,
    pub version: u16,
    pub byte_size: u64,
    pub sections: SectionCounts,
    pub canonicals: CanonicalCounts,
    pub custom_sections: Vec<CustomSectionInfo>,
    pub unknown_section_ids: Vec<u8>,
    pub nested_modules: Vec<UnitReport>,
    pub nested_components: Vec<UnitReport>,
}

impl UnitReport {
    fn new(kind: UnitKind, version: u16, byte_size: u64) -> Self {
        Self {
            kind,
            version,
            byte_size,
            sections: SectionCounts::default(),
            canonicals: CanonicalCounts::default(),
            custom_sections: Vec::new(),
            unknown_section_ids: Vec::new(),
            nested_modules: Vec::new(),
            nested_components: Vec::new(),
        }
    }

    /// Byte total of embedded core modules, recursively.
    pub fn core_module_bytes(&self) -> u64 {
        let mut total = self.nested_modules.iter().map(|m| m.byte_size).sum();
        for c in &self.nested_components {
            total += c.core_module_bytes();
        }
        total
    }

    /// Count of nested modules across the whole tree.
    pub fn total_nested_modules(&self) -> u32 {
        let mut n = self.nested_modules.len() as u32;
        for c in &self.nested_components {
            n += c.total_nested_modules();
        }
        n
    }

    /// Count of nested components across the whole tree.
    pub fn total_nested_components(&self) -> u32 {
        let mut n = self.nested_components.len() as u32;
        for c in &self.nested_components {
            n += c.total_nested_components();
        }
        n
    }
}

pub fn inspect(bytes: &[u8]) -> Result<UnitReport> {
    let parser = Parser::new(0);
    let mut stack: Vec<UnitReport> = Vec::new();
    let mut pending_nested_size: Option<u64> = None;
    let mut root: Option<UnitReport> = None;

    for payload in parser.parse_all(bytes) {
        let payload = payload.context("wasmparser failed while walking payloads")?;
        match payload {
            Payload::Version { num, encoding, .. } => {
                let size = pending_nested_size.take().unwrap_or(bytes.len() as u64);
                let kind = match encoding {
                    Encoding::Module => UnitKind::Module,
                    Encoding::Component => UnitKind::Component,
                };
                stack.push(UnitReport::new(kind, num, size));
            }

            // Core-module sections
            Payload::TypeSection(s) => cur(&mut stack)?.sections.core_types += s.count(),
            Payload::ImportSection(s) => cur(&mut stack)?.sections.core_imports += s.count(),
            Payload::FunctionSection(s) => cur(&mut stack)?.sections.core_functions += s.count(),
            Payload::TableSection(s) => cur(&mut stack)?.sections.core_tables += s.count(),
            Payload::MemorySection(s) => cur(&mut stack)?.sections.core_memories += s.count(),
            Payload::TagSection(s) => cur(&mut stack)?.sections.core_tags += s.count(),
            Payload::GlobalSection(s) => cur(&mut stack)?.sections.core_globals += s.count(),
            Payload::ExportSection(s) => cur(&mut stack)?.sections.core_exports += s.count(),
            Payload::StartSection { .. } => cur(&mut stack)?.sections.core_start_present = true,
            Payload::ElementSection(s) => cur(&mut stack)?.sections.core_elements += s.count(),
            Payload::DataCountSection { count, .. } => {
                cur(&mut stack)?.sections.core_data_count = Some(count);
            }
            Payload::DataSection(s) => cur(&mut stack)?.sections.core_data_segments += s.count(),
            Payload::CodeSectionStart { count, .. } => {
                cur(&mut stack)?.sections.core_function_bodies += count;
            }
            Payload::CodeSectionEntry(_) => {}

            // Component sections
            Payload::ModuleSection {
                unchecked_range, ..
            } => {
                let cur = cur(&mut stack)?;
                cur.sections.component_nested_modules += 1;
                pending_nested_size = Some(
                    (unchecked_range.end as u64).saturating_sub(unchecked_range.start as u64),
                );
            }
            Payload::ComponentSection {
                unchecked_range, ..
            } => {
                let cur = cur(&mut stack)?;
                cur.sections.component_nested_components += 1;
                pending_nested_size = Some(
                    (unchecked_range.end as u64).saturating_sub(unchecked_range.start as u64),
                );
            }
            Payload::InstanceSection(s) => {
                cur(&mut stack)?.sections.component_core_instances += s.count();
            }
            Payload::CoreTypeSection(s) => {
                cur(&mut stack)?.sections.component_core_types += s.count();
            }
            Payload::ComponentInstanceSection(s) => {
                cur(&mut stack)?.sections.component_instances += s.count();
            }
            Payload::ComponentAliasSection(s) => {
                cur(&mut stack)?.sections.component_aliases += s.count();
            }
            Payload::ComponentTypeSection(s) => {
                cur(&mut stack)?.sections.component_types += s.count();
            }
            Payload::ComponentCanonicalSection(s) => {
                let cur = cur(&mut stack)?;
                cur.sections.component_canonicals += s.count();
                for entry in s {
                    let entry = entry.context("failed to decode canonical function entry")?;
                    tally_canonical(&mut cur.canonicals, &entry);
                }
            }
            Payload::ComponentStartSection { .. } => {
                cur(&mut stack)?.sections.component_start_present = true;
            }
            Payload::ComponentImportSection(s) => {
                cur(&mut stack)?.sections.component_imports += s.count();
            }
            Payload::ComponentExportSection(s) => {
                cur(&mut stack)?.sections.component_exports += s.count();
            }

            Payload::CustomSection(r) => {
                let range = r.range();
                cur(&mut stack)?.custom_sections.push(CustomSectionInfo {
                    name: r.name().to_string(),
                    byte_size: (range.end - range.start) as u64,
                });
            }
            Payload::UnknownSection { id, .. } => {
                cur(&mut stack)?.unknown_section_ids.push(id);
            }

            Payload::End(_) => {
                let finished = stack
                    .pop()
                    .context("unexpected End payload with empty stack")?;
                if let Some(parent) = stack.last_mut() {
                    match finished.kind {
                        UnitKind::Module => parent.nested_modules.push(finished),
                        UnitKind::Component => parent.nested_components.push(finished),
                    }
                } else {
                    root = Some(finished);
                }
            }

            _ => {}
        }
    }

    if !stack.is_empty() {
        bail!(
            "walker finished with {} unclosed unit(s) on the stack",
            stack.len()
        );
    }
    root.context("no root unit parsed from input")
}

fn cur<'a>(stack: &'a mut Vec<UnitReport>) -> Result<&'a mut UnitReport> {
    stack
        .last_mut()
        .context("section payload arrived before any Version payload")
}

fn tally_canonical(counts: &mut CanonicalCounts, entry: &CanonicalFunction) {
    use CanonicalFunction::*;
    match entry {
        Lift { .. } => counts.lifts += 1,
        Lower { .. } => counts.lowers += 1,
        ResourceNew { .. } => counts.resource_new += 1,
        ResourceDrop { .. } => counts.resource_drop += 1,
        ResourceRep { .. } => counts.resource_rep += 1,

        ThreadSpawnRef { .. }
        | ThreadSpawnIndirect { .. }
        | ThreadAvailableParallelism
        | ThreadYield { .. }
        | ThreadIndex
        | ThreadNewIndirect { .. }
        | ThreadResumeLater
        | ThreadSuspend { .. }
        | ThreadSuspendThenResume { .. }
        | ThreadYieldThenResume { .. }
        | ThreadSuspendThenPromote { .. }
        | ThreadYieldThenPromote { .. }
        | BackpressureInc
        | BackpressureDec
        | TaskReturn { .. }
        | TaskCancel
        | ContextGet { .. }
        | ContextSet { .. }
        | SubtaskDrop
        | SubtaskCancel { .. }
        | StreamNew { .. }
        | StreamRead { .. }
        | StreamWrite { .. }
        | StreamCancelRead { .. }
        | StreamCancelWrite { .. }
        | StreamDropReadable { .. }
        | StreamDropWritable { .. }
        | FutureNew { .. }
        | FutureRead { .. }
        | FutureWrite { .. }
        | FutureCancelRead { .. }
        | FutureCancelWrite { .. }
        | FutureDropReadable { .. }
        | FutureDropWritable { .. }
        | ErrorContextNew { .. }
        | ErrorContextDebugMessage { .. }
        | ErrorContextDrop
        | WaitableSetNew
        | WaitableSetWait { .. }
        | WaitableSetPoll { .. }
        | WaitableSetDrop
        | WaitableJoin => counts.async_or_thread_ops += 1,
    }
}

pub fn format_report(report: &UnitReport) -> String {
    let mut out = String::new();
    write_unit(&mut out, report, 0);
    out
}

fn write_unit(out: &mut String, unit: &UnitReport, depth: usize) {
    let indent = "  ".repeat(depth);
    let _ = writeln!(
        out,
        "{indent}{kind} (version 0x{version:04x}, {size})",
        indent = indent,
        kind = unit.kind,
        version = unit.version,
        size = human_bytes(unit.byte_size),
    );

    let s = &unit.sections;
    match unit.kind {
        UnitKind::Component => {
            write_kv(out, &indent, "component imports", s.component_imports);
            write_kv(out, &indent, "component exports", s.component_exports);
            write_kv(out, &indent, "component types", s.component_types);
            write_kv(out, &indent, "component instances", s.component_instances);
            write_kv(out, &indent, "core instances", s.component_core_instances);
            write_kv(out, &indent, "core types", s.component_core_types);
            write_kv(out, &indent, "aliases", s.component_aliases);
            write_kv(
                out,
                &indent,
                "canonical funcs",
                s.component_canonicals as u64,
            );
            write_kv(out, &indent, "nested modules", s.component_nested_modules);
            write_kv(
                out,
                &indent,
                "nested components",
                s.component_nested_components,
            );
            if s.component_start_present {
                let _ = writeln!(out, "{indent}  component start: yes");
            }

            let c = &unit.canonicals;
            if c.total() > 0 {
                let _ = writeln!(out, "{indent}  canonical breakdown:");
                if c.lifts > 0 {
                    let _ = writeln!(out, "{indent}    lifts:                {}", c.lifts);
                }
                if c.lowers > 0 {
                    let _ = writeln!(out, "{indent}    lowers:               {}", c.lowers);
                }
                if c.resource_new > 0 {
                    let _ = writeln!(out, "{indent}    resource.new:         {}", c.resource_new);
                }
                if c.resource_drop > 0 {
                    let _ = writeln!(out, "{indent}    resource.drop:        {}", c.resource_drop);
                }
                if c.resource_rep > 0 {
                    let _ = writeln!(out, "{indent}    resource.rep:         {}", c.resource_rep);
                }
                if c.async_or_thread_ops > 0 {
                    let _ = writeln!(
                        out,
                        "{indent}    async/thread/stream:  {}",
                        c.async_or_thread_ops
                    );
                }
                if c.other > 0 {
                    let _ = writeln!(out, "{indent}    other canonical:      {}", c.other);
                }
            }
        }
        UnitKind::Module => {
            write_kv(out, &indent, "imports", s.core_imports);
            write_kv(out, &indent, "exports", s.core_exports);
            write_kv(out, &indent, "types", s.core_types);
            write_kv(out, &indent, "functions", s.core_functions);
            write_kv(out, &indent, "function bodies", s.core_function_bodies);
            write_kv(out, &indent, "tables", s.core_tables);
            write_kv(out, &indent, "memories", s.core_memories);
            write_kv(out, &indent, "globals", s.core_globals);
            write_kv(out, &indent, "tags", s.core_tags);
            write_kv(out, &indent, "elements", s.core_elements);
            write_kv(out, &indent, "data segments", s.core_data_segments);
            if let Some(n) = s.core_data_count {
                let _ = writeln!(out, "{indent}  data count section: {n}");
            }
            if s.core_start_present {
                let _ = writeln!(out, "{indent}  start function: yes");
            }
        }
    }

    if !unit.custom_sections.is_empty() {
        let _ = writeln!(out, "{indent}  custom sections:");
        for cs in &unit.custom_sections {
            let _ = writeln!(
                out,
                "{indent}    {name:24} {size}",
                name = cs.name,
                size = human_bytes(cs.byte_size),
            );
        }
    }

    if !unit.unknown_section_ids.is_empty() {
        let ids: Vec<String> = unit
            .unknown_section_ids
            .iter()
            .map(|id| format!("0x{id:02x}"))
            .collect();
        let _ = writeln!(out, "{indent}  unknown section ids: [{}]", ids.join(", "));
    }

    if unit.kind == UnitKind::Component {
        let total_core = unit.core_module_bytes();
        if total_core > 0 {
            let _ = writeln!(
                out,
                "{indent}  embedded core module bytes (recursive): {}",
                human_bytes(total_core)
            );
        }
    }

    for m in &unit.nested_modules {
        write_unit(out, m, depth + 1);
    }
    for c in &unit.nested_components {
        write_unit(out, c, depth + 1);
    }
}

fn write_kv(out: &mut String, indent: &str, label: &str, n: impl Into<u64>) {
    let n = n.into();
    if n > 0 {
        let _ = writeln!(out, "{indent}  {label:24} {n}");
    }
}

pub fn human_bytes(n: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    if n >= GIB {
        format!("{:.2} GiB", n as f64 / GIB as f64)
    } else if n >= MIB {
        format!("{:.2} MiB", n as f64 / MIB as f64)
    } else if n >= KIB {
        format!("{:.2} KiB", n as f64 / KIB as f64)
    } else {
        format!("{n} B")
    }
}
