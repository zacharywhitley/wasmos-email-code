//! Integration tests for the `fortunecookie:broker-http/http` interface.
//!
//! Every guest here is a real WebAssembly Component authored at test
//! time from a hand-written core WAT module + WIT world using the
//! `wit-component` embed/encode pipeline — the same pipeline used by
//! `fc-broker-fs-wasmtime`. No `build.rs`, no pre-built `.wasm`
//! fixtures — everything runs from `str` literals compiled at test
//! time.
//!
//! ## Return convention for the `run` export
//!
//! Every test guest exports `run: func() -> s32` with the following
//! encoding:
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
//! The encoding maps directly to the variant discriminant order in the
//! WIT `http-error` — `variant_disc + 1`, with `0` reserved for the
//! success branch. Tests assert on this integer rather than lifting the
//! full error payload.

use std::sync::Arc;

use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef, COOKIE_ID_LEN,
};
use fc_broker_http::{
    IncomingResponseSpec, RestrictedOutgoingHandler, CONSTRAINT_AUTHORITIES,
    CONSTRAINT_MAX_BODY_BYTES, CONSTRAINT_METHODS, CONSTRAINT_PATH_PREFIX,
    OUTGOING_HANDLER_RESOURCE, WASI_HTTP_TYPES,
};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

use super::{
    add_to_linker, http_error_to_wit, BrokerHttpGuest, HttpBrokerHost, OutboundTransport,
    WitHttpError,
};

// -------------------------------------------------------------------------
// Grant + handler fixture helpers.
// -------------------------------------------------------------------------

fn parse_iface(canonical: &str) -> InterfaceId {
    let (ns_pkg, iface_ver) = canonical.split_once('/').expect("canonical iface");
    let (namespace, package) = ns_pkg.split_once(':').expect("ns:pkg");
    let (interface, version) = iface_ver.split_once('@').expect("iface@version");
    InterfaceId::new(namespace, package, interface, version)
}

fn provenance() -> GrantProvenance {
    GrantProvenance {
        cookie_id: [0x22; COOKIE_ID_LEN],
        signers: vec![SignerRef::new("did:web", "test.example.com")],
        delegation_chain: None,
        issued_at: 1_800_000_000,
    }
}

/// Build a well-formed `wasi:http/types@0.2.3` grant with the given
/// constraint values. Every field is optional; the returned grant is a
/// baseline the individual tests mutate to probe specific failures.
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

/// Build a canned transport that returns a fixed 200 response with the
/// supplied body. Used as the primary success-path transport for every
/// test.
fn canned_transport(body: &'static [u8]) -> OutboundTransport {
    Arc::new(move |_req| {
        Ok(IncomingResponseSpec {
            status: 200,
            headers: vec![("content-type".into(), "text/plain".into())],
            body: body.to_vec(),
        })
    })
}

// -------------------------------------------------------------------------
// wit-component wrapper.
// -------------------------------------------------------------------------

/// WIT text the embed pipeline consumes at test time. Structurally in
/// sync with `../wit/broker-http.wit`.
const EMBED_WIT: &str = r#"
package fortunecookie:broker-http@0.1.0;

interface http {
    record outgoing-request {
        method:    string,
        authority: string,
        path:      string,
        headers:   list<tuple<string, string>>,
        body:      list<u8>,
    }
    record incoming-response {
        status:  u16,
        headers: list<tuple<string, string>>,
        body:    list<u8>,
    }
    variant http-error {
        not-authorized,
        authority-blocked(string),
        method-blocked(string),
        path-blocked(string),
        body-too-large,
        transport-error(string),
    }
    record effective-grant {
        interface-namespace: string,
        interface-package:   string,
        interface-name:      string,
        interface-version:   string,
        resource-name:       option<string>,
        operations:          list<string>,
        authorities:         list<string>,
        methods:             list<string>,
        path-prefix:         option<string>,
        max-body-bytes:      option<u64>,
        expires-at:          option<s64>,
    }
    resource restricted-outgoing-handler {
        send-request: func(request: outgoing-request)
            -> result<incoming-response, http-error>;
    }
    open-primary: func() -> restricted-outgoing-handler;
    grant-outgoing: func(grant: effective-grant, now: s64)
        -> result<restricted-outgoing-handler, http-error>;
}

world broker-http-guest {
    import http;
    export run: func() -> s32;
}
"#;

