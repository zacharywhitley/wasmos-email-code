//! Wiring smoke tests for the host bindings.
//!
//! These tests exercise everything that does NOT require a compiled
//! guest component:
//!
//! * `add_to_linker` runs without an engine complaint.
//! * A `Store<HostCrdt>` can be created and hand-side-invoked; the
//!   host trait methods produce documents against a live registered
//!   provider.
//! * The resource-table cast trick (bindgen marker `Resource<Document>`
//!   ⇄ stored `Resource<DocEntry>`) round-trips cleanly.
//! * Container-handle open + get/set/keys/len dispatch to the boxed
//!   provider through the same table indirection.
//!
//! Full guest-component integration lives in a follow-up: it needs a
//! separate `wit-bindgen`-scaffolded guest crate plus a toolchain
//! that can compile it to `.wasm`. Deferred.

use std::sync::Arc;

use wasmos_crdt_host::{bindings, HostCrdt};
use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_registry::{CrdtRegistry, RankHint};
use wasmtime::component::{Linker, Resource};
use wasmtime::{Config, Engine, Store};

use bindings::wasmos::crdt::doc::HostDocument;
use bindings::wasmos::crdt::map_ops::HostMapHandle;
use bindings::wasmos::crdt::text_ops::HostTextHandle;
use bindings::wasmos::crdt::types::{
    BootstrapMode as WitBootstrapMode, DocConfig as WitDocConfig, Value as WitValue,
};

/// Build an engine with the component model enabled — the common
/// dance every wasmtime component-model consumer performs.
fn engine() -> Engine {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    Engine::new(&cfg).expect("engine with component-model enabled")
}

/// Build a registry with a real Loro provider registered.
fn registry_with_loro() -> Arc<CrdtRegistry> {
    let mut reg = CrdtRegistry::new();
    reg.register(Arc::new(LoroProvider::new()), RankHint::Prefer);
    Arc::new(reg)
}

#[test]
fn add_to_linker_wires_every_interface_once() {
    let engine = engine();
    let mut linker: Linker<HostCrdt> = Linker::new(&engine);
    wasmos_crdt_host::add_to_linker(&mut linker).expect("add_to_linker succeeds");
    // A second call would error (duplicate registration) — that's the
    // standard wasmtime linker contract; asserting it here proves the
    // first call actually claimed every interface slot.
    let err = wasmos_crdt_host::add_to_linker(&mut linker)
        .expect_err("second add_to_linker must fail on duplicate");
    let msg = format!("{err}");
    assert!(
        msg.contains("wasmos:crdt") || msg.contains("conflict") || msg.contains("already"),
        "unexpected duplicate-registration message: {msg}",
    );
}

#[test]
fn store_carries_host_crdt_with_populated_registry() {
    let engine = engine();
    let host = HostCrdt::new(registry_with_loro());
    let store = Store::new(&engine, host);
    assert_eq!(
        store.data().registry.provider_ids(),
        vec!["loro".to_string()]
    );
}

#[test]
fn host_document_new_returns_a_working_resource() {
    let mut host = HostCrdt::new(registry_with_loro());
    let doc = (&mut host).new(WitDocConfig {
        document_id: "doc-under-test".into(),
        provider_id: Some("loro".into()),
        peer_id: None,
        bootstrap: WitBootstrapMode::Auto,
    });
    // Identity accessors reflect what the provider stamped.
    let id = HostDocument::document_id(&mut &mut host, dup_doc(&doc));
    assert_eq!(id, "doc-under-test");
    let pid = HostDocument::provider_id(&mut &mut host, dup_doc(&doc));
    assert_eq!(pid, "loro");
    let peer = HostDocument::peer_id(&mut &mut host, dup_doc(&doc));
    assert_eq!(peer.len(), 8, "loro peer-id is 8 bytes (u64 LE)");
    // Round-trip drop.
    HostDocument::drop(&mut &mut host, doc).expect("clean drop");
}

#[test]
fn poisoned_document_still_reports_fallback_identity() {
    // Register a fresh registry with NO providers so `open` fails
    // deterministically.
    let host_reg = Arc::new(CrdtRegistry::new());
    let mut host = HostCrdt::new(host_reg);
    let doc = (&mut host).new(WitDocConfig {
        document_id: "unreachable-doc".into(),
        provider_id: Some("loro".into()),
        peer_id: None,
        bootstrap: WitBootstrapMode::Auto,
    });
    // The constructor cannot fail — the doc exists but is poisoned.
    let id = HostDocument::document_id(&mut &mut host, dup_doc(&doc));
    assert_eq!(id, "unreachable-doc");
    let pid = HostDocument::provider_id(&mut &mut host, dup_doc(&doc));
    assert_eq!(pid, "loro");
    let peer = HostDocument::peer_id(&mut &mut host, dup_doc(&doc));
    assert!(peer.is_empty());
    // The first fallible method surfaces the underlying error.
    let err = HostDocument::apply_delta(&mut &mut host, dup_doc(&doc), vec![0u8; 16])
        .expect_err("poisoned doc should error on apply_delta");
    let msg = format!("{err:?}");
    // Provider-not-registered surfaces via OpenError → Io wrapping.
    assert!(msg.contains("Io") || msg.contains("MissingGrant"));
    HostDocument::drop(&mut &mut host, doc).expect("clean drop");
}

