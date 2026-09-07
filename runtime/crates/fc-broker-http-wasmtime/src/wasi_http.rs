//! wasi:http-typed variant of the FortuneCookie HTTP broker.
//!
//! Where the [`crate`]-root module ships a hand-shaped facade (a
//! `send-request`-taking-record ABI so guest tests can drive the four
//! FC-0011 gates without the wasi:http resource graph), this module
//! ships the FC-0010 target: a `restricted-outgoing-handler` resource
//! whose `handle` method takes a real
//! [`wasi:http/types.outgoing-request`][ogr] resource and returns a
//! [`wasi:http/types.future-incoming-response`][fir] resource. Guest
//! code uses stock `wit-bindgen`-generated wasi:http bindings — the
//! broker is a drop-in replacement for
//! `wasi:http/outgoing-handler.handle` that additionally enforces the
//! four FC-0011 attenuation gates before the request reaches the
//! outbound transport.
//!
//! [ogr]: https://github.com/WebAssembly/wasi-http/blob/main/wit/types.wit
//! [fir]: https://github.com/WebAssembly/wasi-http/blob/main/wit/types.wit
//!
//! # Flow
//!
//! 1. The embedder builds a [`WasiHttpBrokerHost`] carrying a
//!    [`HttpBrokerHost`] (this crate's template store) and a
//!    [`WasiHttpCtx`] (the wasi:http per-store state).
//! 2. The embedder pre-provisions a handler template with
//!    [`HttpBrokerHost::insert`] — the `OutboundTransport` field on the
//!    template is *ignored* in this variant; the outbound step lives on
//!    the store's [`WasiHttpHooks`] instead.
//! 3. The guest imports both `wasi:http/types` (to construct requests)
//!    and `fortunecookie:broker-http-wasi/wasi-http` (to obtain a
//!    handler). It calls `open-primary`, then `handle(request)`.
//! 4. The host resolves the guest's request through the store's
//!    [`ResourceTable`], reads out method + authority + path, runs the
//!    four FC-0011 gates. On failure returns a
//!    typed `http-error` variant. On success delegates to
//!    [`outgoing_handler::Host::handle`] — that impl builds a
//!    `hyper::Request` and calls
//!    [`WasiHttpHooks::send_request`], which is where the real network
//!    (or a test double) lives.
//!
//! # Body-size gate
//!
//! The wasi:http/types outgoing-request carries its body as a
//! streaming `output-stream` the guest writes into before handing the
//! request off. The broker enforces the `max-body-bytes` cap in two
//! layers so a hostile guest can neither lie about `content-length`
//! nor sidestep it by streaming without one:
//!
//! 1. **Content-length pre-check.** The guest's declared
//!    `content-length` header (if any) is compared against the cap
//!    before the request body is even touched. A declared size over
//!    the cap short-circuits with `http-error::body-too-large` — the
//!    guest is rejected before hyper opens any resource. This is a
//!    fast path only; it never *accepts* a request on the strength of
//!    the header.
//! 2. **Byte-for-byte enforcement.** In every `handle` call, the
//!    outgoing-request's `HyperOutgoingBody` is synchronously drained
//!    and the actual bytes counted. Zero-byte writes, missing
//!    content-length, and lying content-length values are all
//!    irrelevant — only the real byte total is compared against the
//!    cap. If the drained total exceeds the cap the request is
//!    aborted with `http-error::body-too-large` before
//!    [`WasiHttpHooks::send_request`] is ever called, so no over-cap
//!    byte reaches the outbound transport.
//!
//! The drain buffers the body in memory (the same allocation the
//! pure-Rust [`fc_broker_http`] broker uses); guests that stream so
//! much data that buffering matters should also be running under a
//! tight-enough cap to bound the allocation.

#![allow(missing_docs)] // bindgen-generated code lives inside this module.

use std::fmt;

use bytes::Bytes;
use fc_broker::EffectiveGrant;
use fc_broker_http::{HttpBrokerError, RestrictedOutgoingHandler};
use http_body_util::{BodyExt, Full};
use wasmtime::component::{HasData, Linker, Resource, ResourceTable};
use wasmtime_wasi::p2::OutputStream;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_http::p2::bindings::http::outgoing_handler as wasi_outgoing_handler;
use wasmtime_wasi_http::p2::bindings::http::types as wasi_http_types;
use wasmtime_wasi_http::p2::body::{HostOutgoingBody, HyperOutgoingBody, StreamContext};
use wasmtime_wasi_http::p2::types::{HostFutureIncomingResponse, HostOutgoingRequest};
// wasmtime-wasi-http 48 moved these out of `p2::` into the crate
// root (`pub use ctx::*`). Import from the top level.
use wasmtime_wasi_http::{
    default_hooks, WasiHttpCtx, WasiHttpCtxView, WasiHttpHooks, WasiHttpView,
};

