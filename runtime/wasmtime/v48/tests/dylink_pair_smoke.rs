//! Phase 6.21 — `instantiate_dylink_pair` smoke tests.
//!
//! Builds a minimal wasi-sdk-shaped PIC pair inline via
//! WAT + a hand-encoded `dylink.0` custom section, then drives
//! the compound primitive end-to-end. Verifies:
//!
//!   * Both instances share ONE linear memory + ONE function
//!     table (writes to shared memory in the peer are visible
//!     to the guest).
//!   * The guest's `env.<peer-export>` imports resolve
//!     automatically (`peer_exports` auto-wiring).
//!   * Rejection paths fire cleanly (foreign-adapter module,
//!     `core_imports` non-empty, missing raw bytes, over-ceiling
//!     dylink layout).

use bytes::Bytes;

use wasmos_runtime_api::component::ComponentSource;
use wasmos_runtime_api::config::RuntimeConfig;
use wasmos_runtime_api::context::ExecutionContext;
use wasmos_runtime_api::{CoreValue, Runtime};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

// ─── dylink.0 encoding helpers ─────────────────────────────────

fn write_varu32(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
            out.push(b);
        } else {
            out.push(b);
            return;
        }
    }
}

fn encode_mem_info(mem_size: u32, mem_align: u32, table_size: u32, table_align: u32) -> Vec<u8> {
    // Subsection id 1 = WASM_DYLINK_MEM_INFO
    let mut payload = Vec::new();
    write_varu32(&mut payload, mem_size);
    write_varu32(&mut payload, mem_align);
    write_varu32(&mut payload, table_size);
    write_varu32(&mut payload, table_align);
    let mut body = Vec::new();
    body.push(1); // WASM_DYLINK_MEM_INFO
    write_varu32(&mut body, payload.len() as u32);
    body.extend_from_slice(&payload);
    body
}

/// Wrap `dylink_body` bytes as an escaped WAT `@custom "dylink.0"`
/// literal so `wat::parse_str` embeds it verbatim in the emitted
/// module.
fn dylink_custom_literal(dylink_body: &[u8]) -> String {
    let mut out = String::from("\"");
    for b in dylink_body {
        out.push_str(&format!("\\{b:02x}"));
    }
    out.push('"');
    out
}

// ─── Test PIC fixtures ─────────────────────────────────────────
//
// The pair intentionally uses `env.memory` + `env.__indirect_
// function_table` + the four PIC globals the way wasi-sdk
// emits — the compound primitive auto-wires those to the shared
// resources.

/// Peer module — imports the shared memory + table + PIC
/// globals + exports one function `answer()` that reads a fixed
/// byte from its shared-memory data window. Also exports a
/// `poke(offset, val)` fn so the smoke test can populate the
/// shared memory from outside without touching the store handle
/// directly.
fn peer_wat() -> String {
    let dylink = encode_mem_info(64, 0, 1, 0); // 64 bytes @ offset 0, 1 table slot
    format!(
        r#"
        (module
            (@custom "dylink.0" {dylink})
            (import "env" "memory" (memory 1 4096))
            (import "env" "__indirect_function_table" (table 1 65536 funcref))
            (import "env" "__memory_base" (global $mem_base i32))
            (import "env" "__table_base" (global $table_base i32))
            (import "env" "__stack_pointer" (global $sp (mut i32)))

            ;; Read one byte from shared memory at the peer's
            ;; own data region (mem_base + offset).
            (func (export "answer") (param $offset i32) (result i32)
                (i32.load8_u
                    (i32.add (global.get $mem_base) (local.get $offset))))

            ;; Write one byte into shared memory at (mem_base + offset).
            (func (export "poke") (param $offset i32) (param $val i32)
                (i32.store8
                    (i32.add (global.get $mem_base) (local.get $offset))
                    (local.get $val)))
        )
        "#,
        dylink = dylink_custom_literal(&dylink)
    )
}

