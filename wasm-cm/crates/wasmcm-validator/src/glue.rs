//! wasmparser <-> WasmCM validation glue.
//!
//! Configures a `wasmparser::Validator` with the v0.1 feature set
//! (component model + nested names; Preview 3 async/threads/etc. off),
//! drives it in lockstep with `wasmparser::Parser::parse_all`, and lifts
//! every wasmparser error into a [`ValidationError`], routing it through
//! the caller-supplied [`Sink`].
//!
//! The heavy lifting — actual Component Model rule checking — is
//! wasmparser's. This module is *only* configuration, driver loop,
//! error translation, and section-audit bookkeeping.

use alloc::string::String;
use alloc::vec::Vec;

use wasmparser::{
    ComponentAlias, ComponentExternalKind, ComponentTypeRef, Parser, Payload, ValidPayload,
    Validator, WasmFeatures,
};

use wasmcm_loc::{ByteOffset, ComponentPath, Location, SectionCtx, Span};

use crate::{FeatureGate, Sink, ValidateResult, ValidationError, ValidationErrorKind};

/// Per-section audit counts produced during a successful `validate` pass.
///
/// These are the counts the validator saw, not the parser's raw
/// pre-validation byte counts — a section that failed validation will
/// not have been counted (validation stops at the first hard error).
///
/// Counts reflect the **root** component only. Nested-subcomponent
/// section counts are not aggregated in here (that would be meaningless
/// for `wasmcm inspect --verbose` at the root level); a per-subcomponent
/// breakdown is future work.
#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
pub struct SectionCounts {
    /// Entries in component-level `type` sections.
    pub types: u32,
    /// Entries in `core type` sections.
    pub core_types: u32,
    /// Entries in component-level `import` sections.
    pub imports: u32,
    /// Entries in component-level `export` sections.
    pub exports: u32,
    /// Entries in canonical (lift / lower / resource / …) sections.
    pub canons: u32,
    /// Entries in component-level `alias` sections.
    pub aliases: u32,
    /// Entries in `core instance` sections.
    pub core_instances: u32,
    /// Entries in component-level `instance` sections.
    pub instances: u32,
    /// Number of embedded core-`module` sections encountered.
    pub modules: u32,
    /// Number of nested `component` sections encountered.
    pub components: u32,
    /// Number of component-level `start` sections encountered
    /// (always 0 in v0.1 — `start` is Preview 3 and gated off).
    pub start: u32,
    /// Number of custom sections encountered.
    pub custom: u32,
}

/// Validator-derived report about a successfully-validated component.
///
/// Sibling to `wasmcm_ir::Component`. Everything the *runtime* needs
/// lives on the IR; everything the *validator* observed but the runtime
/// does not consume — audit counts, ascribed subtypes — lives here.
///
/// Only fields that are meaningful *outside* of `wasmparser`'s own
/// arenas belong here. The full `wasmparser::types::Types` map is
/// deliberately not exposed today (see M1 open question in
/// `docs/milestones/M1-parser-validator-ir.md`); adding a
/// `TypeUniverse` handle is a Milestone 3 decision.
#[derive(Debug, Default, Clone)]
pub struct ValidationReport {
    /// Per-section entry counts, useful for `wasmcm inspect --verbose`.
    pub sections: SectionCounts,
}

/// Validate a component binary against the v0.1 feature set.
///
/// - Configures `wasmparser::WasmFeatures` per M1 policy:
///   `COMPONENT_MODEL` and `CM_NESTED_NAMES` on; `CM_ASYNC`,
///   `CM_THREADING`, `CM_VALUES`, `CM_MAP`, `CM_FIXED_LENGTH_LISTS`,
///   `CM_ERROR_CONTEXT`, `SHARED_EVERYTHING_THREADS`, core `THREADS`,
///   and the async sub-features (`CM_ASYNC_STACKFUL`,
///   `CM_MORE_ASYNC_BUILTINS`) explicitly off.
/// - Drives `Validator::payload` in lockstep with `Parser::parse_all`.
/// - Any wasmparser error is translated to a [`ValidationError`] and
///   handed to `sink`. wasmparser bails at the first error on a given
///   payload, so we cannot productively continue — after reporting we
///   return `Err` regardless of the sink's `ControlFlow`. (A
///   `Sink::Break` return still terminates iteration on the very next
///   check, which is a no-op in practice.)
///
/// On success returns a [`ValidationReport`] carrying per-section
/// counts. Ascribed export subtypes and the full
/// `wasmparser::types::Types` handle are deliberately *not* surfaced in
/// v0.1 — see the M1 open questions.
///
/// # Errors
///
/// Returns the first `ValidationError` observed (whether from the
/// parser tokenizer or the validator). The same error is also delivered
/// to `sink`.
pub fn validate(bytes: &[u8], sink: &mut dyn Sink) -> ValidateResult<ValidationReport> {
    let features = v01_features();
    let mut validator = Validator::new_with_features(features);
    let mut counts = SectionCounts::default();
    let mut ctx = ContextTracker::new();
    let mut restrictions = RestrictionsChecker::new();

    let mut parser = Parser::new(0);
    parser.set_features(features);

    for payload_res in parser.parse_all(bytes) {
        let payload = match payload_res {
            Ok(p) => p,
            Err(e) => return report_and_bail(&e, &ctx, sink),
        };

        // Update section context BEFORE running the validator so any
        // error produced by this payload gets attributed to the section
        // it belongs to. Depth is updated AFTER the validator runs so
        // that ComponentSection / ModuleSection / End themselves report
        // at the level where they were declared, not the level they
        // enter or leave.
        ctx.observe_section(&payload);

        // Root-only aggregation. Nested subcomponents' sections would
        // otherwise get summed into the root's counts, giving numbers
        // that don't match anything a user could read out of the root
        // binary. See M1 review-validator #3.
        if ctx.depth == 0 {
            update_counts(&mut counts, &payload);
        }

        match validator.payload(&payload) {
            Ok(ValidPayload::Ok | ValidPayload::Parser(_)) => {}
            Ok(ValidPayload::Func(func, body)) => {
                // Actually validate the core function body. wasmparser
                // hands us a FuncToValidate for every `CodeSectionEntry`;
                // without this call, structurally-valid components whose
                // embedded core modules contain bad opcodes, control-flow
                // imbalance, or type-mismatched instructions pass our
                // validator but fail Wasmtime — a direct breach of the
                // M1 parity criterion.
                let allocs = wasmparser::FuncValidatorAllocations::default();
                let mut fv = func.into_validator(allocs);
                if let Err(e) = fv.validate(&body) {
                    return report_and_bail(&e, &ctx, sink);
                }
            }
            Ok(ValidPayload::End(_types)) => {
                // `End` fires at the end of every module and every
                // (sub-)component, not just the root. Fine to swallow the
                // returned Types for now; exposing them (as `TypeUniverse`
                // in the report) is a Milestone 3 decision.
            }
            Err(e) => return report_and_bail(&e, &ctx, sink),
        }

        // Post-parse restriction pass. Runs at root only (depth == 0);
        // wasmtime's stricter Component-API rules that the CM binary
        // spec proper does not enforce — see [`RestrictionsChecker`].
        // Ordered AFTER `validator.payload` so we only observe payloads
        // wasmparser already accepted (a P3 canon would have bailed
        // above and never reached us here, keeping the func-index
        // tracker consistent with v0.1 semantics).
        if ctx.depth == 0 {
            if let Err(kind) = restrictions.observe(&payload) {
                return report_kind_and_bail(kind, &payload, &ctx, sink);
            }
        }

        ctx.observe_nesting(&payload);
    }

    Ok(ValidationReport { sections: counts })
}

