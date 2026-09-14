//! Core-module optimization abstraction (§11, §22, §50).
//!
//! Every embedded core module can be optionally handed to a
//! `CoreOptimizer` before the component is re-emitted. Two
//! implementations ship: `NoopCoreOptimizer` (default) and
//! `ExternalCoreOptimizer` (invokes `wasm-opt` or an equivalent as a
//! subprocess). Binaryen is deliberately not a mandatory library
//! dependency (§22).
//!
//! Optimized modules are validated with `wasmparser` before replacing
//! the original bytes — no unvalidated output ever lands in the IR.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::ir::Component;
use crate::verify::validate_binary;

/// In-process Binaryen backend that routes core-module optimization
/// through the `binaryen-wasm` component instead of shelling out to
/// `wasm-opt`. Feature-gated on `binaryen-component`.
#[cfg(feature = "binaryen-component")]
pub mod binaryen;
#[cfg(feature = "binaryen-component")]
pub use binaryen::BinaryenComponentOptimizer;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CoreOptLevel {
    #[default]
    O0,
    O1,
    O2,
    O3,
    O4,
    Os,
    Oz,
}

impl CoreOptLevel {
    pub fn as_flag(self) -> &'static str {
        match self {
            CoreOptLevel::O0 => "-O0",
            CoreOptLevel::O1 => "-O1",
            CoreOptLevel::O2 => "-O2",
            CoreOptLevel::O3 => "-O3",
            CoreOptLevel::O4 => "-O4",
            CoreOptLevel::Os => "-Os",
            CoreOptLevel::Oz => "-Oz",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CoreOptConfig {
    pub level: CoreOptLevel,
    pub extra_args: Vec<String>,
    /// Explicit Binaryen pass list. When non-empty, backends run
    /// EXACTLY these passes instead of the default `-O` pipeline
    /// (Binaryen's `wasm-opt -p <pass>...` shape, or the
    /// component's `optimize` with `passes: Some(...)`). Empty ≡
    /// "run the default pipeline". Preferred over `extra_args`
    /// for pass control — first-class field means both the
    /// subprocess and the component backend see the same list.
    pub passes: Vec<String>,
    /// When `Some(N)`, route through the `optimize-until-fixpoint`
    /// path: run `passes` repeatedly until byte size stabilizes or
    /// N iterations elapse. Only meaningful when `passes` is
    /// non-empty (the fixpoint path requires an explicit pass
    /// list — Binaryen's default -O pipeline runs an opaque
    /// internal composite whose sub-steps aren't observable).
    /// Backends that don't support fixpoint (subprocess wasm-opt)
    /// treat this as a hint and run the passes ONCE — the
    /// facade's `.core_opt_fixpoint(...)` builder documents that.
    pub fixpoint_iterations: Option<u32>,
}

impl Default for CoreOptConfig {
    fn default() -> Self {
        Self {
            level: CoreOptLevel::O2,
            extra_args: Vec::new(),
            passes: Vec::new(),
            fixpoint_iterations: None,
        }
    }
}

pub trait CoreOptimizer {
    fn name(&self) -> &'static str;
    fn optimize(&self, module: &[u8], cfg: &CoreOptConfig) -> Result<Vec<u8>>;
}

// ============================================================================
// No-op implementation
// ============================================================================

pub struct NoopCoreOptimizer;

impl CoreOptimizer for NoopCoreOptimizer {
    fn name(&self) -> &'static str {
        "noop"
    }
    fn optimize(&self, module: &[u8], _cfg: &CoreOptConfig) -> Result<Vec<u8>> {
        Ok(module.to_vec())
    }
}

// ============================================================================
// External subprocess (wasm-opt et al.)
// ============================================================================

pub struct ExternalCoreOptimizer {
    /// Program name or absolute path. Default: `wasm-opt`.
    pub program: String,
    /// Extra arguments prepended to `<in> -o <out>`.
    pub extra_args: Vec<String>,
}

impl ExternalCoreOptimizer {
    pub fn wasm_opt() -> Self {
        Self {
            program: "wasm-opt".to_string(),
            extra_args: vec!["--enable-bulk-memory".to_string()],
        }
    }
}

impl CoreOptimizer for ExternalCoreOptimizer {
    fn name(&self) -> &'static str {
        "external"
    }

