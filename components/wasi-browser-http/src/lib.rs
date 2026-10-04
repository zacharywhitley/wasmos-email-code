//! wasi:http implementor over wasmos:browser/fetch.
//!
//! Minimum-viable implementation targeting the outgoing-handler path
//! that `openai-remote-llm-runtime-component` exercises:
//!
//!   Fields::from_list → OutgoingRequest::new → set_{method,scheme,
//!   authority,path_with_query} → body().write() (writes accumulate
//!   into a buffer owned by wasi-browser-io via stream-factory) →
//!   OutgoingBody::finish → outgoing_handler::handle → wasmos:browser/
//!   fetch.send-request → FutureIncomingResponse → IncomingResponse →
//!   IncomingBody::stream (input-stream backed by response-handle).
//!
//! Methods outside that path panic with a clear message.  Incoming-
//! handler side (server-mode wasi:http) is not implemented — no
//! cognition workload needs it.  Trailers are not supported.
//!
//! Build note: this component is built with the wasip1 target + the
//! **proxy** adapter (`wasi_snapshot_preview1.proxy.wasm` from the
//! `wasi-preview1-component-adapter-provider` 46.0.1 crate), NOT the
//! reactor adapter.  The reactor adapter injects wasi:filesystem
//! imports (even when the component doesn't use them) that then
//! produce resource-identity drift against the wasi-browser-fs
//! component at `wac compose` time.  The proxy adapter has no
//! filesystem surface.
//!
//! Resource ownership chain:
//! - Fields owns a Vec<(name, value)>.
//! - OutgoingRequest owns a Fields + the method/scheme/authority/path.
//! - OutgoingBody owns the drain token for the request-body buffer
//!   (minted by stream-factory.make-http-request-body-stream).
//! - FutureIncomingResponse owns the fetch response-handle once the
//!   underlying send-request resolves.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

wit_bindgen::generate!({
    world: "http",
    path: "wit",
    generate_all,
});

use exports::wasi::http::outgoing_handler as oh;
use exports::wasi::http::types::{
    DnsErrorPayload, ErrorCode, FieldsBorrow, FieldSizePayload, GuestFields,
    GuestFutureIncomingResponse, GuestFutureTrailers, GuestIncomingBody,
    GuestIncomingRequest, GuestIncomingResponse, GuestOutgoingBody, GuestOutgoingRequest,
    GuestOutgoingResponse, GuestRequestOptions, GuestResponseOutparam, HeaderError,
    IncomingBody as ExIncomingBody, IncomingBodyBorrow, IncomingResponseBorrow,
    InputStream, Method, OutgoingBody as ExOutgoingBody, OutgoingBodyBorrow,
    OutgoingRequestBorrow, OutputStream, Pollable, RequestOptionsBorrow, Scheme,
    StatusCode, TlsAlertReceivedPayload, Trailers, TrailersBorrow,
};

use wasmos::browser::fetch as b_fetch;
use wasmos::wasi_browser_internal::stream_factory as sf;

// ────────────────────────── Fields ─────────────────────────────────

pub struct FieldsImpl {
    entries: RefCell<Vec<(String, Vec<u8>)>>,
}

impl GuestFields for FieldsImpl {
    fn new() -> Self {
        Self { entries: RefCell::new(Vec::new()) }
    }

    fn from_list(entries: Vec<(String, Vec<u8>)>) -> Result<exports::wasi::http::types::Fields, HeaderError> {
        Ok(exports::wasi::http::types::Fields::new(Self { entries: RefCell::new(entries) }))
    }

    fn get(&self, name: String) -> Vec<Vec<u8>> {
        let needle = name.to_lowercase();
        self.entries
            .borrow()
            .iter()
            .filter(|(k, _)| k.to_lowercase() == needle)
            .map(|(_, v)| v.clone())
            .collect()
    }

    fn has(&self, name: String) -> bool {
        let needle = name.to_lowercase();
        self.entries.borrow().iter().any(|(k, _)| k.to_lowercase() == needle)
    }

    fn set(&self, name: String, value: Vec<Vec<u8>>) -> Result<(), HeaderError> {
        let needle = name.to_lowercase();
        let mut entries = self.entries.borrow_mut();
        entries.retain(|(k, _)| k.to_lowercase() != needle);
        for v in value {
            entries.push((name.clone(), v));
        }
        Ok(())
    }

    fn delete(&self, name: String) -> Result<(), HeaderError> {
        let needle = name.to_lowercase();
        self.entries.borrow_mut().retain(|(k, _)| k.to_lowercase() != needle);
        Ok(())
    }

    fn append(&self, name: String, value: Vec<u8>) -> Result<(), HeaderError> {
        self.entries.borrow_mut().push((name, value));
        Ok(())
    }

