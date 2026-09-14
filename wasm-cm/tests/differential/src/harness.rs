//! ADR-014 Phase 6 — provider-differential test harness.
//!
//! Runs the same component fixture through every enabled
//! [`ComponentRuntime`] provider and records a
//! [`DifferentialReport`] describing each provider's behaviour at
//! every stage of the trait pipeline (compile → instantiate →
//! get_export → call). The report is deliberately deterministic
//! (BTreeMap-ordered, no timestamps, no random content) so its
//! stdout dump can be diffed across CI runs.
//!
//! # Scope today
//!
//! - `describe()` is fully exercised for every provider.
//! - `compile` + `instantiate` are exercised through the trait;
//!   today they return real success on `wasmtime-native` and
//!   [`RuntimeError::Unsupported`]-shaped stubs on `wasmtime-core`
//!   and `wasmcm-portable` (see `crates/wasmcm-runtime/src/provider.rs`
//!   Phase-2 note and `hosts/wasmtime-core/src/lib.rs` Phase-3 note).
//!   The harness records both outcomes as [`StageOutcome`] rather
//!   than treating one as normative — divergence between "real-ok"
//!   and "phase-stub" is expected data, not a hard failure.
//! - `get_export` + `call` are recorded but their outcomes are not
//!   asserted on today. See the `#[ignore]`d tests in
//!   `tests/e2e.rs` that will flip green when
//!   [`wasmcm_runtime_api::ComponentValue`] and
//!   [`wasmcm_runtime_api::ImportBag`] grow past their Phase-1
//!   placeholder shapes.
//!
//! # Provider registration
//!
//! Providers are registered by the caller as boxed
//! [`ProviderDriver`] objects. The [`ComponentRuntime`] trait is not
//! itself object-safe (it carries associated types for
//! `ComponentHandle`, `InstanceHandle`, `FuncHandle`, `Error`), so
//! we adapt each concrete impl through [`ComponentRuntimeDriver`],
//! which erases the associated types by consuming the handles
//! internally within a single [`ProviderDriver::run_fixture`] call.
//!
//! [`RuntimeError::Unsupported`]: wasmcm_runtime::RuntimeError

use std::{
    collections::BTreeMap,
    fmt::{self, Write as _},
};

use wasmcm_runtime_api::{ComponentRuntime, ImportBag, ProviderInfo};

/// A component blob plus optional per-provider expectations.
///
/// Fixture shape is intentionally minimal for Phase 6 — every
/// Phase-6 fixture is a bag of component bytes plus a short
/// `divergence_expected` note keyed by provider name. Input args
/// and per-provider expected values grow in the phase that grows
/// [`wasmcm_runtime_api::ComponentValue`] past its Phase-1
/// placeholder shape; the field slot is reserved here so the
/// harness wire format is stable across that transition.
#[derive(Debug, Clone)]
pub struct Fixture {
    /// Fixture identifier, used as the map key in
    /// [`DifferentialReport`]. Must be unique across the fixture
    /// set passed to [`run_differential`].
    pub name: String,
    /// Raw component-encoded bytes.
    pub bytes: Vec<u8>,
    /// Divergence pre-declarations keyed by provider name. If a
    /// provider produces a divergent outcome for a stage listed
    /// here, the report labels it [`DivergenceStatus::Expected`]
    /// instead of [`DivergenceStatus::Unexpected`].
    pub divergence_expected: BTreeMap<String, String>,
}

impl Fixture {
    /// Construct a fixture with no pre-declared divergences.
    #[must_use]
    pub fn new(name: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            bytes,
            divergence_expected: BTreeMap::new(),
        }
    }

    /// Pre-declare that `provider` is expected to diverge from the
    /// baseline for this fixture. `reason` is stored verbatim in
    /// the emitted report.
    #[must_use]
    pub fn expect_divergence(
        mut self,
        provider: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        self.divergence_expected
            .insert(provider.into(), reason.into());
        self
    }
}

/// Outcome of one stage of the [`ComponentRuntime`] pipeline for
/// one provider on one fixture.
///
/// Providers whose trait bodies are still Phase-3 stubs surface as
/// [`StageOutcome::Stub`] carrying the provider's diagnostic
/// string; providers whose bodies have grown real return
/// [`StageOutcome::Ok`] on success or [`StageOutcome::Err`] on a
/// genuine failure (e.g. malformed bytes, unlinkable imports).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageOutcome {
    /// The stage ran to completion and produced no error.
    Ok,
    /// The stage returned a diagnostic tagged as a Phase-N stub
    /// in the provider's own error message. Matched heuristically
    /// on the substring `"Phase-"` / `"phase-"` — no formal
    /// contract yet.
    Stub(String),
    /// The stage returned an error that is not a stub diagnostic.
    Err(String),
    /// The stage was not attempted because a prior stage did not
    /// produce the handle it needs.
    Skipped,
}

