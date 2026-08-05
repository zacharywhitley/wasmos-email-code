//! End-to-end smoke: `wasmosctl::AuditClient` drives a composed
//! `wasmos-secure-log-admin` `.wasm` provider (⊕ secure-log-file
//! runtime component) through a handful of ADR-0020 control-plane
//! operations, proving the wac-composed path is a working sandbox
//! boundary between the operator surface and the substrate.
//!
//! Skips gracefully if `../fixtures/composed.wasm` is missing (same
//! shape as `tests/e2e-audit-wasm/host/tests/smoke.rs`). A green run
//! is the guarantor that:
//!
//!   1. `wac plug` accepts the graph (provider imports satisfied by
//!      the substrate component).
//!   2. The loaded `.wasm` instantiates cleanly under the caller-side
//!      linker with the ADR-0021 permit-all `wasmos:host/capability-
//!      authority` impl + wasi-preview2 baggage (the CLI's default
//!      wiring).
//!   3. Round-trip control ops (`open`, `create-stream`,
//!      `list-streams`, `stream-head`, `read-entry`) go through
//!      the provider's LogError→ControlError bridge and surface the
//!      expected variants.
//!
//! # One instance, many ops
//!
//! The substrate holds its "is the file store initialised?" flag in
//! wasm-linear-memory, so a fresh `.instantiate()` per op would reset
//! it and every op after `open` would see `Backend("file store not
//! initialised")`. This smoke instantiates ONCE via
//! [`AuditClient::instantiate`] and calls the bindings-generated
//! `wasmos_secure_log_control().call_*(...)` methods directly, so
//! every op runs against the same wasm instance and the substrate's
//! init flag survives the round-trip.
//!
//! The CLI's convenience wrappers (`client.open(...)`,
//! `client.list_streams(...)`, ...) each instantiate a fresh
//! component internally — fine for the CLI's one-op-per-invocation
//! shape (each `wasmosctl audit list-streams` re-`open`s at startup)
//! but incompatible with a smoke that batches multiple ops in one
//! process. This distinction is captured in
//! `crates/wasmosctl/src/lib.rs` next to `AuditClient::instantiate`.
//!
//! # Trust posture
//!
//! The composed `.wasm` imports `wasmos:host/capability-authority`
//! (the `invocation-context` import tree-shook out — the guest code
//! doesn't reference it). The AuditClient wires a permit-all impl
//! (rescue-tool posture — same as the native backend). ADR-0021
//! authorization assertions (`AuditError::NotAuthorized` for a
//! caller without a grant; tenant-scoped grants) require a
//! `wasmos-runtime`-driven driver with real
//! `CapabilityAuthority::check` wiring; those live in the runtime's
//! own integration suite, not here.

use tempfile::TempDir;
use wasmosctl::{AuditClient, AuditError, HostState, StreamId, StreamPolicy, Tier};
use wasmtime_wasi::{DirPerms, FilePerms, WasiCtxBuilder};