    fn optimize(&self, module: &[u8], cfg: &CoreOptConfig) -> Result<Vec<u8>> {
        // Analyzer-gated skip — mirrors the `binaryen-component`
        // backend's shortcut but computed inline via wasmparser so
        // no subprocess spawn is needed just to decide. Trivial
        // modules (no functions, no memory) have nothing wasm-opt
        // could rewrite; the subprocess round-trip (fork/exec +
        // temp-file churn) is pure overhead we avoid. Gate is
        // conservative: fires only when the caller didn't supply
        // an explicit pass list or extra args, matching the
        // in-process backend's opt-out for callers who asked for
        // emission regardless of triviality.
        if cfg.passes.is_empty() && cfg.extra_args.is_empty() && is_trivial_core_module(module) {
            return Ok(module.to_vec());
        }

        // Write the input to a temp file. wasm-opt supports stdio via
        // `-` for input and `-o -` for output, but not every impl
        // does; temp files are the safe default.
        let tmp_in = temp_path("component-opt-in", "wasm")?;
        let tmp_out = temp_path("component-opt-out", "wasm")?;
        std::fs::write(&tmp_in, module).with_context(|| {
            format!("failed to write core-opt input to {}", tmp_in.display())
        })?;
        let _guard = TempCleanup {
            paths: vec![tmp_in.clone(), tmp_out.clone()],
        };

        let mut cmd = Command::new(&self.program);
        for a in &self.extra_args {
            cmd.arg(a);
        }
        for a in &cfg.extra_args {
            cmd.arg(a);
        }
        // Explicit pass list — wasm-opt `-p <name>` per pass.
        // Overrides the -O pipeline when non-empty (wasm-opt still
        // accepts -O alongside -p and applies both; harmless here).
        for pass in &cfg.passes {
            cmd.arg("-p").arg(pass);
        }
        cmd.arg(cfg.level.as_flag())
            .arg(&tmp_in)
            .arg("-o")
            .arg(&tmp_out);

        cmd.stdin(Stdio::null());
        cmd.stderr(Stdio::piped());
        cmd.stdout(Stdio::piped());

        let out = cmd.output().with_context(|| {
            format!(
                "failed to spawn `{}` — is it on PATH? Install with `brew install binaryen` \
                 or set --core-opt-cmd",
                self.program
            )
        })?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            bail!(
                "core-opt `{}` exited with {}: {}",
                self.program,
                out.status,
                stderr.trim()
            );
        }

        let optimized = std::fs::read(&tmp_out).with_context(|| {
            format!(
                "core-opt succeeded but did not write output at {}",
                tmp_out.display()
            )
        })?;

        // Sanity-check: it must still be a valid core module.
        validate_binary(&optimized).with_context(|| {
            format!(
                "core-opt output failed re-validation (input was {} bytes, output {} bytes)",
                module.len(),
                optimized.len()
            )
        })?;

        Ok(optimized)
    }
}

// ============================================================================
// Runner
// ============================================================================

#[derive(Debug, Default, Clone)]
pub struct CoreOptStats {
    pub modules_touched: usize,
    pub bytes_before: usize,
    pub bytes_after: usize,
    /// Modules whose export section was tree-shaken before
    /// wasm-opt ran (only exports reached from the outer
    /// component's alias graph survived). Subset of
    /// `modules_touched`.
    pub modules_tree_shaken: usize,
    /// Modules whose optimizer returned byte-identical output —
    /// covers both the `binaryen-component` analyzer-gated skip
    /// (input has no functions + no memory) AND organic
    /// "optimizer had nothing to change." Corpus surveys use
    /// this to answer "how many modules needed Binaryen at all?"
    /// Subset of `modules_touched`.
    pub modules_no_op: usize,
    /// Per-module tree-shake breakdown, in the same order the
    /// runner visited the core-modules arena. Each entry
    /// records the module id + how many exports the module had
    /// pre-strip and how many survived. Empty when tree-shake
    /// didn't fire for that module.
    pub per_module: Vec<PerModuleStats>,
}