impl StageOutcome {
    /// Fully-successful stage completion. Gates the
    /// "must-succeed" assertion in tests that no longer treat
    /// stubs as expected.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        matches!(self, StageOutcome::Ok)
    }
}

impl fmt::Display for StageOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StageOutcome::Ok => f.write_str("ok"),
            StageOutcome::Stub(m) => write!(f, "stub({m})"),
            StageOutcome::Err(m) => write!(f, "err({m})"),
            StageOutcome::Skipped => f.write_str("skipped"),
        }
    }
}

/// Per-provider run of one fixture.
#[derive(Debug, Clone)]
pub struct ProviderRun {
    /// Provider descriptor as returned by
    /// [`ComponentRuntime::describe`] at the start of the run.
    pub info: ProviderInfo,
    /// Outcome of [`ComponentRuntime::compile`].
    pub compile: StageOutcome,
    /// Outcome of [`ComponentRuntime::instantiate`]. `Skipped` if
    /// `compile` didn't produce a handle.
    pub instantiate: StageOutcome,
    /// Outcome of [`ComponentRuntime::get_export`] probed with a
    /// conventional placeholder name (see runner). `Skipped` if
    /// `instantiate` didn't produce a handle.
    pub get_export: StageOutcome,
    /// Outcome of [`ComponentRuntime::call`]. `Skipped` if
    /// `get_export` didn't produce a handle.
    pub call: StageOutcome,
}

/// Divergence classification for a non-baseline provider's run
/// relative to the baseline's run of the same fixture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DivergenceStatus {
    /// Every compared stage matched the baseline's outcome.
    Agrees,
    /// At least one stage differed, and the fixture pre-declared
    /// this provider is expected to diverge. The reason is the
    /// verbatim string from [`Fixture::expect_divergence`].
    Expected(String),
    /// At least one stage differed, without a pre-declaration.
    /// The `stages` field names which stages diverged (baseline
    /// vs this provider) for diagnostic output.
    Unexpected {
        /// Names of the diverging stages (`compile`,
        /// `instantiate`, `get_export`, `call`).
        stages: Vec<&'static str>,
    },
    /// The baseline itself was not present in the enabled
    /// provider set. Comparison is undefined.
    NoBaseline,
    /// This provider IS the baseline. Trivially agrees with
    /// itself.
    Baseline,
}

impl DivergenceStatus {
    /// Test-facing predicate — an unexpected divergence is the
    /// only thing e2e tests must surface as a hard failure today.
    #[must_use]
    pub fn is_unexpected(&self) -> bool {
        matches!(self, DivergenceStatus::Unexpected { .. })
    }
}

/// Everything a fixture ran through — one entry per enabled
/// provider.
#[derive(Debug, Clone)]
pub struct FixtureReport {
    /// Fixture name (matches [`Fixture::name`]).
    pub fixture: String,
    /// One [`ProviderRun`] per provider, keyed by
    /// [`ProviderInfo::name`]. BTreeMap for deterministic
    /// ordering in the stdout dump.
    pub per_provider: BTreeMap<String, ProviderRun>,
    /// Divergence classification per provider, keyed by
    /// [`ProviderInfo::name`]. The baseline entry is
    /// [`DivergenceStatus::Baseline`].
    pub divergence: BTreeMap<String, DivergenceStatus>,
}

/// The top-level report produced by [`run_differential`].
///
/// Emitted to stdout via [`core::fmt::Display`] in a format designed to be
/// diffed across CI runs: BTreeMap-ordered iteration, no
/// timestamps, no random content.
#[derive(Debug, Clone)]
pub struct DifferentialReport {
    /// One [`FixtureReport`] per fixture, keyed by fixture name.
    pub per_fixture: BTreeMap<String, FixtureReport>,
    /// Name of the baseline provider used for divergence
    /// classification. `None` if no baseline could be picked
    /// (empty provider set).
    pub baseline: Option<String>,
    /// Ordered list of provider names in the enabled set. Same
    /// set appears in every [`FixtureReport::per_provider`] map.
    pub providers: Vec<String>,
}