// ADR-0021: this smoke's composed `.wasm` imports
// `wasmos:host/capability-authority` (the `invocation-context` import
// tree-shakes out — the guest code doesn't reference it). The
// AuditClient now wires a permit-all impl for the CLI's rescue-tool
// posture, so the composed graph instantiates without needing a real
// grant store. See `crates/wasmosctl/src/lib.rs` §"ADR-0021 host
// impl" for the trust posture rationale.
#[tokio::test(flavor = "multi_thread")]
async fn smoke_composed_provider_roundtrip() {
    let fixture = wasmosctl_composed_e2e_host::fixture_path();
    if !fixture.exists() {
        eprintln!(
            "skipping smoke_composed_provider_roundtrip: {}",
            wasmosctl_composed_e2e_host::skip_message(&fixture)
        );
        return;
    }

    // Load the composed provider through the CLI's own client. This
    // is the payoff of the smoke: the code path the operator hits at
    // `wasmosctl audit --provider <path.wasm> ...` runs here.
    let client = AuditClient::from_provider_path(&fixture).expect(
        "load composed provider via wasmosctl::AuditClient::from_provider_path — \
         the composed fixture exists but wasmtime could not compile / instantiate \
         it; typically means the wac plug graph left an unsatisfied import",
    );
    // Preopen a per-test tempdir as `/store` in the guest so the
    // secure-log-file substrate's `open(path)` — which dispatches
    // through wasi:filesystem — can create the backing file. The
    // CLI's default `wasmosctl::new_store` posture has NO preopens
    // (matching `wasmosctl audit --provider ...` with no --preopen
    // flag); this smoke opts into a custom `HostState` with one
    // preopen so it can exercise the actual round-trip.
    let tmp = TempDir::new().expect("mktemp for composed-provider smoke");
    let mut wasi = WasiCtxBuilder::new();
    wasi.inherit_stdio()
        .preopened_dir(tmp.path(), "/store", DirPerms::all(), FilePerms::all())
        .expect("preopen tempdir at /store");
    let mut store = wasmosctl::new_store_with(&client, HostState::from_wasi(wasi.build()));

    // Instantiate ONCE. The substrate's "is the file store
    // initialised?" flag lives in wasm-linear-memory; per-op
    // instantiate would reset it and every op after `open` would
    // Backend-error. See the module rustdoc §"One instance, many
    // ops".
    let bindings = client
        .instantiate(&mut store)
        .await
        .expect("instantiate composed provider");
    let ctrl = bindings.wasmos_secure_log_control();

    // Substrate config is a filesystem path — resolved against the
    // component's preopens above.
    let config = "/store/audit.log";

    // 1. `open` — kicks the substrate into life. Any Err here now is
    //    a real failure (the preopen above satisfies the substrate's
    //    wasi:filesystem needs) so we hard-assert instead of skipping.
    ctrl.call_open(&mut store, config)
        .await
        .expect("call_open invoke")
        .expect("composed provider open store");

    // 2. `list-streams` — empty on a fresh store. Proves the
    //    LogError → ControlError bridge doesn't erroneously error on
    //    the "no streams yet" arm.
    let initial = ctrl
        .call_list_streams(&mut store, None)
        .await
        .expect("list-streams invoke")
        .expect("list-streams on fresh store");
    assert!(
        initial.is_empty(),
        "fresh store must have no wasmos-scoped streams, got: {initial:?}"
    );

    // 3. `create-stream` — public tier, no description. Proves the
    //    join_stream_key rewrite ({tenant, name} -> "tenant:name")
    //    lands in the substrate as expected.
    let acme_chronos = StreamId {
        tenant: "acme".into(),
        name: "audit:chronos".into(),
    };
    let policy = StreamPolicy {
        stream: acme_chronos.clone(),
        tier: Tier::Public,
        description: Some("smoke: chronos audit stream".into()),
    };
    ctrl.call_create_stream(&mut store, &policy)
        .await
        .expect("create-stream invoke")
        .expect("create-stream for acme:audit:chronos");

    // 4. `list-streams` again — the created stream must be visible.
    let after = ctrl
        .call_list_streams(&mut store, None)
        .await
        .expect("list-streams invoke")
        .expect("list-streams after create");
    let hit = after
        .iter()
        .find(|s| s.tenant == "acme" && s.name == "audit:chronos");
    assert!(
        hit.is_some(),
        "created stream not present after create; got: {after:?}"
    );

    // 5. `list-streams` with tenant filter — only the acme streams.
    //    Confirms the option<tenant-id> plumbing threads through the
    //    bindgen boundary. Since we only created acme streams, this
    //    is byte-equal to the unfiltered list.
    let acme_tenant = String::from("acme");
    let acme_only = ctrl
        .call_list_streams(&mut store, Some(&acme_tenant))
        .await
        .expect("list-streams invoke")
        .expect("list-streams filtered by tenant");
    assert!(
        acme_only.iter().any(|s| s.tenant == "acme"),
        "acme filter must include acme streams, got: {acme_only:?}"
    );
    assert!(
        acme_only.iter().all(|s| s.tenant == "acme"),
        "acme filter must exclude non-acme streams, got: {acme_only:?}"
    );

    // 6. `stream-head` on the fresh stream — Ok(None) because we
    //    never appended anything through the substrate's own
    //    `log.append` (the provider deliberately does not expose
    //    append — that's the ADR-0020 §Load-bearing invariants #1
    //    property). Some substrates surface an empty stream as
    //    Err(stream-not-found); accept either shape.
    let head_res = ctrl
        .call_stream_head(&mut store, &acme_chronos)
        .await
        .expect("stream-head invoke");
    match head_res {
        Ok(None) => {}
        Ok(Some(head)) => panic!(
            "expected empty stream on stream-head after create-stream, got head={head}"
        ),
        Err(ce) => match AuditError::from(ce) {
            AuditError::NotFound(_) => {}
            other => panic!("unexpected error on stream-head: {other:?}"),
        },
    }

    // 7. `read-entry` on a bogus seqno — must surface as
    //    ControlError::NotFound → AuditError::NotFound. This is the
    //    load-bearing bit: proves the 11→4 arm bridge on the
    //    provider side actually fires when the substrate returns
    //    LogError::EntryNotFound.
    let read_res = ctrl
        .call_read_entry(&mut store, 9_999)
        .await
        .expect("read-entry invoke");
    let ce = read_res.expect_err("read-entry on bogus seqno must error");
    match AuditError::from(ce) {
        AuditError::NotFound(_) => {}
        other => panic!("expected AuditError::NotFound, got {other:?}"),
    }
}