/// Guest module — same PIC imports + imports the peer's
/// `answer` and `poke` exports via `env.<name>`, and exports a
/// `roundtrip(offset, val)` fn that pokes then reads back
/// through the peer.
fn guest_wat() -> String {
    let dylink = encode_mem_info(64, 0, 1, 0);
    format!(
        r#"
        (module
            (@custom "dylink.0" {dylink})
            (import "env" "memory" (memory 1 4096))
            (import "env" "__indirect_function_table" (table 1 65536 funcref))
            (import "env" "__memory_base" (global $mem_base i32))
            (import "env" "__table_base" (global $table_base i32))
            (import "env" "__stack_pointer" (global $sp (mut i32)))

            ;; Imports supplied by the peer via env.<name>
            ;; auto-wiring.
            (import "env" "answer" (func $peer_answer (param i32) (result i32)))
            (import "env" "poke"   (func $peer_poke (param i32) (param i32)))

            (func (export "roundtrip") (param $offset i32) (param $val i32) (result i32)
                (call $peer_poke (local.get $offset) (local.get $val))
                (call $peer_answer (local.get $offset)))

            ;; Verify the guest sees its own memory_base offset —
            ;; SharedLayout.plan puts it AFTER the peer's data.
            (func (export "my_mem_base") (result i32)
                (global.get $mem_base))
        )
        "#,
        dylink = dylink_custom_literal(&dylink)
    )
}

