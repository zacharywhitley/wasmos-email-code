//! Portable adapter — thin translation layer between the portable
//! `wasmos:runtime/*` frontend and the CM-level host contracts
//! (`wasmcm:host/component-runtime`, `wasmos:host/*`).
//!
//! # Composition
//!
//! adapter-wasm-cm imports `wasmcm:host/component-runtime` (any
//! wasmcm-cm-host-* implementation satisfies it) plus the ADR-0004
//! Layer-1 uniform primitives `wasmos:host/http`, `wasmos:host/timers`,
//! and `wasmos:host/http-streaming`. It re-exports the portable
//! `wasmos:runtime/component-model`, `wasmos:runtime/info`,
//! `wasmos:runtime/http`, `wasmos:runtime/timers`, and
//! `wasmos:runtime/http-streaming` capabilities.
//!
//! # Build path
//!
//! Built via bare `cargo build --target wasm32-unknown-unknown` +
//! `wasm-tools component new` — NOT `cargo component build`. Streaming
//! Layer-2 needs the `wit_stream::new` / `wit_future::new` /
//! `spawn_local` shapes only wit-bindgen 0.60 provides; cargo-component
//! 0.21.1 pins wit-bindgen 0.41 internally so we bypass it. The
//! two-step recipe lives in the workspace justfile under
//! `build-adapter-wasm-cm`.

