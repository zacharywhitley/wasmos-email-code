//! End-to-end demo: build and verify a manifest, materialise the
//! resulting HTTP grant as a [`RestrictedOutgoingHandler`], and drive
//! a **real** wasm guest through the crate's `wasi:http/types`-typed
//! binding.
//!
//! The guest is a WebAssembly Component that:
//!
//!  1. Imports both `wasi:http/types@0.2.12` (for the
//!     `outgoing-request` and `future-incoming-response` resource
//!     types) and the crate's own
//!     `fortunecookie:broker-http-wasi/wasi-http` facade.
//!  2. Constructs an outgoing-request through the facade's
//!     `build-test-request` helper — this side-steps the roughly ten
//!     wasi:http/types setter calls a production guest would issue
//!     while still exercising the real wasi:http resource graph the
//!     `handle` method takes.
//!  3. Grabs the primary handler via `open-primary`.
//!  4. Invokes `handle(request)`. The host runs the four FC-0011 gates
//!     (authority, method, path-prefix, body-size); on success the
//!     request is handed to `wasi:http/outgoing-handler.handle`, which
//!     calls the store's [`WasiHttpHooks::send_request`] — this demo
//!     installs a synthetic hook so no real network traffic ever flows.
//!
//! The demo walks through the same four gate outcomes the pure-Rust
//! [`examples/broker-http-cookie`](../broker-http-cookie/) exercises —
//! authorised, authority-blocked, method-blocked, body-too-large —
//! but through the real wasi:http resource graph rather than the
//! hand-shaped `send-request` facade.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use fc_artifact::component_id;
use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef,
};
use fc_broker_http::{
    RestrictedOutgoingHandler, CONSTRAINT_AUTHORITIES, CONSTRAINT_MAX_BODY_BYTES,
    CONSTRAINT_METHODS, CONSTRAINT_PATH_PREFIX, OUTGOING_HANDLER_RESOURCE,
};
use fc_broker_http_wasmtime::wasi_http::{
    add_to_linker as add_wasi_http_to_linker, BrokerHttpWasiGuest, WasiHttpBrokerHost,
};
use fc_manifest::{ComponentRole, Principal};
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::Verifier;
use http_body_util::{BodyExt, Empty};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmtime_wasi_http::p2::body::HyperOutgoingBody;
use wasmtime_wasi_http::p2::types::{
    HostFutureIncomingResponse, IncomingResponse, OutgoingRequestConfig,
};
use wasmtime_wasi_http::p2::{HttpResult, WasiHttpHooks};

// -------------------------------------------------------------------------
// Constants
// -------------------------------------------------------------------------

/// Placeholder bytes for the single `authorize` component. In a real
/// deployment this would be a compiled WebAssembly Component that
/// implements `fortunecookie:authorization/authorizer`; here we only
/// need bytes stable enough to hash into a component id.
const AUTHORIZER_BYTES: &[u8] = b"grant-http-outgoing-authorizer-component-wasi";

/// Fixed Ed25519 seed. Deterministic keys keep the transcript stable.
const ED25519_SEED: [u8; 32] = [77u8; 32];

/// Fixed POSIX wall-clock time used by the verifier and the broker.
const NOW: i64 = 1_800_000_000;

/// Far-future manifest expiry so the transcript stays valid.
const YEAR_2100: i64 = 4_102_444_800;

/// Fixed base address of the guest's string payload area.
const PAYLOAD_BASE: u32 = 256;

// -------------------------------------------------------------------------
// Synthetic outbound transport hook.
//
// Every outgoing-request that clears the four FC-0011 gates is handed
// to wasi:http/outgoing-handler.handle, which calls `send_request` on
// the store's [`WasiHttpHooks`]. Our impl records the request (so the
// demo can print it) and returns a ready 200 response — the example
// never opens a socket.
// -------------------------------------------------------------------------

#[derive(Default, Clone)]
struct StubHooks {
    seen: Arc<Mutex<Vec<hyper::Request<()>>>>,
}

impl WasiHttpHooks for StubHooks {
    fn send_request(
        &mut self,
        request: hyper::Request<HyperOutgoingBody>,
        _config: OutgoingRequestConfig,
    ) -> HttpResult<HostFutureIncomingResponse> {
        let (parts, _body) = request.into_parts();
        self.seen
            .lock()
            .unwrap()
            .push(hyper::Request::from_parts(parts, ()));
        let empty_body: HyperOutgoingBody = Empty::<Bytes>::new()
            .map_err(|_| unreachable!("Empty is Infallible"))
            .boxed_unsync();
        let response = hyper::Response::builder()
            .status(200)
            .body(empty_body)
            .expect("build response");
        let incoming = IncomingResponse {
            resp: response,
            worker: None,
            between_bytes_timeout: std::time::Duration::from_secs(1),
        };
        Ok(HostFutureIncomingResponse::ready(Ok(Ok(incoming))))
    }
}

