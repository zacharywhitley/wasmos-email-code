//! ADR-014 Phase 6 — end-to-end provider-differential test.
//!
//! Drives every fixture under `tests/differential/fixtures/` (plus,
//! opportunistically, the workspace-built runtime-guest core wasm)
//! through every provider enabled at build time, and:
//!
//! 1. Asserts each provider's `describe()` returns a well-formed
//!    [`ProviderInfo`] with the expected name/kind.
//! 2. Asserts distinct providers produce distinguishable
//!    descriptors — no two enabled providers may claim the same
//!    `(name, kind)` pair.
//! 3. Emits the full [`DifferentialReport`] to stdout for human
//!    inspection.
//! 4. Fails only on [`DivergenceStatus::Unexpected`] entries, so
//!    Phase-3 stub responses on `wasmtime-core` (all stages
//!    Unsupported) vs real success on `wasmtime-native` (compile +
//!    instantiate real, get_export + call stub) do not count as a
//!    baseline-parity failure while the trait bodies are growing.
//!    See the crate-level scope note in `src/harness.rs`.
//!
//! Two `#[ignore]`d tests placeholder the strict assertions the
//! harness will run when the trait bodies grow past their Phase-1
//! placeholder shapes (`ComponentValue` / `ImportBag`):
//!
//! - `compile_and_instantiate_must_succeed_on_every_provider` —
//!   today Wasmtime-core + wasmcm-portable return `Unsupported`;
//!   flip to `#[test]` when both grow real bodies.
//! - `call_results_match_across_providers` — deferred until the
//!   value ABI stabilizes.
//!
//! [`ProviderInfo`]: wasmcm_runtime_api::ProviderInfo
//! [`DifferentialReport`]: wasmcm_differential::harness::DifferentialReport
//! [`DivergenceStatus::Unexpected`]: wasmcm_differential::harness::DivergenceStatus

use std::path::PathBuf;

use wasmcm_differential::harness::{run_differential, Fixture, ProviderDriver};
// `ComponentRuntimeDriver` is only reached from the feature-gated
// blocks in `enabled_providers`; unused when no provider feature is
// on. Silence the unused-import warning in that config.
#[cfg(any(feature = "wasmtime-core", feature = "wasmtime-native", feature = "mock"))]
use wasmcm_differential::harness::ComponentRuntimeDriver;
use wasmcm_runtime_api::ProviderKind;

fn workspace_root() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // tests/
    p.pop(); // <workspace>
    p
}

/// Pre-declare the divergences every fixture is currently expected
/// to see against a real-bodied baseline (today, `wasmtime-native`).
///
/// `wasmtime-core` and `wasmcm-portable` return
/// [`RuntimeError::Unsupported`] on both `compile` and `instantiate`
/// per their Phase-2 / Phase-3 stubs — recorded as divergence from
/// the baseline. That is expected data, not a hard failure. Remove
/// each expectation when the corresponding provider's trait body
/// grows real. Once every provider returns `Ok`, the strict e2e
/// assertion in `compile_and_instantiate_must_succeed_on_every_provider`
/// flips green and this pre-declaration table can be deleted.
///
/// [`RuntimeError::Unsupported`]: wasmcm_runtime::RuntimeError
fn with_phase_stub_divergences(fixture: Fixture) -> Fixture {
    fixture
        .expect_divergence(
            "wasmtime-core",
            "ADR-014 Phase-3 compile/instantiate stubs",
        )
        .expect_divergence(
            "wasmcm-portable",
            "ADR-014 Phase-2 compile/instantiate stubs",
        )
}