use crate::HttpBrokerHost;

// ---------------------------------------------------------------------------
// Generated bindings — the fortunecookie:broker-http-wasi world.
// ---------------------------------------------------------------------------

/// bindgen! surface: mirror of `wit/broker/http-broker.wit` under this
/// crate's own `wit/wasi/` directory. The `with:` map wires the wasi:*
/// imports through `wasmtime-wasi` / `wasmtime-wasi-http`'s already-
/// generated bindings so we do not re-derive resources like
/// `outgoing-request` or `future-incoming-response`.
mod generated {
    wasmtime::component::bindgen!({
        world: "broker-http-wasi-guest",
        path: "wit/wasi",
        // The wasmtime-wasi-http bindings require `T: Send` on
        // add_to_linker so the wasi:http/types resources can move
        // between the store's tokio-driven async task and the sync
        // call site. Propagate that requirement here.
        require_store_data_send: true,
        with: {
            "wasi:http": wasmtime_wasi_http::p2::bindings::http,
            "wasi:io": wasmtime_wasi::p2::bindings::io,
            "wasi:clocks": wasmtime_wasi::p2::bindings::clocks,
            "fortunecookie:broker-http-wasi/wasi-http@0.1.0.restricted-outgoing-handler":
                super::WasiRestrictedOutgoingHandlerResource,
        },
        imports: { default: trappable },
    });
}

use generated::fortunecookie::broker_http_wasi::wasi_http as wit_wasi_http;

/// Re-export of the bindgen-generated world struct for consumers that
/// want to instantiate `broker-http-wasi-guest` components. Real
/// production guests instantiate a different world (e.g. FC-0004's
/// verifier world) and use [`add_to_linker`] to attach the wasi-http
/// interface as an additional import.
pub use generated::BrokerHttpWasiGuest;
pub use wit_wasi_http::HttpError as WasiHttpErrorVariant;

// ---------------------------------------------------------------------------
// Host-side wrapper type for the WIT `restricted-outgoing-handler` resource.
// ---------------------------------------------------------------------------

/// Host-side view of a [`RestrictedOutgoingHandler`] published into a
/// guest's [`wasmtime::component::ResourceTable`] through the wasi:http
/// binding.
///
/// The wrapper keeps the originating [`EffectiveGrant`] alongside the
/// materialised handler so the host can, for example, log the grant's
/// provenance on every request without a second broker round trip. The
/// guest never sees the grant — it only holds the WIT resource handle.
pub struct WasiRestrictedOutgoingHandlerResource {
    inner: RestrictedOutgoingHandler,
    grant: EffectiveGrant,
}

impl fmt::Debug for WasiRestrictedOutgoingHandlerResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasiRestrictedOutgoingHandlerResource")
            .field("handler", &self.inner)
            .finish_non_exhaustive()
    }
}

impl WasiRestrictedOutgoingHandlerResource {
    /// The materialised handler.
    pub fn handler(&self) -> &RestrictedOutgoingHandler {
        &self.inner
    }

    /// The grant that produced this resource.
    pub fn grant(&self) -> &EffectiveGrant {
        &self.grant
    }
}

// ---------------------------------------------------------------------------
// Host state — combines HttpBrokerHost with wasi:http state.
// ---------------------------------------------------------------------------