#![allow(
    missing_docs,
    unsafe_code,
    unsafe_op_in_unsafe_fn,
    clippy::all,
    clippy::pedantic
)]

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
// only apply on the wasm32 target.
#[cfg(target_family = "wasm")]
#[used]
#[unsafe(link_section = "wasmos-provider-manifest")]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// The full component lives under a `#[cfg(target_family = "wasm")]`
// module so host-side `cargo check` still succeeds without needing to
// codegen wit-bindgen bindings. Every symbol below only exists on the
// wasm target — that's exactly where the cdylib output matters.
#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });

    use exports::wasmos::runtime::component_model::{
        self as export_component_model, Capability as PortableCapability, ComponentBorrow, Error,
        Guest as ComponentModelGuest, GuestComponent, GuestInstance, Value as PortableValue,
    };
    use exports::wasmos::runtime::http::{
        Guest as HttpGuest, Request as ExportedRequest, Response as ExportedResponse,
    };
    use exports::wasmos::runtime::http_streaming::{
        Guest as HttpStreamingGuest, StreamingRequest as ExportedStreamingRequest,
        StreamingResponse as ExportedStreamingResponse,
    };
    use exports::wasmos::runtime::info::{Guest as InfoGuest, RuntimeInfo};
    use exports::wasmos::runtime::timers::Guest as TimersGuest;
    use exports::wasmos::runtime::websocket::{
        Connection as ExportedConnection, Frame as ExportedFrame, Guest as WebsocketGuest,
        GuestConnection,
    };
    use tegmentum::common::errors::ErrorCategory;
    use wasmcm::host::component_runtime as cr;
    use wasmcm::host::core_engine as ce;
    use wasmos::host::http as host_http;
    use wasmos::host::http_streaming as host_streaming;
    use wasmos::host::timers as host_timers;
    use wasmos::host::websocket as host_ws;
    use wasmos::runtime::core::Runtime as PortableRuntime;
    use wit_bindgen::rt::async_support::StreamResult;
    use wit_bindgen::{StreamReader, spawn_local};

    fn err(category: ErrorCategory, message: impl Into<String>) -> Error {
        Error {
            category,
            message: message.into(),
        }
    }

    // --------------------------------------------------------------------
    // Value / Capability translation between portable and CM-host shapes.
    // Same 7-arm shape, but wit-bindgen generates distinct Rust types per
    // interface — so we translate directly.
    // --------------------------------------------------------------------

    fn portable_val_to_cr(v: PortableValue) -> cr::Value {
        match v {
            PortableValue::VI32(x) => cr::Value::VI32(x),
            PortableValue::VI64(x) => cr::Value::VI64(x),
            PortableValue::VF32(x) => cr::Value::VF32(x),
            PortableValue::VF64(x) => cr::Value::VF64(x),
            PortableValue::VString(s) => cr::Value::VString(s),
            PortableValue::VBytes(b) => cr::Value::VBytes(b),
            PortableValue::VNull => cr::Value::VNull,
            // v-canonical was added to wasmos:runtime@0.3.0 to carry
            // structured values (record / variant / enum / list<T>)
            // as canonical-ABI byte-frames. wasmcm:host/component-
            // runtime.value doesn't yet have the mirroring case, so
            // we can't 1:1 forward. For now: pass through as v-bytes
            // (opencv-loader's internal calls to opencv are typed —
            // the loader's OWN exports are primitives-only, which is
            // the surface adapter-wasm-cm's caller ever sees). If the
            // caller passes structured data, the underlying typed
            // call will interpret the bytes; a real fix bumps
            // wasmcm:host/component-runtime to expose v-canonical.
            PortableValue::VCanonical(b) => cr::Value::VBytes(b),
        }
    }

    fn cr_val_to_portable(v: cr::Value) -> PortableValue {
        match v {
            cr::Value::VI32(x) => PortableValue::VI32(x),
            cr::Value::VI64(x) => PortableValue::VI64(x),
            cr::Value::VF32(x) => PortableValue::VF32(x),
            cr::Value::VF64(x) => PortableValue::VF64(x),
            cr::Value::VString(s) => PortableValue::VString(s),
            cr::Value::VBytes(b) => PortableValue::VBytes(b),
            cr::Value::VNull => PortableValue::VNull,
        }
    }

    fn portable_cap_to_cr(c: PortableCapability) -> cr::Capability {
        cr::Capability {
            name: c.name,
            scope: c.scope,
        }
    }

    // --------------------------------------------------------------------
    // core-engine.error / cr.error carry the same shape but wit-bindgen
    // generates distinct types. Both consume the tegmentum:common error
    // vocabulary indirectly; map arm-by-arm to a portable Error carrying an
    // ErrorCategory + message.
    // --------------------------------------------------------------------

    fn ce_error_to_portable(e: ce::Error) -> Error {
        match e {
            ce::Error::Malformed(m) => {
                err(ErrorCategory::InvalidArgument, format!("malformed: {m}"))
            }
            ce::Error::Invalid(m) => err(ErrorCategory::InvalidArgument, format!("invalid: {m}")),
            ce::Error::Unlinkable(m) => {
                err(ErrorCategory::InvalidArgument, format!("unlinkable: {m}"))
            }
            ce::Error::Uninstantiable(m) => err(
                ErrorCategory::InvalidArgument,
                format!("uninstantiable: {m}"),
            ),
            ce::Error::Compile(m) => err(ErrorCategory::InvalidArgument, format!("compile: {m}")),
            ce::Error::Trap(_) => err(ErrorCategory::Internal, "trap".to_string()),
            ce::Error::UnsupportedFeature(m) => err(
                ErrorCategory::Unsupported,
                format!("unsupported-feature: {m}"),
            ),
            ce::Error::InvalidHandle => err(ErrorCategory::NotFound, "invalid-handle".to_string()),
            ce::Error::Io(m) => err(ErrorCategory::Io, format!("io: {m}")),
        }
    }

    // --------------------------------------------------------------------
    // Component resource — wraps a component handle from the host.
    // --------------------------------------------------------------------

    pub(super) struct ComponentRes {
        inner: cr::Component,
    }

    impl GuestComponent for ComponentRes {
        fn from_bytes(
            _rt: &PortableRuntime,
            bytes: Vec<u8>,
        ) -> Result<export_component_model::Component, Error> {
            let c = cr::compile(&bytes).map_err(ce_error_to_portable)?;
            Ok(export_component_model::Component::new(ComponentRes {
                inner: c,
            }))
        }

        fn export_names(&self) -> Vec<String> {
            cr::component_export_names(&self.inner)
        }
    }

    // --------------------------------------------------------------------
    // Instance resource — wraps an instance handle from the host.
    // --------------------------------------------------------------------

    pub(super) struct InstanceRes {
        inner: cr::Instance,
    }

    impl GuestInstance for InstanceRes {
        fn from_component(
            _rt: &PortableRuntime,
            component: ComponentBorrow<'_>,
            caps: Vec<PortableCapability>,
        ) -> Result<export_component_model::Instance, Error> {
            let cr_caps: Vec<cr::Capability> = caps.into_iter().map(portable_cap_to_cr).collect();
            let component: &ComponentRes = component.get();
            let i = cr::instantiate(&component.inner, &cr_caps).map_err(ce_error_to_portable)?;
            Ok(export_component_model::Instance::new(InstanceRes {
                inner: i,
            }))
        }

        fn invoke(
            &self,
            export_name: String,
            args: Vec<PortableValue>,
        ) -> Result<Vec<PortableValue>, Error> {
            let cr_args: Vec<cr::Value> = args.into_iter().map(portable_val_to_cr).collect();
            let results =
                cr::invoke(&self.inner, &export_name, &cr_args).map_err(ce_error_to_portable)?;
            Ok(results.into_iter().map(cr_val_to_portable).collect())
        }

        // Phase 4 (wasip3-plan §5.1 Option A): async sibling of `invoke`.
        // wit-bindgen 0.60 (adapter-wasm-cm's pin, via the async-spawn
        // feature) surfaces `async func` on a resource as a real
        // `async fn(&self, ...)` — unlike wit-bindgen 0.41 in the other
        // adapters which emits an associated fn taking `InstanceBorrow`.
        // Delegates to sync `invoke` — wasm-cm has no native async
        // primitive today, so async intent collapses to blocking here.
        async fn invoke_async(
            &self,
            export_name: String,
            args: Vec<PortableValue>,
        ) -> Result<Vec<PortableValue>, Error> {
            self.invoke(export_name, args)
        }
    }

    // --------------------------------------------------------------------
    // Top-level Guest
    // --------------------------------------------------------------------

    pub(super) struct Adapter;

    impl ComponentModelGuest for Adapter {
        type Component = ComponentRes;
        type Instance = InstanceRes;
    }

    const FEATURES: &[&str] = &["component-model", "http-streaming"];

    impl InfoGuest for Adapter {
        fn get_info() -> RuntimeInfo {
            RuntimeInfo {
                name: "wasm-cm".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                features: FEATURES.iter().map(|s| (*s).into()).collect(),
            }
        }

        fn supports(feature: String) -> bool {
            FEATURES.contains(&feature.as_str())
        }
    }

    // --------------------------------------------------------------------
    // ADR-0004 Layer 2 — capability semantics live in adapter-wasm-cm.wasm.
    // `TimersGuest`, `HttpGuest`, and `HttpStreamingGuest` are the ONE
    // wasm impl per capability that every backend uses; they call through
    // the uniform Layer-1 `wasmos:host/*` primitives that every wasm-cm
    // host provides.
    // --------------------------------------------------------------------

    /// Default end-to-end HTTP timeout when the caller passes 0. Matches
    /// the ADR-0003 §MVP ceiling.
    const DEFAULT_HTTP_TIMEOUT_NANOS: u64 = 30_000_000_000;

    /// Body-size ceiling for both request and response in the buffered
    /// MVP. Streaming lifts this in the follow-up capability sibling
    /// (ADR-0003 §Streaming).
    const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

    /// Body-pump buffer size for the streaming Layer-2 pumps. Matches
    /// the buffer size used by wasi-p3 cli-cm / filesystem-cm stream
    /// loops per docs/wit-bindgen-stream-returns.md §7.
    const CHUNK_BUFFER_BYTES: usize = 4096;

    // wasmos:runtime/timers — thin translation into wasmos:host/timers.
    // The Error type on both sides is the same underlying
    // `tegmentum:common/errors::error` record (wit-bindgen aliases both
    // import-site and export-site `Error`s back to that single Rust type),
    // so no arm-mapping is needed.
    impl TimersGuest for Adapter {
        fn wait_for_nanos(nanos: u64) -> Result<(), Error> {
            host_timers::wait_for_nanos(nanos)
        }
        fn wait_until_nanos(deadline_monotonic_ns: u64) -> Result<(), Error> {
            host_timers::wait_until_nanos(deadline_monotonic_ns)
        }
    }

    // wasmos:runtime/http — bindings-only translation over
    // wasmos:host/http::fetch. Bodies are buffered on both sides
    // (list<u8> at the WIT layer, not stream — the MVP is buffered per
    // ADR-0003 §Streaming). Enforces the 16 MiB body cap and substitutes
    // the 30s default timeout when the caller passes 0.
    impl HttpGuest for Adapter {
        fn fetch(req: ExportedRequest) -> Result<ExportedResponse, Error> {
            if req.body.len() > MAX_BODY_BYTES {
                return Err(err(
                    ErrorCategory::InvalidArgument,
                    format!(
                        "request body exceeds {} MiB cap (was {} bytes)",
                        MAX_BODY_BYTES / (1024 * 1024),
                        req.body.len()
                    ),
                ));
            }

            let timeout_ns = if req.timeout_ns == 0 {
                DEFAULT_HTTP_TIMEOUT_NANOS
            } else {
                req.timeout_ns
            };

            let host_req = host_http::Request {
                method: req.method,
                url: req.url,
                headers: req.headers,
                body: req.body,
                timeout_ns,
            };

            let host_resp = host_http::fetch(&host_req)?;

            if host_resp.body.len() > MAX_BODY_BYTES {
                return Err(err(
                    ErrorCategory::ResourceExhausted,
                    format!(
                        "response body exceeds {} MiB cap (was {} bytes)",
                        MAX_BODY_BYTES / (1024 * 1024),
                        host_resp.body.len()
                    ),
                ));
            }

            Ok(ExportedResponse {
                status: host_resp.status,
                headers: host_resp.headers,
                body: host_resp.body,
            })
        }
    }

    // wasmos:runtime/http-streaming — ADR-0003 §Streaming Layer-2 impl.
    // Bridges the caller's `stream<u8>` request body into the Layer-1
    // primitive's request stream, then pumps the Layer-1 response body
    // stream into the returned response stream. Both pumps run under
    // `spawn_local`; body-buffer allocation is threaded through
    // read/write per docs/wit-bindgen-stream-returns.md §2 + §7.
    impl HttpStreamingGuest for Adapter {
        async fn fetch(
            req: ExportedStreamingRequest,
            req_body: StreamReader<u8>,
        ) -> Result<ExportedStreamingResponse, Error> {
            let timeout_ns = if req.timeout_ns == 0 {
                DEFAULT_HTTP_TIMEOUT_NANOS
            } else {
                req.timeout_ns
            };

            // -- Request body pump ------------------------------------
            // Bridge the caller's stream<u8> into a fresh stream<u8> we
            // hand to Layer 1. spawn_local drives the pump; the caller's
            // reader is moved in. `write_all` accepts and returns a
            // `Vec<u8>` (any unwritten tail is returned) — we reset and
            // reuse the buffer per loop iteration for allocation
            // stability.
            let (mut host_req_body_w, host_req_body_r) = wit_stream::new::<u8>();
            spawn_local(async move {
                let mut r = req_body;
                let mut buf: Vec<u8> = Vec::new();
                loop {
                    if buf.len() == buf.capacity() {
                        buf.reserve(CHUNK_BUFFER_BYTES);
                    }
                    let (status, filled) = r.read(buf).await;
                    buf = filled;
                    if !buf.is_empty() {
                        buf = host_req_body_w.write_all(buf).await;
                        buf.clear();
                    }
                    if matches!(status, StreamResult::Dropped | StreamResult::Cancelled) {
                        break;
                    }
                }
            });

            // -- Layer-1 fetch (async) --------------------------------
            let host_req = host_streaming::StreamingRequest {
                method: req.method,
                url: req.url,
                headers: req.headers,
                timeout_ns,
            };
            let host_resp = host_streaming::fetch(host_req, host_req_body_r)
                .await
                .map_err(|e| err(e.category, e.message))?;

            // -- Response body pump -----------------------------------
            // Build the caller-facing stream<u8> and drive it from the
            // Layer-1 response body reader. spawn_local outlives this
            // function; the guest keeps polling the reader until EOF.
            let (mut resp_body_w, resp_body_r) = wit_stream::new::<u8>();
            spawn_local(async move {
                let mut r = host_resp.body;
                let mut buf: Vec<u8> = Vec::new();
                loop {
                    if buf.len() == buf.capacity() {
                        buf.reserve(CHUNK_BUFFER_BYTES);
                    }
                    let (status, filled) = r.read(buf).await;
                    buf = filled;
                    if !buf.is_empty() {
                        buf = resp_body_w.write_all(buf).await;
                        buf.clear();
                    }
                    if matches!(status, StreamResult::Dropped | StreamResult::Cancelled) {
                        // ADR-0003 §Streaming truncation contract: mid-
                        // body errors surface via the stream half, not
                        // the returned result. Cancelled = truncation;
                        // Dropped = clean EOF. Breaking here leaves the
                        // reader to see the same discriminant on its
                        // next read.
                        break;
                    }
                }
            });

            Ok(ExportedStreamingResponse {
                status: host_resp.status,
                headers: host_resp.headers,
                body: resp_body_r,
            })
        }
    }

    // --------------------------------------------------------------------
    // ADR-0007 Layer-2 — WebSocket capability semantics.
    //
    // Frame semantics are preserved verbatim (text/binary) across the
    // wasmos:runtime/websocket <-> wasmos:host/websocket boundary. This
    // adapter holds the guest-facing `connection` resource and forwards
    // every method to the Layer-1 primitive's `connection` resource,
    // stored inline on the wrapper. Error carriers on both sides share
    // the tegmentum:common `error` record so no per-arm mapping is
    // needed — wit-bindgen aliases both types to a single Rust type.
    // --------------------------------------------------------------------

    /// Guest-facing `connection` resource. Owns a Layer-1
    /// `wasmos:host/websocket::Connection` — the sync-shaped native
    /// primitive host implementation lives behind that handle. Drop
    /// order flows naturally: dropping the adapter's resource drops
    /// the host's, which closes the socket.
    pub(super) struct WebsocketConnectionRes {
        inner: host_ws::Connection,
    }

    fn frame_export_to_host(f: ExportedFrame) -> host_ws::Frame {
        match f {
            ExportedFrame::Text(s) => host_ws::Frame::Text(s),
            ExportedFrame::Binary(b) => host_ws::Frame::Binary(b),
        }
    }

    fn frame_host_to_export(f: host_ws::Frame) -> ExportedFrame {
        match f {
            host_ws::Frame::Text(s) => ExportedFrame::Text(s),
            host_ws::Frame::Binary(b) => ExportedFrame::Binary(b),
        }
    }

    impl GuestConnection for WebsocketConnectionRes {
        fn open(
            url: String,
            subprotocols: Option<Vec<String>>,
            headers: Option<Vec<(String, Vec<u8>)>>,
        ) -> Result<ExportedConnection, Error> {
            let inner =
                host_ws::Connection::open(&url, subprotocols.as_deref(), headers.as_deref())?;
            Ok(ExportedConnection::new(WebsocketConnectionRes { inner }))
        }

        fn send(&self, f: ExportedFrame) -> Result<(), Error> {
            self.inner.send(&frame_export_to_host(f))
        }

        fn recv(&self) -> Result<ExportedFrame, Error> {
            self.inner.recv().map(frame_host_to_export)
        }

        fn close(&self, code: Option<u16>, reason: Option<String>) -> Result<(), Error> {
            self.inner.close(code, reason.as_deref())
        }
    }

    impl WebsocketGuest for Adapter {
        type Connection = WebsocketConnectionRes;
    }

    export!(Adapter);
}

// Non-wasm host builds compile as an empty crate so IDE / cargo check
// against the workspace still succeeds without wit-bindgen codegen.
#[cfg(not(target_family = "wasm"))]
pub fn _placeholder() {}