/// Wrap a caller-supplied core WAT module into a component targeting
/// the `broker-http-guest` world. Uses `wit-component`'s embed/encode
/// pipeline so the resulting bytes are byte-equivalent to what a
/// `wit-bindgen`-generated guest would produce.
fn wrap_guest_module(core_wat: &str) -> Vec<u8> {
    let mut core_bytes = wat::parse_str(core_wat)
        .unwrap_or_else(|e| panic!("core WAT parse failed:\n{core_wat}\n{e}"));

    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_str("broker-http.wit", EMBED_WIT)
        .expect("push wit");
    let world = resolve
        .select_world(&[pkg], Some("broker-http-guest"))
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
// send-request ABI.
//
// The canonical ABI flattens `outgoing-request` into 10 i32 params (5
// pairs of (ptr, len) for method / authority / path / headers-list /
// body-list) because the flat form fits under MAX_FLAT_PARAMS = 16.
// With the handle prepended and the return-pointer appended the full
// signature is 12 i32 params. We lay the strings and body out in linear
// memory and pass the individual (ptr, len) pairs.
// -------------------------------------------------------------------------

/// Fixed base address of the string / body payload area.
const PAYLOAD_BASE: u32 = 256;

/// Encode `bytes` as a WAT string literal (`\XX` per byte).
fn wat_data_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 4);
    for &b in bytes {
        s.push_str(&format!("\\{:02x}", b));
    }
    s
}

/// Compact spec for a request the guest builds. Keeps the argument list
/// on the WAT builder short and readable.
struct GuestRequest<'a> {
    method: &'a str,
    authority: &'a str,
    path: &'a str,
    body: &'a [u8],
}

/// A single string / body allocation placed at PAYLOAD_BASE + offset.
struct Placement {
    ptr: u32,
    len: u32,
}

/// Everything the WAT template needs to build a `send-request` call.
struct GuestRequestPlacements {
    payload_bytes: Vec<u8>,
    method: Placement,
    authority: Placement,
    path: Placement,
    body: Placement,
    /// Pointer for the (empty) headers list. We keep the length at zero
    /// so the pointer just needs to be non-null; using PAYLOAD_BASE is
    /// safe since we never dereference it.
    headers_ptr: u32,
}

/// Lay the request's strings and body out at PAYLOAD_BASE and return
/// the per-field (ptr, len) placements the WAT builder consumes.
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
    let body = push(req.body, &mut payload);

    GuestRequestPlacements {
        payload_bytes: payload,
        method,
        authority,
        path,
        body,
        headers_ptr: PAYLOAD_BASE,
    }
}

/// Build a guest that calls `open-primary` and then `send-request` with
/// the encoded outgoing-request. Encodes the outcome as an s32 per the
/// module-level return convention.
fn send_request_guest(req: &GuestRequest<'_>) -> Vec<u8> {
    let p = place_request(req);
    let payload_wat = wat_data_bytes(&p.payload_bytes);
    // send-request(handle, method_ptr, method_len, authority_ptr, authority_len,
    //              path_ptr, path_len, headers_ptr, headers_len,
    //              body_ptr, body_len, ret_ptr)
    let module = format!(
        r#"
(module
  (import "fortunecookie:broker-http/http@0.1.0" "[resource-drop]restricted-outgoing-handler"
    (func $drop-handler (param i32)))
  (import "fortunecookie:broker-http/http@0.1.0" "open-primary"
    (func $open-primary (result i32)))
  (import "fortunecookie:broker-http/http@0.1.0" "[method]restricted-outgoing-handler.send-request"
    (func $send-request
      (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)))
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
    (local $handle i32)
    (local $result i32)
    call $open-primary
    local.set $handle
    ;; send-request(handle, method_ptr, method_len,
    ;;              authority_ptr, authority_len,
    ;;              path_ptr, path_len,
    ;;              headers_ptr, 0,
    ;;              body_ptr, body_len,
    ;;              ret_ptr=128)
    local.get $handle
    i32.const {method_ptr}
    i32.const {method_len}
    i32.const {authority_ptr}
    i32.const {authority_len}
    i32.const {path_ptr}
    i32.const {path_len}
    i32.const {headers_ptr}
    i32.const 0
    i32.const {body_ptr}
    i32.const {body_len}
    i32.const 128
    call $send-request
    ;; disc at [128]. Ok -> 0, Err -> variant_disc + 1 (variant disc at [132]).
    (block $done (result i32)
      (block $err
        (br_if $err (i32.load8_u (i32.const 128)))
        i32.const 0
        br $done)
      i32.const 132
      i32.load8_u
      i32.const 1
      i32.add)
    local.set $result
    local.get $handle
    call $drop-handler
    local.get $result)
)
"#,
        payload_base = PAYLOAD_BASE,
        method_ptr = p.method.ptr,
        method_len = p.method.len,
        authority_ptr = p.authority.ptr,
        authority_len = p.authority.len,
        path_ptr = p.path.ptr,
        path_len = p.path.len,
        headers_ptr = p.headers_ptr,
        body_ptr = p.body.ptr,
        body_len = p.body.len,
    );
    wrap_guest_module(&module)
}