/// Store data type for the wasi:http-flavoured HTTP broker.
///
/// Bundles this crate's [`HttpBrokerHost`] (template + grant storage)
/// with the wasmtime-wasi-http [`WasiHttpCtx`] and a shared
/// [`ResourceTable`]. The table is shared with the http broker so
/// `restricted-outgoing-handler` resources and wasi:http resources
/// (`outgoing-request`, `future-incoming-response`, `fields`, ...) live
/// in the same address space and cross-reference each other cheaply.
///
/// Embedders that also need the FC-0004 verifier or the fs broker in
/// the same store can either wrap this type inside a bigger aggregate
/// (implementing [`WasiHttpView`] by delegating to the inner
/// `WasiHttpBrokerHost`) or write a bespoke host that carries all four
/// contexts.
///
/// # Custom outbound transport
///
/// The default behaviour uses wasmtime-wasi-http's
/// `default-send-request` — a hyper/rustls-backed real HTTP client.
/// Tests and stubbed embedders install a custom transport by supplying
/// a `Box<dyn WasiHttpHooks + 'static>` at construction time (see
/// [`WasiHttpBrokerHost::with_hooks`]).
pub struct WasiHttpBrokerHost {
    /// The template + grant storage this crate ships. The `transport`
    /// field on the templates is ignored on this variant; the outbound
    /// step lives on the wasi:http `hooks` below.
    broker: HttpBrokerHost,
    /// Shared per-store resource table backing both the wasi:http
    /// resources and this crate's own `restricted-outgoing-handler`
    /// wrappers.
    table: ResourceTable,
    /// Standard wasi:cli / wasi:clocks / wasi:random / wasi:filesystem
    /// state. The guest world only imports `wasi:http/types` +
    /// wasi:io / wasi:clocks / this crate's facade, so most of the
    /// context stays unused, but it must be present because the
    /// `add_to_linker_sync` helper registers every wasi:proxy
    /// interface into the linker.
    wasi_ctx: WasiCtx,
    /// wasi:http per-store state (field-size limit, forbidden headers
    /// filter, ...).
    http_ctx: WasiHttpCtx,
    /// Custom outbound transport hooks. `None` selects the default
    /// (hyper/rustls) transport wasmtime-wasi-http provides through the
    /// `default-send-request` feature.
    hooks: Option<Box<dyn WasiHttpHooks + Send>>,
}

impl fmt::Debug for WasiHttpBrokerHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasiHttpBrokerHost")
            .field("broker", &self.broker)
            .field("has_custom_hooks", &self.hooks.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for WasiHttpBrokerHost {
    fn default() -> Self {
        Self::new()
    }
}

impl WasiHttpBrokerHost {
    /// Construct a fresh host with the default wasi:http hooks (which,
    /// under the `default-send-request` feature enabled by default,
    /// send real HTTP requests through hyper + rustls). Tests wanting
    /// synthetic responses should call [`Self::with_hooks`] instead.
    pub fn new() -> Self {
        Self {
            broker: HttpBrokerHost::new(),
            table: ResourceTable::new(),
            wasi_ctx: WasiCtx::builder().build(),
            http_ctx: WasiHttpCtx::new(),
            hooks: None,
        }
    }

    /// Construct a fresh host with a custom [`WasiHttpHooks`]
    /// implementation. The hooks override every wasi:http outbound
    /// callback — including `send_request`, forbidden-header
    /// classification, and body chunk sizing. Tests that stub the
    /// network pass a hooks value whose `send_request` returns a
    /// synthetic response.
    pub fn with_hooks(hooks: Box<dyn WasiHttpHooks + Send>) -> Self {
        Self {
            broker: HttpBrokerHost::new(),
            table: ResourceTable::new(),
            wasi_ctx: WasiCtx::builder().build(),
            http_ctx: WasiHttpCtx::new(),
            hooks: Some(hooks),
        }
    }

    /// Mutable access to the underlying broker template storage. Used
    /// by embedders to call
    /// [`HttpBrokerHost::insert`]. The transport argument to `insert`
    /// is ignored on this variant — outbound behaviour lives on
    /// [`Self::hooks`].
    pub fn broker(&mut self) -> &mut HttpBrokerHost {
        &mut self.broker
    }

    /// Immutable access to the underlying broker template storage.
    pub fn broker_ref(&self) -> &HttpBrokerHost {
        &self.broker
    }

    /// Mutable access to the shared resource table.
    pub fn table(&mut self) -> &mut ResourceTable {
        &mut self.table
    }
}

// The bindgen-generated `Host` trait is implemented on
// `WasiHttpBrokerHost` directly. HasData plumbs `&mut Self` down from
// the store-data type `T`.
struct WasiHttpBrokerData;

impl HasData for WasiHttpBrokerData {
    type Data<'a> = &'a mut WasiHttpBrokerHost;
}

impl WasiView for WasiHttpBrokerHost {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi_ctx,
            table: &mut self.table,
        }
    }
}

impl WasiHttpView for WasiHttpBrokerHost {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        // Whether the embedder supplied custom hooks or not, we
        // materialise the trait-object reference here so the wasi:http
        // machinery routes through the same code path. Missing hooks
        // fall back to the crate-provided `default_hooks()` (which
        // returns a zero-sized impl using the default send-request
        // behaviour).
        let hooks: &mut dyn WasiHttpHooks = match &mut self.hooks {
            Some(boxed) => boxed.as_mut(),
            None => default_hooks(),
        };
        WasiHttpCtxView {
            ctx: &mut self.http_ctx,
            table: &mut self.table,
            hooks,
        }
    }
}

