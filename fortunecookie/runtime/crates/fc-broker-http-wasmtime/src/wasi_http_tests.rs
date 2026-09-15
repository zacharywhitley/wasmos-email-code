//! Integration tests for the `fortunecookie:broker-http-wasi/wasi-http`
//! interface.
//!
//! Every test guest here is a real WebAssembly Component authored at
//! test time from a hand-written core WAT module + WIT world using the
//! `wit-component` embed/encode pipeline — the same pipeline the
//! non-wasi facade tests and `fc-broker-fs-wasmtime` use. No `build.rs`,
//! no pre-built `.wasm` fixtures — everything runs from `str` literals
//! compiled at test time.
//!
//! ## Return convention for the `run` export
//!
//! Every test guest exports `run: func() -> s32` with the following
//! encoding, which matches the crate's non-wasi facade tests so an
//! ABI-level regression in either surface shows up under the same
//! variant discriminant order:
//!
//! | value | meaning                                       |
//! |-------|-----------------------------------------------|
//! | `0`   | Underlying WIT call returned `result::ok`     |
//! | `1`   | `http-error::not-authorized`                  |
//! | `2`   | `http-error::authority-blocked(_)`            |
//! | `3`   | `http-error::method-blocked(_)`               |
//! | `4`   | `http-error::path-blocked(_)`                 |
//! | `5`   | `http-error::body-too-large`                  |
//! | `6`   | `http-error::transport-error(_)`              |
//!
//! ## Outbound transport
//!
//! Every test installs a custom [`WasiHttpHooks`] whose `send_request`
//! returns a synthetic ready-response (status 200, empty body). No test
//! touches the network. Gate-failure tests never reach `send_request`
//! because the four FC-0011 gates fire in the host's `handle`
//! implementation before the outgoing-request is handed to
//! wasmtime-wasi-http.

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef, COOKIE_ID_LEN,
};
use fc_broker_http::{
    RestrictedOutgoingHandler, CONSTRAINT_AUTHORITIES, CONSTRAINT_MAX_BODY_BYTES,
    CONSTRAINT_METHODS, CONSTRAINT_PATH_PREFIX, OUTGOING_HANDLER_RESOURCE, WASI_HTTP_TYPES,
};
use http_body_util::{BodyExt, Empty};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
// wasmtime-wasi-http 48 moved WasiHttpHooks to the crate root and
// rewrote `send_request` to be async-returning: it now takes a
// completion future for the request body and yields a future
// producing (response, response-body-completion). Types like
// HostFutureIncomingResponse and OutgoingRequestConfig went away
// with the rewrite. See RFC FC-0011 for the migration story.
use std::future::Future;
use wasmtime_wasi_http::{Error as WasiHttpError, RequestOptions, WasiBody, WasiHttpHooks};

use crate::wasi_http::{add_to_linker, BrokerHttpWasiGuest, WasiHttpBrokerHost};

// -------------------------------------------------------------------------
// Grant + host fixture helpers.
// -------------------------------------------------------------------------

fn parse_iface(canonical: &str) -> InterfaceId {
    let (ns_pkg, iface_ver) = canonical.split_once('/').expect("canonical iface");
    let (namespace, package) = ns_pkg.split_once(':').expect("ns:pkg");
    let (interface, version) = iface_ver.split_once('@').expect("iface@version");
    InterfaceId::new(namespace, package, interface, version)
}

fn provenance() -> GrantProvenance {
    GrantProvenance {
        cookie_id: [0x33; COOKIE_ID_LEN],
        signers: vec![SignerRef::new("did:web", "test.example.com")],
        delegation_chain: None,
        issued_at: 1_800_000_000,
    }
}