// -------------------------------------------------------------------------
// End-to-end driver.
// -------------------------------------------------------------------------

/// Instantiate `bytes` into a fresh store containing `host` and invoke
/// the `run` export.
fn run_guest(bytes: &[u8], host: HttpBrokerHost) -> i32 {
    let engine = Engine::default();
    let component = Component::new(&engine, bytes).expect("component parse");
    let mut linker: Linker<HttpBrokerHost> = Linker::new(&engine);
    add_to_linker(&mut linker).expect("attach http");
    let mut store = Store::new(&engine, host);
    let broker =
        BrokerHttpGuest::instantiate(&mut store, &component, &linker).expect("instantiate");
    broker.call_run(&mut store).expect("call run")
}

// -------------------------------------------------------------------------
// Host-side unit tests.
// -------------------------------------------------------------------------

#[test]
fn http_error_to_wit_maps_every_variant() {
    // Guard against the guest-visible error surface silently changing.
    let na = http_error_to_wit(fc_broker_http::HttpBrokerError::NotAuthorized);
    assert!(matches!(na, WitHttpError::NotAuthorized), "got {na:?}");

    let ab = http_error_to_wit(fc_broker_http::HttpBrokerError::AuthorityBlocked(
        "api.example.com".into(),
    ));
    match ab {
        WitHttpError::AuthorityBlocked(s) => assert_eq!(s, "api.example.com"),
        other => panic!("expected AuthorityBlocked, got {other:?}"),
    }

    let mb = http_error_to_wit(fc_broker_http::HttpBrokerError::MethodBlocked(
        "POST".into(),
    ));
    match mb {
        WitHttpError::MethodBlocked(s) => assert_eq!(s, "POST"),
        other => panic!("expected MethodBlocked, got {other:?}"),
    }

    let pb = http_error_to_wit(fc_broker_http::HttpBrokerError::PathBlocked("/x".into()));
    match pb {
        WitHttpError::PathBlocked(s) => assert_eq!(s, "/x"),
        other => panic!("expected PathBlocked, got {other:?}"),
    }

    let btl = http_error_to_wit(fc_broker_http::HttpBrokerError::BodyTooLarge);
    assert!(matches!(btl, WitHttpError::BodyTooLarge));

    let te = http_error_to_wit(fc_broker_http::HttpBrokerError::TransportError(
        "boom".into(),
    ));
    match te {
        WitHttpError::TransportError(m) => assert!(m.contains("boom"), "got {m}"),
        other => panic!("expected TransportError, got {other:?}"),
    }

    // Materialise-time errors fold into transport-error.
    let fallback = http_error_to_wit(fc_broker_http::HttpBrokerError::WrongInterface(
        "wasi:filesystem/types@0.2.3".into(),
    ));
    match fallback {
        WitHttpError::TransportError(m) => assert!(m.contains("wasi:"), "got {m}"),
        other => panic!("expected TransportError fallback, got {other:?}"),
    }
}

#[test]
fn insert_stores_a_template() {
    let grant = make_grant(&["api.example.com:443"], &["GET"], None, None);
    let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
    let mut host = HttpBrokerHost::new();
    assert_eq!(host.template_count(), 0);
    let handle = host
        .insert(handler, grant.clone(), canned_transport(b"ok"))
        .expect("insert");
    assert!(handle.owned());
    assert_eq!(host.template_count(), 1);
    let (_, stored_grant, _) = host.primary_template().expect("primary");
    assert_eq!(stored_grant, &grant);
}

#[test]
fn host_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<HttpBrokerHost>();
    assert_send::<super::RestrictedOutgoingHandlerResource>();
}