// -------------------------------------------------------------------------
// Guest component author.
//
// Every scenario runs the same core loop:
//
//   let req = build-test-request(method, authority, path, content-length);
//   let h   = open-primary();
//   h.handle(req) -> writes 16 bytes at ret_ptr = 128;
//
// The exported `run` returns 0 on success and `variant_disc + 1` on a
// typed http-error.
// -------------------------------------------------------------------------

/// Compact spec for a request the guest builds.
struct GuestRequest<'a> {
    method: &'a str,
    authority: &'a str,
    path: &'a str,
    content_length: Option<u64>,
}

fn wat_data_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 4);
    for &b in bytes {
        s.push_str(&format!("\\{:02x}", b));
    }
    s
}

fn build_guest_component(req: &GuestRequest<'_>) -> Vec<u8> {
    // Lay out the guest's three strings at PAYLOAD_BASE.
    let mut payload: Vec<u8> = Vec::new();
    let method_ptr = PAYLOAD_BASE + payload.len() as u32;
    payload.extend_from_slice(req.method.as_bytes());
    let method_len = req.method.len() as u32;
    let authority_ptr = PAYLOAD_BASE + payload.len() as u32;
    payload.extend_from_slice(req.authority.as_bytes());
    let authority_len = req.authority.len() as u32;
    let path_ptr = PAYLOAD_BASE + payload.len() as u32;
    payload.extend_from_slice(req.path.as_bytes());
    let path_len = req.path.len() as u32;
    let payload_wat = wat_data_bytes(&payload);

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
  (import "fortunecookie:broker-http-wasi/wasi-http@0.1.0" "build-test-request"
    (func $build-request
      (param i32 i32 i32 i32 i32 i32 i32 i64)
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
        method_ptr = method_ptr,
        method_len = method_len,
        authority_ptr = authority_ptr,
        authority_len = authority_len,
        path_ptr = path_ptr,
        path_len = path_len,
        cl_disc = cl_disc,
        cl_value = cl_value,
    );
    wrap_guest(&module)
}

fn wrap_guest(core_wat: &str) -> Vec<u8> {
    let mut core_bytes = wat::parse_str(core_wat).expect("parse core WAT");

    let mut resolve = wit_parser::Resolve::default();
    let wit_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/crates/fc-broker-http-wasmtime/wit/wasi");
    let (pkg, _) = resolve
        .push_dir(&wit_dir)
        .unwrap_or_else(|e| panic!("push wit dir {wit_dir:?}: {e:?}"));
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

    wit_component::ComponentEncoder::default()
        .validate(true)
        .module(&core_bytes)
        .expect("encoder module")
        .encode()
        .expect("encode component")
}

// -------------------------------------------------------------------------
// Runner.
// -------------------------------------------------------------------------

/// Instantiate `bytes` in a fresh store containing `host` and drive
/// `run`. Returns the guest's s32 outcome.
fn run_guest(bytes: &[u8], host: WasiHttpBrokerHost) -> i32 {
    let engine = Engine::default();
    let component = Component::new(&engine, bytes).expect("component parse");
    let mut linker: Linker<WasiHttpBrokerHost> = Linker::new(&engine);
    add_wasi_http_to_linker(&mut linker).expect("attach wasi-http");
    let mut store = Store::new(&engine, host);
    let broker = BrokerHttpWasiGuest::instantiate(&mut store, &component, &linker)
        .expect("instantiate");
    broker.call_run(&mut store).expect("call run")
}

/// Insert the pure-Rust broker handler + grant template into the
/// wasi:http host, ignoring the `OutboundTransport` slot — the wasi
/// path routes through `hooks.send_request` instead of the callback.
fn seed_host(hooks: StubHooks, grant: EffectiveGrant) -> WasiHttpBrokerHost {
    let mut host = WasiHttpBrokerHost::with_hooks(Box::new(hooks));
    let handler =
        RestrictedOutgoingHandler::materialise(&grant, NOW).expect("materialise");
    host.broker()
        .insert(
            handler,
            grant,
            fc_broker_http_wasmtime::refuse_all_transport(),
        )
        .expect("insert template");
    host
}

fn describe(outcome: i32) -> &'static str {
    match outcome {
        0 => "Ok(future-incoming-response)",
        1 => "http-error::not-authorized",
        2 => "http-error::authority-blocked(...)",
        3 => "http-error::method-blocked(...)",
        4 => "http-error::path-blocked(...)",
        5 => "http-error::body-too-large",
        6 => "http-error::transport-error(...)",
        _ => "unknown",
    }
}