#[derive(Debug, Clone)]
pub struct PerModuleStats {
    pub module: crate::ir::CoreModuleId,
    pub bytes_before: usize,
    pub bytes_after: usize,
    /// Count of exports in the module's export section before
    /// tree-shake. `None` if we didn't compute a used-exports
    /// set for this module (no aliases pointing at it, or
    /// module was fallback-marked from arg-passing analysis).
    pub exports_before: Option<usize>,
    /// Count of exports that survived tree-shake. Equal to
    /// `exports_before` when no stripping fired (every export
    /// was kept).
    pub exports_after: Option<usize>,
    /// True when the optimizer returned bytes identical to its
    /// input — either an analyzer-gated skip fired in the
    /// backend (binaryen-component analyze -> num_functions == 0
    /// + no memory), or the optimizer had nothing to change.
    /// Corpus surveys aggregate this into
    /// `CoreOptStats::modules_no_op`.
    pub no_op: bool,
}

pub fn optimize_all_modules(
    c: &mut Component,
    optimizer: &dyn CoreOptimizer,
    cfg: &CoreOptConfig,
) -> Result<CoreOptStats> {
    let mut stats = CoreOptStats::default();
    // Component-level tree-shake: compute which exports of each core
    // module are actually reached from the outer component (via
    // `Alias::CoreInstanceExport { instance = Instantiate(M), name }`).
    // Strip the module's export section to just those before running
    // wasm-opt — the reduced export set is a tighter root set for
    // wasm-opt's `--remove-unused-module-elements` cascade.
    let used_by_module = compute_used_exports_by_module(c);
    for (id, module) in c.core_modules.iter_mut() {
        let before = module.bytes.len();
        let mut input_bytes: std::borrow::Cow<[u8]> =
            std::borrow::Cow::Borrowed(&module.bytes);
        let mut exports_before: Option<usize> = None;
        let mut exports_after: Option<usize> = None;
        if let Some(used) = used_by_module.get(&id) {
            // Even when nothing is stripped, record the pre-count
            // so the report tells the whole story.
            let total = count_module_exports(&module.bytes).unwrap_or(0);
            exports_before = Some(total);
            match strip_module_exports_to(&module.bytes, used) {
                Ok(Some(stripped)) => {
                    input_bytes = std::borrow::Cow::Owned(stripped);
                    stats.modules_tree_shaken += 1;
                    exports_after = Some(used.len().min(total));
                }
                Ok(None) => {
                    exports_after = Some(total);
                }
                Err(_e) => {
                    // Tree-shake failed (unparseable module, etc.).
                    // Fall back to the original bytes — wasm-opt
                    // still gets to try its own DCE.
                    exports_after = Some(total);
                }
            }
        }
        let optimized = optimizer.optimize(&input_bytes, cfg).with_context(|| {
            format!("core-opt failed on core module {id:?}")
        })?;
        let after_bytes = optimized.len();
        // Byte-identical output ≡ "optimizer chose not to change
        // anything" (or the analyzer-gated skip fired in the
        // backend). Compare against `input_bytes` (post-tree-
        // shake) rather than `module.bytes` (pre-tree-shake) —
        // when tree-shake fired, the optimizer's input already
        // differs from the arena entry, so bytes-identical
        // against `input_bytes` is the truthful signal.
        let no_op = optimized.as_slice() == input_bytes.as_ref();
        stats.modules_touched += 1;
        if no_op {
            stats.modules_no_op += 1;
        }
        stats.bytes_before += before;
        stats.bytes_after += after_bytes;
        stats.per_module.push(PerModuleStats {
            module: id,
            bytes_before: before,
            bytes_after: after_bytes,
            exports_before,
            exports_after,
            no_op,
        });
        module.bytes = optimized;
    }
    Ok(stats)
}