/// Assemble the v0.1 feature set: MVP + component model + nested names,
/// with every Preview 3 CM feature explicitly cleared.
///
/// Public so downstream (notably the differential harness at
/// `tests/differential/`) can build its oracle against the same feature
/// bitset that WasmCM's validator uses — preventing an oracle/wasmcm
/// drift like the one caught by
/// `docs/milestones/m1-corpus-sweep.md` §C1.
#[must_use]
pub fn v01_features() -> WasmFeatures {
    let mut features = WasmFeatures::default();
    features.insert(WasmFeatures::COMPONENT_MODEL);
    features.insert(WasmFeatures::CM_NESTED_NAMES);

    // Preview 3 CM async / threads / values / gc / etc. — explicitly off.
    // `CM_ASYNC` is on by default in wasmparser 0.254; the rest default
    // off, but we clear them anyway so future wasmparser bumps that flip
    // a default cannot silently enable a proposal.
    features.remove(WasmFeatures::CM_ASYNC);
    features.remove(WasmFeatures::CM_ASYNC_STACKFUL);
    features.remove(WasmFeatures::CM_MORE_ASYNC_BUILTINS);
    features.remove(WasmFeatures::CM_THREADING);
    features.remove(WasmFeatures::CM_ERROR_CONTEXT);
    features.remove(WasmFeatures::CM_VALUES);
    features.remove(WasmFeatures::CM_MAP);
    features.remove(WasmFeatures::CM_FIXED_LENGTH_LISTS);
    features.remove(WasmFeatures::CM_GC);
    features.remove(WasmFeatures::SHARED_EVERYTHING_THREADS);
    // Core-wasm proposals (`THREADS`, `GC`, SIMD, tail calls, etc.) are
    // deliberately NOT disabled here — Endive supports the full core
    // set per its README, and gating them at the WasmCM layer would
    // reject valid components. Only CM-level Preview 3 additions are
    // rejected in v0.1.

    features
}

fn update_counts(counts: &mut SectionCounts, payload: &Payload<'_>) {
    match payload {
        Payload::ComponentTypeSection(s) => counts.types = counts.types.saturating_add(s.count()),
        Payload::CoreTypeSection(s) => {
            counts.core_types = counts.core_types.saturating_add(s.count());
        }
        Payload::ComponentImportSection(s) => {
            counts.imports = counts.imports.saturating_add(s.count());
        }
        Payload::ComponentExportSection(s) => {
            counts.exports = counts.exports.saturating_add(s.count());
        }
        Payload::ComponentCanonicalSection(s) => {
            counts.canons = counts.canons.saturating_add(s.count());
        }
        Payload::ComponentAliasSection(s) => {
            counts.aliases = counts.aliases.saturating_add(s.count());
        }
        Payload::ComponentInstanceSection(s) => {
            counts.instances = counts.instances.saturating_add(s.count());
        }
        Payload::InstanceSection(s) => {
            counts.core_instances = counts.core_instances.saturating_add(s.count());
        }
        Payload::ComponentSection { .. } => {
            counts.components = counts.components.saturating_add(1);
        }
        Payload::ModuleSection { .. } => {
            counts.modules = counts.modules.saturating_add(1);
        }
        Payload::ComponentStartSection { .. } => {
            counts.start = counts.start.saturating_add(1);
        }
        Payload::CustomSection(_) => {
            counts.custom = counts.custom.saturating_add(1);
        }
        _ => {}
    }
}

/// Kind of nesting frame currently open. Component frames contribute a
/// hop to `ComponentPath`; module frames do not.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum NestingKind {
    Component,
    Module,
}

/// Driver-loop-local state: current section, nested-component depth,
/// and the path (subcomponent indices) from the root to here.
///
/// Fed by [`ContextTracker::observe_section`] before each validator
/// call (so the *current* payload's error is attributed correctly) and
/// [`ContextTracker::observe_nesting`] after (so subsequent payloads
/// see the right depth). See M1 review-validator #2 and #3.
struct ContextTracker {
    /// Current nesting depth. 0 = root component. Incremented on entry
    /// to a nested component *or* a nested core module; decremented on
    /// their matching `End`.
    depth: u32,
    /// Kind of each currently-open nesting frame, ordered outermost to
    /// innermost. Length == `depth`.
    stack: Vec<NestingKind>,
    /// Component-path from root to the innermost open *component*
    /// frame. Length == number of `Component` frames in `stack`.
    /// Module frames do not contribute a hop (per component-model
    /// semantics — `ComponentPath` walks the component index-space).
    path: Vec<u32>,
    /// Number of nested subcomponents seen so far at each open
    /// component-frame level; the next `ComponentSection` at that
    /// level takes the current value as its own path index and
    /// increments the counter. Length == number of `Component` frames
    /// in `stack` + 1 (root's counter is at index 0).
    component_children_at_level: Vec<u32>,
    /// Last section context observed. Reset to `None` on entering /
    /// leaving a nesting frame (the incoming payload will set its own
    /// section id).
    section: Option<SectionCtx>,
}

impl ContextTracker {
    fn new() -> Self {
        Self {
            depth: 0,
            stack: Vec::new(),
            path: Vec::new(),
            component_children_at_level: alloc::vec![0],
            section: None,
        }
    }