fn make_grant(
    authorities: &[&str],
    methods: &[&str],
    path_prefix: Option<&str>,
    max_body_bytes: Option<i64>,
) -> EffectiveGrant {
    let mut constraints = vec![
        Constraint::ListStringValue(
            CONSTRAINT_AUTHORITIES.into(),
            authorities.iter().map(|s| (*s).to_string()).collect(),
        ),
        Constraint::ListStringValue(
            CONSTRAINT_METHODS.into(),
            methods.iter().map(|s| (*s).to_string()).collect(),
        ),
    ];
    if let Some(prefix) = path_prefix {
        constraints.push(Constraint::StringValue(
            CONSTRAINT_PATH_PREFIX.into(),
            prefix.into(),
        ));
    }
    if let Some(cap) = max_body_bytes {
        constraints.push(Constraint::IntegerValue(
            CONSTRAINT_MAX_BODY_BYTES.into(),
            cap,
        ));
    }
    EffectiveGrant {
        interface: parse_iface(WASI_HTTP_TYPES),
        resource: Some(OUTGOING_HANDLER_RESOURCE.into()),
        operations: vec!["send".into()],
        constraints,
        expires_at: None,
        provenance: provenance(),
        capability_ref: None,
    }
}

// -------------------------------------------------------------------------
// Test-only WasiHttpHooks implementation.
// -------------------------------------------------------------------------

/// A [`WasiHttpHooks`] that returns a synthetic 200 response for every
/// request. Records the requests it saw for optional assertions.
#[derive(Default, Clone)]
struct StubHooks {
    seen: Arc<Mutex<Vec<hyper::Request<()>>>>,
}

impl WasiHttpHooks for StubHooks {
    fn send_request(
        &mut self,
        request: http::Request<WasiBody>,
        _options: Option<RequestOptions>,
        _fut: Box<dyn Future<Output = Result<(), WasiHttpError>> + Send>,
    ) -> Box<
        dyn Future<
                Output = Result<
                    (
                        http::Response<WasiBody>,
                        Box<dyn Future<Output = Result<(), WasiHttpError>> + Send>,
                    ),
                    WasiHttpError,
                >,
            > + Send,
    > {
        // Record parts (method, URI, headers) without the streaming
        // body — the tests assert only on captured request fields.
        let (parts, _body) = request.into_parts();
        let recorded = hyper::Request::from_parts(parts, ());
        self.seen.lock().unwrap().push(recorded);

        // Synthetic 200 with an empty body. `Pin::from(Box::new(...))`
        // adapts the raw `async move` into the `Box<dyn Future>` the
        // trait demands.
        Box::new(async move {
            let empty_body: WasiBody = Empty::<Bytes>::new()
                .map_err(|_| unreachable!("Empty is Infallible"))
                .boxed_unsync();
            let response = http::Response::builder()
                .status(200)
                .body(empty_body)
                .expect("build response");
            let done: Box<dyn Future<Output = Result<(), WasiHttpError>> + Send> =
                Box::new(async { Ok(()) });
            Ok((response, done))
        })
    }
}

// -------------------------------------------------------------------------
// wit-component wrapper.
// -------------------------------------------------------------------------

/// Wrap a caller-supplied core WAT module into a component targeting
/// the crate's real `broker-http-wasi-guest` world. Uses
/// `wit-component`'s embed/encode pipeline so the resulting bytes are
/// byte-equivalent to what a `wit-bindgen`-generated guest would
/// produce.
///
/// We push the crate's own `wit/wasi` directory (containing both the
/// wasi:http@0.2.12 deps and `broker-http-wasi.wit`) so the world we
/// resolve is literally the world the host has bindgen'd against —
/// there is no test-only mirror.
fn wrap_guest_module(core_wat: &str) -> Vec<u8> {
    let mut core_bytes = wat::parse_str(core_wat)
        .unwrap_or_else(|e| panic!("core WAT parse failed:\n{core_wat}\n{e}"));

    let mut resolve = wit_parser::Resolve::default();

    let wit_wasi_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("wit/wasi");
    let (pkg, _) = resolve
        .push_dir(&wit_wasi_dir)
        .unwrap_or_else(|e| panic!("push wasi wit dir {wit_wasi_dir:?}: {e:?}"));
    let world = resolve
        .select_world(&[pkg], Some("broker-http-wasi-guest"))
        .expect("select world");

    wit_component::embed_component_metadata(
        &mut core_bytes,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )
    .expect("embed metadata");

    let mut encoder = wit_component::ComponentEncoder::default()
        .validate(true)
        .module(&core_bytes)
        .expect("encoder module");
    encoder.encode().expect("encode component")
}

