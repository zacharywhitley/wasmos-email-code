//! Endive backend adapter — Layer-2 `wasmos:runtime/websocket`
//! re-export over the Layer-1 uniform `wasmos:host/websocket`
//! primitive per ADR-0007 §Rollout step 6.
//!
//! ## What this crate is
//!
//! A componentized `.wasm` adapter that an Endive-based host loads.
//! Endive is a pure-JVM core-Wasm engine; the JVM/webassembly4j side
//! supplies the Layer-1 `wasmos:host/*` primitives (via
//! `webassembly4j-bindgen`-generated Java host functions), and this
//! adapter re-exports the Layer-2 `wasmos:runtime/*` capabilities.
//! See `wit/world.wit` for the full context on the JVM integration
//! chain.
//!
//! ## What this crate does
//!
//! A single WIT world: `import wasmos:host/websocket@0.1.0;
//! export wasmos:runtime/websocket@0.3.0;`. The body is a bindings-only
//! field copy that preserves frame variants (text / binary) and the
//! error taxonomy verbatim across the boundary — same shape as
//! `adapter-wamr`'s WebsocketGuest impl (commit b66de6c) and
//! `adapter-wasm-cm`'s Layer-2 canonical delegation.

// wit-bindgen expansion in bindings.rs. See workspace Cargo.toml
// [workspace.lints.rust] block.
#![allow(unsafe_code)]

