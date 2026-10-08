//! The ADR-0029 §27 gate: every allowlisted crate must have zero
//! wasmtime types in its public API surface.
//!
//! The dep-graph check (Phase 5a) permits the LTS adapter to depend
//! on wasmtime — that's the whole point of the adapter. But if the
//! adapter's public API leaks a wasmtime type (e.g.
//! `pub fn engine() -> &wasmtime::Engine`), every downstream consumer
//! that uses that API inherits the wasmtime version pin, defeating
//! the abstraction.
//!
//! This test walks the LTS adapter's `src/` with the syn-based
//! [`api_scan`] and asserts zero violations. If an intentional
//! escape hatch is ever added, the assertion is where it gets
//! documented — an explicit exception with ADR justification.

use std::path::PathBuf;

use wasmos_runtime_dep_check::api_scan::{scan_pub_leaks, scan_pub_wasmtime_types};

fn adapter_src() -> PathBuf {
    // From runtime/dep-check/ to runtime/wasmtime/v48/src/
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../wasmtime/v48/src")
}

/// The edge adapter's src/ — same shape as v48's.
fn edge_adapter_src() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../wasmtime/edge/src")
}

/// Files inside the v48 adapter that are DOCUMENTED escape hatches:
/// intentional pub API exposing wasmtime types for a specific consumer-
/// migration purpose. Each entry MUST be justified in ADR-0029 or a
/// linked Phase design doc; a new entry is a design decision, not a
/// scan-silencing shortcut. Adding to this list without an ADR update
/// makes the scan meaningless.
///
/// Current entries:
///
/// - `sync_bridge.rs` — Phase 6.2.h consumer-migration bridge.
///   Exposes `install_stateless_host_call<S>(engine, linker, component,
///   iface, handler)` so a consumer whose wasmtime engine is SYNC and
///   whose store data type is their OWN (not `AdapterHostState`) can
///   wire a wasmos `SyncHostCall` handler into their existing
///   `Linker<S>`. This is the transitional path for ducklink's
///   production loader; it lets an interface migrate from wit-bindgen
///   `add_to_linker` to a wasmos-native handler without ducklink first
///   routing its entire load flow through the wasmos Runtime interface
///   (Option A in the Phase 6.2.h design brief). Retires when the
///   full-Runtime migration lands. See
///   `docs/design/runtime-abstraction/phase-6-2-h-production-load-wiring.md`.
/// - `sync_bridge_resource.rs` — Phase 6.2.h.4 resource-aware sibling
///   of `sync_bridge.rs`. Same consumer-migration purpose; adds
///   `Resource<T>` marshalling via `ResourceDynamic::new_own(rep, ty)`
///   so an interface like `duckdb:extension/file-lock` (with a
///   `lock-handle` resource) can migrate off wit-bindgen's
///   `add_to_linker`. Same public-API-leak justification as the
///   stateless sibling; see the same design doc.
/// - `sync_export_bridge.rs` — Phase 6.2.i.2 companion of
///   `sync_bridge_resource.rs` in the REVERSE direction: dispatches
///   from consumer Rust code OUT to guest exports via wasmos Value
///   marshalling. Same public-API-leak justification (exposes
///   `wasmtime::component::Instance` in its signature by design —
///   the consumer already holds a wasmtime Instance, this bridge
///   just gives them a wasmos-typed way to call methods on it).
///   See `phase-6-2-i-export-migration.md`.
const V48_ADAPTER_ESCAPE_HATCH_FILES: &[&str] = &[
    "sync_bridge.rs",
    "sync_bridge_resource.rs",
    "sync_export_bridge.rs",
    // 2026-10-08 — architectural seams that landed after the initial
    // escape-hatch list was finalized. Each exposes a wasmtime type
    // in its public API by design (not as a leak):
    //
    // - `compiled.rs`: wraps a pre-compiled `wasmtime::Module` /
    //   `wasmtime::component::Component` + the owning `Engine` so
    //   embedders that already hold wasmtime handles can pass them
    //   into the adapter without re-compilation. Same consumer-already-
    //   holds-a-wasmtime-handle justification as the sync bridges.
    // - `async_bridge_resource.rs` + `async_bridge.rs`: install_host_*
    //   families register wasmos HostCall closures on a user-supplied
    //   `wasmtime::Engine`. The Engine must appear in the signature
    //   because the whole point of the seam is to install on the
    //   caller's own Engine, not a new one minted inside the adapter.
    //   Mirrors `sync_bridge.rs`'s rationale.
    // - `core_import_bridge.rs`: `install_core_imports` registers wasmos
    //   HostCall closures on a user-supplied `wasmtime::Module`
    //   (ADR-0027 bootstrap-linker-builder-hook). Same seam shape.
    "compiled.rs",
    "async_bridge_resource.rs",
    "async_bridge.rs",
    "core_import_bridge.rs",
];