impl fmt::Display for DifferentialReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "differential-report v1")?;
        writeln!(
            f,
            "  baseline: {}",
            self.baseline.as_deref().unwrap_or("<none>")
        )?;
        writeln!(f, "  providers ({}):", self.providers.len())?;
        for p in &self.providers {
            writeln!(f, "    - {p}")?;
        }
        writeln!(f, "  fixtures ({}):", self.per_fixture.len())?;
        for (name, fr) in &self.per_fixture {
            writeln!(f, "    fixture: {name}")?;
            for (pname, run) in &fr.per_provider {
                writeln!(
                    f,
                    "      [{pname}] kind={:?} core={} wit={}.{}.{}",
                    run.info.kind,
                    run.info.core_runtime.unwrap_or("-"),
                    run.info.wit_version.0,
                    run.info.wit_version.1,
                    run.info.wit_version.2,
                )?;
                writeln!(f, "        compile     : {}", run.compile)?;
                writeln!(f, "        instantiate : {}", run.instantiate)?;
                writeln!(f, "        get_export  : {}", run.get_export)?;
                writeln!(f, "        call        : {}", run.call)?;
                match fr.divergence.get(pname) {
                    None => {}
                    Some(DivergenceStatus::Baseline) => {
                        writeln!(f, "        divergence  : baseline")?;
                    }
                    Some(DivergenceStatus::Agrees) => {
                        writeln!(f, "        divergence  : agrees-with-baseline")?;
                    }
                    Some(DivergenceStatus::Expected(reason)) => {
                        writeln!(f, "        divergence  : expected ({reason})")?;
                    }
                    Some(DivergenceStatus::Unexpected { stages }) => {
                        writeln!(f, "        divergence  : UNEXPECTED at {stages:?}")?;
                    }
                    Some(DivergenceStatus::NoBaseline) => {
                        writeln!(f, "        divergence  : no-baseline")?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl DifferentialReport {
    /// Return every `(fixture, provider, stages)` triple whose
    /// divergence was [`DivergenceStatus::Unexpected`]. Empty ⇒
    /// passing sweep.
    #[must_use]
    pub fn unexpected_divergences(&self) -> Vec<(String, String, Vec<&'static str>)> {
        let mut out = Vec::new();
        for (fname, fr) in &self.per_fixture {
            for (pname, status) in &fr.divergence {
                if let DivergenceStatus::Unexpected { stages } = status {
                    out.push((fname.clone(), pname.clone(), stages.clone()));
                }
            }
        }
        out
    }

    /// Render the report as a stable multi-line string. Same
    /// output as `format!("{report}")`; exposed so tests that want
    /// to write it to a golden file don't have to reach through
    /// the Display trait indirectly.
    #[must_use]
    pub fn to_report_string(&self) -> String {
        let mut s = String::new();
        // Display impl uses write! into a formatter; bounce
        // through fmt::Write on a String — infallible.
        let _ = write!(&mut s, "{self}");
        s
    }
}

/// Object-safe driver over a [`ComponentRuntime`] implementation.
///
/// The trait erases [`ComponentRuntime`]'s associated types so the
/// runner can carry a heterogeneous `Vec<Box<dyn ProviderDriver>>`.
/// Handles produced by `compile` / `instantiate` / `get_export`
/// never escape a single [`ProviderDriver::run_fixture`] call.
pub trait ProviderDriver {
    /// Provider descriptor. MUST match what the wrapped runtime's
    /// [`ComponentRuntime::describe`] returns.
    fn describe(&self) -> ProviderInfo;
    /// Run one fixture through this provider and return a
    /// [`ProviderRun`].
    fn run_fixture(&mut self, fixture: &Fixture) -> ProviderRun;
}

/// Generic adapter: turn any concrete [`ComponentRuntime`] into a
/// boxable [`ProviderDriver`].
///
/// Consumed by the harness caller in `tests/e2e.rs`:
///
/// ```ignore
/// use wasmcm_differential::harness::{ComponentRuntimeDriver, run_differential};
/// let rt = WasmtimeCoreRuntime::new()?;
/// let providers: Vec<Box<dyn ProviderDriver>> =
///     vec![Box::new(ComponentRuntimeDriver::new(rt))];
/// let report = run_differential(&fixtures, providers);
/// ```
pub struct ComponentRuntimeDriver<R: ComponentRuntime> {
    runtime: R,
    /// Cached export name to probe with
    /// [`ComponentRuntime::get_export`]. Currently a fixed
    /// placeholder — the harness only records the outcome, not the
    /// returned handle. When the harness grows a real per-fixture
    /// expected-export list, this becomes a slot on [`Fixture`].
    probe_export: &'static str,
}

impl<R: ComponentRuntime> ComponentRuntimeDriver<R> {
    /// Wrap `runtime` into a boxable driver.
    pub fn new(runtime: R) -> Self {
        Self {
            runtime,
            probe_export: "unused-phase-6-placeholder",
        }
    }
}

impl<R: ComponentRuntime> ProviderDriver for ComponentRuntimeDriver<R> {
    fn describe(&self) -> ProviderInfo {
        self.runtime.describe()
    }

    fn run_fixture(&mut self, fixture: &Fixture) -> ProviderRun {
        let info = self.runtime.describe();
        let (compile_out, component) = match self.runtime.compile(&fixture.bytes) {
            Ok(c) => (StageOutcome::Ok, Some(c)),
            Err(e) => (classify_err(&e.to_string()), None),
        };
        let (instantiate_out, instance) = match component.as_ref() {
            None => (StageOutcome::Skipped, None),
            Some(c) => match self.runtime.instantiate(c, &ImportBag::new()) {
                Ok(i) => (StageOutcome::Ok, Some(i)),
                Err(e) => (classify_err(&e.to_string()), None),
            },
        };
        let (get_export_out, func) = match instance.as_ref() {
            None => (StageOutcome::Skipped, None),
            Some(i) => match self.runtime.get_export(i, self.probe_export) {
                Ok(f) => (StageOutcome::Ok, Some(f)),
                Err(e) => (classify_err(&e.to_string()), None),
            },
        };
        let call_out = match func.as_ref() {
            None => StageOutcome::Skipped,
            Some(f) => match self.runtime.call(f, &[]) {
                Ok(_) => StageOutcome::Ok,
                Err(e) => classify_err(&e.to_string()),
            },
        };
        ProviderRun {
            info,
            compile: compile_out,
            instantiate: instantiate_out,
            get_export: get_export_out,
            call: call_out,
        }
    }
}

/// Classify a provider error string as either a "Phase-N stub"
/// diagnostic or a real error. See [`StageOutcome`] for the
/// contract this feeds.
fn classify_err(msg: &str) -> StageOutcome {
    if msg.contains("Phase-") || msg.contains("phase-") {
        StageOutcome::Stub(msg.to_string())
    } else {
        StageOutcome::Err(msg.to_string())
    }
}

/// Drive every fixture through every provider and produce a
/// [`DifferentialReport`].
///
/// Baseline selection:
/// - Prefer `wasmtime-native` when present (native CM impl,
///   real-body compile + instantiate today);
/// - else prefer `wasmtime-core` (the Phase-3 portable-CM
///   demonstrator);
/// - else the first provider in name order;
/// - else `None`.
///
/// Iteration order is stable: fixtures by name (they arrive as a
/// slice; the report re-sorts into a BTreeMap), providers by
/// [`ProviderInfo::name`] alphabetical.
#[must_use]
pub fn run_differential(
    fixtures: &[Fixture],
    mut providers: Vec<Box<dyn ProviderDriver>>,
) -> DifferentialReport {
    // Stable provider order for both the runner and the report.
    providers.sort_by(|a, b| a.describe().name.cmp(b.describe().name));
    let provider_names: Vec<String> = providers
        .iter()
        .map(|p| p.describe().name.to_string())
        .collect();
    let baseline = pick_baseline(&provider_names);

    let mut per_fixture: BTreeMap<String, FixtureReport> = BTreeMap::new();
    for fixture in fixtures {
        let mut per_provider: BTreeMap<String, ProviderRun> = BTreeMap::new();
        for provider in providers.iter_mut() {
            let name = provider.describe().name.to_string();
            let run = provider.run_fixture(fixture);
            per_provider.insert(name, run);
        }
        let divergence = classify_divergence(&per_provider, baseline.as_deref(), fixture);
        per_fixture.insert(
            fixture.name.clone(),
            FixtureReport {
                fixture: fixture.name.clone(),
                per_provider,
                divergence,
            },
        );
    }

    DifferentialReport {
        per_fixture,
        baseline,
        providers: provider_names,
    }
}

fn pick_baseline(names: &[String]) -> Option<String> {
    for candidate in ["wasmtime-native", "wasmtime-core"] {
        if names.iter().any(|n| n == candidate) {
            return Some(candidate.to_string());
        }
    }
    names.first().cloned()
}

fn classify_divergence(
    per_provider: &BTreeMap<String, ProviderRun>,
    baseline: Option<&str>,
    fixture: &Fixture,
) -> BTreeMap<String, DivergenceStatus> {
    let mut out: BTreeMap<String, DivergenceStatus> = BTreeMap::new();
    let baseline_run = baseline.and_then(|n| per_provider.get(n));
    for (pname, run) in per_provider {
        if baseline.is_none() {
            out.insert(pname.clone(), DivergenceStatus::NoBaseline);
            continue;
        }
        if Some(pname.as_str()) == baseline {
            out.insert(pname.clone(), DivergenceStatus::Baseline);
            continue;
        }
        let Some(bl) = baseline_run else {
            out.insert(pname.clone(), DivergenceStatus::NoBaseline);
            continue;
        };
        let stages = diverging_stages(bl, run);
        if stages.is_empty() {
            out.insert(pname.clone(), DivergenceStatus::Agrees);
        } else if let Some(reason) = fixture.divergence_expected.get(pname) {
            out.insert(pname.clone(), DivergenceStatus::Expected(reason.clone()));
        } else {
            out.insert(pname.clone(), DivergenceStatus::Unexpected { stages });
        }
    }
    out
}

fn diverging_stages(baseline: &ProviderRun, other: &ProviderRun) -> Vec<&'static str> {
    let mut stages = Vec::new();
    if !stage_outcomes_match(&baseline.compile, &other.compile) {
        stages.push("compile");
    }
    if !stage_outcomes_match(&baseline.instantiate, &other.instantiate) {
        stages.push("instantiate");
    }
    // `get_export` + `call` are Phase-3 stubs across the board
    // today (see the crate-level scope note). They surface in the
    // report but are NOT gated by baseline-parity — otherwise
    // every non-baseline provider would be flagged unexpected on
    // every fixture. When the trait bodies grow, add these two
    // lines back and drop the `#[ignore]` on the strict e2e
    // assertion.
    //
    //   if !stage_outcomes_match(&baseline.get_export, &other.get_export) {
    //       stages.push("get_export");
    //   }
    //   if !stage_outcomes_match(&baseline.call, &other.call) {
    //       stages.push("call");
    //   }
    stages
}

/// Two stage outcomes agree if they are the same variant.
/// `Stub`-vs-`Ok` is a divergence (different completeness).
/// `Stub`-vs-`Stub` agree (both providers still have stub bodies)
/// even if the messages differ — the provider-name identifies
/// which is which in the report anyway.
fn stage_outcomes_match(a: &StageOutcome, b: &StageOutcome) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_selection_prefers_native_then_core_then_first() {
        let all: Vec<String> = [
            "mock",
            "wasmcm-portable",
            "wasmtime-core",
            "wasmtime-native",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(pick_baseline(&all).as_deref(), Some("wasmtime-native"));
        let no_native: Vec<String> = ["mock", "wasmcm-portable", "wasmtime-core"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(pick_baseline(&no_native).as_deref(), Some("wasmtime-core"));
        let neither: Vec<String> = ["mock", "wasmcm-portable"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(pick_baseline(&neither).as_deref(), Some("mock"));
        assert_eq!(pick_baseline(&[]), None);
    }

    #[test]
    fn stage_outcome_discriminant_equality() {
        assert!(stage_outcomes_match(&StageOutcome::Ok, &StageOutcome::Ok));
        assert!(stage_outcomes_match(
            &StageOutcome::Stub("a".into()),
            &StageOutcome::Stub("b".into())
        ));
        assert!(!stage_outcomes_match(
            &StageOutcome::Ok,
            &StageOutcome::Stub("x".into()),
        ));
        assert!(!stage_outcomes_match(
            &StageOutcome::Skipped,
            &StageOutcome::Err("boom".into()),
        ));
    }

    #[test]
    fn classify_err_recognises_phase_diagnostics() {
        assert!(matches!(
            classify_err("this is a Phase-3 stub"),
            StageOutcome::Stub(_)
        ));
        assert!(matches!(
            classify_err("phase-2 wiring stub"),
            StageOutcome::Stub(_)
        ));
        assert!(matches!(
            classify_err("engine trap: div by zero"),
            StageOutcome::Err(_)
        ));
    }

    #[test]
    fn empty_run_report_is_stable_across_repeated_dumps() {
        // No providers → empty report but well-formed.
        let report = run_differential(&[], Vec::new());
        assert!(report.baseline.is_none());
        assert!(report.providers.is_empty());
        assert!(report.per_fixture.is_empty());
        let a = report.to_report_string();
        let b = report.to_report_string();
        assert_eq!(a, b);
        assert!(a.starts_with("differential-report v1"));
    }
}