/// Component-level tree-shake analysis: for each `CoreModuleId`,
/// compute the set of export names that are actually reached by
/// an `Alias::CoreInstanceExport` whose target `instance` is a
/// `CoreInstance::Instantiate` of that module.
///
/// Modules with NO aliases pointing at them (edge case: a
/// module that was instantiated but nothing was aliased out — the
/// instantiation itself is a side-effect only) are not in the
/// returned map. Callers should treat "absent" as "unknown → don't
/// strip." Modules whose instantiation feeds into arg-passing to
/// other instantiations (M's exports referenced by name via
/// `CoreInstantiateArg`s of another Instantiate) also count as
/// used.
pub fn compute_used_exports_by_module(
    c: &Component,
) -> std::collections::HashMap<crate::ir::CoreModuleId, std::collections::HashSet<String>> {
    use crate::ir::{Alias, CoreInstance};
    let mut out: std::collections::HashMap<
        crate::ir::CoreModuleId,
        std::collections::HashSet<String>,
    > = std::collections::HashMap::new();
    // Map: instance -> module it instantiates.
    let mut inst_module: std::collections::HashMap<
        crate::ir::CoreInstanceId,
        crate::ir::CoreModuleId,
    > = std::collections::HashMap::new();
    for (iid, inst) in c.core_instances.iter() {
        if let CoreInstance::Instantiate { module, .. } = inst {
            inst_module.insert(iid, *module);
        }
    }
    // First pass: aliases pull exports out by name.
    for (_, alias) in c.aliases.iter() {
        if let Alias::CoreInstanceExport { instance, name, .. } = alias {
            if let Some(mid) = inst_module.get(instance) {
                out.entry(*mid).or_default().insert(name.clone());
            }
        }
    }
    // Second pass: CoreInstantiate args pass whole instances. When
    // an argument-supplied instance IS a module instance, the
    // receiving module's imports name WHICH exports of the arg-
    // instance it wants (imports of the form
    // `(import "<arg-name>" "<field>" ...)`). Parse the receiving
    // module's imports section to determine which exports of each
    // source module are actually used by name.
    //
    // If receiving-module parse fails, fall back to the safe path:
    // mark the source module as "used-as-arg-unknown" so the
    // tree-shake pass skips it entirely.
    let mut fallback_all: std::collections::HashSet<crate::ir::CoreModuleId> =
        std::collections::HashSet::new();
    for (_, inst) in c.core_instances.iter() {
        if let CoreInstance::Instantiate {
            module: receiving_mid,
            args,
        } = inst
        {
            // Build a lookup: arg-name → source module id.
            let mut arg_to_module: std::collections::HashMap<
                &str,
                crate::ir::CoreModuleId,
            > = std::collections::HashMap::new();
            for arg in args {
                if let Some(src_mid) = inst_module.get(&arg.instance) {
                    arg_to_module.insert(arg.name.as_str(), *src_mid);
                }
            }
            if arg_to_module.is_empty() {
                continue;
            }
            // Look up receiving module's bytes.
            let Some(receiving) = c.core_modules.get(*receiving_mid) else {
                for src in arg_to_module.values() {
                    fallback_all.insert(*src);
                }
                continue;
            };
            // Scan its imports. wasmparser walks each Import section
            // entry; for each, its `module` field names the wasm-
            // instantiation-arg and `name` names the exported item
            // from that arg's instance.
            let mut ok = true;
            let mut per_import: Vec<(String, String)> = Vec::new();
            for payload in wasmparser::Parser::new(0).parse_all(&receiving.bytes) {
                let Ok(p) = payload else {
                    ok = false;
                    break;
                };
                if let wasmparser::Payload::ImportSection(reader) = p {
                    for group in reader {
                        let Ok(group) = group else {
                            ok = false;
                            break;
                        };
                        match group {
                            wasmparser::Imports::Single(_, imp) => {
                                per_import.push((
                                    imp.module.to_string(),
                                    imp.name.to_string(),
                                ));
                            }
                            wasmparser::Imports::Compact1 { module, items } => {
                                for it in items {
                                    let Ok(it) = it else {
                                        ok = false;
                                        break;
                                    };
                                    per_import.push((
                                        module.to_string(),
                                        it.name.to_string(),
                                    ));
                                }
                            }
                            wasmparser::Imports::Compact2 { module, names, .. } => {
                                for n in names {
                                    let Ok(n) = n else {
                                        ok = false;
                                        break;
                                    };
                                    per_import.push((module.to_string(), n.to_string()));
                                }
                            }
                        }
                    }
                    break;
                }
            }
            if !ok {
                for src in arg_to_module.values() {
                    fallback_all.insert(*src);
                }
                continue;
            }
            // Map each (arg-name, field) import to (source-module,
            // export-name).
            for (mod_field, name) in per_import {
                if let Some(src_mid) = arg_to_module.get(mod_field.as_str()) {
                    out.entry(*src_mid).or_default().insert(name);
                }
            }
        }
    }
    // Remove fallback modules — for those we couldn't scan the
    // receiver's imports, so we don't have per-export info and
    // must keep the export section untouched.
    for mid in fallback_all {
        out.remove(&mid);
    }
    out
}