// -------------------------------------------------------------------------
// Test WAT builder.
// -------------------------------------------------------------------------

/// Fixed base address of the string payload area.
const PAYLOAD_BASE: u32 = 256;

/// Encode `bytes` as a WAT string literal (`\XX` per byte).
fn wat_data_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 4);
    for &b in bytes {
        s.push_str(&format!("\\{:02x}", b));
    }
    s
}

/// Compact spec for a request the guest builds via
/// `build-test-request`.
struct GuestRequest<'a> {
    method: &'a str,
    authority: &'a str,
    path: &'a str,
    /// Explicit content-length header on the outgoing-request. The
    /// body-size gate reads the value from this header on the wasi:http
    /// path (see `wasi_http` module docstring).
    content_length: Option<u64>,
}

/// Compact spec for a request the guest builds via
/// `build-test-request-with-body`. Same as [`GuestRequest`] plus the
/// body-side knobs: total bytes written and chunk fragmentation.
struct GuestRequestWithBody<'a> {
    method: &'a str,
    authority: &'a str,
    path: &'a str,
    /// Explicit content-length header on the outgoing-request. May
    /// disagree with `body_bytes` — the byte-for-byte gate must count
    /// real bytes and ignore lying headers.
    content_length: Option<u64>,
    /// Total bytes written to the outgoing-body's output-stream.
    body_bytes: u64,
    /// Number of separate output-stream writes the body is split into
    /// (fragmentation control). One write per chunk means the drain in
    /// `handle` sees this many `Bytes` frames on the internal mpsc.
    chunk_count: u32,
}

/// A single string / body allocation placed at PAYLOAD_BASE + offset.
struct Placement {
    ptr: u32,
    len: u32,
}

/// Everything the WAT template needs to build a `build-test-request`
/// call plus the subsequent `handle`.
struct GuestRequestPlacements {
    payload_bytes: Vec<u8>,
    method: Placement,
    authority: Placement,
    path: Placement,
}

fn place_request(req: &GuestRequest<'_>) -> GuestRequestPlacements {
    let mut payload: Vec<u8> = Vec::new();

    fn push(s: &[u8], payload: &mut Vec<u8>) -> Placement {
        let ptr = PAYLOAD_BASE + payload.len() as u32;
        payload.extend_from_slice(s);
        Placement {
            ptr,
            len: s.len() as u32,
        }
    }

    let method = push(req.method.as_bytes(), &mut payload);
    let authority = push(req.authority.as_bytes(), &mut payload);
    let path = push(req.path.as_bytes(), &mut payload);
    GuestRequestPlacements {
        payload_bytes: payload,
        method,
        authority,
        path,
    }
}