    fn entries(&self) -> Vec<(String, Vec<u8>)> {
        self.entries.borrow().clone()
    }

    fn clone(&self) -> exports::wasi::http::types::Fields {
        exports::wasi::http::types::Fields::new(Self {
            entries: RefCell::new(self.entries.borrow().clone()),
        })
    }
}

// ────────────────────── OutgoingRequest ───────────────────────────

pub struct OutgoingRequestImpl {
    method: RefCell<Method>,
    scheme: RefCell<Option<Scheme>>,
    authority: RefCell<Option<String>>,
    path_with_query: RefCell<Option<String>>,
    // Fields comes in via the constructor; keep a clone of its
    // entries since the resource is consumed on construction.
    headers: Rc<RefCell<Vec<(String, Vec<u8>)>>>,
    // The outgoing-body is lazily minted on `body()`; the request
    // owns the drain token until finish() hands it off to the handler.
    body_token: Cell<Option<u32>>,
}

impl GuestOutgoingRequest for OutgoingRequestImpl {
    fn new(headers: exports::wasi::http::types::Fields) -> Self {
        let headers_impl: &FieldsImpl = headers.get();
        let entries = Rc::new(RefCell::new(headers_impl.entries.borrow().clone()));
        Self {
            method: RefCell::new(Method::Get),
            scheme: RefCell::new(None),
            authority: RefCell::new(None),
            path_with_query: RefCell::new(None),
            headers: entries,
            body_token: Cell::new(None),
        }
    }

    fn body(&self) -> Result<ExOutgoingBody, ()> {
        if self.body_token.get().is_some() {
            return Err(());
        }
        let (stream, token) = sf::make_http_request_body_stream();
        self.body_token.set(Some(token));
        Ok(ExOutgoingBody::new(OutgoingBodyImpl {
            token,
            stream: RefCell::new(Some(stream)),
            consumed: Cell::new(false),
        }))
    }

    fn method(&self) -> Method {
        clone_method(&self.method.borrow())
    }
    fn set_method(&self, method: Method) -> Result<(), ()> {
        *self.method.borrow_mut() = method;
        Ok(())
    }
    fn path_with_query(&self) -> Option<String> {
        self.path_with_query.borrow().clone()
    }
    fn set_path_with_query(&self, path: Option<String>) -> Result<(), ()> {
        *self.path_with_query.borrow_mut() = path;
        Ok(())
    }
    fn scheme(&self) -> Option<Scheme> {
        self.scheme.borrow().as_ref().map(clone_scheme)
    }
    fn set_scheme(&self, scheme: Option<Scheme>) -> Result<(), ()> {
        *self.scheme.borrow_mut() = scheme;
        Ok(())
    }
    fn authority(&self) -> Option<String> {
        self.authority.borrow().clone()
    }
    fn set_authority(&self, authority: Option<String>) -> Result<(), ()> {
        *self.authority.borrow_mut() = authority;
        Ok(())
    }
    fn headers(&self) -> exports::wasi::http::types::Fields {
        exports::wasi::http::types::Fields::new(FieldsImpl {
            entries: RefCell::new(self.headers.borrow().clone()),
        })
    }
}

fn clone_method(m: &Method) -> Method {
    match m {
        Method::Get => Method::Get,
        Method::Head => Method::Head,
        Method::Post => Method::Post,
        Method::Put => Method::Put,
        Method::Delete => Method::Delete,
        Method::Connect => Method::Connect,
        Method::Options => Method::Options,
        Method::Trace => Method::Trace,
        Method::Patch => Method::Patch,
        Method::Other(s) => Method::Other(s.clone()),
    }
}

fn method_name(m: &Method) -> &'static str {
    match m {
        Method::Get => "GET",
        Method::Head => "HEAD",
        Method::Post => "POST",
        Method::Put => "PUT",
        Method::Delete => "DELETE",
        Method::Connect => "CONNECT",
        Method::Options => "OPTIONS",
        Method::Trace => "TRACE",
        Method::Patch => "PATCH",
        Method::Other(_) => "POST", // conservative fallback for mvp
    }
}

fn clone_scheme(s: &Scheme) -> Scheme {
    match s {
        Scheme::Http => Scheme::Http,
        Scheme::Https => Scheme::Https,
        Scheme::Other(s) => Scheme::Other(s.clone()),
    }
}

fn scheme_prefix(s: &Scheme) -> &str {
    match s {
        Scheme::Http => "http",
        Scheme::Https => "https",
        Scheme::Other(s) => s.as_str(),
    }
}

// ────────────────────── OutgoingBody ──────────────────────────────