    /// Update `section` from the payload's variant. Called before the
    /// validator runs so any error the validator emits on this payload
    /// gets the right section id.
    fn observe_section(&mut self, payload: &Payload<'_>) {
        if let Some(id) = section_id_for(payload) {
            self.section = Some(SectionCtx {
                id,
                entry_index: None,
            });
        }
        // Payloads that are not section-starts (Version, End, entry
        // payloads inside a section like CodeSectionEntry) inherit the
        // last section id observed; we intentionally do not clear.
    }

    /// Update depth/stack/path from the payload. Called after the
    /// validator runs so `ComponentSection`, `ModuleSection`, and `End`
    /// themselves report at the level where they were declared (not the
    /// level they enter or leave).
    fn observe_nesting(&mut self, payload: &Payload<'_>) {
        match payload {
            Payload::ComponentSection { .. } => {
                // The new nested component's path index is the current
                // count at this component-frame level; consume it and
                // push a fresh child counter for the nested frame.
                let idx = self
                    .component_children_at_level
                    .last()
                    .copied()
                    .unwrap_or(0);
                if let Some(last) = self.component_children_at_level.last_mut() {
                    *last = last.saturating_add(1);
                }
                self.path.push(idx);
                self.component_children_at_level.push(0);
                self.stack.push(NestingKind::Component);
                self.depth = self.depth.saturating_add(1);
                self.section = None;
            }
            Payload::ModuleSection { .. } => {
                // Modules are *not* a component-path hop; only depth
                // and the frame stack move.
                self.stack.push(NestingKind::Module);
                self.depth = self.depth.saturating_add(1);
                self.section = None;
            }
            Payload::End(_) => {
                if let Some(kind) = self.stack.pop() {
                    self.depth = self.depth.saturating_sub(1);
                    if matches!(kind, NestingKind::Component) {
                        self.path.pop();
                        self.component_children_at_level.pop();
                    }
                }
                self.section = None;
            }
            _ => {}
        }
    }

    fn location_at(&self, offset: u32) -> Location {
        // A one-byte span is a much better default underline than a
        // zero-length point. wasmparser's `BinaryReaderError::offset()`
        // typically points at the first bad byte, so `(offset, offset+1)`
        // is a plausible caret+underline. Where wasmparser has richer
        // range information it does not surface it on the public error
        // type; a truly correct span awaits an upstream API. See M1
        // review-validator #4.
        Location {
            span: Span::new(offset, offset.saturating_add(1)),
            section: self.section,
            component_path: ComponentPath(self.path.clone()),
            source_ref: None,
        }
    }
}

/// Component / core Wasm section id for `payload`, if any. `None` for
/// payloads that are not themselves a section start (Version, End,
/// entry payloads inside a section such as `CodeSectionEntry`).
///
/// Component-model section ids (0..=12) and core Wasm section ids
/// (0..=13) share the numeric range. Depth (see `ContextTracker`)
/// disambiguates: a nonzero depth with an outer `Module` frame means
/// the id is a core-wasm id.
#[allow(clippy::match_same_arms)] // clearer as parallel arms
fn section_id_for(payload: &Payload<'_>) -> Option<u8> {
    match payload {
        // --- Component-model section ids ---
        Payload::CustomSection(_) => Some(0),
        Payload::ModuleSection { .. } => Some(1),
        Payload::InstanceSection(_) => Some(2), // core instances
        Payload::CoreTypeSection(_) => Some(3),
        Payload::ComponentSection { .. } => Some(4),
        Payload::ComponentInstanceSection(_) => Some(5),
        Payload::ComponentAliasSection(_) => Some(6),
        Payload::ComponentTypeSection(_) => Some(7),
        Payload::ComponentCanonicalSection(_) => Some(8),
        Payload::ComponentStartSection { .. } => Some(9),
        Payload::ComponentImportSection(_) => Some(10),
        Payload::ComponentExportSection(_) => Some(11),

        // --- Core-wasm section ids (fire only inside a Module frame) ---
        Payload::TypeSection(_) => Some(1),
        Payload::ImportSection(_) => Some(2),
        Payload::FunctionSection(_) => Some(3),
        Payload::TableSection(_) => Some(4),
        Payload::MemorySection(_) => Some(5),
        Payload::GlobalSection(_) => Some(6),
        Payload::ExportSection(_) => Some(7),
        Payload::StartSection { .. } => Some(8),
        Payload::ElementSection(_) => Some(9),
        Payload::CodeSectionStart { .. } => Some(10),
        Payload::DataSection(_) => Some(11),
        Payload::DataCountSection { .. } => Some(12),
        Payload::TagSection(_) => Some(13),

        // Version / End / CodeSectionEntry / End-of-input etc.
        _ => None,
    }
}

/// Lift a wasmparser error into a `ValidationError`, hand it to the
/// sink, then return it as `Err`. wasmparser errors are fatal per
/// payload, so continuing past one is not meaningful even if the sink
/// says `Continue`.
fn report_and_bail(
    e: &wasmparser::BinaryReaderError,
    ctx: &ContextTracker,
    sink: &mut dyn Sink,
) -> ValidateResult<ValidationReport> {
    let ve = lift_error(e, ctx);
    let ve_ret = ve.clone();
    let _ = sink.report(ve);
    Err(ve_ret)
}

fn lift_error(e: &wasmparser::BinaryReaderError, ctx: &ContextTracker) -> ValidationError {
    let offset = u32::try_from(e.offset()).unwrap_or(ByteOffset::MAX);
    ValidationError {
        kind: classify(e),
        loc: ctx.location_at(offset),
        construct: None,
    }
}

/// Same as [`report_and_bail`] but for a `ValidationErrorKind` produced
/// by the post-parse restrictions pass (which does not have a
/// wasmparser error to lift). Uses the current payload's section start
/// as the reported byte offset.
fn report_kind_and_bail(
    kind: ValidationErrorKind,
    payload: &Payload<'_>,
    ctx: &ContextTracker,
    sink: &mut dyn Sink,
) -> ValidateResult<ValidationReport> {
    let offset = payload_section_start(payload).unwrap_or(0);
    let ve = ValidationError {
        kind,
        loc: ctx.location_at(offset),
        construct: None,
    };
    let ve_ret = ve.clone();
    let _ = sink.report(ve);
    Err(ve_ret)
}