fn main() {
    println!("broker-http-wasi-cookie — wasi:http-typed HTTP broker demo");
    println!("===========================================================");
    println!();

    // ── 1. Manifest with a single Authorize component ────────────────
    println!("## 1. Build manifest with an Authorize component");
    let issuer = Principal::DidWeb("broker.example.com".to_string());
    let manifest = ManifestBuilder::new(issuer.clone())
        .issued(0)
        .expires(YEAR_2100)
        .embed(
            "grant-http-outgoing-wasi",
            ComponentRole::Authorize,
            AUTHORIZER_BYTES.to_vec(),
        )
        .build();
    let cookie_id = manifest.cookie_id();
    println!("  issuer         = {:?}", manifest.issuer);
    println!("  cookie_id      = {}", hex::encode(cookie_id));
    println!();

    // ── 2. Sign + verify ─────────────────────────────────────────────
    println!("## 2. Sign + verify with real Ed25519 crypto");
    let signer_principal = Principal::DidWeb("signer.example.com".to_string());
    let signer = Ed25519Signer::from_seed(ED25519_SEED, signer_principal.clone());
    let mut embedded: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    embedded.insert(component_id(AUTHORIZER_BYTES), AUTHORIZER_BYTES.to_vec());
    let envelope_bytes = fc_issuer::issue(&manifest, &embedded, &signer)
        .expect("issuer must accept the authorize-only manifest");
    let verifier = Verifier::builder()
        .now(NOW)
        .trusted_signer_key(signer_principal.clone(), signer.public_key())
        .build()
        .expect("verifier builder inputs are complete");
    let verification = verifier
        .verify(&envelope_bytes)
        .expect("keyed-trust path must accept the real signature");
    println!(
        "  verified signatures = {}",
        verification.verified_signatures.len()
    );
    println!();

    // ── 3. Grant with wasi:http/types@0.2.3 ──────────────────────────
    println!("## 3. Construct EffectiveGrant (wasi:http/types@0.2.3)");
    let grant = EffectiveGrant {
        interface: InterfaceId::new("wasi", "http", "types", "0.2.3"),
        resource: Some(OUTGOING_HANDLER_RESOURCE.into()),
        operations: vec!["send".into()],
        constraints: vec![
            Constraint::ListStringValue(
                CONSTRAINT_AUTHORITIES.into(),
                vec!["example.com:443".into()],
            ),
            Constraint::ListStringValue(
                CONSTRAINT_METHODS.into(),
                vec!["GET".into()],
            ),
            Constraint::StringValue(CONSTRAINT_PATH_PREFIX.into(), "/v1".into()),
            Constraint::IntegerValue(CONSTRAINT_MAX_BODY_BYTES.into(), 4),
        ],
        expires_at: None,
        provenance: GrantProvenance {
            cookie_id: verification.cookie_id,
            signers: vec![SignerRef::new("did:web", "signer.example.com")],
            delegation_chain: None,
            issued_at: 0,
        },
    };
    println!("  interface      = {}", grant.interface.canonical());
    println!("  authorities    = [example.com:443]");
    println!("  methods        = [GET]");
    println!("  path-prefix    = /v1");
    println!("  max-body-bytes = 4");
    println!();

    // ── 4. Instantiate guests and walk the four gate outcomes ────────
    println!("## 4. Drive a wasi:http guest through the broker");
    for (label, req) in [
        (
            "Authorised          (GET example.com:443/v1/status)",
            GuestRequest {
                method: "GET",
                authority: "example.com:443",
                path: "/v1/status",
                content_length: None,
            },
        ),
        (
            "Authority-blocked   (GET evil.example.com:443/v1/x)",
            GuestRequest {
                method: "GET",
                authority: "evil.example.com:443",
                path: "/v1/x",
                content_length: None,
            },
        ),
        (
            "Method-blocked      (POST example.com:443/v1/x)",
            GuestRequest {
                method: "POST",
                authority: "example.com:443",
                path: "/v1/x",
                content_length: None,
            },
        ),
        (
            "Path-blocked        (GET example.com:443/v2/x)",
            GuestRequest {
                method: "GET",
                authority: "example.com:443",
                path: "/v2/x",
                content_length: None,
            },
        ),
        (
            "Body-too-large      (GET example.com:443/v1 CL=5, cap=4)",
            GuestRequest {
                method: "GET",
                authority: "example.com:443",
                path: "/v1/upload",
                content_length: Some(5),
            },
        ),
    ] {
        let hooks = StubHooks::default();
        let host = seed_host(hooks.clone(), grant.clone());
        let bytes = build_guest_component(&req);
        let outcome = run_guest(&bytes, host);
        let recorded = hooks.seen.lock().unwrap().len();
        println!(
            "  {label:<56} => s32={outcome} ({description}), send_request calls={recorded}",
            label = label,
            outcome = outcome,
            description = describe(outcome),
            recorded = recorded,
        );
    }
    println!();

    println!("All steps completed — broker-http-wasi-cookie demo done.");
}