/// Load every `*.wasm` file under `tests/differential/fixtures/`
/// into a [`Fixture`]. Also opportunistically appends the
/// workspace-built runtime-guest wasm when it is present — that
/// mirrors what `hosts/wasmtime-core/tests/dispatch_export.rs`
/// does for its own headline demonstrator.
fn load_fixtures() -> Vec<Fixture> {
    let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let mut out = Vec::new();
    if fixtures_dir.exists() {
        let mut entries: Vec<_> = std::fs::read_dir(&fixtures_dir)
            .expect("read fixtures dir")
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(std::fs::DirEntry::path);
        for entry in entries {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("wasm") {
                continue;
            }
            let bytes = std::fs::read(&path).expect("read fixture");
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("<unknown>")
                .to_string();
            out.push(with_phase_stub_divergences(Fixture::new(name, bytes)));
        }
    }
    // Opportunistic — runtime-guest is a workspace-built artefact.
    // Not checked in (1.3 MB); skipped when absent so `cargo test`
    // stays green on a fresh checkout that hasn't run `cargo build
    // -p wasmcm-runtime-guest --target wasm32-unknown-unknown
    // --release` yet.
    let rtg = workspace_root()
        .join("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.component.wasm");
    if rtg.exists() {
        let bytes = std::fs::read(&rtg).expect("read runtime-guest component");
        // The runtime-guest fixture additionally will fail
        // `instantiate` on wasmtime-native today because its imports
        // are not satisfied by the empty Phase-1 `ImportBag`. Still
        // treat that as a Phase-6 expected divergence — the harness
        // is not the place to test import wiring.
        out.push(with_phase_stub_divergences(Fixture::new(
            "runtime_guest.component",
            bytes,
        )));
    }
    out
}

/// Assemble the enabled provider set. Each `cfg`-guarded block
/// pushes at most one boxed driver. Cheap to extend when new
/// providers land.
///
/// `unused_mut` fires when no provider feature is enabled — the
/// `Vec::new()` binding is returned untouched. That path still
/// compiles (and the sweep test skips itself with an actionable
/// diagnostic) so the crate builds cleanly on any target.
#[cfg_attr(
    not(any(feature = "wasmtime-core", feature = "wasmtime-native", feature = "mock")),
    allow(unused_mut)
)]
fn enabled_providers() -> Vec<Box<dyn ProviderDriver>> {
    let mut providers: Vec<Box<dyn ProviderDriver>> = Vec::new();

    #[cfg(feature = "wasmtime-core")]
    {
        let rt = wasmcm_host_wasmtime_core::WasmtimeCoreRuntime::new()
            .expect("wasmtime-core provider setup");
        providers.push(Box::new(ComponentRuntimeDriver::new(rt)));
    }

    #[cfg(feature = "wasmtime-native")]
    {
        let rt = wasmcm_host_wasmtime_native::WasmtimeNativeComponentRuntime::new()
            .expect("wasmtime-native provider setup");
        providers.push(Box::new(ComponentRuntimeDriver::new(rt)));
    }

    #[cfg(feature = "mock")]
    {
        let engine = wasmcm_adapter_mock::MockEngine::new();
        let rt = wasmcm_runtime::Runtime::new(engine);
        providers.push(Box::new(ComponentRuntimeDriver::new(rt)));
    }

    providers
}

