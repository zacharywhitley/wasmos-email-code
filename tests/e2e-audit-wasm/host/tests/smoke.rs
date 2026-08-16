//! End-to-end smoke: wasmtime instantiates the composed
//! `wac plug` output and asserts on
//! `smoke.run() == Ok("audit ok: 3 events sealed")`.
//!
//! `#[ignore]`d by default because it needs three artefacts the
//! operator must produce once (see the recipe in
//! `wasmos_audit_e2e_wasm_host::skip_message`). The test still runs
//! in CI once the fixture exists — a green run is the guarantor that
//! the wasmos-audit-provider component + the secure-log runtime
//! component + the ADR-0018 `wasmos:host/{invocation-context,
//! audit-scope}` host imports actually compose into a working
//! audit round-trip.
//!
//! Uses `wasmtime::component::bindgen!` on the exact same
//! `smoke-world` the guest declares in `../guest/wit/world.wit` — so
//! the world file is the single source of truth for the smoke
//! interface.
//!
//! # What the smoke asserts
//!
//! Baseline (always):
//!   1. The composed component loads and instantiates cleanly.
//!   2. The host resolves `wasmos:host/{invocation-context,
//!      audit-scope}` via `wasmos_runtime::host_invocation::add_to_linker`.
//!   3. `smoke.run()` returns `Ok(_)` — meaning
//!      `secure-log:log/log.open(<tempdir>/audit.log)` succeeded and
//!      three `audit.append(event)` calls did not trap (the
//!      audit-provider's ADR-0016 §Load-bearing invariants #4
//!      fail-closed panic would surface as a wasmtime trap here).
//!
//! Stretch goal (`assert_sealed_records_on_disk` flag): re-open the
//! secure-log-file JSONL file the guest wrote to and verify at least
//! one entry-op carries `payload_encoding = "wasmos-audit-cbor-v1"`
//! per ADR-0016. Currently gated OFF pending the WASI-version
//! alignment prerequisite (audit-provider vendors wasi:random@0.2.0
//! while secure-log-file uses wasi:*@0.2.9). See
//! `docs/design/audit-e2e-wasm-harness.md` for the follow-up plan.

#![allow(deprecated)]

use std::path::PathBuf;

use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{DirPerms, FilePerms, WasiCtxBuilder};

use wasmos_runtime::host_invocation::{
    add_to_linker as add_host_invocation_to_linker, InvocationScope,
};
// `HostState` is `#[deprecated(since = "0.2.0")]` in favour of
// `wasmos_runtime::bootstrap::init()` — the supported embedder path.
// For a smoke that constructs `Store<HostState>` directly (rather
// than through the boot pipeline that would also wire up SQL,
// Chronos, capability authority, etc.) we lean on the low-level API
// via the `internal::` re-export + a local `allow(deprecated)`, per
// the pattern the deprecation note itself recommends. `bootstrap::
// init()` returns a `System` whose ambient wiring is a superset of
// what a wasm-audit round-trip needs, and doesn't currently expose a
// path to also wire the ADR-0018 `wasmos:host/{invocation-context,
// audit-scope}` interfaces onto a fresh linker (the boot pipeline
// wires them onto its own linker only).
#[allow(deprecated)]
use wasmos_runtime::internal::HostState;

// Bindgen against the guest's exported world. `path` is relative to
// this file's parent (`tests/`), so we point up into `guest/wit`.
// wasmtime 47 accepts async config per-import/export (not the older
// `async: true`). We only export `smoke.run` and take no host-side
// imports beyond WASI + the two ADR-0018 sibling interfaces (added
// via `add_host_invocation_to_linker` below), so
// `exports: { default: async }` is the whole ask.
wasmtime::component::bindgen!({
    path: "../guest/wit",
    world: "smoke-world",
    exports: { default: async },
});

// -----------------------------------------------------------------
// The smoke
// -----------------------------------------------------------------