/// Build a guest that constructs a wasi:http/types.outgoing-request
/// via `build-test-request`, calls `open-primary` for a handler, and
/// then invokes `handle`. Encodes the outcome as the crate's
/// module-level s32 discriminant.
///
/// Canonical ABI shapes exercised here:
///  - `build-test-request(method-ptr, method-len, authority-ptr,
///    authority-len, path-ptr, path-len, cl-disc, cl-value)`
///    → i32 (outgoing-request handle).
///  - `open-primary()` → i32 (handler handle).
///  - `[method]restricted-outgoing-handler.handle(handler, request,
///    ret-ptr)` → writes 16 bytes at ret-ptr.
///
/// Return layout at ret-ptr (byte offsets):
///   [0]     outer discriminant (0 = Ok, 1 = Err)
///   [4..8]  Ok payload = future-incoming-response handle
///   [4]     Err inner discriminant (http-error variant)
fn send_request_guest(req: &GuestRequest<'_>) -> Vec<u8> {
    let p = place_request(req);
    let payload_wat = wat_data_bytes(&p.payload_bytes);

    // Content-length encoding: option<u64>.
    //   None → (disc=0, value=0)
    //   Some(v) → (disc=1, value=v)
    // Under the canonical ABI on wasm32, u64 lowers to i64 (not two
    // i32s), so the flat form of option<u64> is (i32 disc, i64 value).
    let (cl_disc, cl_value) = match req.content_length {
        None => (0u32, 0u64),
        Some(v) => (1u32, v),
    };

    let module = format!(
        r#"
(module
  ;; wasi:http/types resource-drop helpers so the guest can release
  ;; the wasi:http resources it obtains and does not leak into the
  ;; store's table.
  (import "wasi:http/types@0.2.12" "[resource-drop]outgoing-request"
    (func $req.drop (param i32)))
  (import "wasi:http/types@0.2.12" "[resource-drop]future-incoming-response"
    (func $future.drop (param i32)))

  ;; Our crate's facade.
  (import "fortunecookie:broker-http-wasi/wasi-http@0.1.0" "open-primary"
    (func $open-primary (result i32)))
  (import "fortunecookie:broker-http-wasi/wasi-http@0.1.0" "[resource-drop]restricted-outgoing-handler"
    (func $handler.drop (param i32)))
  ;; build-test-request(method_ptr, method_len,
  ;;                    authority_ptr, authority_len,
  ;;                    path_ptr, path_len,
  ;;                    cl_disc, cl_value) -> i32
  ;;
  ;; option<u64> flat form on wasm32: (i32 disc, i64 value). Some(v)
  ;; passes disc=1 and value=v; None passes disc=0 and value=0 (the
  ;; value slot is ignored on the callee side).
  (import "fortunecookie:broker-http-wasi/wasi-http@0.1.0" "build-test-request"
    (func $build-request
      (param i32 i32 i32 i32 i32 i32 i32 i64)
      (result i32)))
  ;; [method]restricted-outgoing-handler.handle(handler, request, ret_ptr)
  (import "fortunecookie:broker-http-wasi/wasi-http@0.1.0"
          "[method]restricted-outgoing-handler.handle"
    (func $handler.handle (param i32 i32 i32)))

  (memory (export "memory") 2)
  (data (i32.const {payload_base}) "{payload_wat}")

  (global $bump (mut i32) (i32.const 8192))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)

  (func (export "run") (result i32)
    (local $handler i32)
    (local $req i32)
    (local $future i32)
    (local $result i32)

    ;; Build the outgoing-request server-side.
    i32.const {method_ptr}
    i32.const {method_len}
    i32.const {authority_ptr}
    i32.const {authority_len}
    i32.const {path_ptr}
    i32.const {path_len}
    i32.const {cl_disc}
    i64.const {cl_value}
    call $build-request
    local.set $req

    ;; Grab the primary handler.
    call $open-primary
    local.set $handler

    ;; handle(handler, request) writes 16 bytes at ret_ptr = 128.
    local.get $handler
    local.get $req
    i32.const 128
    call $handler.handle

    ;; disc at [128]. Ok -> 0 (drop the future); Err -> variant disc
    ;; at [132] plus one.
    (block $done (result i32)
      (block $err
        (br_if $err (i32.load8_u (i32.const 128)))
        ;; Ok path: read the future handle at [128+4] and drop it so
        ;; the resource table does not leak a HostFutureIncomingResponse.
        i32.const 128
        i32.load offset=4
        local.tee $future
        call $future.drop
        i32.const 0
        br $done)
      ;; Err path: return the http-error variant disc + 1.
      i32.const 132
      i32.load8_u
      i32.const 1
      i32.add)
    local.set $result

    ;; Drop the handler handle. The request handle is consumed by
    ;; handle() and does not need dropping — the gate-failure paths
    ;; delete it from the table too.
    local.get $handler
    call $handler.drop

    local.get $result)
)
"#,
        payload_base = PAYLOAD_BASE,
        payload_wat = payload_wat,
        method_ptr = p.method.ptr,
        method_len = p.method.len,
        authority_ptr = p.authority.ptr,
        authority_len = p.authority.len,
        path_ptr = p.path.ptr,
        path_len = p.path.len,
        cl_disc = cl_disc,
        cl_value = cl_value,
    );
    wrap_guest_module(&module)
}

