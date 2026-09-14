//! Yield-injection instrumentation pass for the Track #1(b) preemption
//! mechanism.
//!
//! This crate is a build-time tool that transforms a WebAssembly core
//! module (or, transparently, every core module nested inside a Wasm
//! component) by injecting a call to a host-provided `yield` function
//! at every function entry and, when opted in, at every loop back-edge.
//! The transformed module remains standard, runtime-agnostic Wasm — no
//! Wasmtime/WAMR/browser dependency travels with it — and any embedder
//! that binds the imported yield function to a closure of its choice
//! can preempt the guest at those points without waiting for the guest
//! to voluntarily hit a safe point.
//!
//! See `docs/track1-preemption-investigation.md` (§3 and §5) for the
//! design rationale.
//!
//! # Usage
//!
//! ```no_run
//! use wasm_continuity_instrument::{instrument, InstrumentConfig};
//! let input = std::fs::read("guest.wasm").unwrap();
//! let output = instrument(&input, &InstrumentConfig::default()).unwrap();
//! std::fs::write("guest.instrumented.wasm", output).unwrap();
//! ```
//!
//! The transformed module gains one imported function
//! `(func (import "wasm-continuity:substrate" "yield"))` and one
//! `call $yield` instruction at the entry of every previously defined
//! function body. All other function indices in the module (in code,
//! exports, elements, start, and the name section) are shifted by one
//! to accommodate the new import. When [`InstrumentConfig::inject_at_loop_backedge`]
//! is set, one additional `call $yield` is injected before every
//! branch (`br`, `br_if`, `br_table`, `br_on_null`, `br_on_non_null`,
//! `br_on_cast`, `br_on_cast_fail`) whose target frame is a `loop`
//! block — i.e. every source-level back-edge inside the function body.
//!
//! # Feature coverage
//!
//! - Function-entry yields: the default. Enough to preempt any loop
//!   that includes a function call boundary.
//! - Loop back-edge yields: opt-in via
//!   [`InstrumentConfig::inject_at_loop_backedge`]. Required to preempt
//!   tight straight-line loops that never call another function.
//! - Component-model unwrapping: components are handled transparently.
//!   Each nested core module is instrumented independently and receives
//!   its own core-side yield import. When any nested core module gains
//!   (or already has) a `wasm-continuity:substrate::yield` core-module
//!   import, the pass ALSO promotes that yield to the component's outer
//!   surface: it adds one component-level instance import at
//!   [`YIELD_COMPONENT_IMPORT_INSTANCE`] (export
//!   [`YIELD_COMPONENT_IMPORT_NAME`]), aliases the yield function out
//!   of that import, canon-lowers it to a shared core function, and
//!   rewires every nested core module's `core:instance
//!   (instantiate)`'s `with` clauses to satisfy the core-side yield
//!   import from the shared lowered func. The Wasmtime component
//!   linker (`wasm-continuity-preemption-wasmtime::link_yield_handler_component`)
//!   binds against exactly that outer instance import. Non-module,
//!   non-core-instance component sections are preserved verbatim
//!   (with any indices they carry shifted through the promotion).
//! - Idempotency-with-reuse: instrumenting an already-instrumented
//!   input with the same config is a silent no-op (byte-identical
//!   output). Adding back-edge instrumentation to a module that
//!   already has entry-yields is also supported — only the back-edges
//!   get added, no double entry-yields.
//!
//! # Substrate integration surface
//!
//! This crate is intentionally *only* the transformation. The runtime
//! side is split across two crates:
//!
//! * **`wasm_continuity_driver::SubstrateYieldHandler`** — a
//!   runtime-agnostic trait a substrate implements to answer
//!   `Continue` vs `RequestFreeze` at every yield. Ships with two
//!   reference implementations, `NoOpYieldHandler` and
//!   `PeriodicYieldHandler`. The trait is narrower than the
//!   three-variant sketch this file originally recommended: the freeze
//!   pipeline is driven by the engine adapter after it catches the
//!   trap that `RequestFreeze` becomes, so the trait itself does not
//!   need to carry a freeze verb or a trap-reason string.
//! * **`wasm-continuity-preemption-wasmtime`** — the Wasmtime adapter
//!   that binds this crate's [`YIELD_IMPORT_MODULE`] +
//!   [`YIELD_IMPORT_NAME`] on a `wasmtime::Linker` and translates a
//!   `RequestFreeze` decision into a `wasmtime::Error` (raised as a
//!   trap that propagates out of the guest entry-point). Public API:
//!   `link_yield_handler(linker, handler)`.
//!
//! Because instrumentation is a static rewrite, every yield sits at a
//! call-boundary safe point — the operand stack is empty at the trap
//! boundary, so re-entering the same guest export after a freeze
//! commit is a valid continuation. The follow-up that catches the trap
//! and drives `Substrate::begin_freeze` is tracked in the design doc.

#![forbid(unsafe_code)]

use std::convert::Infallible;

use thiserror::Error;
use wasm_encoder::reencode::{
    Error as ReencodeError, Reencode, ReencodeComponent, RoundtripReencoder,
};
use wasm_encoder::{
    Alias, CanonicalFunctionSection, CanonicalOption, CodeSection, Component,
    ComponentAliasSection, ComponentExportKind, ComponentImportSection, ComponentSectionId,
    ComponentTypeRef, ComponentTypeSection, EntityType, ExportKind, ImportSection, InstanceSection,
    InstanceType, Instruction, Module, ModuleArg, PrimitiveValType, RawSection, SectionId,
    TypeSection,
};
use wasmparser::{Encoding, Operator, Parser, Payload, TypeRef};

/// The default `module` field for the injected yield import.
pub const YIELD_IMPORT_MODULE: &str = "wasm-continuity:substrate";

/// The default `name` field for the injected yield import.
pub const YIELD_IMPORT_NAME: &str = "yield";

/// Component-level instance import name emitted when the pass promotes
/// the injected core-module yield to the outer component surface. The
/// Wasmtime component adapter (see
/// `wasm_continuity_preemption_wasmtime::YIELD_COMPONENT_IMPORT_INSTANCE`)
/// binds against exactly this name.
pub const YIELD_COMPONENT_IMPORT_INSTANCE: &str = "wasm-continuity:preemption/substrate";

/// Component-level function export name within the promoted substrate
/// instance import — see [`YIELD_COMPONENT_IMPORT_INSTANCE`].
pub const YIELD_COMPONENT_IMPORT_NAME: &str = "yield";

// -----------------------------------------------------------------------------
// Config / errors / dry-run
// -----------------------------------------------------------------------------

/// Configuration for a single instrumentation pass. Defaults are the
/// MVP shape: yield at every function entry, using the default import
/// module/name, no back-edge injection, and error on re-instrumentation
/// when the config disagrees with what's already in the module.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct InstrumentConfig {
    /// Module name for the injected yield import.
    pub yield_import_module: String,
    /// Function name for the injected yield import.
    pub yield_import_name: String,
    /// If true (default), inject a `call $yield` at every function
    /// entry.
    pub inject_at_function_entry: bool,
    /// If true (default false), inject a `call $yield` before every
    /// branch (`br`, `br_if`, `br_table`, `br_on_null`,
    /// `br_on_non_null`, `br_on_cast`, `br_on_cast_fail`) whose target
    /// frame is a `loop` block. This covers tight straight-line loops
    /// that never call a function — the case function-entry yields
    /// cannot preempt.
    pub inject_at_loop_backedge: bool,
    /// If true (default false), when the input already contains yield
    /// state that the current config does not want (e.g. entry-yields
    /// are present but `inject_at_function_entry` is false), treat the
    /// input as an intentional re-run and return the input unchanged
    /// rather than erroring with [`InstrumentError::AlreadyInstrumented`].
    /// This flag is intended for the CLI's `--allow-reinstrument`
    /// switch; it has no effect on the byte-identical idempotent case,
    /// which is always a silent no-op regardless.
    pub allow_reinstrument: bool,
}

impl Default for InstrumentConfig {
    fn default() -> Self {
        Self {
            yield_import_module: YIELD_IMPORT_MODULE.to_string(),
            yield_import_name: YIELD_IMPORT_NAME.to_string(),
            inject_at_function_entry: true,
            inject_at_loop_backedge: false,
            allow_reinstrument: false,
        }
    }
}

/// Errors returned by [`instrument`] and [`dry_run`].
#[derive(Debug, Error)]
pub enum InstrumentError {
    /// The input Wasm did not parse.
    #[error("wasm parse error: {0}")]
    Parse(String),
    /// The instrumented output failed to encode.
    #[error("wasm encode error: {0}")]
    Encode(String),
    /// The input already imports something at `(module, name)` but its
    /// entity type is not a function type of signature `() -> ()`. We
    /// refuse to rewrite rather than shadowing an unrelated import.
    #[error("input already has an import named '{module}::{name}' with a mismatched signature")]
    ConflictingImport {
        /// The `module` field of the offending existing import (matches
        /// [`InstrumentConfig::yield_import_module`]).
        module: String,
        /// The `name` field of the offending existing import (matches
        /// [`InstrumentConfig::yield_import_name`]).
        name: String,
    },
    /// The input already has yield state that the current config
    /// cannot reproduce or remove (for example: entry-yields exist but
    /// `inject_at_function_entry` is false). Pass
    /// [`InstrumentConfig::allow_reinstrument`] to downgrade this to a
    /// silent no-op that returns the input unchanged.
    #[error(
        "input at '{module}::{name}' is already instrumented in a way this config \
         cannot reproduce; pass allow_reinstrument to accept it as-is"
    )]
    AlreadyInstrumented {
        /// The `module` field of the existing yield import.
        module: String,
        /// The `name` field of the existing yield import.
        name: String,
    },
    /// The input has entry-yield calls in some but not all defined
    /// functions. That is not a state normal instrumentation ever
    /// produces — either the module was hand-edited, or it was
    /// partially processed by a broken run. The caller needs to know:
    /// naively re-running would leave the module in the same broken
    /// state.
    #[error(
        "input is partially instrumented: {instrumented_funcs} of {total_funcs} \
         defined functions have a leading yield call"
    )]
    PartiallyInstrumented {
        /// Number of defined functions whose first operator is
        /// `Call(yield_funcidx)`.
        instrumented_funcs: usize,
        /// Total number of defined functions in the module.
        total_funcs: usize,
    },
    /// An internal invariant of the instrumentation was violated. Not
    /// expected to appear in practice; report as a bug.
    #[error("internal instrumentation error: {0}")]
    Internal(String),
}