// -- provider-manifest custom-section carrier ---------------------------
// ADR 0001 (Decided #3): the resolver reads `wasmos-provider-manifest`
// bytes from whichever carrier the adapter ships them in. For a .wasm
// adapter that carrier is a custom section on the produced module.
// Rust's `#[link_section]` on the wasm32 target places `static` bytes
// verbatim into a Wasm custom section whose name is the section name
// (`wasmos-provider-manifest`); `#[used]` blocks dead-code elimination.
// The bytes are the byte-for-byte contents of `provider-manifest.json`
// at the crate root, which is the human-editable ground truth mirrored
// in Cargo.toml's `[package.metadata.wasmos-provider-manifest]` block.
//
// Gated on `target_family = "wasm"` because `link_section` on macOS /
// ELF hosts wants a segment,section pair; the custom-section semantics
// only apply on the wasm target. Mirrors the gate in adapter-wamr /
// adapter-wasm-cm so `cargo build --workspace` succeeds on native
// hosts.
#[cfg(target_family = "wasm")]
#[used]
#[unsafe(link_section = "wasmos-provider-manifest")]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. On native hosts
// (macOS / Linux workspace builds), leaving the crate empty avoids the
// cdylib link step trying to resolve wasm-only imports like
// `wasmos:host/websocket`. Mirrors the gate in adapter-wamr /
// adapter-wasm-cm so `cargo build --workspace` succeeds.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks
        // up src/bindings.rs even though we're nested inside
        // `mod component`.
        include!("bindings.rs");
    }

    use bindings::exports::wasmos::runtime::websocket::{
        Connection as ExportedWsConnection, Frame as ExportedWsFrame,
        Guest as WebsocketGuest, GuestConnection as WsGuestConnection,
    };
    // wasmos:host/websocket — Layer-1 uniform WebSocket primitive per
    // ADR-0007. The JVM/Endive host provides the native side via
    // webassembly4j's `endive4j-provider` with generated bindings
    // over `java.net.http.HttpClient.newWebSocketBuilder()`. This
    // adapter's Layer-2 impl is a bindings-only field copy that
    // preserves frame variants (text/binary) verbatim — identical
    // to adapter-wamr's shape (commit b66de6c) and adapter-wasm-cm's
    // Layer-2 delegation.
    use bindings::wasmos::host::websocket as host_ws;
    use bindings::wasmos::runtime::types::Error;

    // ----------------------------------------------------------------
    // Top-level Guest — nothing but websocket in scope for this
    // landing (ADR-0007 §Rollout step 6).
    // ----------------------------------------------------------------

    struct Component;

    // -----------------------------------------------------------------
    // wasmos:runtime/websocket — bindings-only Layer-2 translation over
    // `wasmos:host/websocket` per ADR-0007. Mirrors adapter-wasm-cm's
    // WebsocketGuest impl (Layer-2 canonical) and adapter-wamr's
    // websocket wiring (Layer-3 perf-native adapter over the SAME
    // Layer-1 primitive per ADR-0004).
    //
    // Frame semantics (text/binary) are preserved verbatim across the
    // wasmos:runtime/websocket <-> wasmos:host/websocket boundary. The
    // Error type on both sides ultimately aliases to
    // `tegmentum::common::errors::Error`, so no arm-mapping is needed
    // — wit-bindgen aliases both to a single Rust type.
    //
    // No body-size / handshake-timeout constants here: the v1 Layer-3
    // WIT dropped `timeout-ns` from `open` (hosts apply a default
    // handshake timeout; callers layer their own via
    // `wasmos:runtime/timers`), and frame semantics rely on the
    // underlying JVM `HttpClient` WebSocket implementation's
    // per-frame limits at the Layer-1 side.
    // -----------------------------------------------------------------

    /// Guest-facing `wasmos:runtime/websocket.connection` resource.
    /// Wraps the Layer-1 `wasmos:host/websocket::Connection` handle.
    /// Dropping this resource drops the inner handle, which closes the
    /// underlying socket via the Endive host's
    /// `[resource-drop]connection` hook.
    pub struct WebsocketConnectionRes {
        inner: host_ws::Connection,
    }

    fn ws_frame_export_to_host(f: ExportedWsFrame) -> host_ws::Frame {
        match f {
            ExportedWsFrame::Text(s) => host_ws::Frame::Text(s),
            ExportedWsFrame::Binary(b) => host_ws::Frame::Binary(b),
        }
    }

    fn ws_frame_host_to_export(f: host_ws::Frame) -> ExportedWsFrame {
        match f {
            host_ws::Frame::Text(s) => ExportedWsFrame::Text(s),
            host_ws::Frame::Binary(b) => ExportedWsFrame::Binary(b),
        }
    }

    impl WsGuestConnection for WebsocketConnectionRes {
        fn open(
            url: String,
            subprotocols: Option<Vec<String>>,
            headers: Option<Vec<(String, Vec<u8>)>>,
        ) -> Result<ExportedWsConnection, Error> {
            let inner =
                host_ws::Connection::open(&url, subprotocols.as_deref(), headers.as_deref())?;
            Ok(ExportedWsConnection::new(WebsocketConnectionRes { inner }))
        }

        fn send(&self, f: ExportedWsFrame) -> Result<(), Error> {
            self.inner.send(&ws_frame_export_to_host(f))
        }

        fn recv(&self) -> Result<ExportedWsFrame, Error> {
            self.inner.recv().map(ws_frame_host_to_export)
        }

        fn close(&self, code: Option<u16>, reason: Option<String>) -> Result<(), Error> {
            self.inner.close(code, reason.as_deref())
        }
    }

    impl WebsocketGuest for Component {
        type Connection = WebsocketConnectionRes;
    }

    // Features THIS adapter advertises. Websocket is the ONE capability
    // in scope for the ADR-0007 §Rollout step-6 landing; the rest of
    // `wasmos:runtime` is deliberately not yet exported by this crate's
    // world. The FEATURES constant is retained as the ground truth
    // string list a future `wasmos:runtime/info` impl on this adapter
    // will return from `info.get-info` (and matches the `provides` /
    // `enhanced-by` entries in `provider-manifest.json`).
    #[allow(dead_code)]
    const FEATURES: &[&str] = &[
        // Frame-buffered WebSocket (ADR-0007 Layer-2) via
        // `wasmos:host/websocket`. The Endive host provides the
        // primitive on the JVM side with
        // `java.net.http.HttpClient.newWebSocketBuilder()`; this
        // adapter's Layer-2 impl is a bindings-only field copy that
        // preserves frame variants and error taxonomy verbatim.
        // Embedders wiring adapter-endive against a host that omits
        // `wasmos:host/websocket` will fail linking, not silently
        // succeed — matching adapter-wamr's contract.
        "websocket",
    ];

    bindings::export!(Component with_types_in bindings);

} // mod component