#[test]
fn map_handle_round_trips_a_value() {
    let mut host = HostCrdt::new(registry_with_loro());
    let doc = (&mut host).new(WitDocConfig {
        document_id: "roundtrip-doc".into(),
        provider_id: Some("loro".into()),
        peer_id: None,
        bootstrap: WitBootstrapMode::Auto,
    });
    let handle = HostMapHandle::open(&mut &mut host, dup_doc(&doc), vec!["config".into()])
        .expect("open map at root/config");
    HostMapHandle::set(
        &mut &mut host,
        dup_map(&handle),
        "greeting".into(),
        WitValue::String("hello".into()),
    )
    .expect("set greeting");
    let got = HostMapHandle::get(&mut &mut host, dup_map(&handle), "greeting".into())
        .expect("greeting present");
    match got {
        WitValue::String(s) => assert_eq!(s, "hello"),
        other => panic!("expected string value, got {other:?}"),
    }
    let keys = HostMapHandle::keys(&mut &mut host, dup_map(&handle));
    assert_eq!(keys, vec!["greeting".to_string()]);
    let len = HostMapHandle::len(&mut &mut host, dup_map(&handle));
    assert_eq!(len, 1);
    HostMapHandle::delete(&mut &mut host, dup_map(&handle), "greeting".into())
        .expect("delete greeting");
    assert_eq!(HostMapHandle::len(&mut &mut host, dup_map(&handle)), 0);
    HostMapHandle::drop(&mut &mut host, handle).expect("clean handle drop");
    HostDocument::drop(&mut &mut host, doc).expect("clean doc drop");
}

#[test]
fn text_handle_writes_and_reads_utf8() {
    let mut host = HostCrdt::new(registry_with_loro());
    let doc = (&mut host).new(WitDocConfig {
        document_id: "text-doc".into(),
        provider_id: Some("loro".into()),
        peer_id: None,
        bootstrap: WitBootstrapMode::Auto,
    });
    let handle = HostTextHandle::open(&mut &mut host, dup_doc(&doc), vec!["body".into()])
        .expect("open text at root/body");
    HostTextHandle::insert(&mut &mut host, dup_text(&handle), 0, "hi ".into())
        .expect("insert prefix");
    HostTextHandle::insert(&mut &mut host, dup_text(&handle), 3, "there".into())
        .expect("insert suffix");
    let dumped = HostTextHandle::to_string(&mut &mut host, dup_text(&handle));
    assert_eq!(dumped, "hi there");
    HostTextHandle::delete(&mut &mut host, dup_text(&handle), 0, 3).expect("delete prefix");
    let dumped = HostTextHandle::to_string(&mut &mut host, dup_text(&handle));
    assert_eq!(dumped, "there");
    HostTextHandle::drop(&mut &mut host, handle).expect("clean handle drop");
    HostDocument::drop(&mut &mut host, doc).expect("clean doc drop");
}

#[test]
fn state_vector_and_export_state_are_nonempty_after_writes() {
    let mut host = HostCrdt::new(registry_with_loro());
    let doc = (&mut host).new(WitDocConfig {
        document_id: "state-doc".into(),
        provider_id: Some("loro".into()),
        peer_id: None,
        bootstrap: WitBootstrapMode::Auto,
    });
    let handle =
        HostMapHandle::open(&mut &mut host, dup_doc(&doc), vec!["m".into()]).expect("open map");
    HostMapHandle::set(
        &mut &mut host,
        dup_map(&handle),
        "k".into(),
        WitValue::Bool(true),
    )
    .expect("set k");
    let sv = HostDocument::state_vector(&mut &mut host, dup_doc(&doc));
    // Loro's state vector is provider-native bytes; concrete shape is
    // irrelevant — we only assert the wire path is live.
    assert!(
        !sv.is_empty(),
        "state_vector should be nonempty after write"
    );
    let state = HostDocument::export_state(&mut &mut host, dup_doc(&doc));
    assert!(!state.is_empty(), "export_state should be nonempty");
    HostMapHandle::drop(&mut &mut host, handle).expect("clean handle drop");
    HostDocument::drop(&mut &mut host, doc).expect("clean doc drop");
}

// --- Tiny helpers -------------------------------------------------
//
// `Resource<T>` is neither `Copy` nor `Clone`; the direct methods on
// HostDocument / HostMapHandle move the resource in. These helpers
// build a fresh Resource pointing at the same underlying rep, so the
// tests can invoke multiple methods in sequence without pretending
// they own the resource each time.

fn dup_doc(
    r: &Resource<bindings::wasmos::crdt::doc::Document>,
) -> Resource<bindings::wasmos::crdt::doc::Document> {
    Resource::new_own(r.rep())
}

fn dup_map(
    r: &Resource<bindings::wasmos::crdt::map_ops::MapHandle>,
) -> Resource<bindings::wasmos::crdt::map_ops::MapHandle> {
    Resource::new_own(r.rep())
}

fn dup_text(
    r: &Resource<bindings::wasmos::crdt::text_ops::TextHandle>,
) -> Resource<bindings::wasmos::crdt::text_ops::TextHandle> {
    Resource::new_own(r.rep())
}