/// Best-effort byte offset for the start of the section payload, used
/// as the reported location for restrictions-pass violations. Returns
/// `None` for payloads that don't carry a range on their SectionLimited.
fn payload_section_start(payload: &Payload<'_>) -> Option<u32> {
    let range = match payload {
        Payload::ComponentImportSection(s) => s.range(),
        Payload::ComponentExportSection(s) => s.range(),
        Payload::ComponentAliasSection(s) => s.range(),
        Payload::ComponentCanonicalSection(s) => s.range(),
        _ => return None,
    };
    u32::try_from(range.start).ok()
}

/// Wasmtime-strictness restrictions the plain Component-Model binary
/// spec does not enforce, but that wasmtime rejects during validation
/// via its Component API and asserts as invalid in the
/// `misc_testsuite/component-model/` WAST corpus. Mirroring them here
/// keeps the M12 differential sweep clean instead of piling those cases
/// into `OracleWasmparserGap`.
///
/// The three rules enforced at the *root* component only (nested
/// subcomponents are exempt — the CM spec permits every shape below):
/// - Root imports of a `component`-typed extern
///   (`restrictions.wast:1`, `restrictions.wast:16`, `simple.wast:24`).
/// - Root exports of a `component`-sorted item
///   (`restrictions.wast:5`, `simple.wast:30`).
/// - Root exports of a `func`-sorted item whose target index refers to
///   a previously-declared root import (`import.wast:1`,
///   `restrictions.wast:9`).
///
/// The `root_func_is_import` vector shadows the root component's
/// component-level function index space with a per-slot "is this an
/// import?" bit. Populated by every payload that grows the root func
/// space in an order-preserving way: import Func entries (`true`),
/// instance-export aliases of kind Func (`false`), and canonical
/// section entries (all v0.1 canon variants — lift, lower,
/// resource.{new,drop,rep} — produce a func, so `false`). Export
/// entries also grow the space via re-projection; they push `false`
/// after the reexport check runs.
struct RestrictionsChecker {
    root_func_is_import: Vec<bool>,
}

impl RestrictionsChecker {
    fn new() -> Self {
        Self {
            root_func_is_import: Vec::new(),
        }
    }