// `deprecated` covers the `HostState` uses below; see the module-
// level import doc-comment for why we keep the low-level path.
//
// No longer `#[ignore]`d — the composition recipe is now stable
// (`wac compose` with the sibling `fixtures/compose.wac` file, driven
// by the per-change build in `tests/e2e-audit-wasm/README.md`). When
// the composed fixture is missing (fresh checkout without
// `~/git/secure-log/dist/secure-log-file.wasm`), the test emits a
// diagnostic and returns cleanly rather than panicking — matching
// the "no fixture, no test" contract the harness's README documents
// while still asserting hard when a developer has the fixture on
// disk (or CI runs the recipe first).
#[allow(deprecated)]
#[tokio::test(flavor = "multi_thread")]
async fn smoke_wasm_audit_roundtrip() {
    let fixture = wasmos_audit_e2e_wasm_host::fixture_path();
    if !fixture.exists() {
        eprintln!(
            "skipping smoke_wasm_audit_roundtrip: {}",
            wasmos_audit_e2e_wasm_host::skip_message(&fixture)
        );
        return;
    }

    // Per-test tempdir; preopened as `/scratch` in the guest so the
    // guest's `secure-log:log/log.open("/scratch/audit.log")` (via
    // the WASMOS_AUDIT_LOG_PATH env var) resolves.
    let tempdir = tempfile::tempdir().expect("create tempdir for secure-log store");
    let guest_log_path = "/scratch/audit.log";
    let host_log_path: PathBuf = tempdir.path().join("audit.log");

    // wasmtime 47 has async support unconditionally on; the older
    // `Config::async_support(true)` is deprecated and a no-op. A
    // default `Config` is enough.
    let engine = Engine::new(&Config::new()).expect("build wasmtime engine");

    let component =
        Component::from_file(&engine, &fixture).expect("load composed component from fixture");

    // Use the top-level runtime's `HostState` so we can install an
    // `InvocationScope` on it before invoking the guest export.
    // This is the payoff of the ADR-0018 wiring: one line to bind
    // `producer` / `invocation-id` / `capability-id` / `stream-id`
    // onto the store so the composed audit-provider's
    // `host_ctx::current()` + `host_scope::current_stream_id()`
    // return real attested values (rather than the empty-string
    // fallback shape the provider ships for boot-path calls).
    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .expect("wire wasi:cli / wasi:filesystem / wasi:io / wasi:clocks / wasi:random into linker");
    add_host_invocation_to_linker(&mut linker, |s| s).expect(
        "wire wasmos:host/{invocation-context,audit-scope} into linker (ADR-0018 imports)",
    );

    // WasiCtxBuilder — inherit stdio for panic messages, set the
    // env var the guest reads to steer the secure-log path, preopen
    // the tempdir so `open("/scratch/audit.log")` can create/append
    // the JSONL file. `preopened_dir` in wasmtime-wasi 47 returns
    // `&mut Self` (infallible in this signature); the previously
    // `?`-propagating shape is gone as of the 47 API refresh.
    let mut builder = WasiCtxBuilder::new();
    builder
        .inherit_stdio()
        .env(wasmos_audit_e2e_wasm_host::LOG_PATH_ENV, guest_log_path)
        .preopened_dir(
            tempdir.path(),
            "/scratch",
            DirPerms::all(),
            FilePerms::all(),
        )
        .expect("preopen tempdir at /scratch");
    let wasi = builder.build();

    let state = HostState::with_wasi(wasi);
    let mut store = Store::new(&engine, state);

    // Bind the ambient invocation scope BEFORE calling the guest
    // export. The guest never sees this directly — it flows through
    // the composed `wasmos-audit-provider`'s `host_ctx::current()`
    // and `host_scope::current_stream_id()` reads at each
    // `audit.append` call, stamping the ADR-0016 envelope's
    // `producer` / `invocation-id` / `capability-id` / `stream-id`
    // fields with real values instead of the empty-string boot-path
    // fallback.
    let scope = InvocationScope::new(
        "wasmos.audit-e2e-wasm.guest",
        // Deterministic invocation-id for the smoke — a real runtime
        // would mint a UUIDv7 via `mint_invocation_scope`. Keeping
        // it fixed here means the smoke's sealed records are byte-
        // reproducible across runs (modulo timestamps stamped by
        // secure-log itself, which the guest cannot influence).
        "01HXAUDIT0000000000000000E2E",
        None, // no ADR-0011 grant threaded through this smoke
        "e2e:audit:wasmos.audit-e2e-wasm.guest",
    );
    store.data_mut().bind_invocation_scope(scope);

    let smoke_world = SmokeWorld::instantiate_async(&mut store, &component, &linker)
        .await
        .expect("instantiate composed smoke-world component");

    let result = smoke_world
        .wasmos_audit_e2e_wasm_guest_smoke()
        .call_run(&mut store)
        .await
        .expect(
            "wasmtime failed to call smoke.run — usually means the composed component's \
             ADR-0018 host imports are unresolved or the file-store `open` config was \
             invalid; check the WASI-version-alignment note in the design doc",
        );

    // Clear scope after the guest returns — the manual pair rather
    // than InvocationScopeGuard::install because we already hold
    // `&mut store` across the call_async future.
    store.data_mut().clear_invocation_scope();

    let ok_msg = match result {
        Ok(msg) => msg,
        Err(e) => panic!(
            "smoke.run() returned Err({e}); the wasm-guest reports the failing step \
             (`open`, `append-1`, `append-2`, `append-3`) as the prefix"
        ),
    };
    assert!(
        ok_msg.starts_with("audit ok:"),
        "smoke.run() returned Ok but with unexpected payload: {ok_msg}"
    );

    // Baseline assertion — the guest's `open` call produced a file
    // on the host side. secure-log-file uses
    // `OpenOptions::new().create(true).append(true)`, so a fresh
    // path becomes an empty file after the first append (the
    // JSONL contents are the actual store ops).
    assert!(
        host_log_path.exists(),
        "expected secure-log-file to have created {}; \
         the guest's `open` call must have failed silently or the \
         preopen mapping did not resolve",
        host_log_path.display(),
    );

    // Stretch — verify the JSONL contents show three sealed
    // `InsertEntry` records carrying:
    //   - our runtime-attested producer (proves ADR-0018
    //     `wasmos:host/invocation-context` handoff stamped the
    //     record before it reached secure-log);
    //   - the ADR-0016 `wasmos-audit-cbor-v1` payload-encoding tag
    //     (proves the audit-provider's
    //     `sl_log::append_with_encoding(..., PAYLOAD_ENCODING_TAG)`
    //     call routed the tag through — see
    //     `crates/wasmos-audit-provider/src/lib.rs` and the
    //     `secure-log:log/log.append-with-encoding` WIT variant);
    //   - one sealed record per `event.kind` we emitted from the
    //     guest.
    // Together these prove the whole guest → audit-provider →
    // secure-log path survived intact AND that all three outcome
    // arms round-tripped.
    let contents =
        std::fs::read_to_string(&host_log_path).expect("read back the secure-log JSONL file");
    let producer_hits = contents.matches("\"producer\":\"wasmos.audit-e2e-wasm.guest\"").count();
    assert!(
        producer_hits >= 3,
        "expected at least 3 sealed records carrying the ADR-0018 producer \
         `wasmos.audit-e2e-wasm.guest` (one per audit.append call in the guest), \
         found {producer_hits} occurrences in\n\
         --- contents ---\n{contents}\n--- end contents ---",
    );
    let encoding_hits = contents.matches("\"payload_encoding\":\"wasmos-audit-cbor-v1\"").count();
    assert!(
        encoding_hits >= 3,
        "expected at least 3 sealed records carrying the ADR-0016 payload_encoding \
         `wasmos-audit-cbor-v1` (verifier dispatch key — proves append-with-encoding \
         routed the tag through), found {encoding_hits} occurrences in\n\
         --- contents ---\n{contents}\n--- end contents ---",
    );
    for kind in [
        "chronos.job.create",
        "capability-authority.grant.create",
        "kv.key.delete",
    ] {
        let event_type_hits = contents
            .matches(&format!("\"event_type\":\"{kind}\""))
            .count();
        assert!(
            event_type_hits >= 1,
            "expected at least 1 sealed record with event_type={kind:?}, \
             found {event_type_hits} occurrences in\n\
             --- contents ---\n{contents}\n--- end contents ---",
        );
    }
}