/// Report produced by [`dry_run`]. Not for wire use; the shape may
/// grow.
#[derive(Debug, Clone, Default)]
pub struct DryRunReport {
    /// Number of *defined* functions in the module. For components,
    /// this aggregates across all nested core modules. Function
    /// imports are not counted here.
    pub functions_in_module: usize,
    /// Number of `call $yield` instructions that would be injected at
    /// function entries. With `inject_at_function_entry = true` and a
    /// fresh (uninstrumented) input, this equals
    /// [`Self::functions_in_module`]. With re-instrumentation of an
    /// already-instrumented input, this is 0.
    pub yields_to_inject: usize,
    /// Number of `call $yield` instructions that would be injected
    /// before loop back-edges. Zero when `inject_at_loop_backedge` is
    /// false or when the input already has them all.
    pub yields_at_loop_backedges: usize,
    /// Whether the input is a component.
    pub is_component: bool,
    /// Whether the input already declares a yield import with our
    /// (module, name) pair. For components, true if *any* nested core
    /// module has one.
    pub already_has_yield_import: bool,
    /// Number of core modules that would be instrumented. 1 for a
    /// core-module input, N for a component with N nested core
    /// modules.
    pub nested_modules: usize,
    /// Number of component-level yield imports the pass would emit.
    /// 0 for pure core-module inputs, 0 for a component whose nested
    /// modules produce no yield imports, 0 for a component that already
    /// carries our promotion, else 1 per component whose nested modules
    /// need a `with` clause satisfied by the outer surface. Aggregates
    /// across nested components.
    pub component_level_yield_imports: usize,
}

/// Count how many yields would be injected without producing output.
pub fn dry_run(bytes: &[u8], config: &InstrumentConfig) -> Result<DryRunReport, InstrumentError> {
    if is_component_input(bytes)? {
        return dry_run_component(bytes, config);
    }
    let analysis = analyze_core_module(bytes, config)?;
    let plan = decide_plan(&analysis, config)?;
    let mut report = DryRunReport {
        functions_in_module: analysis.defined_function_bodies,
        yields_to_inject: plan.entry_yields_to_add,
        yields_at_loop_backedges: plan.backedge_yields_to_add,
        is_component: false,
        already_has_yield_import: analysis.existing_yield_import.is_some(),
        nested_modules: 1,
        component_level_yield_imports: 0,
    };
    // If the entire module has zero defined functions, there is nothing
    // to instrument, so nothing to report.
    if !config.inject_at_function_entry && !config.inject_at_loop_backedge {
        report.yields_to_inject = 0;
        report.yields_at_loop_backedges = 0;
    }
    Ok(report)
}

/// Instrument the given Wasm bytes. Returns the instrumented module,
/// or the input unchanged when the input is already fully instrumented
/// with the requested config.
pub fn instrument(bytes: &[u8], config: &InstrumentConfig) -> Result<Vec<u8>, InstrumentError> {
    if is_component_input(bytes)? {
        return instrument_component(bytes, config);
    }
    instrument_core_module(bytes, config)
}

// -----------------------------------------------------------------------------
// Top-level dispatch helpers
// -----------------------------------------------------------------------------

fn is_component_input(bytes: &[u8]) -> Result<bool, InstrumentError> {
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| InstrumentError::Parse(e.to_string()))?;
        if let Payload::Version { encoding, .. } = payload {
            return Ok(matches!(encoding, Encoding::Component));
        }
    }
    Err(InstrumentError::Parse("empty wasm stream".into()))
}

// -----------------------------------------------------------------------------
// Core-module analysis
// -----------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Analysis {
    function_imports: u32,
    defined_function_bodies: usize,
    type_count: u32,
    existing_unit_type_index: Option<u32>,
    has_type_section: bool,
    has_import_section: bool,
    existing_yield_import: Option<ExistingYieldImport>,
    /// Per-function-body analysis, in code-section order. Populated iff
    /// `existing_yield_import` is `Some(MatchingSignature)`; otherwise
    /// empty (there is no yield_funcidx to look for).
    bodies: Vec<BodyAnalysis>,
}

#[derive(Debug, Clone, Copy)]
enum ExistingYieldImport {
    /// The yield import exists with `() -> ()` signature. Its funcidx
    /// (in the instrumented module) is embedded.
    MatchingSignature {
        funcidx: u32,
    },
    MismatchedSignature,
}

/// Per-body summary used for idempotency detection.
#[derive(Debug, Clone, Copy, Default)]
struct BodyAnalysis {
    /// The very first operator of the body is `Call(yield_funcidx)`.
    starts_with_yield_call: bool,
    /// Number of branch operators whose target frame is a `loop` — the
    /// back-edges we'd inject a yield before.
    loop_backedge_branches: usize,
    /// Of those, how many are already preceded by `Call(yield_funcidx)`.
    loop_backedge_branches_with_leading_yield: usize,
}

fn analyze_core_module(
    bytes: &[u8],
    config: &InstrumentConfig,
) -> Result<Analysis, InstrumentError> {
    let mut state = AnalyzeState::default();
    let mut function_body_slices: Vec<wasmparser::FunctionBody<'_>> = Vec::new();

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| InstrumentError::Parse(e.to_string()))?;
        match payload {
            Payload::Version {
                encoding: Encoding::Component,
                ..
            } => {
                return Err(InstrumentError::Internal(
                    "analyze_core_module called on a component".into(),
                ));
            }
            Payload::TypeSection(reader) => state.absorb_type_section(reader)?,
            Payload::ImportSection(reader) => state.absorb_import_section(reader, config)?,
            Payload::CodeSectionStart { count, .. } => {
                state.defined_function_bodies = usize::try_from(count).map_err(|_| {
                    InstrumentError::Internal("code section function count overflow".into())
                })?;
            }
            Payload::CodeSectionEntry(body) => function_body_slices.push(body),
            Payload::End(_) => break,
            _ => {}
        }
    }

    // Analyze bodies for back-edge tracking. If the yield import is
    // already present we use its known funcidx; otherwise we use the
    // funcidx we WOULD assign (function_imports), so back-edge counts
    // are meaningful even in fresh mode.
    let yield_funcidx_for_bodies = match state.existing_yield_import {
        Some(ExistingYieldImport::MatchingSignature { funcidx }) => Some(funcidx),
        _ => None,
    };
    let mut bodies: Vec<BodyAnalysis> = Vec::new();
    // We only need to walk bodies at all if we're looking for
    // pre-existing yield calls OR if the caller cares about back-edge
    // counts. Walking is cheap, so do it whenever a code section
    // existed.
    for body in &function_body_slices {
        // If no yield import exists, use a sentinel that no operator
        // matches. This lets the body walk still count back-edges
        // (starts_with_yield_call and *_with_leading_yield will be
        // false, which is correct for a fresh module).
        let funcidx = yield_funcidx_for_bodies.unwrap_or(u32::MAX);
        bodies.push(analyze_body(body, funcidx)?);
    }

    Ok(Analysis {
        function_imports: state.function_imports,
        defined_function_bodies: state.defined_function_bodies,
        type_count: state.type_count,
        existing_unit_type_index: state.existing_unit_type_index,
        has_type_section: state.has_type_section,
        has_import_section: state.has_import_section,
        existing_yield_import: state.existing_yield_import,
        bodies,
    })
}

/// Section-walk state for `analyze_core_module`. Extracted to keep
/// that function under clippy's line limit.
#[derive(Default)]
struct AnalyzeState {
    function_imports: u32,
    defined_function_bodies: usize,
    type_count: u32,
    existing_unit_type_index: Option<u32>,
    has_type_section: bool,
    has_import_section: bool,
    existing_yield_import: Option<ExistingYieldImport>,
    /// Type space: `type_is_unit_func[i]` == true iff type i is `() -> ()`.
    type_is_unit_func: Vec<bool>,
}

impl AnalyzeState {
    fn absorb_type_section(
        &mut self,
        reader: wasmparser::TypeSectionReader<'_>,
    ) -> Result<(), InstrumentError> {
        self.has_type_section = true;
        for group in reader {
            let group = group.map_err(|e| InstrumentError::Parse(e.to_string()))?;
            for sub in group.into_types() {
                let is_unit_func = match &sub.composite_type.inner {
                    wasmparser::CompositeInnerType::Func(f) => {
                        f.params().is_empty() && f.results().is_empty()
                    }
                    _ => false,
                };
                self.type_is_unit_func.push(is_unit_func);
                if is_unit_func && self.existing_unit_type_index.is_none() {
                    self.existing_unit_type_index = Some(self.type_count);
                }
                self.type_count = self
                    .type_count
                    .checked_add(1)
                    .ok_or_else(|| InstrumentError::Internal("type count overflow".into()))?;
            }
        }
        Ok(())
    }