pub struct OutgoingBodyImpl {
    token: u32,
    stream: RefCell<Option<OutputStream>>,
    consumed: Cell<bool>,
}

impl GuestOutgoingBody for OutgoingBodyImpl {
    fn write(&self) -> Result<OutputStream, ()> {
        self.stream.borrow_mut().take().ok_or(())
    }

    fn finish(this: ExOutgoingBody, _trailers: Option<Trailers>) -> Result<(), ErrorCode> {
        let body: &OutgoingBodyImpl = this.get();
        if body.consumed.get() {
            return Err(ErrorCode::InternalError(Some("outgoing-body already finished".into())));
        }
        body.consumed.set(true);
        // The drain happens inside outgoing_handler::handle, after
        // the request is submitted.  finish() just marks the body
        // as sealed.
        Ok(())
    }
}

// ────────────────────── RequestOptions ────────────────────────────

pub struct RequestOptionsImpl;

impl GuestRequestOptions for RequestOptionsImpl {
    fn new() -> Self { Self }
    fn connect_timeout(&self) -> Option<u64> { None }
    fn set_connect_timeout(&self, _: Option<u64>) -> Result<(), ()> { Ok(()) }
    fn first_byte_timeout(&self) -> Option<u64> { None }
    fn set_first_byte_timeout(&self, _: Option<u64>) -> Result<(), ()> { Ok(()) }
    fn between_bytes_timeout(&self) -> Option<u64> { None }
    fn set_between_bytes_timeout(&self, _: Option<u64>) -> Result<(), ()> { Ok(()) }
}

// ────────────── outgoing_handler.handle ───────────────────────────

impl oh::Guest for Component {
    fn handle(
        request: exports::wasi::http::types::OutgoingRequest,
        _options: Option<exports::wasi::http::types::RequestOptions>,
    ) -> Result<exports::wasi::http::types::FutureIncomingResponse, ErrorCode> {
        let req: &OutgoingRequestImpl = request.get();
        let method = method_name(&req.method.borrow()).to_string();
        let scheme = req.scheme.borrow().as_ref()
            .map(scheme_prefix)
            .unwrap_or("https")
            .to_string();
        let authority = req.authority.borrow().clone()
            .ok_or_else(|| ErrorCode::HttpRequestUriInvalid)?;
        let path = req.path_with_query.borrow().clone().unwrap_or_else(|| "/".into());
        let url = format!("{}://{}{}", scheme, authority, path);
        let headers_vec: Vec<(String, String)> = req
            .headers
            .borrow()
            .iter()
            .map(|(k, v)| (k.clone(), String::from_utf8_lossy(v).into_owned()))
            .collect();

        // Drain the request body (if any) that landed through the
        // OutputStream the caller wrote into.  If the caller never
        // called body(), there's no token and the body is empty.
        let body = if let Some(token) = req.body_token.get() {
            sf::drain_http_request_body(token)
        } else {
            Vec::new()
        };

        let response = b_fetch::send_request(&method, &url, &headers_vec, &body)
            .map_err(|e| ErrorCode::InternalError(Some(format!("fetch failed: {e:?}"))))?;

        Ok(exports::wasi::http::types::FutureIncomingResponse::new(
            FutureIncomingResponseImpl {
                state: RefCell::new(FutureState::Ready(response)),
            },
        ))
    }
}

// ────────────── FutureIncomingResponse ────────────────────────────

enum FutureState {
    Ready(b_fetch::ResponseHandle),
    Taken,
}

pub struct FutureIncomingResponseImpl {
    state: RefCell<FutureState>,
}

impl GuestFutureIncomingResponse for FutureIncomingResponseImpl {
    fn subscribe(&self) -> Pollable {
        // Our fetch wrapper is sync — always ready.  Return a
        // placeholder pollable; wasi-browser-io's PollableResource
        // is always-ready too so this is consistent.
        unimplemented!("future-incoming-response.subscribe — needs a pollable factory; openai-remote path uses future.get() directly")
    }

    fn get(&self) -> Option<Result<Result<exports::wasi::http::types::IncomingResponse, ErrorCode>, ()>> {
        let mut state = self.state.borrow_mut();
        match core::mem::replace(&mut *state, FutureState::Taken) {
            FutureState::Ready(handle) => {
                let info = match b_fetch::response_info(&handle) {
                    Ok(i) => i,
                    Err(e) => {
                        return Some(Ok(Err(ErrorCode::InternalError(Some(
                            format!("response-info failed: {e:?}"),
                        )))));
                    }
                };
                Some(Ok(Ok(exports::wasi::http::types::IncomingResponse::new(
                    IncomingResponseImpl {
                        status: info.status,
                        headers: info.headers,
                        handle: RefCell::new(Some(handle)),
                    },
                ))))
            }
            FutureState::Taken => Some(Err(())),
        }
    }
}

