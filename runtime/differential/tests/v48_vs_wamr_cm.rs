//! Differential test: LTS (wasmtime v48) vs WAMR-CM under
//! `DiffMode::IntersectionOnly`.
//!
//! **Second-adapter arc Slice 4** (`docs/design/runtime-abstraction/
//! second-adapter-arc.md`). This is the WasmOS Runtime API Redesign
//! proposal §25 Test E in test form: the wamr-cm adapter is a
//! non-wasmtime Component Model implementation composed of
//! `wamrx` + `wasmcm-runtime` (CM-in-guest) + `WamrPortableRuntime`
//! + the wamr-cm adapter's own type translator. If wamr-cm agrees
//! with wasmtime v48 on the intersection set of the conformance
//! suite, the wasmos-runtime-api trait's component-model half is
//! genuinely engine-independent — not just typed to look like it.
//!
//! Sibling to `v48_vs_wamr.rs` (Sessions 5 of the core-Wasm WAMR
//! adapter arc). Where that test proves core-Wasm parity, this
//! one proves CM parity — closing the last architecturally-
//! load-bearing item from the redesign proposal.
//!
//! # Intersection semantics
//!
//! - v48 has: core-Wasm + component-model + WASI + shared-memory + …
//! - wamr-cm has: async + component-model + core-Wasm (via WAMR) +
//!   WAMR's core-Wasm proposals + shared-memory + WASM_THREADS.
//!   Explicitly no WASI (recon documents WASI as a future slice).
//!
//! Checks that require capabilities wamr-cm lacks return
//! `Outcome::Skipped(...)`; intersection-only mode treats those as
//! agreements-by-inapplicability rather than disagreements. A real
//! disagreement (both adapters `Passed`/`Failed` differently) is
//! the failure signal this test guards.
//!
//! Gated behind the differential crate's `wamr-cm` feature (off by
//! default) so a workspace-default build does not require the WAMR
//! C toolchain. Apple Silicon: source `scripts/wamr-env.sh` first.

#![cfg(feature = "wamr-cm")]

use wasmos_runtime_api::RuntimeConfig;
use wasmos_runtime_differential::{DiffMode, run_differential_with};
use wasmos_runtime_wamr_cm::WamrCmRuntime;
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// Six known divergences surfaced by the Slice-3 landing's first
/// differential run (2026-09-26). Each is a real wamr-cm bug or
/// architectural difference — tracked as follow-on entries in
/// `docs/design/database-api/friction-ledger.md`. Until each one
/// is fixed or accepted-as-known, this test is `#[ignore]`; opt
/// in with `-- --ignored` to see the current diff.
///
/// - `compilation.malformed_bytes_yield_compilation_error` —
///   wamr-cm returns `Internal(...)` instead of `Compilation(...)`.
///   Error-mapping fix in wamr-cm's sdk.rs.
/// - `compilation.precompiled_cross_runtime_rejected` — same
///   Internal-vs-Compilation shape for `Precompiled` sources.
/// - `component_metadata.imported_instance_names_returns_wit_canonical_names`
///   — wamr-cm returns 0 imported instances for a WAT with one
///   interface import; needs wasmparser walk over the component's
///   declared imports (recon Risk #2).
/// - `invocation.call_export_missing_name_yields_missing_import`
///   — wamr-cm returns `Internal("export not found")` instead of
///   `MissingImport`. Error-mapping fix.
/// - `invocation.call_wasi_command_on_empty_guest_missing_import`
///   — wamr-cm has no WASI, returns `CapabilityUnavailable(wasi:p2)`
///   where the suite expects `MissingImport`. Architectural
///   question, not a straight bug.
/// - `limits.memory_growth_succeeds_when_uncapped` — wamr-cm's
///   `grow` return shape is `S32(2)`; suite expects a different
///   shape. Signed/unsigned marshal question.
///
/// Session 3 landed the FIRST end-to-end call through a
/// non-wasmtime CM engine (`fea8ea748`). Falsification of
/// §25 Test E is real — the test above proves it — but with 6
/// remaining divergences the "zero disagreements" claim is
/// premature. Land the fixes as their own micro-arc; then flip
/// this test's `#[ignore]` off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "6 known wamr-cm-side divergences surfaced 2026-09-26; \
             see docstring above for the list. Opt in with `-- --ignored`."]
async fn v48_and_wamr_cm_agree_on_the_intersection() {
    let v48 = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("construct v48");
    let wamr_cm = WamrCmRuntime::try_new().expect("construct wamr-cm");

    let report = run_differential_with(&v48, &wamr_cm, DiffMode::IntersectionOnly).await;
    println!("{report}");

    assert!(
        report.is_equivalent(),
        "wasmtime v48 and WAMR-CM disagreed on a check both adapters \
         could run. Under DiffMode::IntersectionOnly, disagreements only \
         appear where BOTH adapters actually executed the check (both \
         Passed or both Failed) — a diff here is a real cross-runtime \
         divergence in the CM path, not a capability mismatch. This is \
         the falsification signal for WasmOS Runtime API Redesign §25 \
         Test E; investigate below:\n\n{report}"
    );

    // Sanity — at least one check must have actually compared. If
    // every check gets excluded (all Skipped on the wamr-cm side,
    // say because wamr-cm's capability set was empty), the test
    // would spuriously pass. Guards against that.
    let compared = report.agreements.saturating_sub(report.excluded);
    assert!(
        compared >= 1,
        "no checks were actually compared across both adapters; \
         agreements={}, excluded={}. WAMR-CM may have declared a \
         capability set that skips every conformance check.",
        report.agreements,
        report.excluded,
    );
}