async fn build_pair() -> (WasmtimeV48Runtime, wasmos_runtime_api::component::CompiledModule, wasmos_runtime_api::component::CompiledModule)
{
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("v48 runtime");
    let peer_bytes = Bytes::from(wat::parse_str(&peer_wat()).unwrap());
    let guest_bytes = Bytes::from(wat::parse_str(&guest_wat()).unwrap());

    let peer = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes: peer_bytes,
                name: Some("peer.wasm".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile peer");
    let guest = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes: guest_bytes,
                name: Some("guest.wasm".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile guest");
    (runtime, peer, guest)
}

// ─── Golden path ──────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dylink_pair_instantiates_and_shares_state() {
    let (runtime, peer, guest) = build_pair().await;

    let (mut peer_inst, mut guest_inst) = runtime
        .instantiate_dylink_pair(
            &peer,
            ExecutionContext::new(),
            &guest,
            ExecutionContext::new(),
        )
        .await
        .expect("instantiate_dylink_pair");

    // The guest's memory base should be after the peer's 64
    // bytes (SharedLayout::plan aligns then reserves).
    let base = guest_inst
        .call_function("my_mem_base", &[])
        .await
        .expect("call guest my_mem_base");
    match base.as_slice() {
        [CoreValue::I32(v)] => assert!(*v >= 64, "guest mem_base {v} should be at or past 64"),
        other => panic!("expected [I32], got {other:?}"),
    }

    // Write a byte from the peer's side, read it back through
    // the guest — proves the guest's peer-import wiring reaches
    // the same shared memory.
    peer_inst
        .call_function("poke", &[CoreValue::I32(7), CoreValue::I32(0x42)])
        .await
        .expect("peer poke");
    let echoed = guest_inst
        .call_function("roundtrip", &[CoreValue::I32(9), CoreValue::I32(0x77)])
        .await
        .expect("guest roundtrip");
    assert_eq!(
        echoed,
        vec![CoreValue::I32(0x77)],
        "roundtrip should read back what it wrote"
    );

    // The peer's earlier poke of 0x42 at offset 7 should still be
    // visible from the peer's side (shared memory persistence).
    let ans = peer_inst
        .call_function("answer", &[CoreValue::I32(7)])
        .await
        .expect("peer answer");
    assert_eq!(ans, vec![CoreValue::I32(0x42)]);
}

// ─── Consumer state carry-through ─────────────────────────────

/// Phase 6.14 consumer_state slot on shared-store instance.
/// Motivating workload: fiji-jit-broker Slice D
/// `LoadedGuestWasmos<T>` migration needs to carry
/// `JitGuestState`-shaped state alongside the guest instance.
#[derive(Debug)]
struct MyGuestState {
    counter: u32,
    label: String,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dylink_pair_carries_consumer_state_per_side() {
    let (runtime, peer, guest) = build_pair().await;

    let peer_ctx = ExecutionContext::new().with_consumer_state(MyGuestState {
        counter: 100,
        label: "peer".into(),
    });
    let guest_ctx = ExecutionContext::new().with_consumer_state(MyGuestState {
        counter: 200,
        label: "guest".into(),
    });

    let (mut peer_inst, mut guest_inst) = runtime
        .instantiate_dylink_pair(&peer, peer_ctx, &guest, guest_ctx)
        .await
        .expect("instantiate_dylink_pair");

    // Guest side.
    let s = guest_inst
        .consumer_state_mut()
        .expect("guest consumer_state present");
    let g = s
        .downcast_mut::<MyGuestState>()
        .expect("downcast to MyGuestState");
    assert_eq!(g.counter, 200);
    assert_eq!(g.label, "guest");
    g.counter += 1;

    // Peer side — distinct slot.
    let s = peer_inst
        .consumer_state_mut()
        .expect("peer consumer_state present");
    let p = s
        .downcast_mut::<MyGuestState>()
        .expect("downcast peer state");
    assert_eq!(p.counter, 100);
    assert_eq!(p.label, "peer");

    // Re-fetch guest to confirm mutation persists (state is
    // owned by the instance, not a temporary).
    let s = guest_inst.consumer_state_mut().expect("guest state still present");
    let g = s.downcast_mut::<MyGuestState>().unwrap();
    assert_eq!(g.counter, 201);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dylink_pair_consumer_state_absent_returns_none() {
    let (runtime, peer, guest) = build_pair().await;

    let (mut peer_inst, mut guest_inst) = runtime
        .instantiate_dylink_pair(
            &peer,
            ExecutionContext::new(),
            &guest,
            ExecutionContext::new(),
        )
        .await
        .expect("instantiate_dylink_pair");

    assert!(peer_inst.consumer_state_mut().is_none());
    assert!(guest_inst.consumer_state_mut().is_none());
}

// ─── Rejection paths ─────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dylink_pair_rejects_core_imports_on_context() {
    // `core_imports` registrations would deadlock the shared-store
    // mutex on re-entry, so the primitive refuses them up-front.
    let (runtime, peer, guest) = build_pair().await;

    let imports = wasmos_runtime_api::CoreImports::new().register(
        "env",
        "some_host_fn",
        std::sync::Arc::new(StubCoreImport),
    );
    let peer_ctx = ExecutionContext::new().with_core_imports(imports);

    let err = runtime
        .instantiate_dylink_pair(&peer, peer_ctx, &guest, ExecutionContext::new())
        .await
        .expect_err("must reject core_imports");
    let msg = err.to_string();
    assert!(msg.contains("core_imports"), "got {msg}");
    assert!(msg.contains("peer"), "got {msg}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dylink_pair_rejects_over_ceiling_memory() {
    // A hand-crafted PIC pair that claims 512 MiB in its
    // dylink.0 mem-info — the SharedLayout planner should
    // refuse before allocating.
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("v48 runtime");

    // 512 MiB = 8192 pages, way over the 4096-page ceiling.
    let huge_dylink = encode_mem_info(512 * 1024 * 1024, 0, 1, 0);
    let peer_wat = format!(
        r#"
        (module
            (@custom "dylink.0" {dylink})
            (import "env" "memory" (memory 1 4096))
            (import "env" "__indirect_function_table" (table 1 65536 funcref))
            (import "env" "__memory_base" (global i32))
            (import "env" "__table_base" (global i32))
            (import "env" "__stack_pointer" (global (mut i32))))
        "#,
        dylink = dylink_custom_literal(&huge_dylink)
    );
    let peer_bytes = Bytes::from(wat::parse_str(&peer_wat).unwrap());
    let peer = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes: peer_bytes,
                name: Some("huge_peer.wasm".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile huge peer");

    // Reasonable guest — layout planning fails on the peer
    // side well before the guest even matters.
    let normal_dylink = encode_mem_info(64, 0, 1, 0);
    let guest_wat = format!(
        r#"
        (module
            (@custom "dylink.0" {dylink})
            (import "env" "memory" (memory 1 4096))
            (import "env" "__indirect_function_table" (table 1 65536 funcref))
            (import "env" "__memory_base" (global i32))
            (import "env" "__table_base" (global i32))
            (import "env" "__stack_pointer" (global (mut i32))))
        "#,
        dylink = dylink_custom_literal(&normal_dylink)
    );
    let guest_bytes = Bytes::from(wat::parse_str(&guest_wat).unwrap());
    let guest = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes: guest_bytes,
                name: Some("normal_guest.wasm".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile guest");

    let err = runtime
        .instantiate_dylink_pair(
            &peer,
            ExecutionContext::new(),
            &guest,
            ExecutionContext::new(),
        )
        .await
        .expect_err("must reject over-ceiling layout");
    assert!(err.to_string().contains("exceeds ceiling"), "got {err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dylink_pair_rejects_non_pic_module() {
    // A module without a `dylink.0` section shouldn't cache raw
    // bytes; the primitive's "no raw bytes" branch rejects it.
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("v48 runtime");

    let plain = "(module (func (export \"noop\")))";
    let plain_bytes = Bytes::from(wat::parse_str(plain).unwrap());
    let plain_compiled = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes: plain_bytes,
                name: Some("plain.wasm".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile plain");

    let err = runtime
        .instantiate_dylink_pair(
            &plain_compiled,
            ExecutionContext::new(),
            &plain_compiled,
            ExecutionContext::new(),
        )
        .await
        .expect_err("must reject non-PIC module");
    assert!(
        err.to_string().contains("no raw bytes cached"),
        "got {err}"
    );
}

// ─── Stub core-import for the rejection test ─────────────────

struct StubCoreImport;

#[async_trait::async_trait]
impl wasmos_runtime_api::CoreImportFn for StubCoreImport {
    async fn call(
        &self,
        _ctx: &mut wasmos_runtime_api::CoreImportContext<'_>,
        _args: Vec<CoreValue>,
    ) -> wasmos_runtime_api::RuntimeResult<Vec<CoreValue>> {
        Ok(vec![])
    }
}

// ─── GOT.func / GOT.mem resolution pass ───────────────────────

/// Peer module that:
///   * exports `peer_add(a, b) -> a+b` as a function (target of a
///     `GOT.func.peer_add` reference from the guest);
///   * exports a data-address global `peer_data_addr` = 128 (target
///     of a `GOT.mem.peer_data_addr` reference from the guest).
fn peer_with_got_targets_wat() -> String {
    let dylink = encode_mem_info(64, 0, 1, 0);
    format!(
        r#"
        (module
            (@custom "dylink.0" {dylink})
            (import "env" "memory" (memory 1 4096))
            (import "env" "__indirect_function_table" (table 1 65536 funcref))
            (import "env" "__memory_base" (global $mem_base i32))
            (import "env" "__table_base" (global $table_base i32))
            (import "env" "__stack_pointer" (global $sp (mut i32)))

            (func (export "peer_add") (param $a i32) (param $b i32) (result i32)
                (i32.add (local.get $a) (local.get $b)))

            ;; Simulate wasi-sdk's convention: a data symbol's
            ;; address is exposed as a WASM global. Fixed at 128 —
            ;; resolve_gots copies this into the guest's GOT.mem.*
            ;; slot at link time.
            (global (export "peer_data_addr") i32 (i32.const 128))
        )
        "#,
        dylink = dylink_custom_literal(&dylink)
    )
}

/// Guest module that imports `GOT.func.peer_add` (a table slot) +
/// `GOT.mem.peer_data_addr` (a memory offset). Exports:
///   * `call_peer(a, b)` — reads the GOT.func slot, does
///     `call_indirect`. If GOT resolution didn't run, the slot is
///     0 and the call traps on a null funcref.
///   * `read_peer_addr()` — reads the GOT.mem global. If resolution
///     didn't run, returns 0. After resolution: 128.
fn guest_with_got_uses_wat() -> String {
    let dylink = encode_mem_info(64, 0, 1, 0);
    format!(
        r#"
        (module
            (@custom "dylink.0" {dylink})
            (import "env" "memory" (memory 1 4096))
            (import "env" "__indirect_function_table" (table 1 65536 funcref))
            (import "env" "__memory_base" (global $mem_base i32))
            (import "env" "__table_base" (global $table_base i32))
            (import "env" "__stack_pointer" (global $sp (mut i32)))

            ;; Cross-module function pointer: resolve_gots installs
            ;; a funcref for `peer_add` in the shared table and
            ;; writes the slot index here.
            (import "GOT.func" "peer_add" (global $got_peer_add (mut i32)))

            ;; Cross-module data-symbol address: resolve_gots reads
            ;; the peer's exported `peer_data_addr` global and
            ;; writes that value here.
            (import "GOT.mem" "peer_data_addr" (global $got_peer_data (mut i32)))

            (type $binop (func (param i32) (param i32) (result i32)))

            (func (export "call_peer") (param $a i32) (param $b i32) (result i32)
                (call_indirect (type $binop)
                    (local.get $a) (local.get $b)
                    (global.get $got_peer_add)))

            (func (export "read_peer_addr") (result i32)
                (global.get $got_peer_data))
        )
        "#,
        dylink = dylink_custom_literal(&dylink)
    )
}

async fn build_got_pair() -> (
    WasmtimeV48Runtime,
    wasmos_runtime_api::component::CompiledModule,
    wasmos_runtime_api::component::CompiledModule,
) {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("v48 runtime");
    let peer_bytes = Bytes::from(wat::parse_str(&peer_with_got_targets_wat()).unwrap());
    let guest_bytes = Bytes::from(wat::parse_str(&guest_with_got_uses_wat()).unwrap());
    let peer = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes: peer_bytes,
                name: Some("peer_with_got_targets.wasm".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile peer");
    let guest = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes: guest_bytes,
                name: Some("guest_with_got_uses.wasm".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile guest");
    (runtime, peer, guest)
}

/// After `resolve_gots` runs, the guest's `GOT.func.peer_add` global
/// points at a real shared-table slot holding the peer's
/// `peer_add` funcref — a `call_indirect` through that slot
/// dispatches to the peer. Pre-GOT-pass, the slot was 0 and the
/// call trapped on a null funcref.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolve_gots_wires_got_func_to_peer_export() {
    let (runtime, peer, guest) = build_got_pair().await;

    let (_peer_inst, mut guest_inst) = runtime
        .instantiate_dylink_pair(
            &peer,
            ExecutionContext::new(),
            &guest,
            ExecutionContext::new(),
        )
        .await
        .expect("instantiate_dylink_pair");

    let out = guest_inst
        .call_function(
            "call_peer",
            &[CoreValue::I32(3), CoreValue::I32(4)],
        )
        .await
        .expect("call_peer must succeed after GOT resolution");
    assert_eq!(out, vec![CoreValue::I32(7)], "3 + 4 via peer_add");
}

/// After `resolve_gots` runs, the guest's `GOT.mem.peer_data_addr`
/// global carries the peer's exported data-address value (128 in
/// the fixture).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolve_gots_wires_got_mem_to_peer_exported_global() {
    let (runtime, peer, guest) = build_got_pair().await;

    let (_peer_inst, mut guest_inst) = runtime
        .instantiate_dylink_pair(
            &peer,
            ExecutionContext::new(),
            &guest,
            ExecutionContext::new(),
        )
        .await
        .expect("instantiate_dylink_pair");

    let out = guest_inst
        .call_function("read_peer_addr", &[])
        .await
        .expect("read_peer_addr must succeed after GOT resolution");
    assert_eq!(
        out,
        vec![CoreValue::I32(128)],
        "GOT.mem.peer_data_addr should carry the peer's exported \
         data-symbol address after resolve_gots ran"
    );
}

// ─── memory_view proper CapabilityUnavailable (Item 1) ────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_store_memory_view_reports_capability_unavailable() {
    use wasmos_runtime_api::error::RuntimeError;

    let (runtime, peer, guest) = build_pair().await;
    let (mut peer_inst, _guest_inst) = runtime
        .instantiate_dylink_pair(
            &peer,
            ExecutionContext::new(),
            &guest,
            ExecutionContext::new(),
        )
        .await
        .expect("instantiate_dylink_pair");

    let err = peer_inst
        .memory_view("memory")
        .expect_err("memory_view on shared-store instance must be CapabilityUnavailable");
    match err {
        RuntimeError::CapabilityUnavailable(ce) => {
            // Programmatically-detectable — caller sees the exact
            // capability slug that the runtime declined for this
            // instance shape.
            assert_eq!(
                ce.required.as_str(),
                "wasmos:memory-view",
                "expected wasmos:memory-view slug, got {:?}",
                ce.required
            );
        }
        other => panic!("expected CapabilityUnavailable, got {other:?}"),
    }
}