/// Rewrite a core module's export section to include only the
/// names in `keep`. Returns `Ok(Some(new_bytes))` when the module
/// was rewritten (i.e., strictly narrowed), `Ok(None)` when every
/// existing export is already in `keep` (no rewrite needed), and
/// `Err(_)` when the module fails to parse.
pub fn strip_module_exports_to(
    bytes: &[u8],
    keep: &std::collections::HashSet<String>,
) -> Result<Option<Vec<u8>>> {
    use wasm_encoder::ExportSection;
    use wasmparser::{Parser, Payload};

    // First pass: find the export section's range and decide
    // whether stripping actually reduces the set.
    let mut export_section_range: Option<std::ops::Range<usize>> = None;
    let mut existing_exports: Vec<(String, wasmparser::ExternalKind, u32)> = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        let p = payload.map_err(|e| anyhow::anyhow!("parse: {e}"))?;
        if let Payload::ExportSection(reader) = p {
            export_section_range = Some(reader.range());
            for e in reader {
                let ex = e.map_err(|e| anyhow::anyhow!("export: {e}"))?;
                existing_exports.push((ex.name.to_string(), ex.kind, ex.index));
            }
            break;
        }
    }
    let Some(range) = export_section_range else {
        // No export section — nothing to strip.
        return Ok(None);
    };
    let will_drop = existing_exports.iter().any(|(n, _, _)| !keep.contains(n));
    if !will_drop {
        return Ok(None);
    }
    // Build the replacement export section from the retained
    // entries. Section id for `export` in core Wasm is 7.
    let mut new_exports = ExportSection::new();
    for (name, kind, idx) in &existing_exports {
        if !keep.contains(name) {
            continue;
        }
        let enc_kind = match kind {
            wasmparser::ExternalKind::Func => wasm_encoder::ExportKind::Func,
            wasmparser::ExternalKind::Table => wasm_encoder::ExportKind::Table,
            wasmparser::ExternalKind::Memory => wasm_encoder::ExportKind::Memory,
            wasmparser::ExternalKind::Global => wasm_encoder::ExportKind::Global,
            wasmparser::ExternalKind::Tag => wasm_encoder::ExportKind::Tag,
            // Exact-typed forms (introduced by the typed-continuations
            // / GC proposals) aren't yet round-tripped by
            // wasm_encoder::ExportKind. Fall back to skipping this
            // export from the tree-shake output; wasm-opt will still
            // see the ORIGINAL export section for this case since
            // the caller falls back to the input on any error.
            _ => anyhow::bail!(
                "unsupported ExternalKind variant during tree-shake: {kind:?}"
            ),
        };
        new_exports.export(name, enc_kind, *idx);
    }

    // Second pass: emit the module with the export section
    // replaced. The new export section is encoded via
    // ExportSection which writes its own section header (id +
    // LEB len). RawSection also handles other sections' bytes
    // verbatim.
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    // Copy the module preamble (magic + version).
    if bytes.len() < 8 {
        anyhow::bail!("module too short: {} bytes", bytes.len());
    }
    out.extend_from_slice(&bytes[..8]);
    // Iterate sections and either copy their raw bytes or replace
    // the export section.
    for payload in Parser::new(0).parse_all(bytes) {
        let p = payload.map_err(|e| anyhow::anyhow!("parse: {e}"))?;
        let (sid, r) = match &p {
            Payload::TypeSection(r) => (1u8, r.range()),
            Payload::ImportSection(r) => (2, r.range()),
            Payload::FunctionSection(r) => (3, r.range()),
            Payload::TableSection(r) => (4, r.range()),
            Payload::MemorySection(r) => (5, r.range()),
            Payload::GlobalSection(r) => (6, r.range()),
            Payload::ExportSection(r) => {
                // Skip — replaced by `new_exports` below.
                let _ = r;
                continue;
            }
            Payload::StartSection { range, .. } => (8, range.clone()),
            Payload::ElementSection(r) => (9, r.range()),
            Payload::CodeSectionStart { range, .. } => (10, range.clone()),
            Payload::DataSection(r) => (11, r.range()),
            Payload::DataCountSection { range, .. } => (12, range.clone()),
            Payload::TagSection(r) => (13, r.range()),
            Payload::CustomSection(cr) => (0, cr.range()),
            _ => continue,
        };
        // For CodeSection we get CodeSectionStart's range; the
        // section body immediately follows CodeSectionStart's
        // header. Wasmparser reports `range` as the SECTION
        // PAYLOAD range (excluding the section-id + LEB len that
        // precede it in the binary). Emit via `RawSection`.
        let data = &bytes[r.clone()];
        out.push(sid);
        write_leb128_u32(&mut out, data.len() as u32);
        out.extend_from_slice(data);
    }
    // Insert the replacement export section AT THE POSITION where
    // the original section was — sections in a core module must
    // appear in the canonical order. `wasm-encoder::ExportSection`
    // knows how to emit itself as a section with header. We take a
    // different approach: after the loop above we've written every
    // OTHER section already. Now insert exports at the right
    // canonical spot. Core-Wasm section-id order is fixed:
    //   type=1, import=2, function=3, table=4, memory=5, global=6,
    //   export=7, start=8, element=9, code=10, data=11, ...
    // We need to place the export section between global(6) and
    // start(8). Since we skipped it in the loop, we need to
    // insert it at the right byte offset.
    //
    // Simpler: rebuild the whole binary with a fresh section
    // walker that inserts the exports at position 7. We restart.
    let _ = range;
    // Re-do: walk sections in order (id-sorted for the
    // canonical-order slots 1..12, then customs interleaved
    // afterward — but the module we're rewriting already has
    // canonical order, so we can just track "have we written
    // the exports yet" and insert them before the first section
    // with id > 7.
    let mut out2: Vec<u8> = Vec::with_capacity(bytes.len());
    out2.extend_from_slice(&bytes[..8]);
    let mut wrote_exports = false;
    for payload in Parser::new(0).parse_all(bytes) {
        let p = payload.map_err(|e| anyhow::anyhow!("parse: {e}"))?;
        let (sid, r): (u8, std::ops::Range<usize>) = match &p {
            Payload::TypeSection(r) => (1, r.range()),
            Payload::ImportSection(r) => (2, r.range()),
            Payload::FunctionSection(r) => (3, r.range()),
            Payload::TableSection(r) => (4, r.range()),
            Payload::MemorySection(r) => (5, r.range()),
            Payload::GlobalSection(r) => (6, r.range()),
            Payload::ExportSection(_) => {
                // Emit the replacement here.
                emit_export_section(&mut out2, &new_exports);
                wrote_exports = true;
                continue;
            }
            Payload::StartSection { range, .. } => (8, range.clone()),
            Payload::ElementSection(r) => (9, r.range()),
            Payload::CodeSectionStart { range, .. } => (10, range.clone()),
            Payload::DataSection(r) => (11, r.range()),
            Payload::DataCountSection { range, .. } => (12, range.clone()),
            Payload::TagSection(r) => (13, r.range()),
            Payload::CustomSection(cr) => (0, cr.range()),
            _ => continue,
        };
        // If we haven't written exports yet and this section id is
        // strictly greater than 7 (export), insert them now.
        if !wrote_exports && sid > 7 && sid != 0 {
            emit_export_section(&mut out2, &new_exports);
            wrote_exports = true;
        }
        let data = &bytes[r];
        out2.push(sid);
        write_leb128_u32(&mut out2, data.len() as u32);
        out2.extend_from_slice(data);
    }
    if !wrote_exports {
        emit_export_section(&mut out2, &new_exports);
    }
    let _ = out;
    Ok(Some(out2))
}