// -------------------------------------------------------------------------
// End-to-end wasm tests.
// -------------------------------------------------------------------------

#[test]
fn guest_sends_authorised_request() {
    // FC-0011: a grant that allows GET api.example.com/v1/*. A guest
    // sends a matching request; the outbound transport returns a
    // synthetic 200 and the guest observes result::ok.
    let grant = make_grant(&["api.example.com:443"], &["GET"], Some("/v1"), Some(1024));
    let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
    let mut host = HttpBrokerHost::new();
    host.insert(handler, grant, canned_transport(b"cookie"))
        .unwrap();

    let req = GuestRequest {
        method: "GET",
        authority: "api.example.com:443",
        path: "/v1/status",
        body: b"",
    };
    let bytes = send_request_guest(&req);
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "guest should observe result::ok");
}

#[test]
fn guest_authority_blocked() {
    // The grant only lists api.example.com; a guest that targets
    // evil.example.com must see http-error::authority-blocked (variant
    // disc 1) -> guest returns 2.
    let grant = make_grant(&["api.example.com:443"], &["GET"], None, None);
    let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
    let mut host = HttpBrokerHost::new();
    host.insert(
        handler,
        grant,
        Arc::new(|_req| panic!("transport must not run for blocked authority")),
    )
    .unwrap();

    let req = GuestRequest {
        method: "GET",
        authority: "evil.example.com:443",
        path: "/",
        body: b"",
    };
    let bytes = send_request_guest(&req);
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 2, "expected authority-blocked (variant disc 1)");
}

#[test]
fn guest_method_blocked() {
    // POST is not in the allowlist — guest must see method-blocked
    // (variant disc 2) -> 3.
    let grant = make_grant(&["api.example.com:443"], &["GET"], None, None);
    let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
    let mut host = HttpBrokerHost::new();
    host.insert(
        handler,
        grant,
        Arc::new(|_req| panic!("transport must not run for blocked method")),
    )
    .unwrap();

    let req = GuestRequest {
        method: "POST",
        authority: "api.example.com:443",
        path: "/",
        body: b"payload",
    };
    let bytes = send_request_guest(&req);
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 3, "expected method-blocked (variant disc 2)");
}

#[test]
fn guest_body_too_large() {
    // max-body-bytes = 4; guest sends 5 bytes.
    let grant = make_grant(&["api.example.com:443"], &["POST"], None, Some(4));
    let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
    let mut host = HttpBrokerHost::new();
    host.insert(
        handler,
        grant,
        Arc::new(|_req| panic!("transport must not run for oversize body")),
    )
    .unwrap();

    let req = GuestRequest {
        method: "POST",
        authority: "api.example.com:443",
        path: "/",
        body: b"12345",
    };
    let bytes = send_request_guest(&req);
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 5, "expected body-too-large (variant disc 4)");
}

#[test]
fn guest_transport_error() {
    let grant = make_grant(&["api.example.com:443"], &["GET"], None, None);
    let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
    let mut host = HttpBrokerHost::new();
    host.insert(
        handler,
        grant,
        Arc::new(|_req| Err("simulated connection refused".to_string())),
    )
    .unwrap();

    let req = GuestRequest {
        method: "GET",
        authority: "api.example.com:443",
        path: "/",
        body: b"",
    };
    let bytes = send_request_guest(&req);
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 6, "expected transport-error (variant disc 5)");
}

#[test]
fn open_primary_before_insert_traps() {
    // Guest calls open-primary against a host with zero templates. The
    // host returns an error, wasmtime surfaces it as a trap, and
    // call_run returns Err(_).
    let req = GuestRequest {
        method: "GET",
        authority: "api.example.com:443",
        path: "/",
        body: b"",
    };
    let bytes = send_request_guest(&req);
    let host = HttpBrokerHost::new();

    let engine = Engine::default();
    let component = Component::new(&engine, &bytes).expect("component parse");
    let mut linker: Linker<HttpBrokerHost> = Linker::new(&engine);
    add_to_linker(&mut linker).expect("attach http");
    let mut store = Store::new(&engine, host);
    let broker =
        BrokerHttpGuest::instantiate(&mut store, &component, &linker).expect("instantiate");
    let err = broker.call_run(&mut store).expect_err("call must trap");
    let debug = format!("{err:?}");
    assert!(
        debug.contains("open-primary") || debug.contains("provisioned"),
        "trap chain should identify open-primary, got {debug}",
    );
}
