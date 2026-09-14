//! Componentized `wasi:http@0.3.0` (types + handler).
//!
//! MVP handler: fields/request/response/request-options resources
//! present at the WIT surface; `handler.handle` (and, by extension,
//! `client.send` — they share one body per ADR-0003) dispatches
//! through the `wasmos:runtime/http@0.2.0` capability. Uses the
//! wit-bindgen 0.60 stream-return + `wit_stream::new` / `wit_future::new`
//! pattern per docs/wit-bindgen-stream-returns.md.
//!
//! Bodies are buffered end-to-end in this MVP: `handle` pulls the
//! request body `stream<u8>` into a `Vec<u8>` (bounded by
//! `MAX_REQUEST_BODY`) before calling `fetch`, and stashes the
//! returned response body until `Response::consume-body` writes it
//! into the response `stream<u8>`. Streaming variant is a follow-up
//! (ADR-0003 §Streaming).
//!
//! Route history and the two-route audit that ADR-0003 supersedes
//! lives in docs/http-handler-impl.md.

#![allow(missing_docs, unsafe_op_in_unsafe_fn, dead_code, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });

    use std::cell::RefCell;

    use exports::wasi::http::handler::Guest as HandlerGuest;
    use exports::wasi::http::types::{
        ErrorCode, FieldName, FieldValue, Fields as FieldsRes, Guest as TypesGuest,
        GuestFields, GuestRequest, GuestRequestOptions, GuestResponse, HeaderError, Method,
        Request as RequestRes, RequestOptions as RequestOptionsRes, RequestOptionsError,
        Response as ResponseRes, Scheme, StatusCode,
    };
    use tegmentum::common::errors::ErrorCategory;
    use wasi::clocks::types::Duration;
    use wasmos::runtime::http as http_cap;
    use wit_bindgen::rt::async_support::StreamResult;
    use wit_bindgen::{spawn_local, FutureReader, StreamReader};

    pub(super) struct Component;

    /// 16 MiB request-body cap. Anything larger returns
    /// `HTTP-request-body-size(Some(len))` without invoking the cap.
    const MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;

    /// Default end-to-end timeout when the caller doesn't specify one
    /// via `x-timeout-ms`. Punting on canonical `request-options` /
    /// capability-config plumbing per ADR-0003 §Rollout.
    const DEFAULT_TIMEOUT_NS: u64 = 30_000_000_000;

    // -----------------------------------------------------------------
    // fields
    // -----------------------------------------------------------------

    pub(super) struct FieldsImpl {
        entries: RefCell<Vec<(FieldName, FieldValue)>>,
    }

    impl GuestFields for FieldsImpl {
        fn new() -> FieldsImpl {
            FieldsImpl {
                entries: RefCell::new(Vec::new()),
            }
        }

        fn from_list(
            entries: Vec<(FieldName, FieldValue)>,
        ) -> Result<FieldsRes, HeaderError> {
            Ok(FieldsRes::new(FieldsImpl {
                entries: RefCell::new(entries),
            }))
        }

        fn get(&self, name: FieldName) -> Vec<FieldValue> {
            let name_lc = name.to_ascii_lowercase();
            self.entries
                .borrow()
                .iter()
                .filter(|(n, _)| n.to_ascii_lowercase() == name_lc)
                .map(|(_, v)| v.clone())
                .collect()
        }

        fn has(&self, name: FieldName) -> bool {
            let name_lc = name.to_ascii_lowercase();
            self.entries
                .borrow()
                .iter()
                .any(|(n, _)| n.to_ascii_lowercase() == name_lc)
        }

        fn set(
            &self,
            name: FieldName,
            values: Vec<FieldValue>,
        ) -> Result<(), HeaderError> {
            let name_lc = name.to_ascii_lowercase();
            let mut entries = self.entries.borrow_mut();
            entries.retain(|(n, _)| n.to_ascii_lowercase() != name_lc);
            for value in values {
                entries.push((name.clone(), value));
            }
            Ok(())
        }

        fn delete(&self, name: FieldName) -> Result<(), HeaderError> {
            let name_lc = name.to_ascii_lowercase();
            self.entries
                .borrow_mut()
                .retain(|(n, _)| n.to_ascii_lowercase() != name_lc);
            Ok(())
        }

        fn get_and_delete(
            &self,
            name: FieldName,
        ) -> Result<Vec<FieldValue>, HeaderError> {
            let name_lc = name.to_ascii_lowercase();
            let mut entries = self.entries.borrow_mut();
            let mut removed = Vec::new();
            entries.retain(|(n, v)| {
                if n.to_ascii_lowercase() == name_lc {
                    removed.push(v.clone());
                    false
                } else {
                    true
                }
            });
            Ok(removed)
        }

        fn append(
            &self,
            name: FieldName,
            value: FieldValue,
        ) -> Result<(), HeaderError> {
            self.entries.borrow_mut().push((name, value));
            Ok(())
        }

        fn copy_all(&self) -> Vec<(FieldName, FieldValue)> {
            self.entries.borrow().clone()
        }

        fn clone(&self) -> FieldsRes {
            FieldsRes::new(FieldsImpl {
                entries: RefCell::new(self.entries.borrow().clone()),
            })
        }
    }

    // -----------------------------------------------------------------
    // request
    // -----------------------------------------------------------------

    pub(super) struct RequestImpl {
        method: RefCell<Method>,
        path_with_query: RefCell<Option<String>>,
        scheme: RefCell<Option<Scheme>>,
        authority: RefCell<Option<String>>,
        headers: FieldsRes,
        /// Body stream stashed from `new` for `handle` to drain. Once
        /// taken, subsequent reads see `None` and produce an empty
        /// body.
        body_reader: RefCell<Option<StreamReader<u8>>>,
    }

    impl GuestRequest for RequestImpl {
        fn new(
            headers: FieldsRes,
            contents: Option<StreamReader<u8>>,
            _trailers: FutureReader<Result<Option<FieldsRes>, ErrorCode>>,
            _options: Option<RequestOptionsRes>,
        ) -> (RequestRes, FutureReader<Result<(), ErrorCode>>) {
            let (fw, fr) =
                wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
            // MVP: signal the body-write-completion future immediately.
            // A spec-accurate impl would resolve it only after handle()
            // has finished consuming the body stream.
            spawn_local(async move {
                let _ = fw.write(Ok(())).await;
            });
            let req = RequestRes::new(RequestImpl {
                method: RefCell::new(Method::Get),
                path_with_query: RefCell::new(None),
                scheme: RefCell::new(None),
                authority: RefCell::new(None),
                headers,
                body_reader: RefCell::new(contents),
            });
            (req, fr)
        }

        fn get_method(&self) -> Method {
            self.method.borrow().clone()
        }

        fn set_method(&self, method: Method) -> Result<(), ()> {
            *self.method.borrow_mut() = method;
            Ok(())
        }

        fn get_path_with_query(&self) -> Option<String> {
            self.path_with_query.borrow().clone()
        }

        fn set_path_with_query(&self, path: Option<String>) -> Result<(), ()> {
            *self.path_with_query.borrow_mut() = path;
            Ok(())
        }

        fn get_scheme(&self) -> Option<Scheme> {
            self.scheme.borrow().clone()
        }

        fn set_scheme(&self, scheme: Option<Scheme>) -> Result<(), ()> {
            *self.scheme.borrow_mut() = scheme;
            Ok(())
        }

        fn get_authority(&self) -> Option<String> {
            self.authority.borrow().clone()
        }

        fn set_authority(&self, authority: Option<String>) -> Result<(), ()> {
            *self.authority.borrow_mut() = authority;
            Ok(())
        }

        fn get_options(&self) -> Option<RequestOptionsRes> {
            None
        }

        fn get_headers(&self) -> FieldsRes {
            // MVP: returns a fresh empty resource. Real impl would share
            // the stored `self.headers` via an Arc-like wrapper.
            FieldsRes::new(FieldsImpl {
                entries: RefCell::new(Vec::new()),
            })
        }

        fn consume_body(
            _this: RequestRes,
            _res: FutureReader<Result<(), ErrorCode>>,
        ) -> (
            StreamReader<u8>,
            FutureReader<Result<Option<FieldsRes>, ErrorCode>>,
        ) {
            let (_sw, sr) = wit_stream::new::<u8>();
            let (fw, fr) = wit_future::new::<Result<Option<FieldsRes>, ErrorCode>>(|| Ok(None));
            spawn_local(async move {
                let _ = fw.write(Ok(None)).await;
            });
            (sr, fr)
        }
    }

    // -----------------------------------------------------------------
    // request-options
    // -----------------------------------------------------------------

    pub(super) struct RequestOptionsImpl {
        connect_timeout: RefCell<Option<Duration>>,
        first_byte_timeout: RefCell<Option<Duration>>,
        between_bytes_timeout: RefCell<Option<Duration>>,
    }

    impl GuestRequestOptions for RequestOptionsImpl {
        fn new() -> RequestOptionsImpl {
            RequestOptionsImpl {
                connect_timeout: RefCell::new(None),
                first_byte_timeout: RefCell::new(None),
                between_bytes_timeout: RefCell::new(None),
            }
        }

        fn get_connect_timeout(&self) -> Option<Duration> {
            *self.connect_timeout.borrow()
        }

        fn set_connect_timeout(
            &self,
            duration: Option<Duration>,
        ) -> Result<(), RequestOptionsError> {
            *self.connect_timeout.borrow_mut() = duration;
            Ok(())
        }

        fn get_first_byte_timeout(&self) -> Option<Duration> {
            *self.first_byte_timeout.borrow()
        }

        fn set_first_byte_timeout(
            &self,
            duration: Option<Duration>,
        ) -> Result<(), RequestOptionsError> {
            *self.first_byte_timeout.borrow_mut() = duration;
            Ok(())
        }

        fn get_between_bytes_timeout(&self) -> Option<Duration> {
            *self.between_bytes_timeout.borrow()
        }

        fn set_between_bytes_timeout(
            &self,
            duration: Option<Duration>,
        ) -> Result<(), RequestOptionsError> {
            *self.between_bytes_timeout.borrow_mut() = duration;
            Ok(())
        }

        fn clone(&self) -> RequestOptionsRes {
            RequestOptionsRes::new(RequestOptionsImpl {
                connect_timeout: RefCell::new(*self.connect_timeout.borrow()),
                first_byte_timeout: RefCell::new(*self.first_byte_timeout.borrow()),
                between_bytes_timeout: RefCell::new(*self.between_bytes_timeout.borrow()),
            })
        }
    }

    // -----------------------------------------------------------------
    // response
    // -----------------------------------------------------------------

    pub(super) struct ResponseImpl {
        status_code: RefCell<StatusCode>,
        headers: FieldsRes,
        /// Buffered body from `wasmos:runtime/http/fetch`, awaiting a
        /// call to `consume-body` to flush it into the response
        /// `stream<u8>`. `None` after it has been consumed.
        body: RefCell<Option<Vec<u8>>>,
    }

    impl GuestResponse for ResponseImpl {
        fn new(
            headers: FieldsRes,
            contents: Option<StreamReader<u8>>,
            _trailers: FutureReader<Result<Option<FieldsRes>, ErrorCode>>,
        ) -> (ResponseRes, FutureReader<Result<(), ErrorCode>>) {
            let (fw, fr) =
                wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
            if let Some(reader) = contents {
                spawn_local(async move {
                    let mut r = reader;
                    let mut buf: Vec<u8> = Vec::new();
                    loop {
                        let (status, filled) = r.read(buf).await;
                        match status {
                            StreamResult::Complete(_) => {
                                buf = filled;
                                buf.clear();
                            }
                            StreamResult::Dropped | StreamResult::Cancelled => break,
                        }
                    }
                    let _ = fw.write(Ok(())).await;
                });
            } else {
                spawn_local(async move {
                    let _ = fw.write(Ok(())).await;
                });
            }
            let res = ResponseRes::new(ResponseImpl {
                status_code: RefCell::new(200),
                headers,
                body: RefCell::new(None),
            });
            (res, fr)
        }

        fn get_status_code(&self) -> StatusCode {
            *self.status_code.borrow()
        }

        fn set_status_code(&self, status: StatusCode) -> Result<(), ()> {
            *self.status_code.borrow_mut() = status;
            Ok(())
        }

        fn get_headers(&self) -> FieldsRes {
            FieldsRes::new(FieldsImpl {
                entries: RefCell::new(self.headers.get::<FieldsImpl>().entries.borrow().clone()),
            })
        }

        fn consume_body(
            this: ResponseRes,
            _res: FutureReader<Result<(), ErrorCode>>,
        ) -> (
            StreamReader<u8>,
            FutureReader<Result<Option<FieldsRes>, ErrorCode>>,
        ) {
            let body = this
                .get::<ResponseImpl>()
                .body
                .borrow_mut()
                .take()
                .unwrap_or_default();
            let (mut sw, sr) = wit_stream::new::<u8>();
            let (fw, fr) =
                wit_future::new::<Result<Option<FieldsRes>, ErrorCode>>(|| Ok(None));
            spawn_local(async move {
                if !body.is_empty() {
                    let _ = sw.write_all(body).await;
                }
                drop(sw);
                let _ = fw.write(Ok(None)).await;
            });
            (sr, fr)
        }
    }

    // -----------------------------------------------------------------
    // handler — wasmos:runtime/http/fetch dispatch (ADR-0003)
    // -----------------------------------------------------------------

    fn method_to_string(method: &Method) -> String {
        match method {
            Method::Get => "GET".into(),
            Method::Head => "HEAD".into(),
            Method::Post => "POST".into(),
            Method::Put => "PUT".into(),
            Method::Delete => "DELETE".into(),
            Method::Connect => "CONNECT".into(),
            Method::Options => "OPTIONS".into(),
            Method::Trace => "TRACE".into(),
            Method::Patch => "PATCH".into(),
            Method::Other(s) => s.clone(),
        }
    }

    fn build_url(
        scheme: &Option<Scheme>,
        authority: &Option<String>,
        path: &Option<String>,
    ) -> String {
        let scheme_str: &str = match scheme.as_ref() {
            Some(Scheme::Http) => "http",
            Some(Scheme::Https) => "https",
            Some(Scheme::Other(s)) => s.as_str(),
            None => "https",
        };
        let authority = authority.as_deref().unwrap_or("");
        let path = path.as_deref().unwrap_or("/");
        format!("{}://{}{}", scheme_str, authority, path)
    }

    /// Pull an `x-timeout-ms` header out of the request. Not
    /// canonical — a follow-up ADR (per ADR-0003 §Consequences) will
    /// route timeout via `request-options` and the capability-grant
    /// schema.
    fn extract_timeout_ns(headers: &[(FieldName, FieldValue)]) -> u64 {
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("x-timeout-ms") {
                if let Ok(s) = std::str::from_utf8(value) {
                    if let Ok(ms) = s.trim().parse::<u64>() {
                        return ms.saturating_mul(1_000_000);
                    }
                }
            }
        }
        DEFAULT_TIMEOUT_NS
    }

    fn map_cap_error(err: http_cap::Error) -> ErrorCode {
        let msg_lc = err.message.to_ascii_lowercase();
        match err.category {
            ErrorCategory::Unsupported => ErrorCode::InternalError(Some(
                "http capability not provisioned".into(),
            )),
            ErrorCategory::InvalidArgument => ErrorCode::HttpRequestUriInvalid,
            ErrorCategory::PermissionDenied => ErrorCode::HttpRequestDenied,
            ErrorCategory::ResourceExhausted => ErrorCode::ConnectionLimitReached,
            ErrorCategory::Io => {
                if msg_lc.contains("timeout") || msg_lc.contains("timed out") {
                    ErrorCode::HttpResponseTimeout
                } else if msg_lc.contains("refused") {
                    ErrorCode::ConnectionRefused
                } else if msg_lc.contains("dns") {
                    ErrorCode::DnsError(exports::wasi::http::types::DnsErrorPayload {
                        rcode: None,
                        info_code: None,
                    })
                } else if msg_lc.contains("tls") {
                    ErrorCode::TlsProtocolError
                } else {
                    ErrorCode::HttpProtocolError
                }
            }
            _ => ErrorCode::InternalError(Some(err.message)),
        }
    }

    async fn dispatch(request: RequestRes) -> Result<ResponseRes, ErrorCode> {
        let ri = request.get::<RequestImpl>();
        let method = method_to_string(&ri.method.borrow());
        let url = build_url(
            &ri.scheme.borrow(),
            &ri.authority.borrow(),
            &ri.path_with_query.borrow(),
        );
        let header_entries: Vec<(FieldName, FieldValue)> =
            ri.headers.get::<FieldsImpl>().entries.borrow().clone();
        let timeout_ns = extract_timeout_ns(&header_entries);

        // Drain the request body into a bounded Vec<u8>. The
        // wit-bindgen 0.60 StreamReader loop passes the buffer through
        // read()/filled and detects end-of-stream via Dropped (see
        // docs/wit-bindgen-stream-returns.md).
        let body_reader = ri.body_reader.borrow_mut().take();
        let body: Vec<u8> = if let Some(mut r) = body_reader {
            let mut collected: Vec<u8> = Vec::new();
            loop {
                if collected.len() == collected.capacity() {
                    collected.reserve(4096);
                }
                let (status, filled) = r.read(collected).await;
                collected = filled;
                match status {
                    StreamResult::Complete(_) => {
                        if collected.len() > MAX_REQUEST_BODY {
                            return Err(ErrorCode::HttpRequestBodySize(Some(
                                collected.len() as u64,
                            )));
                        }
                    }
                    StreamResult::Dropped | StreamResult::Cancelled => break,
                }
            }
            collected
        } else {
            Vec::new()
        };

        let cap_req = http_cap::Request {
            method,
            url,
            headers: header_entries,
            body,
            timeout_ns,
        };

        let cap_resp = http_cap::fetch(&cap_req).map_err(map_cap_error)?;

        let response_headers = FieldsRes::new(FieldsImpl {
            entries: RefCell::new(cap_resp.headers),
        });
        Ok(ResponseRes::new(ResponseImpl {
            status_code: RefCell::new(cap_resp.status),
            headers: response_headers,
            body: RefCell::new(Some(cap_resp.body)),
        }))
    }

    // -----------------------------------------------------------------
    // Guest impls (interface-level)
    // -----------------------------------------------------------------

    impl TypesGuest for Component {
        type Fields = FieldsImpl;
        type Request = RequestImpl;
        type RequestOptions = RequestOptionsImpl;
        type Response = ResponseImpl;
    }

    impl HandlerGuest for Component {
        async fn handle(
            request: RequestRes,
        ) -> Result<ResponseRes, ErrorCode> {
            dispatch(request).await
        }
    }

    export!(Component);
}

// Non-wasm host builds compile as an empty crate so IDE / cargo check
// against the workspace still succeeds.
#[cfg(not(target_family = "wasm"))]
pub fn _placeholder() {}