/// Same as [`send_request_guest`] but builds the request via the
/// `build-test-request-with-body` helper so the outgoing-body's
/// output-stream is exercised (and the byte-for-byte gate at
/// `handle` time has real bytes to count).
///
/// Canonical ABI shape of the new helper on wasm32:
///  - `build-test-request-with-body(method-ptr, method-len,
///    authority-ptr, authority-len, path-ptr, path-len, cl-disc,
///    cl-value, body-bytes, chunk-count)`
///  - Flat form: `(i32 method_ptr, i32 method_len, i32 auth_ptr,
///    i32 auth_len, i32 path_ptr, i32 path_len, i32 cl_disc,
///    i64 cl_value, i64 body_bytes, i32 chunk_count) -> i32`.
///  - `option<u64>` lowers to `(i32 disc, i64 value)`, `u64` lowers to
///    `i64`, `u32` lowers to `i32`.
fn send_request_guest_with_body(req: &GuestRequestWithBody<'_>) -> Vec<u8> {
    let p = place_request(&GuestRequest {
        method: req.method,
        authority: req.authority,
        path: req.path,
        content_length: req.content_length,
    });
    let payload_wat = wat_data_bytes(&p.payload_bytes);

    let (cl_disc, cl_value) = match req.content_length {
        None => (0u32, 0u64),
        Some(v) => (1u32, v),
    };

    let module = format!(
        r#"
(module
  (import "wasi:http/types@0.2.12" "[resource-drop]outgoing-request"
    (func $req.drop (param i32)))
  (import "wasi:http/types@0.2.12" "[resource-drop]future-incoming-response"
    (func $future.drop (param i32)))

  (import "fortunecookie:broker-http-wasi/wasi-http@0.1.0" "open-primary"
    (func $open-primary (result i32)))
  (import "fortunecookie:broker-http-wasi/wasi-http@0.1.0" "[resource-drop]restricted-outgoing-handler"
    (func $handler.drop (param i32)))
  ;; build-test-request-with-body(method_ptr, method_len,
  ;;                              authority_ptr, authority_len,
  ;;                              path_ptr, path_len,
  ;;                              cl_disc, cl_value,
  ;;                              body_bytes, chunk_count) -> i32
  (import "fortunecookie:broker-http-wasi/wasi-http@0.1.0"
          "build-test-request-with-body"
    (func $build-request-body
      (param i32 i32 i32 i32 i32 i32 i32 i64 i64 i32)
      (result i32)))
  (import "fortunecookie:broker-http-wasi/wasi-http@0.1.0"
          "[method]restricted-outgoing-handler.handle"
    (func $handler.handle (param i32 i32 i32)))

  (memory (export "memory") 2)
  (data (i32.const {payload_base}) "{payload_wat}")

  (global $bump (mut i32) (i32.const 8192))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)

  (func (export "run") (result i32)
    (local $handler i32)
    (local $req i32)
    (local $future i32)
    (local $result i32)

    ;; Build the outgoing-request with a body server-side.
    i32.const {method_ptr}
    i32.const {method_len}
    i32.const {authority_ptr}
    i32.const {authority_len}
    i32.const {path_ptr}
    i32.const {path_len}
    i32.const {cl_disc}
    i64.const {cl_value}
    i64.const {body_bytes}
    i32.const {chunk_count}
    call $build-request-body
    local.set $req

    call $open-primary
    local.set $handler

    local.get $handler
    local.get $req
    i32.const 128
    call $handler.handle

    (block $done (result i32)
      (block $err
        (br_if $err (i32.load8_u (i32.const 128)))
        i32.const 128
        i32.load offset=4
        local.tee $future
        call $future.drop
        i32.const 0
        br $done)
      i32.const 132
      i32.load8_u
      i32.const 1
      i32.add)
    local.set $result

    local.get $handler
    call $handler.drop

    local.get $result)
)
"#,
        payload_base = PAYLOAD_BASE,
        payload_wat = payload_wat,
        method_ptr = p.method.ptr,
        method_len = p.method.len,
        authority_ptr = p.authority.ptr,
        authority_len = p.authority.len,
        path_ptr = p.path.ptr,
        path_len = p.path.len,
        cl_disc = cl_disc,
        cl_value = cl_value,
        body_bytes = req.body_bytes,
        chunk_count = req.chunk_count,
    );
    wrap_guest_module(&module)
}