// ---------------------------------------------------------------------------
// Linker plumbing.
// ---------------------------------------------------------------------------

/// Trait an embedder's store-data type implements to route the
/// generated `fortunecookie:broker-http-wasi/wasi-http` trait
/// implementations at their [`WasiHttpBrokerHost`].
///
/// The blanket impl on [`WasiHttpBrokerHost`] itself lets tests use
/// `Store<WasiHttpBrokerHost>` directly; embedders combining several
/// host modules implement the trait on their own aggregate state.
pub trait WasiHttpBrokerContext: Send + 'static {
    /// Return a mutable borrow of the [`WasiHttpBrokerHost`] living
    /// inside the store's data.
    fn wasi_http_broker(&mut self) -> &mut WasiHttpBrokerHost;
}

impl WasiHttpBrokerContext for WasiHttpBrokerHost {
    fn wasi_http_broker(&mut self) -> &mut WasiHttpBrokerHost {
        self
    }
}

/// Attach the `fortunecookie:broker-http-wasi/wasi-http` interface and
/// the transitive wasi:http/types + wasi:http/outgoing-handler
/// interfaces to `linker`.
///
/// Also attaches the wasi:io / wasi:clocks host interfaces the
/// wasi:http/types surface transitively imports; embedders that also
/// call [`wasmtime_wasi::p2::add_to_linker_sync`] can skip this in
/// favour of a targeted [`add_only_wasi_http_broker_to_linker`] call.
///
/// # Errors
///
/// Bubbles the wasmtime linker's rejection when a name collides with
/// an already-attached interface.
pub fn add_to_linker<T: WasiHttpBrokerContext + WasiHttpView + wasmtime_wasi::WasiView>(
    linker: &mut Linker<T>,
) -> wasmtime::Result<()> {
    // 1. Add the wasi:io / wasi:clocks / wasi:http host interfaces via
    //    the sync variants — every host trait method is synchronous
    //    below and the sync bindings' internal `in_tokio` bridge lets
    //    the future-incoming-response's async polling still work.
    wasmtime_wasi_http::p2::add_to_linker_sync(linker)?;
    // 2. Add this crate's wasi-http facade on top of the wasi:http
    //    surface. `T::wasi_http_broker` projects a `&mut
    //    WasiHttpBrokerHost` out of the store's data.
    wit_wasi_http::add_to_linker::<T, WasiHttpBrokerData>(linker, |t| {
        t.wasi_http_broker()
    })?;
    Ok(())
}