/// The Phase-6 headline sweep — assertions per the task.
#[test]
fn differential_sweep_across_enabled_providers() {
    let fixtures = load_fixtures();
    let providers = enabled_providers();
    assert!(
        !providers.is_empty(),
        "no providers enabled — build with at least one of --features \
         wasmtime-core / wasmtime-native / mock so the harness has \
         something to compare",
    );
    assert!(
        !fixtures.is_empty(),
        "no fixtures found under tests/differential/fixtures/ — the \
         empty.component.wasm and scalar-add.component.wasm blobs are \
         checked in and should always be present",
    );

    // --- 1. describe() shape: name is non-empty, kind is one of
    //     the two ADR-014 arms, wit_version is not (0,0,0).
    for provider in providers.iter() {
        let info = provider.describe();
        assert!(!info.name.is_empty(), "provider name must be non-empty");
        match info.kind {
            ProviderKind::Native | ProviderKind::Portable => {}
        }
        // Portable providers name a Core runtime; native providers
        // do not. This is the ADR-014 §5 contract.
        match info.kind {
            ProviderKind::Native => assert!(
                info.core_runtime.is_none(),
                "native provider {} must not carry a core_runtime; got {:?}",
                info.name,
                info.core_runtime,
            ),
            ProviderKind::Portable => assert!(
                info.core_runtime.is_some(),
                "portable provider {} must name a core_runtime",
                info.name,
            ),
        }
        assert_ne!(
            info.wit_version,
            (0, 0, 0),
            "provider {} reported wit_version (0,0,0)",
            info.name,
        );
    }

    // --- 2. Distinct providers are distinguishable — no two
    //     providers may claim the same (name, kind) pair. This is
    //     the ADR-014 §Consequences promise that "wasmtime-native
    //     ≠ wasmtime-core", extended to every enabled provider
    //     pair.
    // `ProviderKind` deliberately does not derive `Hash` (see
    // `wasmcm-runtime-api::ProviderKind`); the enumerated set is
    // small enough that a Vec-based dedup is clearer than
    // introducing a bespoke `Hash` wrapper.
    let mut seen: Vec<(&'static str, ProviderKind)> = Vec::new();
    for provider in providers.iter() {
        let info = provider.describe();
        let entry = (info.name, info.kind);
        assert!(
            !seen.contains(&entry),
            "two providers reported the same (name={:?}, kind={:?}) — \
             ADR-014 §Consequences requires them to be distinguishable",
            info.name,
            info.kind,
        );
        seen.push(entry);
    }

    // --- 3. Run the sweep and emit the report to stdout for human
    //     inspection. Deterministic ordering per the harness
    //     Display impl.
    let report = run_differential(&fixtures, providers);
    println!("{report}");

    // --- 4. Fail only on UNEXPECTED divergences. Providers whose
    //     Phase-N stubs produce a divergence we've pre-declared on
    //     the fixture record as `Expected` and are fine today. See
    //     the crate-level scope note in `src/harness.rs`.
    let unexpected = report.unexpected_divergences();
    assert!(
        unexpected.is_empty(),
        "unexpected divergence(s) between providers:\n{}",
        unexpected
            .iter()
            .map(|(f, p, stages)| format!("  {f} :: {p} @ {stages:?}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// Placeholder for the strict "compile + instantiate MUST succeed
/// on every enabled provider" assertion. Ignored today because
/// `wasmtime-core` and `wasmcm-portable` return
/// `RuntimeError::Unsupported` on both stages (Phase-2 / Phase-3
/// stubs in their respective `ComponentRuntime` impls). Flip to
/// `#[test]` when both grow real bodies.
#[test]
#[ignore = "TODO: unblocked-by-Phase-3-body-growth on wasmtime-core + wasmcm-portable"]
fn compile_and_instantiate_must_succeed_on_every_provider() {
    let fixtures = load_fixtures();
    let providers = enabled_providers();
    let report = run_differential(&fixtures, providers);
    for (fname, fr) in &report.per_fixture {
        for (pname, run) in &fr.per_provider {
            assert!(
                run.compile.is_ok(),
                "{pname} failed to compile {fname}: {}",
                run.compile
            );
            assert!(
                run.instantiate.is_ok(),
                "{pname} failed to instantiate {fname}: {}",
                run.instantiate
            );
        }
    }
}

/// Placeholder for per-call value comparison across providers. Deferred
/// until [`wasmcm_runtime_api::ComponentValue`] and
/// [`wasmcm_runtime_api::ImportBag`] grow past Phase-1 placeholder
/// shapes; without a real value ABI there is nothing to compare.
#[test]
#[ignore = "TODO: unblocked-by-ComponentValue+ImportBag-growth (Phase-3 stub on call)"]
fn call_results_match_across_providers() {
    // Structure only — the harness re-runs each fixture through
    // every provider once the trait bodies land, then this test
    // asserts identical `Vec<ComponentValue>` returns per fixture.
    let fixtures = load_fixtures();
    let providers = enabled_providers();
    let report = run_differential(&fixtures, providers);
    let mut disagreements = Vec::new();
    for (fname, fr) in &report.per_fixture {
        for (pname, run) in &fr.per_provider {
            if !run.call.is_ok() {
                disagreements.push(format!("{fname} :: {pname} call: {}", run.call));
            }
        }
    }
    assert!(
        disagreements.is_empty(),
        "call comparison disagreements:\n{}",
        disagreements.join("\n")
    );
}