// -------------------------------------------------------------------------
// End-to-end driver.
// -------------------------------------------------------------------------

fn run_guest(bytes: &[u8], host: WasiHttpBrokerHost) -> i32 {
    let engine = Engine::default();
    let component = Component::new(&engine, bytes).expect("component parse");
    let mut linker: Linker<WasiHttpBrokerHost> = Linker::new(&engine);
    add_to_linker(&mut linker).expect("attach wasi-http");
    let mut store = Store::new(&engine, host);
    let broker =
        BrokerHttpWasiGuest::instantiate(&mut store, &component, &linker).expect("instantiate");
    broker.call_run(&mut store).expect("call run")
}

fn insert_handler(host: &mut WasiHttpBrokerHost, grant: EffectiveGrant) {
    let handler = RestrictedOutgoingHandler::materialise(&grant, 0).expect("materialise");
    let transport = crate::refuse_all_transport();
    host.broker()
        .insert(handler, grant, transport)
        .expect("insert handler template");
}

fn host_with_grant(grant: EffectiveGrant) -> (WasiHttpBrokerHost, StubHooks) {
    let hooks = StubHooks::default();
    let mut host = WasiHttpBrokerHost::with_hooks(Box::new(hooks.clone()));
    insert_handler(&mut host, grant);
    (host, hooks)
}

// -------------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------------

#[test]
fn guest_sends_authorised_request() {
    // FC-0011: grant allows GET example.com:443/v1/*. The stubbed
    // send_request records the forwarded request; the guest observes
    // result::ok.
    let grant = make_grant(&["example.com:443"], &["GET"], Some("/v1"), Some(1024));
    let (host, hooks) = host_with_grant(grant);

    let bytes = send_request_guest(&GuestRequest {
        method: "GET",
        authority: "example.com:443",
        path: "/v1/status",
        content_length: None,
    });
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "guest should observe result::ok");

    let recorded = hooks.seen.lock().unwrap();
    assert_eq!(recorded.len(), 1, "stub should observe exactly one request");
    let req = &recorded[0];
    assert_eq!(req.method(), hyper::Method::GET);
    // wasi:http rebuilds the URI as https://<authority>/<path> before
    // passing to send_request. Verify the path prefix survived.
    assert!(
        req.uri().to_string().contains("/v1/status"),
        "recorded uri does not contain path: {}",
        req.uri()
    );
}

#[test]
fn guest_authority_blocked() {
    // Grant only lists example.com; guest targets evil.example.com.
    let grant = make_grant(&["example.com:443"], &["GET"], None, None);
    let (host, hooks) = host_with_grant(grant);

    let bytes = send_request_guest(&GuestRequest {
        method: "GET",
        authority: "evil.example.com:443",
        path: "/",
        content_length: None,
    });
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 2, "expected authority-blocked (variant disc 1)");
    assert!(
        hooks.seen.lock().unwrap().is_empty(),
        "gate should block before send_request",
    );
}