    /// Inspect a root-level payload. Returns `Err(kind)` on the first
    /// wasmtime-strictness violation; `Ok(())` otherwise.
    ///
    /// Iteration reads through a *clone* of the section reader
    /// (`SectionLimited` is `Clone` and internally just clones a
    /// `BinaryReader` — cheap) so the original reader inside the
    /// `Payload` variant is not consumed. Reader-level decoding errors
    /// are ignored here — wasmparser already accepted this payload in
    /// the driver loop above; a re-decode surfacing an error would be a
    /// wasmparser bug, not something for the restrictions pass to
    /// diagnose.
    fn observe(&mut self, payload: &Payload<'_>) -> Result<(), ValidationErrorKind> {
        match payload {
            Payload::ComponentImportSection(reader) => {
                for entry in reader.clone() {
                    let Ok(entry) = entry else { return Ok(()) };
                    match entry.ty {
                        ComponentTypeRef::Component(_) => {
                            return Err(ValidationErrorKind::RootLevelComponentImport {
                                name: entry.name.name.into(),
                            });
                        }
                        ComponentTypeRef::Func(_) => {
                            self.root_func_is_import.push(true);
                        }
                        // Other sorts don't grow the component func
                        // index space (module / instance / value /
                        // type — each has its own index space).
                        _ => {}
                    }
                }
            }
            Payload::ComponentAliasSection(reader) => {
                for entry in reader.clone() {
                    let Ok(entry) = entry else { return Ok(()) };
                    // Only InstanceExport with kind=Func grows the
                    // component func space. Outer aliases carry
                    // ComponentOuterAliasKind (CoreModule / CoreType /
                    // Type / Component — no Func variant), and
                    // CoreInstanceExport is core-side.
                    if let ComponentAlias::InstanceExport {
                        kind: ComponentExternalKind::Func,
                        ..
                    } = entry
                    {
                        self.root_func_is_import.push(false);
                    }
                }
            }
            Payload::ComponentCanonicalSection(reader) => {
                for entry in reader.clone() {
                    let Ok(_entry) = entry else { return Ok(()) };
                    // Every v0.1 canon variant (lift, lower,
                    // resource.new, resource.drop, resource.rep)
                    // produces exactly one component func. P3
                    // async/thread canons that don't produce a func
                    // would have been rejected earlier by the feature
                    // gate, so we cannot see them here.
                    self.root_func_is_import.push(false);
                }
            }
            Payload::ComponentExportSection(reader) => {
                for entry in reader.clone() {
                    let Ok(entry) = entry else { return Ok(()) };
                    match entry.kind {
                        ComponentExternalKind::Component => {
                            return Err(ValidationErrorKind::RootLevelComponentExport {
                                name: entry.name.name.into(),
                            });
                        }
                        ComponentExternalKind::Func => {
                            let is_import = self
                                .root_func_is_import
                                .get(entry.index as usize)
                                .copied()
                                .unwrap_or(false);
                            if is_import {
                                return Err(ValidationErrorKind::ReexportOfImportedFunc {
                                    name: entry.name.name.into(),
                                });
                            }
                            // Re-export re-projects the target; grow
                            // the func space with a not-an-import
                            // slot.
                            self.root_func_is_import.push(false);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

// --- Substring signals for the categorized-error mapping.
//
// wasmparser's error text is not part of its stable API. We match on
// short, distinctive substrings so we can render category-specific
// `WCM<section><n>` codes and downstream help. When wasmparser rewords
// a message this mapping degrades to `Other`, which is the exact
// pre-fix behavior — the trade-off is deliberate. See
// M1 review-validator #5.

const SIG_INDEX_OOB: &str = "out of bounds";
const SIG_UNKNOWN: &str = "unknown";
const SIG_TYPE_MISMATCH_A: &str = "type mismatch";
const SIG_TYPE_MISMATCH_B: &str = "type mismatched";
const SIG_EXPECTED_IMPORT: &str = "expected imported";
const SIG_UNKNOWN_IMPORT: &str = "unknown import";
const SIG_DUP_CANON_A: &str = "duplicate canonopt";
const SIG_DUP_CANON_B: &str = "duplicate canonical option";
const SIG_CANON_CONFLICT: &str = "canonical option";
const SIG_NOT_RESOURCE: &str = "not a resource";
const SIG_EMPTY_RECORD: &str = "record must be non-empty";
const SIG_FLAGS_ARITY_A: &str = "flags label count";
const SIG_FLAGS_ARITY_B: &str = "flags must have";
const SIG_DUP_LABEL: &str = "duplicate label";
const SIG_OUTER_ALIAS: &str = "outer alias";
const SIG_ALIAS_SCOPE: &str = "scope";

/// Best-effort classification of a wasmparser error into a
/// `ValidationErrorKind`.
///
/// - Feature-gate rejections (async / threads / values / etc.) are
///   identified structurally via
///   `wasmparser::Error::missing_wasm_feature()`.
/// - Everything else uses substring matches against wasmparser's message
///   text. This is fragile against wasmparser bumps but preserves the
///   stable `WCM<section><n>` codes for downstream tooling; a wording
///   change silently degrades a specific category back to `Other`, not
///   worse. See M1 review-validator #5 for the accepted trade-off.
/// - Sub-fields we cannot faithfully extract from the free-form message
///   (`expected` / `found` types, exact index / size, etc.) are filled
///   with placeholder strings / `u32::MAX`. Consumers must not rely on
///   those values matching a specific wasmparser wording.
fn classify(e: &wasmparser::BinaryReaderError) -> ValidationErrorKind {
    // `missing_wasm_feature()` accessor was introduced in wasmparser
    // 0.253. Under the `wp-le-252` bisection compat feature we skip the
    // typed-feature classification and fall through to message parsing.
    #[cfg(not(feature = "wp-le-252"))]
    if let Some(feat) = e.missing_wasm_feature() {
        if let Some(gate) = map_feature_gate(feat) {
            return ValidationErrorKind::UnsupportedFeature(gate);
        }
    }

    let msg = e.message();
    let lower = to_lower(msg);

    // Order matters: more-specific signatures first, so a generic
    // "type mismatch" caused by a resource / index / label rule maps
    // to the right variant before falling through.
    if lower.contains(SIG_EMPTY_RECORD) {
        return ValidationErrorKind::EmptyRecord;
    }
    if lower.contains(SIG_FLAGS_ARITY_A) || lower.contains(SIG_FLAGS_ARITY_B) {
        return ValidationErrorKind::FlagsArity(u32::MAX);
    }
    if lower.contains(SIG_DUP_LABEL) {
        return ValidationErrorKind::DuplicateLabel(String::from(msg));
    }
    if lower.contains(SIG_DUP_CANON_A) || lower.contains(SIG_DUP_CANON_B) {
        return ValidationErrorKind::CanonOptDuplicate("unknown");
    }
    if lower.contains(SIG_NOT_RESOURCE) {
        return ValidationErrorKind::NotAResource {
            what: "unknown",
            idx: u32::MAX,
        };
    }
    if lower.contains(SIG_OUTER_ALIAS) && lower.contains(SIG_ALIAS_SCOPE) {
        return ValidationErrorKind::OuterAliasEscapes {
            ct: u32::MAX,
            depth: u32::MAX,
        };
    }
    if lower.contains(SIG_EXPECTED_IMPORT) || lower.contains(SIG_UNKNOWN_IMPORT) {
        return ValidationErrorKind::ExternKindMismatch {
            declared: "unknown",
            actual: "unknown",
        };
    }
    if lower.contains(SIG_TYPE_MISMATCH_A) || lower.contains(SIG_TYPE_MISMATCH_B) {
        return ValidationErrorKind::TypeMismatch {
            expected: String::from(msg),
            found: String::new(),
        };
    }
    // `unknown` alone is usually "unknown func", "unknown type", etc.
    // in wasmparser — an index-space miss. Paired with "out of bounds"
    // it's unambiguous; alone it still maps here (rather than to
    // `Other`) because we'd rather over-categorize than under.
    if lower.contains(SIG_INDEX_OOB) || lower.contains(SIG_UNKNOWN) {
        return ValidationErrorKind::IndexOutOfBounds {
            sort: "unknown",
            idx: u32::MAX,
            size: u32::MAX,
        };
    }
    // `SIG_CANON_CONFLICT` is broad ("canonical option ... conflicts
    // with ..."); check last so it doesn't shadow duplicate detection.
    if lower.contains(SIG_CANON_CONFLICT) && lower.contains("conflict") {
        return ValidationErrorKind::CanonOptConflict {
            a: "unknown",
            b: "unknown",
        };
    }

    ValidationErrorKind::Other(String::from(msg))
}

/// ASCII-only lowercase for classification. wasmparser error messages
/// are ASCII; a UTF-8-lowercased copy would allocate more without
/// changing outcomes.
fn to_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        out.push(b.to_ascii_lowercase() as char);
    }
    out
}

/// Map a wasmparser `WasmFeatures` bit (the one attached to a
/// feature-rejection error) to our narrower `FeatureGate` enum.
///
/// The bit-set is checked in a specific order: the most specific
/// v0.1-forbidden CM feature wins so that, for example, an error that
/// notionally names `CM_ASYNC_STACKFUL` still surfaces as
/// `FeatureGate::Async`.
///
/// Returns `None` for features that don't correspond to a documented
/// v0.1 gate — the caller falls back to `Other(msg)` in that case.
fn map_feature_gate(feat: WasmFeatures) -> Option<FeatureGate> {
    if feat.intersects(
        WasmFeatures::CM_ASYNC
            | WasmFeatures::CM_ASYNC_STACKFUL
            | WasmFeatures::CM_MORE_ASYNC_BUILTINS,
    ) {
        Some(FeatureGate::Async)
    } else if feat.intersects(WasmFeatures::SHARED_EVERYTHING_THREADS) {
        Some(FeatureGate::SharedThreads)
    } else if feat.intersects(WasmFeatures::CM_THREADING) {
        // Note: core `WasmFeatures::THREADS` is intentionally NOT mapped
        // here — it is the core-wasm atomics/shared-memory proposal,
        // supported by Endive and left enabled by `features_v01`.
        Some(FeatureGate::Threads)
    } else if feat.intersects(WasmFeatures::CM_ERROR_CONTEXT) {
        Some(FeatureGate::ErrorContext)
    } else if feat.intersects(WasmFeatures::CM_VALUES) {
        Some(FeatureGate::Value)
    } else if feat.intersects(WasmFeatures::CM_MAP) {
        Some(FeatureGate::Map)
    } else if feat.intersects(WasmFeatures::CM_FIXED_LENGTH_LISTS) {
        Some(FeatureGate::FixedLengthList)
    } else if feat.intersects(WasmFeatures::CM_GC) {
        Some(FeatureGate::Gc)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccumulateSink, BailSink};

    /// Minimal well-formed component preamble: `\0asm` + component
    /// version (0x000d) + layer (0x0001). Exactly 8 bytes; no sections.
    ///
    /// (The task brief describes this as a "5-byte header" — the actual
    /// binary format is 8 bytes and there is no shorter shape wasmparser
    /// will accept. We use the true minimum here.)
    const EMPTY_COMPONENT: [u8; 8] = [
        0x00, 0x61, 0x73, 0x6d, // \0asm
        0x0d, 0x00, 0x01, 0x00, // version 0x000d, layer 0x0001
    ];

    /// A component containing 3 canons at the root and a nested
    /// subcomponent that itself contains 3 canons. Assembled by
    /// `wasm-tools parse` from a `.wat` source and checked in as raw
    /// bytes so the validator crate has no build-time dependency on
    /// wasm-tools. Fixture story lives in
    /// `tests/fixtures/README.md`; if this needs regenerating see the
    /// scratchpad `nested_with_canon.wat` used to originally produce it.
    ///
    /// Structure (per `wasm-tools dump`):
    /// - root component with a core module, core instance, one lifted
    ///   canon (`compute`), and a nested subcomponent
    /// - nested subcomponent with a core module (3 funcs), core
    ///   instance, three lifted canons (`a`, `b`, `c`)
    const NESTED_WITH_CANON: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00, 0x01, 0x33, 0x00, 0x61, 0x73, 0x6d, 0x01,
        0x00, 0x00, 0x00, 0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f, 0x03, 0x02, 0x01, 0x00, 0x07,
        0x0b, 0x01, 0x07, 0x63, 0x6f, 0x6d, 0x70, 0x75, 0x74, 0x65, 0x00, 0x00, 0x0a, 0x06, 0x01,
        0x04, 0x00, 0x41, 0x2a, 0x0b, 0x00, 0x09, 0x04, 0x6e, 0x61, 0x6d, 0x65, 0x00, 0x02, 0x01,
        0x6d, 0x02, 0x04, 0x01, 0x00, 0x00, 0x00, 0x07, 0x05, 0x01, 0x40, 0x00, 0x00, 0x79, 0x06,
        0x0d, 0x01, 0x00, 0x00, 0x01, 0x00, 0x07, 0x63, 0x6f, 0x6d, 0x70, 0x75, 0x74, 0x65, 0x08,
        0x06, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0xdc, 0x01, 0x00, 0x61, 0x73, 0x6d, 0x0d,
        0x00, 0x01, 0x00, 0x01, 0x42, 0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05,
        0x01, 0x60, 0x00, 0x01, 0x7f, 0x03, 0x04, 0x03, 0x00, 0x00, 0x00, 0x07, 0x0d, 0x03, 0x01,
        0x61, 0x00, 0x00, 0x01, 0x62, 0x00, 0x01, 0x01, 0x63, 0x00, 0x02, 0x0a, 0x10, 0x03, 0x04,
        0x00, 0x41, 0x01, 0x0b, 0x04, 0x00, 0x41, 0x02, 0x0b, 0x04, 0x00, 0x41, 0x03, 0x0b, 0x00,
        0x0a, 0x04, 0x6e, 0x61, 0x6d, 0x65, 0x00, 0x03, 0x02, 0x6e, 0x6d, 0x02, 0x04, 0x01, 0x00,
        0x00, 0x00, 0x07, 0x05, 0x01, 0x40, 0x00, 0x00, 0x79, 0x06, 0x07, 0x01, 0x00, 0x00, 0x01,
        0x00, 0x01, 0x61, 0x08, 0x06, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0x05, 0x01, 0x40,
        0x00, 0x00, 0x79, 0x06, 0x07, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x62, 0x08, 0x06, 0x01,
        0x00, 0x00, 0x01, 0x00, 0x01, 0x07, 0x05, 0x01, 0x40, 0x00, 0x00, 0x79, 0x06, 0x07, 0x01,
        0x00, 0x00, 0x01, 0x00, 0x01, 0x63, 0x08, 0x06, 0x01, 0x00, 0x00, 0x02, 0x00, 0x02, 0x0b,
        0x13, 0x03, 0x00, 0x01, 0x61, 0x01, 0x00, 0x00, 0x00, 0x01, 0x62, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x63, 0x01, 0x02, 0x00, 0x00, 0x2b, 0x0e, 0x63, 0x6f, 0x6d, 0x70, 0x6f, 0x6e, 0x65,
        0x6e, 0x74, 0x2d, 0x6e, 0x61, 0x6d, 0x65, 0x00, 0x07, 0x06, 0x6e, 0x65, 0x73, 0x74, 0x65,
        0x64, 0x01, 0x07, 0x00, 0x11, 0x01, 0x00, 0x02, 0x6e, 0x6d, 0x01, 0x08, 0x00, 0x12, 0x01,
        0x00, 0x03, 0x6e, 0x6d, 0x69, 0x0b, 0x0d, 0x01, 0x00, 0x07, 0x63, 0x6f, 0x6d, 0x70, 0x75,
        0x74, 0x65, 0x01, 0x00, 0x00, 0x00, 0x2c, 0x0e, 0x63, 0x6f, 0x6d, 0x70, 0x6f, 0x6e, 0x65,
        0x6e, 0x74, 0x2d, 0x6e, 0x61, 0x6d, 0x65, 0x01, 0x06, 0x00, 0x11, 0x01, 0x00, 0x01, 0x6d,
        0x01, 0x07, 0x00, 0x12, 0x01, 0x00, 0x02, 0x6d, 0x69, 0x01, 0x0a, 0x04, 0x01, 0x00, 0x06,
        0x6e, 0x65, 0x73, 0x74, 0x65, 0x64,
    ];

    #[test]
    fn empty_component_validates_with_empty_counts() {
        let mut sink = BailSink;
        let report = validate(&EMPTY_COMPONENT, &mut sink).expect("empty component validates");
        assert_eq!(report.sections, SectionCounts::default());
    }

    #[test]
    fn truncated_bytes_error_reaches_sink() {
        // Three bytes: not even the magic. wasmparser must reject.
        let bytes = &[0x00, 0x61, 0x73];
        let mut sink = AccumulateSink::new();
        let err = validate(bytes, &mut sink).expect_err("truncated bytes must not validate");
        assert!(
            sink.diagnostics.has_errors(),
            "sink should have received the error"
        );
        assert_eq!(sink.diagnostics.error_count(), 1);
        // Sanity: the returned error and the sink's error describe the
        // same failure category (both are `Other`, or both are a
        // structural variant — they must at least agree at the enum
        // variant level).
        let sink_kinds: alloc::vec::Vec<_> = sink
            .diagnostics
            .into_errors()
            .into_iter()
            .map(|e| core::mem::discriminant(&e.kind))
            .collect();
        assert_eq!(sink_kinds, alloc::vec![core::mem::discriminant(&err.kind)]);
    }

    #[test]
    fn async_canon_fires_feature_gate_async() {
        // Handcrafted component containing a single-entry
        // ComponentCanonicalSection whose sole entry is
        // `backpressure.inc` (canon tag 0x24, no operands). That
        // built-in requires `cm-async`, which our v0.1 feature set
        // deliberately disables — the validator must reject with a
        // WasmFeature(CM_ASYNC) error, which we map to
        // FeatureGate::Async.
        //
        // Layout:
        //   [preamble 8B][section id 8][section size LEB 2][count LEB 1][tag 0x24]
        //
        // (The task brief mentions tag 0x08; the actual wire byte for
        // `BackpressureInc` in wasmparser 0.254 is 0x24 — see
        // `readers/component/canonicals.rs`. Either byte forces a
        // Preview-3 gate; 0x24 is used here because it's the one
        // wasmparser actually decodes.)
        let mut bytes = alloc::vec::Vec::new();
        bytes.extend_from_slice(&EMPTY_COMPONENT);
        bytes.push(0x08); // ComponentCanonicalSection id
        bytes.push(0x02); // section size (2 bytes: count + tag)
        bytes.push(0x01); // count = 1
        bytes.push(0x24); // BackpressureInc

        let mut sink = AccumulateSink::new();
        let err = validate(&bytes, &mut sink).expect_err("async canon must be rejected");
        match err.kind {
            ValidationErrorKind::UnsupportedFeature(FeatureGate::Async) => {}
            other => panic!("expected UnsupportedFeature(Async), got {other:?}"),
        }
        assert_eq!(sink.diagnostics.error_count(), 1);
    }

    #[test]
    fn bail_sink_returns_error_on_first_wasmparser_failure() {
        // Same truncated input, but with BailSink: we still get an Err
        // back. BailSink discards; the presence of an Err is the
        // caller's signal.
        let bytes = &[0x00, 0x61];
        let mut sink = BailSink;
        let _ = validate(bytes, &mut sink).expect_err("truncated must fail with BailSink");
    }

    // --- Regression tests for review-validator #2 / #3 / #4 / #5. ---

    #[test]
    fn nested_subcomponent_canons_do_not_aggregate_into_root_counts() {
        // Root has 1 canon (`compute`) and 1 nested subcomponent
        // (which itself has 3 canons). If the aggregation bug were
        // still present, root `canons` would be 4. It must be 1, and
        // root `components` must be 1.
        let mut sink = BailSink;
        let report =
            validate(NESTED_WITH_CANON, &mut sink).expect("nested-with-canon fixture validates");
        assert_eq!(
            report.sections.canons, 1,
            "root canon count must not aggregate nested subcomponent canons"
        );
        assert_eq!(
            report.sections.components, 1,
            "root sees exactly 1 nested subcomponent"
        );
        // Sanity: at least one root module was declared.
        assert!(
            report.sections.modules >= 1,
            "root has at least one core module"
        );
    }

    #[test]
    fn error_inside_canon_section_carries_section_id_8() {
        // The async-canon test-case's error is emitted while decoding
        // a ComponentCanonicalSection entry. Its Location must carry
        // section id 8, not None.
        let mut bytes = alloc::vec::Vec::new();
        bytes.extend_from_slice(&EMPTY_COMPONENT);
        bytes.push(0x08); // ComponentCanonicalSection id
        bytes.push(0x02);
        bytes.push(0x01);
        bytes.push(0x24); // BackpressureInc

        let mut sink = BailSink;
        let err = validate(&bytes, &mut sink).expect_err("must be rejected");
        let section = err.loc.section.expect("section context must be populated");
        assert_eq!(
            section.id, 8,
            "error inside a canon section must report section id 8"
        );
        // The path should be empty — the error is in the root, not a
        // nested subcomponent.
        assert!(
            err.loc.component_path.0.is_empty(),
            "root-level canon error has empty ComponentPath"
        );
        // And the span should be at least 1 byte wide, not a zero-
        // length point (regression for review-validator #4).
        assert!(
            !err.loc.span.is_empty(),
            "error span must not be zero-length"
        );
    }

    #[test]
    fn out_of_bounds_typeidx_categorized_as_index_out_of_bounds() {
        // Handcrafted component containing a canonical section with a
        // single `canon lift` entry that references type index 0 in a
        // component that declares no types. wasmparser rejects with an
        // "out of bounds" (or "unknown type") message. `classify` must
        // map that to `ValidationErrorKind::IndexOutOfBounds` rather
        // than the catch-all `Other`.
        //
        // Layout of a canon.lift entry (per wasmparser 0.254
        // `readers/component/canonicals.rs`):
        //   0x00 (outer canonfunc tag) | 0x00 (inner lift tag)
        //     | core_func_idx LEB | opts vec (LEB count) | typeidx LEB
        //
        // We emit all zeros: 5 bytes for the entry. Both the func and
        // type index-spaces are empty in an otherwise-empty component;
        // whichever wasmparser checks first is reported.
        let mut bytes = alloc::vec::Vec::new();
        bytes.extend_from_slice(&EMPTY_COMPONENT);
        bytes.push(0x08); // ComponentCanonicalSection id
        bytes.push(0x06); // section size: 1 count byte + 5 entry bytes
        bytes.push(0x01); // count = 1
        bytes.push(0x00); // outer canonfunc tag
        bytes.push(0x00); // inner lift tag
        bytes.push(0x00); // core_func_idx = 0
        bytes.push(0x00); // opts count = 0
        bytes.push(0x00); // typeidx = 0

        let mut sink = BailSink;
        let err = validate(&bytes, &mut sink)
            .expect_err("canon.lift with out-of-range indices must be rejected");
        match err.kind {
            ValidationErrorKind::IndexOutOfBounds { .. } => {}
            ValidationErrorKind::Other(ref msg) => {
                panic!(
                    "expected IndexOutOfBounds, got Other({msg:?}) — classify() failed to match \
                     wasmparser's message text"
                );
            }
            other => panic!("expected IndexOutOfBounds, got {other:?}"),
        }
        // Section id 8 should still be attached (this error is inside
        // the canon section, same as the async-canon test).
        let section = err.loc.section.expect("section context populated");
        assert_eq!(section.id, 8);
    }

    // --- M12: wasmtime-strictness restrictions mirrored into
    // RestrictionsChecker. Each fixture below was produced from a
    // matching `.wat` in the M12 scratchpad via `wasm-tools parse` and
    // pasted in raw so the crate stays free of a wasm-tools build dep.
    // The `.wat` sources are:
    //
    //   root_component_import.wat   (import "x" (component))
    //   root_component_export.wat   (component (export "a"))
    //   reexport_import.wat         (import "f" (func)) + (export "f" (func 0))
    //   nested_component_import_ok.wat  (component (import "x" (component)))
    //
    // The first three mirror the exact shapes wasmtime asserts as
    // invalid in `misc_testsuite/component-model/{restrictions,simple,
    // import}.wast`; the fourth is a control confirming the
    // restriction is scoped to root (nested subcomponents may still
    // import a `component`, matching the CM spec).

    /// (component (import "x" (component))) — 21 bytes.
    const ROOT_COMPONENT_IMPORT: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00, 0x07, 0x03, 0x01, 0x41, 0x00, 0x0a, 0x06,
        0x01, 0x00, 0x01, 0x78, 0x04, 0x00,
    ];

    /// (component (component (export "a"))) — 27 bytes.
    const ROOT_COMPONENT_EXPORT: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00, 0x04, 0x08, 0x00, 0x61, 0x73, 0x6d, 0x0d,
        0x00, 0x01, 0x00, 0x0b, 0x07, 0x01, 0x00, 0x01, 0x61, 0x04, 0x00, 0x00,
    ];

    /// (component (import "f" (func)) (export "f" (func 0))) — 56 bytes.
    const REEXPORT_IMPORT: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00, 0x07, 0x05, 0x01, 0x40, 0x00, 0x01, 0x00,
        0x0a, 0x06, 0x01, 0x00, 0x01, 0x66, 0x01, 0x00, 0x0b, 0x07, 0x01, 0x00, 0x01, 0x66, 0x01,
        0x00, 0x00, 0x00, 0x16, 0x0e, 0x63, 0x6f, 0x6d, 0x70, 0x6f, 0x6e, 0x65, 0x6e, 0x74, 0x2d,
        0x6e, 0x61, 0x6d, 0x65, 0x01, 0x05, 0x01, 0x01, 0x00, 0x01, 0x66,
    ];

    /// (component (component (import "x" (component)))) — 31 bytes.
    /// Control fixture: the outer component wraps a nested one that
    /// imports a component. Only the root is restricted, so this must
    /// validate.
    const NESTED_COMPONENT_IMPORT_OK: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00, 0x04, 0x15, 0x00, 0x61, 0x73, 0x6d, 0x0d,
        0x00, 0x01, 0x00, 0x07, 0x03, 0x01, 0x41, 0x00, 0x0a, 0x06, 0x01, 0x00, 0x01, 0x78, 0x04,
        0x00,
    ];