    fn absorb_import_section(
        &mut self,
        reader: wasmparser::ImportSectionReader<'_>,
        config: &InstrumentConfig,
    ) -> Result<(), InstrumentError> {
        self.has_import_section = true;
        for import in reader.into_imports() {
            let import = import.map_err(|e| InstrumentError::Parse(e.to_string()))?;
            let is_yield_import = import.module == config.yield_import_module
                && import.name == config.yield_import_name;
            match import.ty {
                TypeRef::Func(ty_idx) => {
                    if is_yield_import {
                        let matches = usize::try_from(ty_idx)
                            .ok()
                            .and_then(|i| self.type_is_unit_func.get(i).copied())
                            .unwrap_or(false);
                        self.existing_yield_import = Some(if matches {
                            ExistingYieldImport::MatchingSignature {
                                funcidx: self.function_imports,
                            }
                        } else {
                            ExistingYieldImport::MismatchedSignature
                        });
                    }
                    self.function_imports =
                        self.function_imports.checked_add(1).ok_or_else(|| {
                            InstrumentError::Internal("function-import count overflow".into())
                        })?;
                }
                _ => {
                    if is_yield_import {
                        self.existing_yield_import = Some(ExistingYieldImport::MismatchedSignature);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Walk a function body once, computing the fields of [`BodyAnalysis`].
fn analyze_body(
    body: &wasmparser::FunctionBody<'_>,
    yield_funcidx: u32,
) -> Result<BodyAnalysis, InstrumentError> {
    let mut reader = body
        .get_operators_reader()
        .map_err(|e| InstrumentError::Parse(e.to_string()))?;

    // The function body has an implicit top-level frame — treat it as
    // a non-loop block. Each Block/Loop/If/Try/TryTable pushes one
    // frame; each End pops one.
    let mut stack: Vec<FrameKind> = vec![FrameKind::Block];
    let mut first = true;
    let mut starts_with_yield_call = false;
    let mut prev_was_yield_call = false;
    let mut loop_backedge_branches: usize = 0;
    let mut loop_backedge_branches_with_leading_yield: usize = 0;

    while !reader.eof() {
        let op = reader
            .read()
            .map_err(|e| InstrumentError::Parse(e.to_string()))?;

        if first {
            starts_with_yield_call = matches!(
                &op,
                Operator::Call { function_index } if *function_index == yield_funcidx
            );
            first = false;
        }

        let is_yield_call = matches!(
            &op,
            Operator::Call { function_index } if *function_index == yield_funcidx
        );

        // For each branch, check whether it targets a loop frame.
        let branch_loop_targets: Option<Vec<bool>> = branch_loop_targets(&op, &stack);
        if let Some(targets) = branch_loop_targets {
            // Any target being a loop => this is a "back-edge branch"
            // for injection purposes. We over-count for br_table when
            // any (not all) target is a loop; that mirrors the
            // instrumentation policy (yield-before-br_table if any arm
            // is a loop).
            if targets.iter().any(|b| *b) {
                loop_backedge_branches += 1;
                if prev_was_yield_call {
                    loop_backedge_branches_with_leading_yield += 1;
                }
            }
        }

        // Update the frame stack.
        match &op {
            Operator::Loop { .. } => stack.push(FrameKind::Loop),
            Operator::Block { .. } | Operator::If { .. } | Operator::Try { .. } => {
                stack.push(FrameKind::Block);
            }
            Operator::TryTable { .. } => stack.push(FrameKind::Block),
            Operator::End => {
                // Underflow the stack means the function-body End; the
                // reader terminates then.
                let _ = stack.pop();
            }
            _ => {}
        }

        prev_was_yield_call = is_yield_call;
    }

    Ok(BodyAnalysis {
        starts_with_yield_call,
        loop_backedge_branches,
        loop_backedge_branches_with_leading_yield,
    })
}

/// A pared-down classification of Wasm control-flow frames — the only
/// distinction we care about is Loop (target of a `br` is a back-edge)
/// versus everything else (target is a forward-jump).
#[derive(Debug, Clone, Copy)]
enum FrameKind {
    Loop,
    Block,
}

/// For branch operators, return a per-target flag `true` iff that
/// target's frame (looked up at `stack.len() - 1 - relative_depth`) is
/// a `Loop`. `None` for non-branch operators.
fn branch_loop_targets(op: &Operator<'_>, stack: &[FrameKind]) -> Option<Vec<bool>> {
    let stack_depth = stack.len();
    // A branch's relative_depth going past the stack is a malformed
    // module; we return `false` here (not-a-back-edge) and let
    // downstream reencoding surface the parse error.
    let is_loop = |rel: u32| -> bool {
        let Ok(idx) = usize::try_from(rel) else {
            return false;
        };
        if idx >= stack_depth {
            return false;
        }
        matches!(stack[stack_depth - 1 - idx], FrameKind::Loop)
    };
    match op {
        Operator::Br { relative_depth }
        | Operator::BrIf { relative_depth }
        | Operator::BrOnNull { relative_depth }
        | Operator::BrOnNonNull { relative_depth }
        | Operator::BrOnCast { relative_depth, .. }
        | Operator::BrOnCastFail { relative_depth, .. } => Some(vec![is_loop(*relative_depth)]),
        Operator::BrTable { targets } => {
            let mut v = Vec::new();
            v.push(is_loop(targets.default()));
            for t in targets.targets() {
                let Ok(t) = t else {
                    // Malformed br_table body; skip. Reencoding will
                    // surface this later.
                    return Some(v);
                };
                v.push(is_loop(t));
            }
            Some(v)
        }
        _ => None,
    }
}

// -----------------------------------------------------------------------------
// Instrumentation plan (fresh vs reuse, entries + back-edges)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Plan {
    entry_yields_to_add: usize,
    backedge_yields_to_add: usize,
    action: PlanAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlanAction {
    /// Input is byte-identical to what re-instrumentation would
    /// produce; return the input unchanged.
    Noop,
    /// The input has no yield import; add one and inject at entries
    /// and/or back-edges as configured.
    Fresh,
    /// The input already has a yield import at the expected position;
    /// reuse it, adding yields only where they are missing.
    Reuse,
}

fn decide_plan(analysis: &Analysis, config: &InstrumentConfig) -> Result<Plan, InstrumentError> {
    match analysis.existing_yield_import {
        Some(ExistingYieldImport::MismatchedSignature) => Err(InstrumentError::ConflictingImport {
            module: config.yield_import_module.clone(),
            name: config.yield_import_name.clone(),
        }),
        Some(ExistingYieldImport::MatchingSignature { .. }) => decide_plan_reuse(analysis, config),
        None => Ok(decide_plan_fresh(analysis, config)),
    }
}

fn decide_plan_fresh(analysis: &Analysis, config: &InstrumentConfig) -> Plan {
    // No yield import exists. Fresh instrumentation adds it and injects
    // wherever configured.
    if !config.inject_at_function_entry && !config.inject_at_loop_backedge {
        // No injection requested and no import exists → no-op.
        return Plan {
            entry_yields_to_add: 0,
            backedge_yields_to_add: 0,
            action: PlanAction::Noop,
        };
    }
    let entry = if config.inject_at_function_entry {
        analysis.defined_function_bodies
    } else {
        0
    };
    // `analyze_body` walked every function body during analysis and
    // populated `loop_backedge_branches`. Sum those up when the config
    // wants back-edge injection.
    let backedge = if config.inject_at_loop_backedge {
        analysis
            .bodies
            .iter()
            .map(|b| b.loop_backedge_branches)
            .sum()
    } else {
        0
    };
    Plan {
        entry_yields_to_add: entry,
        backedge_yields_to_add: backedge,
        action: PlanAction::Fresh,
    }
}

fn decide_plan_reuse(
    analysis: &Analysis,
    config: &InstrumentConfig,
) -> Result<Plan, InstrumentError> {
    let total_funcs = analysis.defined_function_bodies;
    let instrumented_funcs = analysis
        .bodies
        .iter()
        .filter(|b| b.starts_with_yield_call)
        .count();
    let entry_state = if instrumented_funcs == 0 {
        EntryState::None
    } else if instrumented_funcs == total_funcs {
        EntryState::All
    } else {
        EntryState::Partial
    };
    let total_backedges: usize = analysis
        .bodies
        .iter()
        .map(|b| b.loop_backedge_branches)
        .sum();
    let backedges_with_yield: usize = analysis
        .bodies
        .iter()
        .map(|b| b.loop_backedge_branches_with_leading_yield)
        .sum();
    let backedges_missing = total_backedges.saturating_sub(backedges_with_yield);

    let entry_action = match (entry_state, config.inject_at_function_entry) {
        (EntryState::None, true) => EntryAction::AddAll,
        (EntryState::Partial, _) => {
            return Err(InstrumentError::PartiallyInstrumented {
                instrumented_funcs,
                total_funcs,
            });
        }
        (EntryState::All, true) | (EntryState::None, false) => EntryAction::Nothing,
        (EntryState::All, false) => {
            if config.allow_reinstrument {
                EntryAction::Nothing
            } else {
                return Err(InstrumentError::AlreadyInstrumented {
                    module: config.yield_import_module.clone(),
                    name: config.yield_import_name.clone(),
                });
            }
        }
    };

    let backedge_action = match (
        backedges_missing > 0,
        backedges_with_yield > 0,
        config.inject_at_loop_backedge,
    ) {
        (_, _, true) => {
            if backedges_missing == 0 {
                BackedgeAction::Nothing
            } else {
                BackedgeAction::AddMissing
            }
        }
        (_, true, false) => {
            if config.allow_reinstrument {
                BackedgeAction::Nothing
            } else {
                return Err(InstrumentError::AlreadyInstrumented {
                    module: config.yield_import_module.clone(),
                    name: config.yield_import_name.clone(),
                });
            }
        }
        (_, false, false) => BackedgeAction::Nothing,
    };

    let entry_yields_to_add = match entry_action {
        EntryAction::AddAll => total_funcs,
        EntryAction::Nothing => 0,
    };
    let backedge_yields_to_add = match backedge_action {
        BackedgeAction::AddMissing => backedges_missing,
        BackedgeAction::Nothing => 0,
    };

    let action = if entry_yields_to_add == 0 && backedge_yields_to_add == 0 {
        PlanAction::Noop
    } else {
        PlanAction::Reuse
    };

    Ok(Plan {
        entry_yields_to_add,
        backedge_yields_to_add,
        action,
    })
}

#[derive(Debug, Clone, Copy)]
enum EntryState {
    None,
    Partial,
    All,
}

#[derive(Debug, Clone, Copy)]
enum EntryAction {
    Nothing,
    AddAll,
}

#[derive(Debug, Clone, Copy)]
enum BackedgeAction {
    Nothing,
    AddMissing,
}

// -----------------------------------------------------------------------------
// Core module instrumentation
// -----------------------------------------------------------------------------

fn instrument_core_module(
    bytes: &[u8],
    config: &InstrumentConfig,
) -> Result<Vec<u8>, InstrumentError> {
    instrument_core_module_inner(bytes, config, &std::collections::HashSet::new())
}

/// Variant of [`instrument_core_module`] that skips yield-injection
/// (both entry and back-edge) for any function whose original funcidx
/// is in `abi_skip_set`. Used by the component pass to keep
/// component-ABI helpers (`cabi_realloc`, `cabi_post_*`, and their
/// transitive call-graph reachees) un-instrumented — those functions
/// run in wasmtime's `may_leave = false` re-entry-guarded context,
/// where any call to a canon-lowered component import (i.e. our
/// promoted yield) traps with `cannot leave component instance`.
fn instrument_core_module_inner(
    bytes: &[u8],
    config: &InstrumentConfig,
    abi_skip_set: &std::collections::HashSet<u32>,
) -> Result<Vec<u8>, InstrumentError> {
    let analysis = analyze_core_module(bytes, config)?;
    let plan = decide_plan(&analysis, config)?;

    match plan.action {
        PlanAction::Noop => Ok(bytes.to_vec()),
        PlanAction::Fresh => instrument_fresh(bytes, &analysis, config, abi_skip_set),
        PlanAction::Reuse => instrument_reuse(bytes, &analysis, config, abi_skip_set),
    }
}

/// Compute the set of original core-module funcidx values whose yield
/// injection must be skipped because they participate in the component
/// canonical ABI. Starts from every function exported with a name that
/// matches a canonical-ABI export prefix (`cabi_realloc`, `cabi_post_*`,
/// `cabi_export_*`) and adds every function transitively reachable via
/// direct `call funcidx` edges. `call_indirect` targets are
/// conservatively ignored (Rust-emitted ABI helpers only use direct
/// calls, so the miss is fine in practice).
fn compute_abi_skip_set(bytes: &[u8]) -> Result<std::collections::HashSet<u32>, InstrumentError> {
    use std::collections::HashSet;
    let mut function_imports: u32 = 0;
    let mut initial: HashSet<u32> = HashSet::new();
    let mut bodies: Vec<wasmparser::FunctionBody<'_>> = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| InstrumentError::Parse(e.to_string()))?;
        match payload {
            Payload::ImportSection(reader) => {
                for imp in reader.into_imports() {
                    let imp = imp.map_err(|e| InstrumentError::Parse(e.to_string()))?;
                    if matches!(imp.ty, TypeRef::Func(_)) {
                        function_imports = function_imports.checked_add(1).ok_or_else(|| {
                            InstrumentError::Internal("import count overflow".into())
                        })?;
                    }
                }
            }
            Payload::ExportSection(reader) => {
                for exp in reader {
                    let exp = exp.map_err(|e| InstrumentError::Parse(e.to_string()))?;
                    if matches!(exp.kind, wasmparser::ExternalKind::Func)
                        && is_cabi_abi_name(exp.name)
                    {
                        initial.insert(exp.index);
                    }
                }
            }
            Payload::CodeSectionEntry(body) => bodies.push(body),
            _ => {}
        }
    }
    if initial.is_empty() {
        return Ok(HashSet::new());
    }
    // BFS over direct calls. funcidx X's body lives at bodies[X - function_imports]
    // for X >= function_imports; imports have no bodies in this module.
    let mut skip_set: HashSet<u32> = initial.clone();
    let mut frontier: Vec<u32> = initial.into_iter().collect();
    while let Some(idx) = frontier.pop() {
        if idx < function_imports {
            continue;
        }
        let body_i = (idx - function_imports) as usize;
        let Some(body) = bodies.get(body_i) else {
            continue;
        };
        let mut reader = body
            .get_operators_reader()
            .map_err(|e| InstrumentError::Parse(e.to_string()))?;
        while !reader.eof() {
            let op = reader
                .read()
                .map_err(|e| InstrumentError::Parse(e.to_string()))?;
            if let Operator::Call { function_index } = op {
                if !skip_set.contains(&function_index) {
                    skip_set.insert(function_index);
                    frontier.push(function_index);
                }
            }
        }
    }
    Ok(skip_set)
}

fn is_cabi_abi_name(name: &str) -> bool {
    name == "cabi_realloc"
        || name.starts_with("cabi_realloc_")
        || name.starts_with("cabi_post_")
        || name.starts_with("cabi_export_")
}

fn instrument_fresh(
    bytes: &[u8],
    analysis: &Analysis,
    config: &InstrumentConfig,
    abi_skip_set: &std::collections::HashSet<u32>,
) -> Result<Vec<u8>, InstrumentError> {
    // Nothing to inject and no import to add → trivial roundtrip.
    if analysis.defined_function_bodies == 0
        || (!config.inject_at_function_entry && !config.inject_at_loop_backedge)
    {
        return roundtrip(bytes);
    }

    let yield_funcidx = analysis.function_imports;
    let old_func_import_count = analysis.function_imports;
    let unit_type_index = analysis
        .existing_unit_type_index
        .unwrap_or(analysis.type_count);
    let need_new_unit_type = analysis.existing_unit_type_index.is_none();

    let mut reencoder = YieldInjector {
        mode: InjectMode::Fresh,
        yield_funcidx,
        old_func_import_count,
        unit_type_index,
        need_new_unit_type,
        emitted_new_unit_type: false,
        emitted_new_yield_import: false,
        need_new_import_section: !analysis.has_import_section,
        need_new_type_section: !analysis.has_type_section,
        yield_import_module: config.yield_import_module.clone(),
        yield_import_name: config.yield_import_name.clone(),
        inject_at_function_entry: config.inject_at_function_entry,
        inject_at_loop_backedge: config.inject_at_loop_backedge,
        abi_skip_set: abi_skip_set.clone(),
        code_body_cursor: 0,
        body_funcidx_base: analysis.function_imports,
    };

    let mut module = Module::new();
    reencoder
        .parse_core_module(&mut module, Parser::new(0), bytes)
        .map_err(map_reencode_err)?;

    if !reencoder.emitted_new_unit_type && need_new_unit_type {
        return Err(InstrumentError::Internal(
            "unit type section not emitted; input module had no type section \
             and no functions to trigger the intersperse hook"
                .into(),
        ));
    }
    if !reencoder.emitted_new_yield_import {
        return Err(InstrumentError::Internal(
            "yield import section not emitted; input module had no import \
             section and the intersperse hook was not fired at the expected position"
                .into(),
        ));
    }
    Ok(module.finish())
}

fn instrument_reuse(
    bytes: &[u8],
    analysis: &Analysis,
    config: &InstrumentConfig,
    abi_skip_set: &std::collections::HashSet<u32>,
) -> Result<Vec<u8>, InstrumentError> {
    let Some(ExistingYieldImport::MatchingSignature {
        funcidx: yield_funcidx,
    }) = analysis.existing_yield_import
    else {
        return Err(InstrumentError::Internal(
            "instrument_reuse called without matching-signature yield import".into(),
        ));
    };

    let mut reencoder = YieldInjector {
        mode: InjectMode::Reuse,
        yield_funcidx,
        old_func_import_count: 0,
        unit_type_index: 0,
        need_new_unit_type: false,
        emitted_new_unit_type: true,
        emitted_new_yield_import: true,
        need_new_import_section: false,
        need_new_type_section: false,
        yield_import_module: config.yield_import_module.clone(),
        yield_import_name: config.yield_import_name.clone(),
        inject_at_function_entry: config.inject_at_function_entry,
        inject_at_loop_backedge: config.inject_at_loop_backedge,
        abi_skip_set: abi_skip_set.clone(),
        code_body_cursor: 0,
        body_funcidx_base: analysis.function_imports,
    };
    // Reuse mode still walks bodies but does NOT shift function
    // indices (no new import was added). The `function_index` override
    // in Reencode is bypassed via `old_func_import_count = 0`, so any
    // index >= 0 stays put — which is what we want.

    let mut module = Module::new();
    reencoder
        .parse_core_module(&mut module, Parser::new(0), bytes)
        .map_err(map_reencode_err)?;
    Ok(module.finish())
}

// -----------------------------------------------------------------------------
// Reencoder
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InjectMode {
    /// A new yield import is being added; function indices for
    /// original defined functions shift up by one.
    Fresh,
    /// A matching yield import already exists at
    /// `yield_funcidx`; no shifting.
    Reuse,
}

#[allow(clippy::struct_excessive_bools)]
struct YieldInjector {
    mode: InjectMode,
    yield_funcidx: u32,
    /// Only meaningful in Fresh mode: any function index >= this shifts
    /// up by one. In Reuse mode this is 0 so the shift is a no-op.
    old_func_import_count: u32,
    unit_type_index: u32,
    need_new_unit_type: bool,
    emitted_new_unit_type: bool,
    need_new_type_section: bool,
    need_new_import_section: bool,
    emitted_new_yield_import: bool,
    yield_import_module: String,
    yield_import_name: String,
    inject_at_function_entry: bool,
    inject_at_loop_backedge: bool,
    /// Set of original funcidx values whose yield injection must be
    /// skipped (empty in the plain core-module path; populated by the
    /// component pass with the transitive-cabi call graph). Both
    /// entry and back-edge yields are skipped for these functions.
    abi_skip_set: std::collections::HashSet<u32>,
    /// Cursor into the code section — increments once per
    /// [`Reencode::parse_function_body`] call. Combined with
    /// `body_funcidx_base`, gives the original funcidx of the body
    /// currently being reencoded (matched against `abi_skip_set`).
    code_body_cursor: u32,
    /// Base funcidx to add to `code_body_cursor` when computing the
    /// current body's original funcidx. Equals the analysis's
    /// `function_imports` in both Fresh and Reuse modes — the
    /// skip-set was computed against those original imports.
    body_funcidx_base: u32,
}

impl YieldInjector {
    fn append_unit_type(&mut self, ts: &mut TypeSection) {
        if self.need_new_unit_type && !self.emitted_new_unit_type {
            ts.ty().function([], []);
            self.emitted_new_unit_type = true;
        }
    }

    fn append_yield_import(&mut self, is: &mut ImportSection) {
        if self.mode == InjectMode::Fresh && !self.emitted_new_yield_import {
            is.import(
                &self.yield_import_module,
                &self.yield_import_name,
                EntityType::Function(self.unit_type_index),
            );
            self.emitted_new_yield_import = true;
        }
    }
}

impl Reencode for YieldInjector {
    type Error = Infallible;

    fn function_index(&mut self, func: u32) -> Result<u32, ReencodeError<Self::Error>> {
        if self.mode == InjectMode::Fresh && func >= self.old_func_import_count {
            Ok(func + 1)
        } else {
            Ok(func)
        }
    }

    fn parse_type_section(
        &mut self,
        types: &mut TypeSection,
        section: wasmparser::TypeSectionReader<'_>,
    ) -> Result<(), ReencodeError<Self::Error>> {
        wasm_encoder::reencode::utils::parse_type_section(self, types, section)?;
        if self.mode == InjectMode::Fresh {
            self.append_unit_type(types);
        }
        Ok(())
    }

    fn parse_import_section(
        &mut self,
        imports: &mut ImportSection,
        section: wasmparser::ImportSectionReader<'_>,
    ) -> Result<(), ReencodeError<Self::Error>> {
        wasm_encoder::reencode::utils::parse_import_section(self, imports, section)?;
        if self.mode == InjectMode::Fresh {
            self.append_yield_import(imports);
        }
        Ok(())
    }

    fn parse_function_body(
        &mut self,
        code: &mut CodeSection,
        func: wasmparser::FunctionBody<'_>,
    ) -> Result<(), ReencodeError<Self::Error>> {
        let mut f = self.new_function_with_parsed_locals(&func)?;
        let mut reader = func.get_operators_reader()?;

        // Original funcidx of the body we're about to reencode. Used
        // to gate yield injection off for ABI-reachable functions.
        // `body_funcidx_base` is the analysis's `function_imports` in
        // both Fresh and Reuse modes — matches how `abi_skip_set` was
        // computed against the input bytes.
        let original_funcidx = self.body_funcidx_base.saturating_add(self.code_body_cursor);
        self.code_body_cursor = self.code_body_cursor.saturating_add(1);
        let inject_here = !self.abi_skip_set.contains(&original_funcidx);

        // Detect leading yield (Reuse mode with entries already
        // present). If the first operator is already Call(yield_idx),
        // we don't want to prepend another entry-yield.
        let mut ops: Vec<Operator<'_>> = Vec::new();
        while !reader.eof() {
            ops.push(reader.read()?);
        }

        let starts_with_yield = ops
            .first()
            .is_some_and(|op| matches!(op, Operator::Call { function_index } if *function_index == self.yield_funcidx));

        let mut skip_entry_yield = false;
        if self.inject_at_function_entry && inject_here {
            if starts_with_yield && self.mode == InjectMode::Reuse {
                skip_entry_yield = true; // already present
            } else {
                f.instruction(&Instruction::Call(self.yield_funcidx));
            }
        }
        let _ = skip_entry_yield;

        // Walk operators, tracking block stack, and inject back-edge
        // yields where configured and where not already present.
        let mut stack: Vec<FrameKind> = vec![FrameKind::Block];
        let mut prev_was_yield_call = false;
        for op in ops {
            let is_yield_call = matches!(
                &op,
                Operator::Call { function_index } if *function_index == self.yield_funcidx
            );

            let branch_targets = branch_loop_targets(&op, &stack);
            let is_backedge_branch = branch_targets
                .as_ref()
                .is_some_and(|v| v.iter().any(|b| *b));

            if self.inject_at_loop_backedge
                && inject_here
                && is_backedge_branch
                && !prev_was_yield_call
            {
                f.instruction(&Instruction::Call(self.yield_funcidx));
            }

            // Update stack.
            match &op {
                Operator::Loop { .. } => stack.push(FrameKind::Loop),
                Operator::Block { .. }
                | Operator::If { .. }
                | Operator::Try { .. }
                | Operator::TryTable { .. } => stack.push(FrameKind::Block),
                Operator::End => {
                    let _ = stack.pop();
                }
                _ => {}
            }

            // Reencode and emit the operator.
            let inst = self.instruction(op)?;
            f.instruction(&inst);

            prev_was_yield_call = is_yield_call;
        }

        code.function(&f);
        Ok(())
    }

    fn intersperse_section_hook(
        &mut self,
        module: &mut Module,
        after: Option<SectionId>,
        before: Option<SectionId>,
    ) -> Result<(), ReencodeError<Self::Error>> {
        if self.mode != InjectMode::Fresh {
            return Ok(());
        }
        if self.need_new_type_section
            && !self.emitted_new_unit_type
            && after.is_none()
            && !matches!(before, Some(SectionId::Type))
        {
            let mut ts = TypeSection::new();
            self.append_unit_type(&mut ts);
            module.section(&ts);
        }
        if self.need_new_import_section && !self.emitted_new_yield_import {
            let position_ok = matches!(
                (after, before),
                (Some(SectionId::Type), _) | (None, Some(SectionId::Function))
            );
            if position_ok {
                let mut is = ImportSection::new();
                self.append_yield_import(&mut is);
                module.section(&is);
            }
        }
        Ok(())
    }
}

// -----------------------------------------------------------------------------
// Component walking
// -----------------------------------------------------------------------------

fn instrument_component(
    bytes: &[u8],
    config: &InstrumentConfig,
) -> Result<Vec<u8>, InstrumentError> {
    let component = process_component(bytes, config)?;
    Ok(component)
}

/// Walk a component in-order, instrumenting every nested core module
/// and — when any nested module ends up with a yield import — also
/// promoting that import to the component's outer surface (see the
/// crate-level docs). Non-module component sections are preserved
/// verbatim (with any indices they carry shifted through the
/// promotion). Nested components are processed recursively.
fn process_component(bytes: &[u8], config: &InstrumentConfig) -> Result<Vec<u8>, InstrumentError> {
    // Pre-pass: pre-instrument every nested top-level core module, and
    // recursively process every nested top-level component. This lets
    // the emission pass simply substitute pre-computed bytes and (for
    // core instances) know per-module whether a `with` clause is
    // needed — without carrying the config into an error-typed hook on
    // the reencoder.
    let prep = prepare_component(bytes, config)?;
    // Decide whether to promote at this level.
    let already_promoted = component_already_promoted(bytes)?;
    let any_needs_with = prep.module_needs_with.iter().any(|b| *b);
    let should_promote = !already_promoted && any_needs_with;
    emit_component(bytes, &prep, config, should_promote)
}

/// Data collected from a pre-pass over a component: pre-instrumented
/// nested-module bytes, per-module `needs_with` flags, and recursively
/// pre-processed nested-component bytes.
#[derive(Default)]
struct ComponentPrep {
    /// Per top-level nested core module (in appearance order): the
    /// already-instrumented bytes to substitute into the output.
    instrumented_modules: Vec<Vec<u8>>,
    /// Per top-level nested core module (parallel to
    /// `instrumented_modules`): whether the module has a yield import
    /// that needs to be satisfied by a `with` clause on its
    /// `core:instance (instantiate)`.
    module_needs_with: Vec<bool>,
    /// Per top-level nested component (in appearance order): the
    /// recursively-processed bytes to substitute.
    processed_subcomponents: Vec<Vec<u8>>,
    /// Aggregate count of promotions emitted across this level and all
    /// nested components. Used to populate
    /// [`DryRunReport::component_level_yield_imports`].
    promotions_emitted: usize,
}

fn prepare_component(
    bytes: &[u8],
    config: &InstrumentConfig,
) -> Result<ComponentPrep, InstrumentError> {
    let mut prep = ComponentPrep::default();
    let mut depth: usize = 0;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| InstrumentError::Parse(e.to_string()))?;
        match &payload {
            Payload::ModuleSection {
                unchecked_range, ..
            } => {
                if depth == 0 {
                    let sub = bytes
                        .get(unchecked_range.start..unchecked_range.end)
                        .ok_or_else(|| {
                            InstrumentError::Parse("nested module range out of input bounds".into())
                        })?;
                    // Inside a component, `cabi_realloc` /
                    // `cabi_post_*` (and everything transitively
                    // reachable via direct calls) run in wasmtime's
                    // `may_leave = false` re-entry-guarded context —
                    // calling our canon-lowered yield from there
                    // traps with `cannot leave component instance`.
                    // Skip yield injection for the whole ABI reach.
                    let skip = compute_abi_skip_set(sub)?;
                    let inst = instrument_core_module_inner(sub, config, &skip)?;
                    let needs_with = core_module_has_yield_import(&inst, config)?;
                    prep.instrumented_modules.push(inst);
                    prep.module_needs_with.push(needs_with);
                }
                depth = depth
                    .checked_add(1)
                    .ok_or_else(|| InstrumentError::Internal("depth overflow".into()))?;
            }
            Payload::ComponentSection {
                unchecked_range, ..
            } => {
                if depth == 0 {
                    let sub = bytes
                        .get(unchecked_range.start..unchecked_range.end)
                        .ok_or_else(|| {
                            InstrumentError::Parse(
                                "nested component range out of input bounds".into(),
                            )
                        })?;
                    // Recursively process the nested component. This
                    // returns already-instrumented + already-promoted
                    // bytes we can substitute verbatim.
                    let processed = process_component(sub, config)?;
                    // Track whether the nested processing added a
                    // promotion, for dry-run aggregation.
                    let already_promoted = component_already_promoted(sub)?;
                    let now_promoted = component_already_promoted(&processed)?;
                    if !already_promoted && now_promoted {
                        prep.promotions_emitted = prep.promotions_emitted.saturating_add(1);
                    }
                    prep.processed_subcomponents.push(processed);
                }
                depth = depth
                    .checked_add(1)
                    .ok_or_else(|| InstrumentError::Internal("depth overflow".into()))?;
            }
            Payload::End(_) => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    Ok(prep)
}

/// Returns true iff the given core-module bytes declare a
/// `(module, name)` import matching this crate's yield-import spec —
/// i.e., the module has a core-side yield import that needs a `with`
/// clause satisfied when the enclosing component instantiates it.
fn core_module_has_yield_import(
    bytes: &[u8],
    config: &InstrumentConfig,
) -> Result<bool, InstrumentError> {
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| InstrumentError::Parse(e.to_string()))?;
        if let Payload::ImportSection(reader) = payload {
            for import in reader.into_imports() {
                let import = import.map_err(|e| InstrumentError::Parse(e.to_string()))?;
                if import.module == config.yield_import_module
                    && import.name == config.yield_import_name
                    && matches!(import.ty, TypeRef::Func(_))
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// True iff the component declares a component-level instance import
/// with name [`YIELD_COMPONENT_IMPORT_INSTANCE`] at the top level.
/// Idempotency signal: if this is true, we don't re-emit the promotion.
fn component_already_promoted(bytes: &[u8]) -> Result<bool, InstrumentError> {
    let mut depth: usize = 0;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| InstrumentError::Parse(e.to_string()))?;
        match &payload {
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => {
                depth = depth
                    .checked_add(1)
                    .ok_or_else(|| InstrumentError::Internal("depth overflow".into()))?;
            }
            Payload::End(_) => {
                depth = depth.saturating_sub(1);
            }
            Payload::ComponentImportSection(reader) if depth == 0 => {
                for import in reader.clone() {
                    let import = import.map_err(|e| InstrumentError::Parse(e.to_string()))?;
                    if import.name.name == YIELD_COMPONENT_IMPORT_INSTANCE {
                        return Ok(true);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(false)
}

/// Emit the promoted sections at the head of `out`. Idempotent: caller
/// must not call this when `component_already_promoted` returned true.
fn emit_promotion_prefix(out: &mut Component) {
    // 1. Component type section: defines an instance type with one
    //    exported nullary function named `yield`.
    let mut cts = ComponentTypeSection::new();
    {
        let mut it = InstanceType::new();
        // Inside the instance type, define a local func type `() -> ()`
        // (at instance-local type index 0), then export "yield" as a
        // func of that type.
        {
            let mut fenc = it.ty().function();
            fenc.params(core::iter::empty::<(&str, PrimitiveValType)>());
            fenc.result(None);
        }
        it.export(YIELD_COMPONENT_IMPORT_NAME, ComponentTypeRef::Func(0));
        cts.ty().instance(&it);
    }
    out.section(&cts);

    // 2. Component import section: imports the instance at
    //    `wasm-continuity:preemption/substrate` (component-type 0 =
    //    our instance type). Creates component-instance index 0.
    let mut cis = ComponentImportSection::new();
    cis.import(
        YIELD_COMPONENT_IMPORT_INSTANCE,
        ComponentTypeRef::Instance(0),
    );
    out.section(&cis);

    // 3. Component alias section: aliases the "yield" export out of
    //    component-instance 0. Creates component-func index 0.
    let mut cas = ComponentAliasSection::new();
    cas.alias(Alias::InstanceExport {
        instance: 0,
        kind: ComponentExportKind::Func,
        name: YIELD_COMPONENT_IMPORT_NAME,
    });
    out.section(&cas);

    // 4. Canonical function section: canon-lower component-func 0 into
    //    a core function. Creates core-func index 0.
    let mut cfs = CanonicalFunctionSection::new();
    cfs.lower(0, core::iter::empty::<CanonicalOption>());
    out.section(&cfs);

    // 5. Core instance section: define a FromExports core instance
    //    exporting "yield" -> core-func 0. Creates core-instance index
    //    0. This is the shape `wasmparser::Instance::FromExports`
    //    consumes and the shape `wasm-continuity:substrate` `with`
    //    clauses target.
    let mut ins = InstanceSection::new();
    ins.export_items([(YIELD_COMPONENT_IMPORT_NAME, ExportKind::Func, 0u32)]);
    out.section(&ins);
}

fn emit_component(
    bytes: &[u8],
    prep: &ComponentPrep,
    config: &InstrumentConfig,
    should_promote: bool,
) -> Result<Vec<u8>, InstrumentError> {
    let mut out = Component::new();
    if should_promote {
        emit_promotion_prefix(&mut out);
    }
    let mut reencoder = PromotionReencoder {
        prep,
        module_cursor: 0,
        subcomponent_cursor: 0,
        depth: 0,
        should_promote,
        _config: config,
    };
    // `Parser::parse_all` descends into nested module/component
    // bodies. We handle sub-modules and sub-components ourselves via
    // pre-processed bytes (see `ComponentPrep`), so track a nesting
    // depth and skip every payload that belongs to a nested body.
    // Version is skipped too — `Component::new` writes the header.
    let mut sub_depth: usize = 0;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| InstrumentError::Parse(e.to_string()))?;
        match &payload {
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => {
                if sub_depth == 0 {
                    // Route through the reencoder so our overrides
                    // fire and emit the pre-processed bytes.
                    reencoder
                        .parse_component_payload(&mut out, payload, bytes)
                        .map_err(map_component_reencode_err)?;
                }
                sub_depth = sub_depth
                    .checked_add(1)
                    .ok_or_else(|| InstrumentError::Internal("depth overflow".into()))?;
                continue;
            }
            Payload::End(_) => {
                if sub_depth > 0 {
                    sub_depth -= 1;
                    continue;
                }
                // Top-level End — nothing to do.
                continue;
            }
            Payload::Version { .. } => {
                // Component::new writes the header; the reencoder
                // rejects a nested-module version at depth > 0 for us
                // via the sub_depth skip above, and the outermost
                // version we simply drop here.
                continue;
            }
            _ => {}
        }
        if sub_depth == 0 {
            reencoder
                .parse_component_payload(&mut out, payload, bytes)
                .map_err(map_component_reencode_err)?;
        }
    }
    Ok(out.finish())
}

fn map_component_reencode_err(err: ReencodeError<InstrumentError>) -> InstrumentError {
    match err {
        ReencodeError::UserError(e) => e,
        ReencodeError::ParseError(e) => InstrumentError::Parse(e.to_string()),
        other => InstrumentError::Encode(other.to_string()),
    }
}

// -----------------------------------------------------------------------------
// PromotionReencoder — walks the input component, substitutes
// pre-instrumented nested modules / pre-processed nested components,
// shifts every index space we grew via promotion by +1 (only at
// depth 0), and rewrites each `core:instance (instantiate)` whose
// module has a yield import to add the shared `with` clause.
// -----------------------------------------------------------------------------

struct PromotionReencoder<'m> {
    prep: &'m ComponentPrep,
    module_cursor: usize,
    subcomponent_cursor: usize,
    /// Depth from the reencoder's POV: increments on every
    /// `push_depth` call (i.e. entering a nested type body — component
    /// type, instance type, or module type). Starts at 0 for the
    /// outermost component we were called with.
    depth: usize,
    /// Whether this level of processing added a promotion. Index
    /// shifts fire only when this is true.
    should_promote: bool,
    /// Held for interface parity with future error-taking hooks.
    _config: &'m InstrumentConfig,
}

impl PromotionReencoder<'_> {
    fn shift_at_top(&self, idx: u32) -> u32 {
        if self.should_promote && self.depth == 0 {
            idx + 1
        } else {
            idx
        }
    }
}

impl Reencode for PromotionReencoder<'_> {
    type Error = InstrumentError;

    // At the top-level component (depth == 0), any core-func index we
    // touch (via canon lift, name section, etc.) is in the space we
    // shifted by +1. Below the top level (inside a nested type body),
    // core-func indices refer to the local scope — no shift.
    fn function_index(&mut self, func: u32) -> Result<u32, ReencodeError<Self::Error>> {
        Ok(self.shift_at_top(func))
    }
}

impl ReencodeComponent for PromotionReencoder<'_> {
    fn push_depth(&mut self) {
        self.depth = self.depth.saturating_add(1);
    }

    fn pop_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn component_type_index(&mut self, ty: u32) -> u32 {
        self.shift_at_top(ty)
    }

    fn component_instance_index(&mut self, ty: u32) -> u32 {
        self.shift_at_top(ty)
    }

    fn component_func_index(&mut self, ty: u32) -> u32 {
        self.shift_at_top(ty)
    }

    fn instance_index(&mut self, ty: u32) -> u32 {
        // Core instance index at the component-level scope. Below
        // depth 0 no shift (nested type bodies don't share this
        // outer scope's core-instance numbering).
        self.shift_at_top(ty)
    }

    // Outer aliases go through here for component-type kind. When the
    // alias targets our (outermost) scope — i.e. `count == depth` from
    // the alias's POV — its idx lives in the shifted space.
    fn outer_component_type_index(&mut self, count: u32, ty: u32) -> u32 {
        if self.should_promote && count as usize == self.depth {
            ty + 1
        } else {
            ty
        }
    }

    fn parse_component_submodule(
        &mut self,
        component: &mut Component,
        _parser: wasmparser::Parser,
        _submodule: &[u8],
    ) -> Result<(), ReencodeError<Self::Error>> {
        // At depth > 0 a Payload::ModuleSection shouldn't appear (core
        // modules only nest inside components, not inside types), but
        // guard defensively.
        let idx = self.module_cursor;
        if idx >= self.prep.instrumented_modules.len() {
            return Err(ReencodeError::UserError(InstrumentError::Internal(
                "instrumented-module index out of range".into(),
            )));
        }
        self.module_cursor += 1;
        let data = &self.prep.instrumented_modules[idx];
        component.section(&RawSection {
            id: u8::from(ComponentSectionId::CoreModule),
            data,
        });
        Ok(())
    }

    fn parse_component_subcomponent(
        &mut self,
        component: &mut Component,
        _parser: wasmparser::Parser,
        _subcomponent: &[u8],
        _whole_component: &[u8],
    ) -> Result<(), ReencodeError<Self::Error>> {
        let idx = self.subcomponent_cursor;
        if idx >= self.prep.processed_subcomponents.len() {
            return Err(ReencodeError::UserError(InstrumentError::Internal(
                "processed-subcomponent index out of range".into(),
            )));
        }
        self.subcomponent_cursor += 1;
        let data = &self.prep.processed_subcomponents[idx];
        component.section(&RawSection {
            id: u8::from(ComponentSectionId::Component),
            data,
        });
        Ok(())
    }

    fn parse_instance(
        &mut self,
        instances: &mut InstanceSection,
        instance: wasmparser::Instance<'_>,
    ) -> Result<(), ReencodeError<Self::Error>> {
        match instance {
            wasmparser::Instance::Instantiate { module_index, args } => {
                let needs_with = self.should_promote
                    && (module_index as usize) < self.prep.module_needs_with.len()
                    && self.prep.module_needs_with[module_index as usize];
                // Collect the original args with shifted indices, then
                // append our promotion `with` clause if needed.
                let mut collected: Vec<(String, ModuleArg)> = args
                    .iter()
                    .map(|arg| match arg.kind {
                        wasmparser::InstantiationArgKind::Instance => (
                            arg.name.to_string(),
                            ModuleArg::Instance(self.instance_index(arg.index)),
                        ),
                    })
                    .collect();
                if needs_with {
                    // Our synthetic core instance holding the lowered
                    // yield sits at core-instance index 0 — placed
                    // there by `emit_promotion_prefix`. Every
                    // instrumented module's core-side yield import
                    // (`YIELD_IMPORT_MODULE`) is bound from that
                    // shared instance.
                    collected.push((YIELD_IMPORT_MODULE.to_string(), ModuleArg::Instance(0)));
                }
                instances.instantiate(
                    self.module_index(module_index),
                    collected.iter().map(|(name, arg)| (name.as_str(), *arg)),
                );
            }
            wasmparser::Instance::FromExports(exports) => {
                let items: Vec<(String, ExportKind, u32)> = exports
                    .iter()
                    .map(|export| -> Result<_, ReencodeError<Self::Error>> {
                        Ok((
                            export.name.to_string(),
                            self.export_kind(export.kind)?,
                            self.external_index(export.kind, export.index)?,
                        ))
                    })
                    .collect::<Result<_, _>>()?;
                instances.export_items(
                    items
                        .iter()
                        .map(|(name, kind, idx)| (name.as_str(), *kind, *idx)),
                );
            }
        }
        Ok(())
    }
}

// -----------------------------------------------------------------------------
// Component dry-run
// -----------------------------------------------------------------------------

fn dry_run_component(
    bytes: &[u8],
    config: &InstrumentConfig,
) -> Result<DryRunReport, InstrumentError> {
    let mut report = DryRunReport {
        is_component: true,
        ..DryRunReport::default()
    };
    aggregate_component_dry_run(bytes, config, &mut report)?;
    Ok(report)
}

fn aggregate_component_dry_run(
    bytes: &[u8],
    config: &InstrumentConfig,
    report: &mut DryRunReport,
) -> Result<(), InstrumentError> {
    let mut depth: usize = 0;
    // Track this component's own "will we emit a promotion?" state.
    let already_promoted = component_already_promoted(bytes)?;
    let mut any_needs_with = false;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| InstrumentError::Parse(e.to_string()))?;
        let delta = match &payload {
            Payload::ModuleSection {
                unchecked_range, ..
            } => {
                if depth == 0 {
                    let sub = bytes
                        .get(unchecked_range.start..unchecked_range.end)
                        .ok_or_else(|| {
                            InstrumentError::Parse("nested module range out of input bounds".into())
                        })?;
                    let sub_report = dry_run(sub, config)?;
                    // A module contributes a `with` clause requirement
                    // iff — post-instrumentation — it declares a yield
                    // import. Reuse the same shortcut the real pass
                    // uses: instrument, then peek at the output.
                    let inst = instrument_core_module(sub, config)?;
                    if core_module_has_yield_import(&inst, config)? {
                        any_needs_with = true;
                    }
                    report.nested_modules += sub_report.nested_modules;
                    report.functions_in_module += sub_report.functions_in_module;
                    report.yields_to_inject += sub_report.yields_to_inject;
                    report.yields_at_loop_backedges += sub_report.yields_at_loop_backedges;
                    if sub_report.already_has_yield_import {
                        report.already_has_yield_import = true;
                    }
                }
                DepthDelta::Push
            }
            Payload::ComponentSection {
                unchecked_range, ..
            } => {
                if depth == 0 {
                    let sub = bytes
                        .get(unchecked_range.start..unchecked_range.end)
                        .ok_or_else(|| {
                            InstrumentError::Parse(
                                "nested component range out of input bounds".into(),
                            )
                        })?;
                    aggregate_component_dry_run(sub, config, report)?;
                }
                DepthDelta::Push
            }
            Payload::End(_) => {
                if depth == 0 {
                    DepthDelta::None
                } else {
                    DepthDelta::Pop
                }
            }
            _ => DepthDelta::None,
        };
        depth = match delta {
            DepthDelta::None => depth,
            DepthDelta::Push => depth
                .checked_add(1)
                .ok_or_else(|| InstrumentError::Internal("depth overflow".into()))?,
            DepthDelta::Pop => depth.saturating_sub(1),
        };
    }
    if any_needs_with && !already_promoted {
        report.component_level_yield_imports =
            report.component_level_yield_imports.saturating_add(1);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
enum DepthDelta {
    None,
    Push,
    Pop,
}

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

fn map_reencode_err(err: ReencodeError<Infallible>) -> InstrumentError {
    match err {
        ReencodeError::ParseError(e) => InstrumentError::Parse(e.to_string()),
        other => InstrumentError::Encode(other.to_string()),
    }
}

fn roundtrip(bytes: &[u8]) -> Result<Vec<u8>, InstrumentError> {
    let mut module = Module::new();
    RoundtripReencoder
        .parse_core_module(&mut module, Parser::new(0), bytes)
        .map_err(map_reencode_err)?;
    Ok(module.finish())
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::needless_raw_string_hashes)]
mod tests {
    use super::*;

    fn count_calls_to(bytes: &[u8], target: u32) -> usize {
        let mut count = 0;
        for payload in Parser::new(0).parse_all(bytes) {
            let payload = payload.expect("parse");
            if let Payload::CodeSectionEntry(body) = payload {
                let mut ops = body.get_operators_reader().expect("ops");
                while !ops.eof() {
                    let op = ops.read().expect("op");
                    if let Operator::Call { function_index } = op {
                        if function_index == target {
                            count += 1;
                        }
                    }
                }
            }
        }
        count
    }

    fn count_imports_named(bytes: &[u8], module: &str, name: &str) -> usize {
        let mut count = 0;
        for payload in Parser::new(0).parse_all(bytes) {
            let payload = payload.expect("parse");
            if let Payload::ImportSection(reader) = payload {
                for imp in reader.into_imports() {
                    let imp = imp.expect("imp");
                    if imp.module == module && imp.name == name {
                        count += 1;
                    }
                }
            }
        }
        count
    }

    fn count_defined_functions(bytes: &[u8]) -> usize {
        let mut count = 0;
        for payload in Parser::new(0).parse_all(bytes) {
            let payload = payload.expect("parse");
            if let Payload::CodeSectionStart { count: n, .. } = payload {
                count = n as usize;
                break;
            }
        }
        count
    }

    // ============================================================
    // MVP behavior (baseline — preserved from original crate)
    // ============================================================

    #[test]
    fn empty_module_produces_valid_wasm_and_no_yields() {
        let bytes = wat::parse_str("(module)").expect("wat");
        let out =
            instrument(&bytes, &InstrumentConfig::default()).expect("instrument empty module");
        for p in Parser::new(0).parse_all(&out) {
            p.expect("re-parse");
        }
        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            0,
            "empty module should not gain a yield import"
        );
    }

    #[test]
    fn three_functions_get_three_yields_and_one_yield_import() {
        let bytes = wat::parse_str(
            r#"
            (module
              (func $a (result i32) i32.const 1)
              (func $b (result i32) i32.const 2)
              (func $c (result i32) i32.const 3)
              (export "a" (func $a))
              (export "b" (func $b))
              (export "c" (func $c)))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");

        let mut validator = wasmparser::Validator::new();
        validator
            .validate_all(&out)
            .expect("output should validate as Wasm");

        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            1
        );
        assert_eq!(count_calls_to(&out, 0), 3);
        assert_eq!(count_defined_functions(&out), 3);
    }

    #[test]
    fn existing_yield_import_wrong_signature_returns_conflict() {
        let bytes = wat::parse_str(
            r#"
            (module
              (func $yield_wrong (import "wasm-continuity:substrate" "yield")
                (param i32) (result i32))
              (func $a (result i32) i32.const 1))
            "#,
        )
        .expect("wat");
        let err = instrument(&bytes, &InstrumentConfig::default()).unwrap_err();
        match err {
            InstrumentError::ConflictingImport { module, name } => {
                assert_eq!(module, YIELD_IMPORT_MODULE);
                assert_eq!(name, YIELD_IMPORT_NAME);
            }
            other => panic!("expected ConflictingImport, got {other:?}"),
        }
    }

    #[test]
    fn recursive_function_yields_on_every_recursion() {
        let bytes = wat::parse_str(
            r#"
            (module
              (func $loop (export "loop") (param i32) (result i32)
                (if (result i32) (i32.eqz (local.get 0))
                  (then (i32.const 0))
                  (else (call $loop (i32.sub (local.get 0) (i32.const 1)))))))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");

        let mut validator = wasmparser::Validator::new();
        validator.validate_all(&out).expect("validate");

        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            1
        );
        assert_eq!(count_calls_to(&out, 0), 1);
        assert_eq!(count_calls_to(&out, 1), 1);
    }

    #[test]
    fn dry_run_matches_actual_output() {
        let bytes = wat::parse_str(
            r#"
            (module
              (func $a (result i32) i32.const 1)
              (func $b (result i32) i32.const 2))
            "#,
        )
        .expect("wat");
        let cfg = InstrumentConfig::default();
        let report = dry_run(&bytes, &cfg).expect("dry_run");
        assert_eq!(report.functions_in_module, 2);
        assert_eq!(report.yields_to_inject, 2);
        assert!(!report.is_component);
        assert!(!report.already_has_yield_import);
        assert_eq!(report.nested_modules, 1);

        let out = instrument(&bytes, &cfg).expect("instrument");
        assert_eq!(
            count_calls_to(&out, 0),
            report.yields_to_inject,
            "actual injected count matches the dry_run prediction"
        );
    }

    #[test]
    fn preexisting_function_imports_shift_correctly() {
        let bytes = wat::parse_str(
            r#"
            (module
              (import "env" "log" (func $log (param i32)))
              (import "env" "read" (func $read (result i32)))
              (func $work (result i32)
                (call $log (i32.const 7))
                (call $read))
              (export "work" (func $work)))
            "#,
        )
        .expect("wat");

        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");
        let mut validator = wasmparser::Validator::new();
        validator.validate_all(&out).expect("validate");

        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            1
        );
        assert_eq!(count_calls_to(&out, 2), 1);
        assert_eq!(count_calls_to(&out, 0), 1);
        assert_eq!(count_calls_to(&out, 1), 1);
    }

    // ============================================================
    // Follow-up #2: loop back-edges
    // ============================================================

    fn cfg_backedges_only() -> InstrumentConfig {
        InstrumentConfig {
            inject_at_function_entry: false,
            inject_at_loop_backedge: true,
            ..InstrumentConfig::default()
        }
    }

    fn cfg_entry_and_backedges() -> InstrumentConfig {
        InstrumentConfig {
            inject_at_function_entry: true,
            inject_at_loop_backedge: true,
            ..InstrumentConfig::default()
        }
    }

    #[test]
    fn backedge_tight_arithmetic_loop_gets_yield_before_br() {
        // Loop that only does arithmetic + a back-edge. No call inside.
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "spin") (local $x i32)
                (loop $again
                  (local.set $x (i32.add (local.get $x) (i32.const 1)))
                  (br $again))))
            "#,
        )
        .expect("wat");

        let out = instrument(&bytes, &cfg_backedges_only()).expect("instrument");
        let mut validator = wasmparser::Validator::new();
        validator.validate_all(&out).expect("validate");

        // Yield import present (funcidx 0) and one back-edge yield in
        // the single body.
        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            1
        );
        assert_eq!(
            count_calls_to(&out, 0),
            1,
            "one back-edge yield before the br"
        );
    }

    #[test]
    fn backedge_nested_loops_both_get_yield() {
        // Outer loop and inner loop, br 0 targets the inner loop, br 1
        // targets the outer loop. Both back-edges should get yields.
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "nested")
                (loop $outer
                  (loop $inner
                    (br 0)     ;; back-edge to inner
                    (br 1))))) ;; back-edge to outer
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &cfg_backedges_only()).expect("instrument");
        let mut validator = wasmparser::Validator::new();
        validator.validate_all(&out).expect("validate");
        assert_eq!(
            count_calls_to(&out, 0),
            2,
            "one yield before each of the two back-edge branches"
        );
    }

    #[test]
    fn backedge_end_of_loop_does_not_get_yield() {
        // A loop that naturally falls through (no br). No back-edge
        // exists — the End is a fall-through, not a back-edge — so no
        // yield should be injected.
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "once")
                (loop $l
                  (nop))))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &cfg_backedges_only()).expect("instrument");
        assert_eq!(count_calls_to(&out, 0), 0, "no back-edge, no yield");
    }

    #[test]
    fn backedge_early_continue_and_natural_fallthrough() {
        // Test the "loop with an early br (continue) and a natural
        // fall-through end": back-edge yield on the br, NOT on the end.
        //
        // Inside `then`: stack = [Func, Loop, If]. `br 1` skips If,
        // targets Loop → back-edge (continue-to-top-of-loop). The
        // loop's own End is a fall-through, not a back-edge, so it
        // must not get a yield.
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "again") (param $flag i32)
                (loop $l
                  (if (local.get $flag)
                    (then (br 1)))))) ;; br 1 = continue the loop
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &cfg_backedges_only()).expect("instrument");
        // Exactly one back-edge yield (before the `br 1`); the loop's
        // `end` produces no yield.
        assert_eq!(count_calls_to(&out, 0), 1, "one back-edge from br 1");

        // Contrast case: a br that actually exits the loop. Wrap the
        // loop in a Block, then br to that Block from inside the loop
        // → forward jump, not a back-edge, no yield.
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "exit") (param $flag i32)
                (block $out
                  (loop $l
                    (if (local.get $flag)
                      (then (br 2))))))) ;; br 2 = exit outer block
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &cfg_backedges_only()).expect("instrument");
        assert_eq!(
            count_calls_to(&out, 0),
            0,
            "br 2 exits the loop → forward jump → no back-edge yield"
        );
    }

    #[test]
    fn backedge_br_table_mixed_loop_and_block() {
        // br_table with one arm to a Loop and one arm to a Block.
        // Per our documented policy, if ANY arm targets a Loop, the
        // instrumentation over-yields (yield before the br_table). One
        // yield expected.
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "dispatch") (param $x i32)
                (block $outer
                  (loop $inner
                    (br_table 1 0 (local.get $x)))))) ;; arm0 → outer(Block), arm1 → inner(Loop), default → outer
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &cfg_backedges_only()).expect("instrument");
        assert_eq!(
            count_calls_to(&out, 0),
            1,
            "over-yield: one yield before br_table because arm targets a Loop"
        );
    }

    #[test]
    fn backedge_only_config_leaves_function_entry_alone() {
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "spin")
                (loop $l (br 0))))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &cfg_backedges_only()).expect("instrument");
        // Only the back-edge yield exists — no function-entry yield.
        // Body's first instruction is `loop`, not `call 0`.
        assert_eq!(count_calls_to(&out, 0), 1);
        for payload in Parser::new(0).parse_all(&out) {
            if let Payload::CodeSectionEntry(body) = payload.expect("parse") {
                let mut ops = body.get_operators_reader().expect("ops");
                let first = ops.read().expect("first");
                assert!(
                    !matches!(first, Operator::Call { function_index: 0 }),
                    "backedges-only config must not inject at entry"
                );
            }
        }
    }

    #[test]
    fn entry_plus_backedge_config_injects_both() {
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "spin")
                (loop $l (br 0))))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &cfg_entry_and_backedges()).expect("instrument");
        // One entry yield + one back-edge yield.
        assert_eq!(count_calls_to(&out, 0), 2);
    }

    // ============================================================
    // Follow-up #5: idempotency-with-reuse
    // ============================================================

    #[test]
    fn reinstrument_same_config_is_byte_identical_noop() {
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "a") (result i32) i32.const 1)
              (func (export "b") (result i32) i32.const 2))
            "#,
        )
        .expect("wat");
        let cfg = InstrumentConfig::default();
        let first = instrument(&bytes, &cfg).expect("first");
        let second = instrument(&first, &cfg).expect("second");
        assert_eq!(first, second, "re-instrumentation must be byte-identical");
    }

    #[test]
    fn reinstrument_entry_then_add_backedges_only_adds_backedges() {
        // Instrument entries only; then re-run with entries+backedges.
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "spin")
                (loop $l (br 0))))
            "#,
        )
        .expect("wat");
        let with_entries = instrument(&bytes, &InstrumentConfig::default()).expect("first");
        assert_eq!(count_calls_to(&with_entries, 0), 1, "one entry yield");

        let with_both = instrument(&with_entries, &cfg_entry_and_backedges()).expect("second");
        // Now: entry yield (1) + back-edge yield (1) = 2, no double
        // entry-yield.
        assert_eq!(count_calls_to(&with_both, 0), 2);
    }

    #[test]
    fn partial_instrumentation_returns_partial_error() {
        // Hand-construct a module with a yield import + Call(0) at
        // entry of function 1 but NOT function 0. That's a partial
        // state; instrument should surface it.
        //
        // Wasm can express this via wat: import yield, then two
        // functions where only the second starts with `call $y`.
        let bytes = wat::parse_str(
            r#"
            (module
              (import "wasm-continuity:substrate" "yield" (func $y))
              (func (export "a") (result i32) i32.const 1)
              (func (export "b") (result i32) (call $y) (i32.const 2)))
            "#,
        )
        .expect("wat");
        let err = instrument(&bytes, &InstrumentConfig::default()).unwrap_err();
        match err {
            InstrumentError::PartiallyInstrumented {
                instrumented_funcs,
                total_funcs,
            } => {
                assert_eq!(instrumented_funcs, 1);
                assert_eq!(total_funcs, 2);
            }
            other => panic!("expected PartiallyInstrumented, got {other:?}"),
        }
    }

    #[test]
    fn already_instrumented_with_wrong_config_errors() {
        // Instrument once with default (entry yields). Then re-run
        // with entry:false — we can't remove the entries, error.
        let bytes = wat::parse_str(
            r#"
            (module
              (func (export "a") (result i32) i32.const 1))
            "#,
        )
        .expect("wat");
        let instrumented = instrument(&bytes, &InstrumentConfig::default()).expect("first");
        let cfg = InstrumentConfig {
            inject_at_function_entry: false,
            ..InstrumentConfig::default()
        };
        let err = instrument(&instrumented, &cfg).unwrap_err();
        assert!(
            matches!(err, InstrumentError::AlreadyInstrumented { .. }),
            "expected AlreadyInstrumented, got {err:?}"
        );

        // With allow_reinstrument = true, silent no-op.
        let cfg2 = InstrumentConfig {
            allow_reinstrument: true,
            ..cfg
        };
        let out = instrument(&instrumented, &cfg2).expect("silent no-op");
        assert_eq!(
            out, instrumented,
            "allow_reinstrument returns input unchanged"
        );
    }

    // ============================================================
    // Follow-up #3: component-model unwrapping
    // ============================================================

    #[test]
    fn component_with_one_core_module_instruments_it() {
        let bytes = wat::parse_str(
            r#"
            (component
              (core module
                (func (export "a") (result i32) i32.const 1)
                (func (export "b") (result i32) i32.const 2)))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");

        let mut validator = wasmparser::Validator::new();
        validator.validate_all(&out).expect("validate");

        // The nested core module gained one yield import + two entry
        // yield calls. count_calls_to walks *all* code entries via
        // parse_all — which recurses into nested modules.
        assert_eq!(
            count_calls_to(&out, 0),
            2,
            "two entry yields in the nested module"
        );
        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            1,
            "one yield import in the nested module"
        );
    }

    #[test]
    fn component_with_two_core_modules_instruments_each() {
        let bytes = wat::parse_str(
            r#"
            (component
              (core module (func (export "a") (result i32) i32.const 1))
              (core module (func (export "b") (result i32) i32.const 2)))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");
        let mut validator = wasmparser::Validator::new();
        validator.validate_all(&out).expect("validate");
        // Two nested modules, each with 1 entry yield + 1 yield import.
        assert_eq!(count_calls_to(&out, 0), 2);
        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            2
        );
    }

    #[test]
    fn component_with_component_import_preserves_it() {
        // A component that both imports a component-level function and
        // has a nested core module. The import must survive; the
        // module must be instrumented.
        let bytes = wat::parse_str(
            r#"
            (component
              (import "some-host-func" (func $imp))
              (core module (func (export "run") (result i32) i32.const 42)))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");
        let mut validator = wasmparser::Validator::new();
        validator.validate_all(&out).expect("validate");
        // Nested module got instrumented.
        assert_eq!(count_calls_to(&out, 0), 1);

        // The component-level import survived — search for its name
        // string in the output bytes. This is a crude but sufficient
        // check; a full round-trip re-parse would be finer-grained.
        assert!(
            out.windows(b"some-host-func".len())
                .any(|w| w == b"some-host-func"),
            "component-level import name must be preserved in output"
        );
    }

    #[test]
    fn component_with_already_instrumented_nested_module_reruns_cleanly() {
        // Build a component whose nested module was already
        // instrumented. Re-instrumentation should be a no-op per
        // module.
        let bytes = wat::parse_str(
            r#"
            (component
              (core module
                (import "wasm-continuity:substrate" "yield" (func $y))
                (func (export "a") (result i32) (call $y) (i32.const 1))))
            "#,
        )
        .expect("wat");
        // Should NOT error; should silently succeed.
        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");
        let mut validator = wasmparser::Validator::new();
        validator.validate_all(&out).expect("validate");
        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            1,
            "still exactly one yield import"
        );
        assert_eq!(count_calls_to(&out, 0), 1, "still exactly one entry yield");
    }

    #[test]
    fn dry_run_on_component_aggregates_across_modules() {
        let bytes = wat::parse_str(
            r#"
            (component
              (core module
                (func (result i32) i32.const 1)
                (func (result i32) i32.const 2))
              (core module
                (func (result i32) i32.const 3)))
            "#,
        )
        .expect("wat");
        let report = dry_run(&bytes, &InstrumentConfig::default()).expect("dry_run");
        assert!(report.is_component);
        assert_eq!(report.nested_modules, 2);
        assert_eq!(report.functions_in_module, 3);
        assert_eq!(report.yields_to_inject, 3);
        // Both modules will gain a yield import → promotion emits
        // exactly one component-level import (shared across both).
        assert_eq!(report.component_level_yield_imports, 1);
    }

    // ============================================================
    // Component-level promotion (yield import lifted to outer surface)
    // ============================================================

    /// Count the number of component-level component-import section
    /// entries whose name matches `wanted` at the top level. Uses a
    /// depth counter to skip nested modules/components.
    fn count_component_imports_named(bytes: &[u8], wanted: &str) -> usize {
        let mut count = 0;
        let mut depth: usize = 0;
        for payload in Parser::new(0).parse_all(bytes) {
            let payload = payload.expect("parse");
            match &payload {
                Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => {
                    depth += 1;
                }
                Payload::End(_) => {
                    depth = depth.saturating_sub(1);
                }
                Payload::ComponentImportSection(reader) if depth == 0 => {
                    for import in reader.clone() {
                        let import = import.expect("import");
                        if import.name.name == wanted {
                            count += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        count
    }

    #[test]
    fn promotion_adds_component_level_import_for_single_module() {
        let bytes = wat::parse_str(
            r#"
            (component
              (core module
                (func (export "run") (result i32) i32.const 1)))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");

        let mut validator = wasmparser::Validator::new();
        validator
            .validate_all(&out)
            .expect("promoted component validates");
        assert_eq!(
            count_component_imports_named(&out, YIELD_COMPONENT_IMPORT_INSTANCE),
            1,
            "exactly one component-level yield import is emitted"
        );
        // Nested-module-level yield import is still present too.
        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            1,
            "nested-module yield import is preserved"
        );
        // The entry yield is still injected inside the module.
        assert_eq!(count_calls_to(&out, 0), 1);
    }

    #[test]
    fn promotion_shares_one_import_across_multiple_modules() {
        let bytes = wat::parse_str(
            r#"
            (component
              (core module (func (export "a") (result i32) i32.const 1))
              (core module (func (export "b") (result i32) i32.const 2)))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");

        let mut validator = wasmparser::Validator::new();
        validator.validate_all(&out).expect("validate");
        assert_eq!(
            count_component_imports_named(&out, YIELD_COMPONENT_IMPORT_INSTANCE),
            1,
            "one shared component-level import for both modules"
        );
        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            2,
            "each nested module keeps its own yield import"
        );
    }

    #[test]
    fn promotion_is_idempotent_across_repeat_instrumentation() {
        let bytes = wat::parse_str(
            r#"
            (component
              (core module
                (func (export "run") (result i32) i32.const 1)))
            "#,
        )
        .expect("wat");
        let cfg = InstrumentConfig::default();
        let first = instrument(&bytes, &cfg).expect("first");
        let second = instrument(&first, &cfg).expect("second");
        assert_eq!(
            count_component_imports_named(&first, YIELD_COMPONENT_IMPORT_INSTANCE),
            1
        );
        assert_eq!(
            count_component_imports_named(&second, YIELD_COMPONENT_IMPORT_INSTANCE),
            1,
            "re-instrumentation does NOT add a second component-level import"
        );
        // Byte-identical after the first run — the second run detects
        // both the per-module and component-level promotions as
        // already present.
        assert_eq!(
            first, second,
            "re-instrumenting an already-promoted component is a byte-identical no-op"
        );
    }

    #[test]
    fn promotion_absent_when_no_module_needs_yield() {
        // A component whose nested module has zero defined functions
        // does not gain a core-side yield import (nothing to inject
        // into), so the promotion pass has nothing to satisfy and
        // does not emit a component-level import.
        let bytes = wat::parse_str(
            r#"
            (component
              (core module))
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");
        let mut validator = wasmparser::Validator::new();
        validator.validate_all(&out).expect("validate");
        assert_eq!(
            count_component_imports_named(&out, YIELD_COMPONENT_IMPORT_INSTANCE),
            0,
            "no module needs the yield → no promoted import"
        );
    }

    #[test]
    fn promotion_survives_hand_authored_shape_a_component() {
        // Feed a hand-authored Shape-A-shaped component: it already
        // declares the component-level yield import + canon lower +
        // `with` wiring, and its inner module's exported function
        // already starts with `call $y` (entry-yield present).
        // Instrumenting it must be a no-op: the promotion is
        // detected as already in place and the core-module
        // instrumentation reuses the existing yield-import + entry
        // yield rather than duplicating either.
        let bytes = wat::parse_str(
            r#"
            (component
              (import "wasm-continuity:preemption/substrate" (instance $substrate
                (export "yield" (func))))

              (core module $inner
                (import "wasm-continuity:substrate" "yield" (func $y))
                (func (export "run") (result i32)
                  (call $y)
                  (i32.const 1)))

              (core func $yield-core (canon lower (func $substrate "yield")))
              (core instance $yield-inst
                (export "yield" (func $yield-core)))
              (core instance $inst (instantiate $inner
                (with "wasm-continuity:substrate" (instance $yield-inst))))

              (alias core export $inst "run" (core func $run-core))
              (type $run-t (func (result u32)))
              (func $run (type $run-t) (canon lift (core func $run-core)))
              (export "run" (func $run))
            )
            "#,
        )
        .expect("wat");
        let out = instrument(&bytes, &InstrumentConfig::default()).expect("instrument");
        let mut validator = wasmparser::Validator::new();
        validator
            .validate_all(&out)
            .expect("already-promoted component still validates after a pass");
        // Exactly one promoted component-level import (from the
        // input; we didn't add a duplicate).
        assert_eq!(
            count_component_imports_named(&out, YIELD_COMPONENT_IMPORT_INSTANCE),
            1
        );
        // Exactly one core-module-level yield import (from the
        // input; the module was already entry-yield-instrumented so
        // we didn't add a second entry).
        assert_eq!(
            count_imports_named(&out, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME),
            1
        );
    }
}
