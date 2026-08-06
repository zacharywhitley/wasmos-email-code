//! Guest-side component that exercises the `wasmos:crdt` host
//! bindings end-to-end.
//!
//! The single exported [`Guest::run`] opens a document, opens a
//! `["config"]` map + a `["stats"]` counter, writes a handful of
//! values, reads them back, and returns a compact human-readable
//! summary. The host-side test asserts on that summary string, which
//! proves the wasmtime `Linker<HostCrdt>` wiring dispatches every
//! call through to a real live Loro-backed [`CrdtRegistry`].
//!
//! Kept short (well under 100 lines of hand-written code) and
//! deliberately narrow — this is a *wiring proof*, not an exhaustive
//! surface exercise. The `host_wiring.rs` suite already covers every
//! Rust-side path.

#![allow(clippy::pedantic)]

#[allow(warnings)]
mod bindings;

use bindings::wasmos::crdt::counter_ops::CounterHandle;
use bindings::wasmos::crdt::doc::Document;
use bindings::wasmos::crdt::map_ops::MapHandle;
use bindings::wasmos::crdt::types::{BootstrapMode, DocConfig, Value};
use bindings::Guest;

struct Component;

impl Guest for Component {
    fn run(document_id: String) -> String {
        // Pin loro so the host test doesn't have to care which
        // provider the resolver would otherwise pick.
        let doc = Document::new(&DocConfig {
            document_id: document_id.clone(),
            provider_id: Some("loro".to_string()),
            peer_id: None,
            bootstrap: BootstrapMode::Auto,
        });

        // Identity accessors — proves the doc handle is live.
        let seen_id = doc.document_id();
        let seen_provider = doc.provider_id();
        let peer_len = doc.peer_id().len();

        // Round-trip a `["config"]` map.
        let map = match MapHandle::open(&doc, &vec!["config".to_string()]) {
            Ok(m) => m,
            Err(e) => return format!("{{\"error\":\"open map: {e:?}\"}}"),
        };
        if let Err(e) = map.set("log_level", &Value::String("info".to_string())) {
            return format!("{{\"error\":\"set log_level: {e:?}\"}}");
        }
        if let Err(e) = map.set("count", &Value::S64(42)) {
            return format!("{{\"error\":\"set count: {e:?}\"}}");
        }

        let log_level = match map.get("log_level") {
            Some(Value::String(s)) => s,
            other => return format!("{{\"error\":\"log_level read: {other:?}\"}}"),
        };
        let count = match map.get("count") {
            Some(Value::S64(i)) => i,
            other => return format!("{{\"error\":\"count read: {other:?}\"}}"),
        };
        let map_len = map.len();

        // Round-trip a `["stats"]` counter.
        let counter = match CounterHandle::open(&doc, &vec!["stats".to_string()]) {
            Ok(c) => c,
            Err(e) => return format!("{{\"error\":\"open counter: {e:?}\"}}"),
        };
        if let Err(e) = counter.increment(7) {
            return format!("{{\"error\":\"inc: {e:?}\"}}");
        }
        if let Err(e) = counter.decrement(2) {
            return format!("{{\"error\":\"dec: {e:?}\"}}");
        }
        let counter_val = counter.val();

        format!(
            "{{\"document_id\":\"{seen_id}\",\"provider\":\"{seen_provider}\",\"peer_len\":{peer_len},\"map_len\":{map_len},\"log_level\":\"{log_level}\",\"count\":{count},\"counter\":{counter_val}}}"
        )
    }
}

bindings::export!(Component with_types_in bindings);