    #[test]
    fn root_level_component_import_is_rejected() {
        let mut sink = BailSink;
        let err = validate(ROOT_COMPONENT_IMPORT, &mut sink)
            .expect_err("root import of a `component` extern must be rejected");
        match err.kind {
            ValidationErrorKind::RootLevelComponentImport { ref name } => {
                assert_eq!(name, "x", "restriction must carry the import name");
            }
            other => panic!("expected RootLevelComponentImport, got {other:?}"),
        }
        // Attributed to the import section (id 10).
        let section = err.loc.section.expect("section context populated");
        assert_eq!(section.id, 10);
        // Root component: empty path.
        assert!(
            err.loc.component_path.0.is_empty(),
            "restriction reports at root, not a nested subcomponent"
        );
    }

    #[test]
    fn root_level_component_export_is_rejected() {
        let mut sink = BailSink;
        let err = validate(ROOT_COMPONENT_EXPORT, &mut sink)
            .expect_err("root export of a nested `component` must be rejected");
        match err.kind {
            ValidationErrorKind::RootLevelComponentExport { ref name } => {
                assert_eq!(name, "a", "restriction must carry the export name");
            }
            other => panic!("expected RootLevelComponentExport, got {other:?}"),
        }
        let section = err.loc.section.expect("section context populated");
        assert_eq!(section.id, 11);
    }