#[test]
fn v48_adapter_pub_api_has_zero_wasmtime_types() {
    let src = adapter_src();
    assert!(src.exists(), "adapter src not found at {}", src.display());

    let all_violations = scan_pub_wasmtime_types(&src).expect("scan runtime/wasmtime/v48/src");

    // Split the raw scan output into (allowed escape-hatch, gate
    // violation) buckets. Escape-hatch entries must (a) live in one of
    // the allowlisted files and (b) the file itself must exist in the
    // adapter — a stale entry pointing at a since-renamed file is a
    // meaningful maintenance signal, not a silent pass, so surface it.
    let mut real_violations = Vec::new();
    let mut hit_hatches: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for v in &all_violations {
        let filename = v.file.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if let Some(name) = V48_ADAPTER_ESCAPE_HATCH_FILES
            .iter()
            .find(|&&f| f == filename)
        {
            hit_hatches.insert(name);
            continue;
        }
        real_violations.push(v.clone());
    }

    // Stale-entry check: every allowlisted file must exist on disk.
    // Renaming a file without updating this list would silently
    // re-enable the scan for the new name — that's fine (the new file
    // isn't allowlisted so its leaks are caught), but the LIST no
    // longer represents reality and a maintainer should notice.
    for &f in V48_ADAPTER_ESCAPE_HATCH_FILES {
        let path = src.join(f);
        assert!(
            path.exists(),
            "V48_ADAPTER_ESCAPE_HATCH_FILES lists {f:?} but that file no longer \
             exists under {}. Update the list to match reality (or remove the \
             stale entry).",
            src.display()
        );
    }

    if !real_violations.is_empty() {
        let mut msg = String::from(
            "ADR-0029 §27: wasmos-runtime-wasmtime-v48 leaks wasmtime types in its public API:\n\n",
        );
        for v in &real_violations {
            msg.push_str("  ");
            msg.push_str(&format!("{v}"));
            msg.push('\n');
        }
        msg.push_str(
            "\n\
             Adapter crates are the one place a wasmtime dep is permitted, but\n\
             their PUBLIC API must not expose wasmtime types — every downstream\n\
             consumer that touches such an API would inherit the wasmtime version\n\
             pin, defeating the abstraction. Fix by (a) making the leaking item\n\
             `pub(crate)`, (b) wrapping the wasmtime type in a wasmos-owned\n\
             opaque handle, or (c) reshaping the API to hand out an\n\
             abstraction-owned type instead. If a genuine escape hatch is\n\
             needed, add the file to V48_ADAPTER_ESCAPE_HATCH_FILES in this \
             test with an ADR justification.",
        );
        panic!("{msg}");
    }
}

/// Also scan the two invariant-holding crates as a defence-in-depth
/// check. They should have zero wasmtime types in their sources at
/// all (no dep = no compilable type reference), so this test is
/// paranoid — but the paranoia is warranted for the crates that
/// define the contract.
#[test]
fn runtime_api_pub_api_has_zero_wasmtime_types() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../api/src");
    let violations = scan_pub_wasmtime_types(&src).expect("scan runtime/api/src");
    assert!(
        violations.is_empty(),
        "wasmos-runtime-api has wasmtime types in public API: {violations:?}"
    );
}