// ────────────── IncomingResponse / IncomingBody ───────────────────

pub struct IncomingResponseImpl {
    status: StatusCode,
    headers: Vec<(String, String)>,
    handle: RefCell<Option<b_fetch::ResponseHandle>>,
}

impl GuestIncomingResponse for IncomingResponseImpl {
    fn status(&self) -> StatusCode {
        self.status
    }
    fn headers(&self) -> exports::wasi::http::types::Headers {
        exports::wasi::http::types::Headers::new(FieldsImpl {
            entries: RefCell::new(
                self.headers.iter().map(|(k, v)| (k.clone(), v.as_bytes().to_vec())).collect(),
            ),
        })
    }
    fn consume(&self) -> Result<ExIncomingBody, ()> {
        let handle = self.handle.borrow_mut().take().ok_or(())?;
        Ok(ExIncomingBody::new(IncomingBodyImpl {
            handle: RefCell::new(Some(handle)),
        }))
    }
}

pub struct IncomingBodyImpl {
    handle: RefCell<Option<b_fetch::ResponseHandle>>,
}

impl GuestIncomingBody for IncomingBodyImpl {
    fn stream(&self) -> Result<InputStream, ()> {
        let handle = self.handle.borrow_mut().take().ok_or(())?;
        Ok(sf::make_fetch_input_stream(handle))
    }
    fn finish(this: ExIncomingBody) -> exports::wasi::http::types::FutureTrailers {
        // No trailers in a fetch response.
        let _ = this;
        exports::wasi::http::types::FutureTrailers::new(FutureTrailersImpl)
    }
}

// ────────────── FutureTrailers (empty) ────────────────────────────

pub struct FutureTrailersImpl;

impl GuestFutureTrailers for FutureTrailersImpl {
    fn subscribe(&self) -> Pollable {
        unimplemented!("future-trailers.subscribe — no cognition workload uses trailers")
    }
    fn get(&self) -> Option<Result<Result<Option<Trailers>, ErrorCode>, ()>> {
        Some(Ok(Ok(None)))
    }
}

// ────────────── Unused incoming-handler types (stubs) ─────────────

pub struct IncomingRequestImpl;
impl GuestIncomingRequest for IncomingRequestImpl {
    fn method(&self) -> Method { unimplemented!("wasi-browser-http: incoming-request not implemented") }
    fn path_with_query(&self) -> Option<String> { unimplemented!() }
    fn scheme(&self) -> Option<Scheme> { unimplemented!() }
    fn authority(&self) -> Option<String> { unimplemented!() }
    fn headers(&self) -> exports::wasi::http::types::Headers { unimplemented!() }
    fn consume(&self) -> Result<ExIncomingBody, ()> { unimplemented!() }
}

pub struct OutgoingResponseImpl;
impl GuestOutgoingResponse for OutgoingResponseImpl {
    fn new(_headers: exports::wasi::http::types::Fields) -> Self {
        unimplemented!("wasi-browser-http: outgoing-response not implemented")
    }
    fn status_code(&self) -> StatusCode { unimplemented!() }
    fn set_status_code(&self, _: StatusCode) -> Result<(), ()> { unimplemented!() }
    fn headers(&self) -> exports::wasi::http::types::Headers { unimplemented!() }
    fn body(&self) -> Result<ExOutgoingBody, ()> { unimplemented!() }
}

pub struct ResponseOutparamImpl;
impl GuestResponseOutparam for ResponseOutparamImpl {
    fn set(_param: exports::wasi::http::types::ResponseOutparam, _response: Result<exports::wasi::http::types::OutgoingResponse, ErrorCode>) {
        unimplemented!("wasi-browser-http: response-outparam not implemented")
    }
}

// ────────────── Component binding ─────────────────────────────────

struct Component;

impl exports::wasi::http::types::Guest for Component {
    type Fields = FieldsImpl;
    type IncomingRequest = IncomingRequestImpl;
    type OutgoingRequest = OutgoingRequestImpl;
    type RequestOptions = RequestOptionsImpl;
    type ResponseOutparam = ResponseOutparamImpl;
    type IncomingResponse = IncomingResponseImpl;
    type IncomingBody = IncomingBodyImpl;
    type FutureTrailers = FutureTrailersImpl;
    type OutgoingResponse = OutgoingResponseImpl;
    type OutgoingBody = OutgoingBodyImpl;
    type FutureIncomingResponse = FutureIncomingResponseImpl;

    fn http_error_code(_err: &wasi::io::error::Error) -> Option<ErrorCode> {
        None
    }
}

export!(Component);