    #[test]
    fn reexport_of_imported_func_is_rejected() {
        let mut sink = BailSink;
        let err = validate(REEXPORT_IMPORT, &mut sink)
            .expect_err("export re-projecting an imported func must be rejected");
        match err.kind {
            ValidationErrorKind::ReexportOfImportedFunc { ref name } => {
                assert_eq!(name, "f", "restriction must carry the export name");
            }
            other => panic!("expected ReexportOfImportedFunc, got {other:?}"),
        }
        let section = err.loc.section.expect("section context populated");
        assert_eq!(section.id, 11);
    }

    #[test]
    fn nested_component_import_of_component_is_accepted() {
        // Same shape as the rejected root fixture, but wrapped in an
        // outer component. RestrictionsChecker must only fire at
        // depth == 0, so this validates cleanly.
        let mut sink = BailSink;
        validate(NESTED_COMPONENT_IMPORT_OK, &mut sink)
            .expect("nested component-import must NOT trip the root restriction");
    }

    #[test]
    fn accumulate_sink_receives_restriction_error() {
        // AccumulateSink is the shape `wasmcm validate` (as opposed to
        // `wasmcm inspect`) uses. A restriction violation must reach it
        // exactly once, with the categorised kind — not squashed to
        // `Other`.
        let mut sink = AccumulateSink::new();
        let _ = validate(ROOT_COMPONENT_IMPORT, &mut sink)
            .expect_err("restriction violation must surface as Err");
        assert_eq!(sink.diagnostics.error_count(), 1);
        let errs = sink.diagnostics.into_errors();
        matches!(
            errs[0].kind,
            ValidationErrorKind::RootLevelComponentImport { .. }
        );
    }
}
