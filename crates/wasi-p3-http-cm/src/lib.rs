//! Componentized `wasi:http@0.3.0` (types + handler).
//!
//! MVP scaffold: fields/request/response/request-options resources present at
//! the WIT surface; handler.handle stubbed to `internal-error`. Uses the
//! wit-bindgen 0.60 stream-return + `wit_stream::new` / `wit_future::new`
//! pattern per docs/wit-bindgen-stream-returns.md.
//!
//! `wasip2:host/primitives` has no HTTP or socket leaves today, so
//! `handler.handle` returns `error-code::internal-error("scaffold-only …")`.
//! The audit + design proposal for the two viable routes (sockets +
//! cleartext HTTP/1.1 vs. an HTTP-shaped host primitive à la
//! browser-wit `fetch-host`) lives in `docs/http-handler-impl.md`;
//! when either route lands the guts here swap in without changing the
//! componentized WIT surface.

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
    use wasi::clocks::types::Duration;
    use wit_bindgen::rt::async_support::StreamResult;
    use wit_bindgen::{spawn_local, FutureReader, StreamReader};

    pub(super) struct Component;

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
            // Drain any body-contents stream so the caller isn't blocked;
            // MVP has no downstream to feed it into.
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
            let req = RequestRes::new(RequestImpl {
                method: RefCell::new(Method::Get),
                path_with_query: RefCell::new(None),
                scheme: RefCell::new(None),
                authority: RefCell::new(None),
                headers,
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
                entries: RefCell::new(Vec::new()),
            })
        }

        fn consume_body(
            _this: ResponseRes,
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
            _request: RequestRes,
        ) -> Result<ResponseRes, ErrorCode> {
            // Scaffold: no client-side HTTP wired. `wasip2:host/primitives`
            // has neither HTTP nor socket leaves today (audit +
            // sockets-vs-fetch-host design proposal in
            // docs/http-handler-impl.md). Route A (sockets + guest-side
            // HTTP/1.1) is blocked on the missing socket primitives and
            // then on TLS-in-Wasm; Route B (host-side fetch primitive)
            // needs an ADR-shaped decision on pushing HTTP semantics
            // below the primitives boundary. Until one lands, return
            // internal-error with a pointer at the doc rather than
            // half-implementing either route.
            Err(ErrorCode::InternalError(Some(
                "wasi-p3-http-cm: handler.handle is scaffold-only; \
                 see docs/http-handler-impl.md for the design proposal \
                 and the two-route audit"
                    .to_string(),
            )))
        }
    }

    export!(Component);
}

// Non-wasm host builds compile as an empty crate so IDE / cargo check
// against the workspace still succeeds.
#[cfg(not(target_family = "wasm"))]
pub fn _placeholder() {}