/// Attach only the `fortunecookie:broker-http-wasi/wasi-http` facade
/// (plus wasmtime-wasi-http's own outgoing-handler + types) to
/// `linker`, on the assumption the caller has already attached the
/// wasi:io / wasi:clocks / wasi:cli host interfaces (e.g. via
/// [`wasmtime_wasi::p2::add_to_linker_sync`]).
///
/// # Errors
///
/// Bubbles the wasmtime linker's rejection when a name collides.
pub fn add_only_wasi_http_broker_to_linker<T>(linker: &mut Linker<T>) -> wasmtime::Result<()>
where
    T: WasiHttpBrokerContext + WasiHttpView + 'static,
{
    wasmtime_wasi_http::p2::add_only_http_to_linker_sync(linker)?;
    wit_wasi_http::add_to_linker::<T, WasiHttpBrokerData>(linker, |t| {
        t.wasi_http_broker()
    })?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Host trait implementations.
// ---------------------------------------------------------------------------

impl wit_wasi_http::Host for &mut WasiHttpBrokerHost {
    fn open_primary(
        &mut self,
    ) -> wasmtime::Result<Resource<WasiRestrictedOutgoingHandlerResource>> {
        let (handler, grant, _transport) = self
            .broker
            .primary_template()
            .cloned()
            .ok_or_else(|| {
                wasmtime::Error::msg(
                    "fortunecookie:broker-http-wasi/wasi-http: open-primary called before any \
                     handler was provisioned; host must call HttpBrokerHost::insert first",
                )
            })?;
        let resource = WasiRestrictedOutgoingHandlerResource {
            inner: handler,
            grant,
        };
        let handle = self
            .table
            .push(resource)
            .map_err(|e| wasmtime::Error::msg(format!("resource table push failed: {e}")))?;
        Ok(handle)
    }

    fn build_test_request(
        &mut self,
        method: String,
        authority: String,
        path: String,
        content_length: Option<u64>,
    ) -> wasmtime::Result<Resource<HostOutgoingRequest>> {
        // Materialise a wasi:http/types.outgoing-request server-side.
        // The request lives in the same resource table the guest
        // reaches through `handle` — the guest just needs the handle.
        //
        // The scheme is fixed at HTTPS for symmetry with the FC-0011
        // authority allowlist (which lists `host:443`); tests that
        // exercise non-HTTPS grants can extend this helper with an
        // optional scheme argument once the grant vocabulary grows
        // one.
        let headers = build_test_request_headers(content_length)?;
        let request = HostOutgoingRequest {
            method: string_to_wasi_method(&method),
            scheme: Some(wasi_http_types::Scheme::Https),
            authority: Some(authority),
            path_with_query: Some(path),
            headers,
            body: None,
        };
        let handle = self
            .table
            .push(request)
            .map_err(|e| wasmtime::Error::msg(format!("resource table push failed: {e}")))?;
        Ok(handle)
    }

    fn build_test_request_with_body(
        &mut self,
        method: String,
        authority: String,
        path: String,
        content_length: Option<u64>,
        body_bytes: u64,
        chunk_count: u32,
    ) -> wasmtime::Result<Resource<HostOutgoingRequest>> {
        // Build the headers the same way `build_test_request` does so
        // the content-length pre-check and the four gates see an
        // identical request shape; only the body differs.
        let headers = build_test_request_headers(content_length)?;

        // Then attach a body populated via a real wasi:http
        // outgoing-body's output-stream. `HostOutgoingBody::new` is
        // called with `size: None` so the internal `WrittenState` does
        // NOT enforce the guest's declared content-length here — the
        // body-size gate must operate on real byte counts (this
        // helper's whole reason for existing is to test lying and
        // missing content-length values), so we intentionally hand
        // the write path an unconstrained internal counter and let the
        // gate in `handle` do the real check.
        let body = if body_bytes > 0 {
            let chunk_count = chunk_count.max(1);
            // Every write to the output-stream is one Bytes chunk that
            // rides through the outgoing-body's internal mpsc. The
            // channel is sized to hold every chunk we plan to send
            // before any receiver drains it (buffer_chunks + 1 slots
            // per the wasmtime-wasi-http contract).
            let buffer_chunks = chunk_count as usize;
            let chunk_size = 1024 * 1024;
            let (mut host_body, hyper_body) = HostOutgoingBody::new(
                StreamContext::Request,
                None,
                buffer_chunks,
                chunk_size,
            );
            let mut stream: Box<dyn OutputStream> = host_body
                .take_output_stream()
                .expect("fresh HostOutgoingBody must expose its output-stream");
            let base = body_bytes / chunk_count as u64;
            let extra = body_bytes % chunk_count as u64;
            for i in 0..chunk_count as u64 {
                let this = base + if i == 0 { extra } else { 0 };
                if this > 0 {
                    let payload = Bytes::from(vec![0u8; this as usize]);
                    stream.write(payload).map_err(|e| {
                        wasmtime::Error::msg(format!("outgoing-body write: {e:?}"))
                    })?;
                }
            }
            // Drop the OutputStream first so the mpsc sender is
            // released and BodyImpl's poll_frame can transition from
            // "waiting for more bytes" to "waiting for finish".
            drop(stream);
            host_body
                .finish(None)
                .map_err(|e| wasmtime::Error::msg(format!("outgoing-body finish: {e:?}")))?;
            Some(hyper_body)
        } else {
            None
        };

        let request = HostOutgoingRequest {
            method: string_to_wasi_method(&method),
            scheme: Some(wasi_http_types::Scheme::Https),
            authority: Some(authority),
            path_with_query: Some(path),
            headers,
            body,
        };
        let handle = self
            .table
            .push(request)
            .map_err(|e| wasmtime::Error::msg(format!("resource table push failed: {e}")))?;
        Ok(handle)
    }
}

impl wit_wasi_http::HostRestrictedOutgoingHandler for &mut WasiHttpBrokerHost {
    fn handle(
        &mut self,
        this: Resource<WasiRestrictedOutgoingHandlerResource>,
        request_id: Resource<HostOutgoingRequest>,
    ) -> wasmtime::Result<
        Result<Resource<HostFutureIncomingResponse>, wit_wasi_http::HttpError>,
    > {
        // Look up the handler wrapper first. If the guest handed us a
        // stale handle we surface a trap through the ? propagation
        // rather than a typed http-error, matching the send-request
        // facade's convention.
        let handler = self.table.get(&this)?.inner.clone();

        // Look up the outgoing-request. We borrow rather than delete
        // so the request can be forwarded to
        // `outgoing_handler::Host::handle` intact once the gates pass.
        let request = self.table.get(&request_id)?;
        let method_str = wasi_method_to_string(&request.method);
        let authority = request.authority.clone().unwrap_or_default();
        let path = request.path_with_query.clone().unwrap_or_else(|| "/".into());
        let content_length = read_content_length(&request.headers);

        // Gate 1: authority. Empty authority string matches nothing.
        if !handler
            .authority_allowlist()
            .iter()
            .any(|a| a == &authority)
        {
            // Reclaim the request resource so it does not leak.
            let _ = self.table.delete(request_id);
            return Ok(Err(http_error_to_wit_variant(
                HttpBrokerError::AuthorityBlocked(authority),
            )));
        }

        // Gate 2: method (case-insensitive).
        let method_upper = method_str.to_uppercase();
        if !handler
            .method_allowlist()
            .iter()
            .any(|allowed| allowed == &method_upper)
        {
            let _ = self.table.delete(request_id);
            return Ok(Err(http_error_to_wit_variant(
                HttpBrokerError::MethodBlocked(method_str),
            )));
        }

        // Gate 3: path prefix.
        if !path.starts_with(handler.path_prefix()) {
            let _ = self.table.delete(request_id);
            return Ok(Err(http_error_to_wit_variant(
                HttpBrokerError::PathBlocked(path),
            )));
        }

        // Gate 4a: body-size cap pre-check against the declared
        // `content-length` header. This is an optimisation: a hostile
        // guest can lie (or omit) the header, so the real check runs
        // below as gate 4b — but if the guest *did* declare a size
        // over the cap we can reject before touching the body at all.
        if let Some(cap) = handler.max_body_bytes() {
            if let Some(cl) = content_length {
                if cl > cap {
                    let _ = self.table.delete(request_id);
                    return Ok(Err(http_error_to_wit_variant(
                        HttpBrokerError::BodyTooLarge,
                    )));
                }
            }
        }

        // Gate 4b: byte-for-byte enforcement. Synchronously drain the
        // outgoing-request's `HyperOutgoingBody` and count real bytes.
        // A missing or lying content-length is irrelevant here — only
        // the actual byte total decides. If the drained total exceeds
        // the cap we abort with `body-too-large` before any bytes
        // reach `WasiHttpHooks::send_request`; on success we rebuild
        // the request body from the drained payload and let
        // wasmtime-wasi-http's outgoing_handler take it from there.
        if let Some(cap) = handler.max_body_bytes() {
            let taken = self.table.get_mut(&request_id)?.body.take();
            if let Some(body) = taken {
                match sync_drain_body(body, cap) {
                    DrainOutcome::WithinCap(payload) => {
                        let new_body: HyperOutgoingBody = Full::new(payload)
                            .map_err(|infallible: std::convert::Infallible| match infallible {})
                            .boxed_unsync();
                        self.table.get_mut(&request_id)?.body = Some(new_body);
                    }
                    DrainOutcome::OverCap => {
                        let _ = self.table.delete(request_id);
                        return Ok(Err(http_error_to_wit_variant(
                            HttpBrokerError::BodyTooLarge,
                        )));
                    }
                    DrainOutcome::Errored(code) => {
                        let _ = self.table.delete(request_id);
                        return Ok(Err(wit_wasi_http::HttpError::TransportError(format!(
                            "outgoing-body error: {code:?}"
                        ))));
                    }
                    DrainOutcome::Pending => {
                        // The guest handed us a request whose body
                        // was still open (they never called
                        // `outgoing-body.finish`). We cannot verify
                        // the byte total without blocking, and a
                        // partial body cannot safely reach the
                        // outbound transport under a capped grant.
                        let _ = self.table.delete(request_id);
                        return Ok(Err(wit_wasi_http::HttpError::TransportError(
                            "outgoing-body was not finished before handle; body-size gate \
                             requires a fully-buffered body under capped grants"
                                .into(),
                        )));
                    }
                }
            }
        }

        // Gates passed. Delegate to wasmtime-wasi-http's own
        // outgoing_handler impl, which will delete the request from
        // the table, build a hyper::Request, and call
        // WasiHttpHooks::send_request. `None` for options means
        // wasi:http's default 600-second timeouts apply.
        let mut view = self.http();
        match wasi_outgoing_handler::Host::handle(&mut view, request_id, None) {
            Ok(handle) => Ok(Ok(handle)),
            Err(err) => {
                // wasi:http returns HttpError which can be a trap or an
                // ErrorCode. Downcast to ErrorCode if possible;
                // otherwise propagate the trap.
                match err.downcast() {
                    Ok(code) => Ok(Err(wit_wasi_http::HttpError::TransportError(format!(
                        "{code:?}"
                    )))),
                    Err(other) => Err(other),
                }
            }
        }
    }

    fn drop(
        &mut self,
        this: Resource<WasiRestrictedOutgoingHandlerResource>,
    ) -> wasmtime::Result<()> {
        let _ = self.table.delete(this)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Value bridges.
// ---------------------------------------------------------------------------

/// Convert a caller-supplied method string into the wasi:http/types
/// method variant. Known upper-case method names map to their typed
/// case; anything else falls into `Other(...)` so the FC-0011 gate can
/// still see the offending value.
fn string_to_wasi_method(s: &str) -> wasi_http_types::Method {
    match s.to_ascii_uppercase().as_str() {
        "GET" => wasi_http_types::Method::Get,
        "HEAD" => wasi_http_types::Method::Head,
        "POST" => wasi_http_types::Method::Post,
        "PUT" => wasi_http_types::Method::Put,
        "DELETE" => wasi_http_types::Method::Delete,
        "CONNECT" => wasi_http_types::Method::Connect,
        "OPTIONS" => wasi_http_types::Method::Options,
        "TRACE" => wasi_http_types::Method::Trace,
        "PATCH" => wasi_http_types::Method::Patch,
        _ => wasi_http_types::Method::Other(s.to_string()),
    }
}

/// Render a wasi:http/types.method into the FC-0011 canonical wire
/// form. The `Other(_)` variant echoes the caller's string verbatim so
/// invalid methods surface as `method-blocked(...)` with the original
/// text.
fn wasi_method_to_string(method: &wasi_http_types::Method) -> String {
    match method {
        wasi_http_types::Method::Get => "GET".into(),
        wasi_http_types::Method::Head => "HEAD".into(),
        wasi_http_types::Method::Post => "POST".into(),
        wasi_http_types::Method::Put => "PUT".into(),
        wasi_http_types::Method::Delete => "DELETE".into(),
        wasi_http_types::Method::Connect => "CONNECT".into(),
        wasi_http_types::Method::Options => "OPTIONS".into(),
        wasi_http_types::Method::Trace => "TRACE".into(),
        wasi_http_types::Method::Patch => "PATCH".into(),
        wasi_http_types::Method::Other(s) => s.clone(),
    }
}

/// Shared header assembly for the `build-test-request*` helpers.
///
/// Both helpers construct an outgoing-request whose `field-map` carries
/// (at most) a single `content-length` header — the gate uses it for
/// the pre-check, and both helpers need the assembly to be identical
/// so tests can prove the byte-for-byte gate rejects lying values that
/// the pre-check would otherwise let through.
///
/// The field-map is started mutable (256 KB budget, well above the
/// single header we may insert) so `append` succeeds and then frozen
/// with `set_immutable` before it is handed off — the `FieldMap` API
/// rejects mutations on a frozen map, which is exactly the invariant
/// wasmtime-wasi-http expects for outgoing-request headers.
fn build_test_request_headers(
    content_length: Option<u64>,
) -> wasmtime::Result<wasmtime_wasi_http::FieldMap> {
    let mut headers = wasmtime_wasi_http::FieldMap::new_mutable(256 * 1024);
    if let Some(cl) = content_length {
        let value = http::HeaderValue::from_str(&cl.to_string())
            .map_err(|e| wasmtime::Error::msg(format!("content-length: {e}")))?;
        // wasmtime-wasi-http 48 gave `append` a hooks arg; the raw
        // variant that takes only (HeaderName, HeaderValue) matches
        // what this test helper needs.
        headers
            .append_raw(http::header::CONTENT_LENGTH, value)
            .map_err(|e| wasmtime::Error::msg(format!("field map append: {e}")))?;
    }
    headers.set_immutable();
    Ok(headers)
}

/// Outcome of [`sync_drain_body`] — the byte-for-byte side of the
/// body-size gate.
enum DrainOutcome {
    /// The body finished (EOF frame) within the cap. Buffered payload
    /// is returned so the caller can rebuild a `Full`-backed
    /// `HyperOutgoingBody` for the outbound transport.
    WithinCap(Bytes),
    /// The cumulative byte total after some frame exceeded the cap.
    /// The remaining bytes on the body are discarded — the caller
    /// aborts the request without ever calling `send_request`.
    OverCap,
    /// The body was not fully finished before `handle` was called: an
    /// early `poll_frame` returned `Pending` because the outgoing-body
    /// still holds a live `finish_receiver`. A capped grant cannot
    /// verify the byte total in this state, so the caller aborts.
    Pending,
    /// A frame surfaced an `ErrorCode` (e.g. hyper's own body-size
    /// enforcement fired). Propagated to the guest as a
    /// `transport-error` so failures below the FC-0011 gate remain
    /// visible.
    // wasmtime-wasi-http 48 changed the future-incoming-response
    // Err variant from `ErrorCode` to `Error`. We only format it
    // with `{:?}` downstream, so the swap is source-compatible.
    Errored(wasmtime_wasi_http::Error),
}

/// Synchronously drain a [`HyperOutgoingBody`], counting bytes against
/// `cap` and buffering the payload if it stays within it.
///
/// The drain uses [`wasmtime_wasi::runtime::poll_noop`] to peek at
/// each frame with a no-op waker: any frame already queued on the
/// underlying `mpsc` is consumed, and once the receiver reports
/// end-of-stream we return `WithinCap`. If a `poll_frame` returns
/// `Pending` before end-of-stream we return `Pending` — the guest
/// handed us a body it never called `finish` on, and the byte-total
/// invariant can only be verified on a fully-buffered body.
///
/// Every byte in every frame is counted, so:
///
/// - Zero-byte frames add zero (they're valid `Bytes` chunks with
///   `len() == 0`); a run of zero-byte writes followed by one giant
///   write still trips the cap on the giant write's frame.
/// - A lying `content-length` header cannot lift the cap — this drain
///   never reads the header at all.
fn sync_drain_body(mut body: HyperOutgoingBody, cap: u64) -> DrainOutcome {
    let mut collected: Vec<u8> = Vec::new();
    let mut total: u64 = 0;
    loop {
        let frame_fut = body.frame();
        let pinned = std::pin::pin!(frame_fut);
        match wasmtime_wasi::runtime::poll_noop(pinned) {
            Some(Some(Ok(frame))) => match frame.into_data() {
                Ok(bytes) => {
                    total = total.saturating_add(bytes.len() as u64);
                    if total > cap {
                        return DrainOutcome::OverCap;
                    }
                    collected.extend_from_slice(&bytes);
                }
                Err(_trailers_frame) => {
                    // Trailers are not counted against the body cap;
                    // they carry no payload bytes. Continue draining.
                }
            },
            Some(Some(Err(code))) => return DrainOutcome::Errored(code),
            Some(None) => return DrainOutcome::WithinCap(Bytes::from(collected)),
            None => return DrainOutcome::Pending,
        }
    }
}

/// Extract the `content-length` header from a request's field map, if
/// present and parseable as a `u64`.
///
/// Non-numeric values (a broken guest, or a header the transport
/// interprets differently) are treated as "unknown" — the broker will
/// pass through, and any real transport enforces its own limit. This
/// matches how `wasmtime-wasi-http` handles content-length: only a
/// well-formed `1*DIGIT` value counts.
fn read_content_length(headers: &http::HeaderMap) -> Option<u64> {
    let v = headers.get(http::header::CONTENT_LENGTH)?;
    let s = v.to_str().ok()?;
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Translate an [`HttpBrokerError`] into the wasi variant WIT
/// `http-error` this module ships. Materialise-time errors that leak
/// through fold into `transport-error(string)` — the wasi-http path
/// can only observe them on a very narrow race and the guest should
/// see a typed error rather than a trap.
fn http_error_to_wit_variant(err: HttpBrokerError) -> wit_wasi_http::HttpError {
    match err {
        HttpBrokerError::NotAuthorized => wit_wasi_http::HttpError::NotAuthorized,
        HttpBrokerError::AuthorityBlocked(a) => wit_wasi_http::HttpError::AuthorityBlocked(a),
        HttpBrokerError::MethodBlocked(m) => wit_wasi_http::HttpError::MethodBlocked(m),
        HttpBrokerError::PathBlocked(p) => wit_wasi_http::HttpError::PathBlocked(p),
        HttpBrokerError::BodyTooLarge => wit_wasi_http::HttpError::BodyTooLarge,
        HttpBrokerError::TransportError(msg) => wit_wasi_http::HttpError::TransportError(msg),
        other => wit_wasi_http::HttpError::TransportError(other.to_string()),
    }
}