#[test]
fn runtime_conformance_pub_api_has_zero_wasmtime_types() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../conformance/src");
    let violations = scan_pub_wasmtime_types(&src).expect("scan runtime/conformance/src");
    assert!(
        violations.is_empty(),
        "wasmos-runtime-conformance has wasmtime types in public API: {violations:?}"
    );
}

#[test]
fn edge_adapter_pub_api_has_zero_wasmtime_types() {
    let src = edge_adapter_src();
    assert!(
        src.exists(),
        "edge adapter src not found at {}",
        src.display()
    );

    let violations = scan_pub_wasmtime_types(&src).expect("scan runtime/wasmtime/edge/src");

    if !violations.is_empty() {
        let mut msg = String::from(
            "ADR-0029 §27: wasmos-runtime-wasmtime-edge leaks wasmtime types in its public API:\n\n",
        );
        for v in &violations {
            msg.push_str("  ");
            msg.push_str(&format!("{v}"));
            msg.push('\n');
        }
        panic!("{msg}");
    }
}

#[test]
fn runtime_differential_pub_api_has_zero_wasmtime_types() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../differential/src");
    let violations = scan_pub_wasmtime_types(&src).expect("scan runtime/differential/src");
    assert!(
        violations.is_empty(),
        "wasmos-runtime-differential has wasmtime types in public API: {violations:?}"
    );
}

#[test]
fn wamr_adapter_pub_api_has_zero_wasmtime_types() {
    // The WAMR adapter deliberately has no wasmtime dep at all —
    // it's the first non-wasmtime adapter under ADR-0029 §7.1. This
    // scan asserts the pub API surface honours that: zero wasmtime
    // types. Currently a Session-1 skeleton (no `wamr-rust-sdk` dep
    // yet either); the assertion tightens naturally as Sessions
    // 2-4 wire real WAMR calls.
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../wamr/src");
    assert!(
        src.exists(),
        "wamr adapter src not found at {}",
        src.display()
    );
    let violations = scan_pub_wasmtime_types(&src).expect("scan runtime/wamr/src");
    assert!(
        violations.is_empty(),
        "wasmos-runtime-wamr has wasmtime types in public API: {violations:?}"
    );
}

#[test]
fn wamr_adapter_pub_api_has_zero_wamr_sdk_types() {
    // The parametric scan the Phase 6.11 recon flagged. WAMR
    // adapters must not leak the WAMR-side Rust binding types
    // through their public API for the same reason the LTS/edge
    // adapters must not leak wasmtime types (ADR-0029 §27) — a
    // leak makes every downstream consumer inherit the SDK
    // version pin, defeating the abstraction.
    //
    // Session 1 had no SDK dep at all (vacuously clean). Session 2
    // adds `wamrx` (safe wasmi-labs bindings — Session 2's recon
    // correction over the recon's original `wamr_rust_sdk` name)
    // behind the `wamr-sdk` feature; both prefixes are scanned
    // here so the test locks down both the actual crate name
    // and the recon-named alternative. `wamrx-sys` is the raw
    // FFI dep; scan that too in case a future refactor pulls
    // it directly.
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../wamr/src");
    let violations = scan_pub_leaks(&src, &["wamrx", "wamrx_sys", "wamr_rust_sdk"])
        .expect("scan runtime/wamr/src for WAMR-family SDK types");
    assert!(
        violations.is_empty(),
        "wasmos-runtime-wamr leaks WAMR-side SDK types in public API: {violations:?}"
    );
}

#[test]
fn runtime_select_pub_api_has_zero_wasmtime_types() {
    // The selector re-exports adapter types via a type alias, but
    // the type alias itself resolves to a wasmos-runtime-api handle
    // (`SelectedRuntime`), not a wasmtime type. So the source should
    // scan clean even though the selector transitively pulls
    // wasmtime through the LTS adapter (that's what
    // ADAPTER_ALLOWLIST covers via the dep-graph check).
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../selector/src");
    let violations = scan_pub_wasmtime_types(&src).expect("scan runtime/selector/src");
    assert!(
        violations.is_empty(),
        "wasmos-runtime-select has wasmtime types in public API: {violations:?}"
    );
}