#[test]
fn guest_method_blocked() {
    // GET is allowed; guest sends POST.
    let grant = make_grant(&["example.com:443"], &["GET"], None, None);
    let (host, hooks) = host_with_grant(grant);

    let bytes = send_request_guest(&GuestRequest {
        method: "POST",
        authority: "example.com:443",
        path: "/",
        content_length: None,
    });
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 3, "expected method-blocked (variant disc 2)");
    assert!(hooks.seen.lock().unwrap().is_empty());
}

#[test]
fn guest_path_blocked() {
    // Only paths under /v1 are allowed.
    let grant = make_grant(&["example.com:443"], &["GET"], Some("/v1"), None);
    let (host, hooks) = host_with_grant(grant);

    let bytes = send_request_guest(&GuestRequest {
        method: "GET",
        authority: "example.com:443",
        path: "/v2/status",
        content_length: None,
    });
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 4, "expected path-blocked (variant disc 3)");
    assert!(hooks.seen.lock().unwrap().is_empty());
}

#[test]
fn guest_body_too_large() {
    // max-body-bytes = 4; guest declares content-length = 5.
    let grant = make_grant(&["example.com:443"], &["POST"], None, Some(4));
    let (host, hooks) = host_with_grant(grant);

    let bytes = send_request_guest(&GuestRequest {
        method: "POST",
        authority: "example.com:443",
        path: "/",
        content_length: Some(5),
    });
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 5, "expected body-too-large (variant disc 4)");
    assert!(hooks.seen.lock().unwrap().is_empty());
}

#[test]
fn open_primary_before_insert_traps() {
    // Guest calls open-primary against a host with zero templates. The
    // host returns an error, wasmtime surfaces it as a trap, and
    // call_run returns Err(_).
    let bytes = send_request_guest(&GuestRequest {
        method: "GET",
        authority: "example.com:443",
        path: "/",
        content_length: None,
    });
    let host = WasiHttpBrokerHost::with_hooks(Box::new(StubHooks::default()));

    let engine = Engine::default();
    let component = Component::new(&engine, &bytes).expect("component parse");
    let mut linker: Linker<WasiHttpBrokerHost> = Linker::new(&engine);
    add_to_linker(&mut linker).expect("attach wasi-http");
    let mut store = Store::new(&engine, host);
    let broker =
        BrokerHttpWasiGuest::instantiate(&mut store, &component, &linker).expect("instantiate");
    let err = broker.call_run(&mut store).expect_err("call must trap");
    let debug = format!("{err:?}");
    assert!(
        debug.contains("open-primary") || debug.contains("provisioned"),
        "trap chain should identify open-primary, got {debug}",
    );
}

// -------------------------------------------------------------------------
// Byte-for-byte body-size gate tests.
//
// These four tests prove the wasi:http gate matches the pure-Rust
// broker's contract: the guest cannot bypass the cap by omitting or
// lying about `content-length`, and the boundary case (streaming
// exactly `cap` bytes) is admitted. Every over-cap variant asserts the
// stub `send_request` was never called.
// -------------------------------------------------------------------------

#[test]
fn guest_body_no_content_length_over_cap() {
    // cap = 8, no content-length header, body streams 16 bytes.
    // The pre-check has nothing to reject on (no header), so the
    // enforcement lands entirely on the byte-for-byte drain in
    // `handle`, which must abort with body-too-large before
    // send_request is called.
    let grant = make_grant(&["example.com:443"], &["POST"], None, Some(8));
    let (host, hooks) = host_with_grant(grant);

    let bytes = send_request_guest_with_body(&GuestRequestWithBody {
        method: "POST",
        authority: "example.com:443",
        path: "/",
        content_length: None,
        body_bytes: 16,
        chunk_count: 1,
    });
    let ret = run_guest(&bytes, host);
    assert_eq!(
        ret, 5,
        "no-content-length over-cap body must surface body-too-large",
    );
    assert!(
        hooks.seen.lock().unwrap().is_empty(),
        "byte-for-byte gate must abort before send_request",
    );
}