fn emit_export_section(out: &mut Vec<u8>, section: &wasm_encoder::ExportSection) {
    use wasm_encoder::Section;
    section.append_to(out);
}

/// Predicate equivalent to `tegmentum:binaryen/analyzer.analyze`
/// answering `num_functions == 0 && !has_memory`. Computed inline
/// via `wasmparser` — no Binaryen call needed — so the subprocess
/// backend can gate on it without paying the analyze round-trip
/// itself. Matches the counters Binaryen's analyzer computes:
/// `num_functions` = locally-defined funcs + imported funcs;
/// `has_memory` = memory section OR imported memory.
///
/// Any parse error is treated as "not trivial" — Binaryen would
/// surface the same error and we should let the full path emit
/// the diagnostic rather than silently returning bytes.
///
/// Callers: keep the gate conservative — pair this predicate with
/// "no explicit passes / extra args" (see
/// `ExternalCoreOptimizer::optimize` and
/// `BinaryenComponentOptimizer::optimize`). A caller who supplied
/// passes opted into emission regardless of triviality.
pub fn is_trivial_core_module(bytes: &[u8]) -> bool {
    use wasmparser::{Imports, Parser, Payload, TypeRef};

    fn count_type_ref(ty: &TypeRef, funcs: &mut u32, has_mem: &mut bool) {
        if matches!(ty, TypeRef::Func(_)) {
            *funcs += 1;
        }
        if matches!(ty, TypeRef::Memory(_)) {
            *has_mem = true;
        }
    }

    let mut num_functions = 0u32;
    let mut has_memory = false;
    let Ok(payloads) = Parser::new(0).parse_all(bytes).collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    for p in payloads {
        match p {
            Payload::FunctionSection(reader) => {
                num_functions += reader.count();
            }
            Payload::ImportSection(reader) => {
                for group in reader {
                    let Ok(group) = group else { return false };
                    match group {
                        Imports::Single(_, imp) => {
                            count_type_ref(&imp.ty, &mut num_functions, &mut has_memory);
                        }
                        Imports::Compact1 { items, .. } => {
                            for it in items {
                                let Ok(it) = it else { return false };
                                count_type_ref(
                                    &it.ty,
                                    &mut num_functions,
                                    &mut has_memory,
                                );
                            }
                        }
                        Imports::Compact2 { ty, names, .. } => {
                            let n = names.count();
                            match ty {
                                TypeRef::Func(_) => num_functions += n,
                                TypeRef::Memory(_) => has_memory = true,
                                _ => {}
                            }
                        }
                    }
                }
            }
            Payload::MemorySection(reader) => {
                if reader.count() > 0 {
                    has_memory = true;
                }
            }
            _ => {}
        }
    }
    num_functions == 0 && !has_memory
}