#[test]
fn guest_body_lying_content_length_short_write() {
    // cap = 8. Guest declares content-length = 9 but only writes 8
    // bytes. The pre-check on the header alone must fire — a lying
    // header cannot benefit the guest, even when the actual body
    // would have fit under the cap.
    let grant = make_grant(&["example.com:443"], &["POST"], None, Some(8));
    let (host, hooks) = host_with_grant(grant);

    let bytes = send_request_guest_with_body(&GuestRequestWithBody {
        method: "POST",
        authority: "example.com:443",
        path: "/",
        content_length: Some(9),
        body_bytes: 8,
        chunk_count: 1,
    });
    let ret = run_guest(&bytes, host);
    assert_eq!(
        ret, 5,
        "lying content-length must surface body-too-large via pre-check",
    );
    assert!(
        hooks.seen.lock().unwrap().is_empty(),
        "content-length pre-check must abort before send_request",
    );
}

#[test]
fn guest_body_at_boundary_cap() {
    // cap = 8, body streams exactly cap = 8 bytes. The gate must
    // admit the request and hand it off to send_request unchanged.
    let grant = make_grant(&["example.com:443"], &["POST"], Some("/"), Some(8));
    let (host, hooks) = host_with_grant(grant);

    let bytes = send_request_guest_with_body(&GuestRequestWithBody {
        method: "POST",
        authority: "example.com:443",
        path: "/upload",
        content_length: None,
        body_bytes: 8,
        chunk_count: 1,
    });
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "boundary body (== cap) must succeed");

    let recorded = hooks.seen.lock().unwrap();
    assert_eq!(
        recorded.len(),
        1,
        "boundary body must reach send_request exactly once",
    );
    assert_eq!(recorded[0].method(), hyper::Method::POST);
    assert!(
        recorded[0].uri().to_string().contains("/upload"),
        "recorded uri does not contain path: {}",
        recorded[0].uri(),
    );
}

#[test]
fn guest_body_fragmentation_success_at_cap() {
    // cap = 8, body streams cap = 8 bytes split across 8 output-stream
    // writes. Every write's byte count accumulates on the drain
    // side; the total exactly equals the cap, so the request must
    // succeed and reach send_request.
    let grant = make_grant(&["example.com:443"], &["POST"], None, Some(8));
    let (host, hooks) = host_with_grant(grant);

    let bytes = send_request_guest_with_body(&GuestRequestWithBody {
        method: "POST",
        authority: "example.com:443",
        path: "/",
        content_length: None,
        body_bytes: 8,
        chunk_count: 8,
    });
    let ret = run_guest(&bytes, host);
    assert_eq!(
        ret, 0,
        "fragmented body of exactly cap bytes must succeed across chunks",
    );
    assert_eq!(
        hooks.seen.lock().unwrap().len(),
        1,
        "fragmented boundary body must reach send_request",
    );
}

#[test]
fn guest_body_fragmentation_failure_over_cap() {
    // cap = 8, body streams cap + 1 = 9 bytes split across 9
    // output-stream writes. The gate must accumulate across chunks
    // and fire body-too-large when the counter crosses cap; no
    // individual chunk is itself over cap.
    let grant = make_grant(&["example.com:443"], &["POST"], None, Some(8));
    let (host, hooks) = host_with_grant(grant);

    let bytes = send_request_guest_with_body(&GuestRequestWithBody {
        method: "POST",
        authority: "example.com:443",
        path: "/",
        content_length: None,
        body_bytes: 9,
        chunk_count: 9,
    });
    let ret = run_guest(&bytes, host);
    assert_eq!(
        ret, 5,
        "fragmented body of cap+1 bytes must surface body-too-large across chunks",
    );
    assert!(
        hooks.seen.lock().unwrap().is_empty(),
        "fragmented over-cap body must abort before send_request",
    );
}