/// Count the entries in a core module's export section.
/// Returns `None` if parsing fails or the module has no export
/// section.
pub fn count_module_exports(bytes: &[u8]) -> Option<usize> {
    for payload in wasmparser::Parser::new(0).parse_all(bytes) {
        let Ok(p) = payload else {
            return None;
        };
        if let wasmparser::Payload::ExportSection(reader) = p {
            let count = reader.count();
            return Some(count as usize);
        }
    }
    None
}

fn write_leb128_u32(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_two_export_module() -> Vec<u8> {
        // Two funcs: type () -> i32, one returns 42, other 99.
        // Exports: "keep" (func 0), "drop" (func 1).
        use wasm_encoder::{
            CodeSection, ExportKind, ExportSection, Function, FunctionSection, Module,
            TypeSection,
        };
        let mut m = Module::new();
        let mut types = TypeSection::new();
        types.ty().function([], [wasm_encoder::ValType::I32]);
        m.section(&types);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        funcs.function(0);
        m.section(&funcs);
        let mut exports = ExportSection::new();
        exports.export("keep", ExportKind::Func, 0);
        exports.export("drop", ExportKind::Func, 1);
        m.section(&exports);
        let mut code = CodeSection::new();
        let mut f0 = Function::new([]);
        f0.instructions().i32_const(42).end();
        code.function(&f0);
        let mut f1 = Function::new([]);
        f1.instructions().i32_const(99).end();
        code.function(&f1);
        m.section(&code);
        m.finish()
    }

    #[test]
    fn strip_module_exports_drops_unused() {
        let bytes = build_two_export_module();
        let mut keep = std::collections::HashSet::new();
        keep.insert("keep".to_string());
        let stripped = strip_module_exports_to(&bytes, &keep).unwrap();
        assert!(stripped.is_some(), "expected stripping to fire");
        let stripped = stripped.unwrap();

        // Re-parse and verify only "keep" survives.
        let mut names: Vec<String> = Vec::new();
        for payload in wasmparser::Parser::new(0).parse_all(&stripped) {
            if let wasmparser::Payload::ExportSection(r) = payload.unwrap() {
                for e in r {
                    names.push(e.unwrap().name.to_string());
                }
            }
        }
        assert_eq!(names, vec!["keep".to_string()]);

        // wasmparser validates the stripped module.
        wasmparser::Validator::new()
            .validate_all(&stripped)
            .expect("stripped module validates");
    }

    #[test]
    fn strip_module_exports_no_op_when_all_kept() {
        let bytes = build_two_export_module();
        let mut keep = std::collections::HashSet::new();
        keep.insert("keep".to_string());
        keep.insert("drop".to_string());
        let stripped = strip_module_exports_to(&bytes, &keep).unwrap();
        assert!(stripped.is_none(), "no rewrite when every export is kept");
    }

    fn build_empty_module() -> Vec<u8> {
        // A well-formed core module with just the preamble +
        // an empty type section — zero functions, zero imports,
        // no memory. Exactly the shape the analyzer-gated skip
        // targets.
        use wasm_encoder::{Module, TypeSection};
        let mut m = Module::new();
        let types = TypeSection::new();
        m.section(&types);
        m.finish()
    }

    #[test]
    fn is_trivial_core_module_flags_empty() {
        let bytes = build_empty_module();
        assert!(
            is_trivial_core_module(&bytes),
            "empty module (no funcs, no memory) should be trivial"
        );
    }

    #[test]
    fn is_trivial_core_module_rejects_module_with_funcs() {
        let bytes = build_two_export_module();
        assert!(
            !is_trivial_core_module(&bytes),
            "module with function section should not be trivial"
        );
    }

    #[test]
    fn external_optimizer_skips_trivial_module_without_spawn() {
        // The `program` name here is intentionally nonsense — if
        // the shortcut fails to fire, the subprocess spawn would
        // error and this test would fail. Passing proves the skip
        // returned the input bytes without ever reaching
        // `Command::new(...).output()`.
        let bytes = build_empty_module();
        let opt = ExternalCoreOptimizer {
            program: "wasm-opt-does-not-exist-abcdef".to_string(),
            extra_args: vec![],
        };
        let cfg = CoreOptConfig::default();
        let out = opt.optimize(&bytes, &cfg).expect("trivial skip should succeed");
        assert_eq!(out, bytes, "trivial skip returns input bytes unchanged");
    }

    #[test]
    fn external_optimizer_skip_opts_out_when_passes_supplied() {
        // Explicit pass list: caller opted into emission, so the
        // skip must NOT fire — the bogus `program` should now
        // surface as a spawn error.
        let bytes = build_empty_module();
        let opt = ExternalCoreOptimizer {
            program: "wasm-opt-does-not-exist-abcdef".to_string(),
            extra_args: vec![],
        };
        let mut cfg = CoreOptConfig::default();
        cfg.passes.push("dce".to_string());
        let err = opt.optimize(&bytes, &cfg).expect_err(
            "explicit passes must opt out of the skip and try the subprocess",
        );
        let msg = format!("{err:#}");
        assert!(
            msg.contains("wasm-opt-does-not-exist-abcdef")
                || msg.contains("failed to spawn"),
            "expected spawn failure, got: {msg}"
        );
    }
}

// ============================================================================
// Small temp-file helpers (avoid pulling in `tempfile`)
// ============================================================================

fn temp_path(tag: &str, ext: &str) -> Result<PathBuf> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let base = std::env::var_os("CARGO_TARGET_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut rng = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    // Cheap xorshift so successive calls in the same second don't collide.
    rng ^= rng.wrapping_mul(0x9e3779b97f4a7c15);
    let path = base.join(format!(
        "{tag}-{pid}-{r:x}.{ext}",
        pid = std::process::id(),
        r = rng
    ));
    // Make sure the parent dir exists (temp_dir usually does; be safe).
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to ensure temp directory {} exists",
                parent.display()
            )
        })?;
    }
    // Touch it so the caller knows the path is reserved.
    {
        let mut f = std::fs::File::create(&path)
            .with_context(|| format!("failed to reserve temp path {}", path.display()))?;
        let _ = f.write_all(b"");
    }
    Ok(path)
}

struct TempCleanup {
    paths: Vec<PathBuf>,
}

impl Drop for TempCleanup {
    fn drop(&mut self) {
        for p in &self.paths {
            let _ = std::fs::remove_file(p);
        }
    }
}
