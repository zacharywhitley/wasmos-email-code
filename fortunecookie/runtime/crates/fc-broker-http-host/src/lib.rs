//! ADR-0029 wasmos-native host binding for
//! `fortunecookie:broker-http/http@0.1.0`.
//!
//! Replaces the narrow-interface half of the pre-migration
//! `fc-broker-http-wasmtime` crate. The wasi:http-typed adapter
//! that lived in its `wasi_http` submodule stayed
//! wasmtime-coupled (pending wasmos-runtime-api wasi:http
//! substrate) and moved to `fc-broker-http-wasi-http`.
//!
//! # Shape
//!
//! One WIT resource (`restricted-outgoing-handler`) with a
//! single `send-request` method, plus two free functions
//! (`open-primary`, `grant-outgoing`). Per-handler state
//! (materialised handler + originating grant + outbound
//! transport) lives in a side table keyed by opaque rep,
//! following the `fc-broker-fs-host` pattern.
//!
//! WIT tuple-payload workaround: WIT `list<tuple<string,
//! string>>` for headers becomes `Vec<Header { key, value }>`
//! on the Rust side — `WitVariant` / `WitRecord` classifies
//! unit + single-tuple + named-struct cases, no bare-tuple
//! payload; a follow-on WIT revision aligns the source to the
//! record shape.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fc_broker::{Constraint, EffectiveGrant as BrokerEffectiveGrant, GrantProvenance, InterfaceId, COOKIE_ID_LEN};
use fc_broker_http::{
    HttpBrokerError, IncomingResponseSpec, OutgoingRequestSpec, RestrictedOutgoingHandler,
    CONSTRAINT_AUTHORITIES, CONSTRAINT_MAX_BODY_BYTES, CONSTRAINT_METHODS, CONSTRAINT_PATH_PREFIX,
};
use thiserror::Error;
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitRecord, WitVariant,
};

/// Canonical wasmos interface name.
pub const INTERFACE_NAME: &str = "fortunecookie:broker-http/http@0.1.0";

/// The outbound transport callback the embedder registers.
///
/// A single embedder callback can be reused across many
/// `HttpBrokerHost` instances by cloning the `Arc`.
pub type OutboundTransport = Arc<
    dyn Fn(&OutgoingRequestSpec) -> Result<IncomingResponseSpec, String> + Send + Sync + 'static,
>;

/// Default outbound transport that refuses every request with
/// `not-implemented`. Placeholder for embedders that instantiate
/// a component importing this interface without an outbound
/// transport wired up yet.
pub fn refuse_all_transport() -> OutboundTransport {
    Arc::new(|_req| Err("not-implemented: no outbound transport registered".into()))
}

// ─── WIT type ports ─────────────────────────────────────────────

/// One header — `key: string`, `value: string`. Named-field
/// record because `WitVariant` doesn't classify bare
/// `(String, String)` two-tuples; the WIT `list<tuple<string,
/// string>>` becomes `Vec<Header>` on this side.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct Header {
    /// Header name.
    pub key: String,
    /// Header value.
    pub value: String,
}

/// Guest-facing outgoing HTTP request. Mirrors the WIT record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct OutgoingRequest {
    /// HTTP method (`"GET"`, `"POST"`, …).
    pub method: String,
    /// Authority (host + optional port).
    pub authority: String,
    /// Absolute path.
    pub path: String,
    /// Ordered header pairs.
    pub headers: Vec<Header>,
    /// Request body — plain bytes, buffered.
    pub body: Vec<u8>,
}

/// Guest-facing incoming HTTP response.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct IncomingResponse {
    /// HTTP status code.
    pub status: u16,
    /// Ordered response header pairs.
    pub headers: Vec<Header>,
    /// Response body — plain bytes, buffered.
    pub body: Vec<u8>,
}

/// Guest-facing HTTP error variant.
#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum HttpError {
    /// Denied without a more specific gate label.
    NotAuthorized,
    /// Authority not in the grant allowlist. Payload is the
    /// offending authority.
    AuthorityBlocked(String),
    /// Method not in the grant allowlist.
    MethodBlocked(String),
    /// Path did not begin with the grant path-prefix.
    PathBlocked(String),
    /// Body exceeded max-body-bytes.
    BodyTooLarge,
    /// Outbound transport error / materialise-time failure at
    /// request time.
    TransportError(String),
}

/// Guest-authored `EffectiveGrant` shape. Mirrors the WIT record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct EffectiveGrant {
    /// WIT namespace.
    pub interface_namespace: String,
    /// WIT package.
    pub interface_package: String,
    /// WIT interface name.
    pub interface_name: String,
    /// WIT interface version.
    pub interface_version: String,
    /// Optional resource discriminator.
    pub resource_name: Option<String>,
    /// Authorised FC-0011 operations.
    pub operations: Vec<String>,
    /// Authorities (host allowlist).
    pub authorities: Vec<String>,
    /// Method allowlist.
    pub methods: Vec<String>,
    /// Optional path-prefix requirement.
    pub path_prefix: Option<String>,
    /// Optional per-request byte-size cap.
    pub max_body_bytes: Option<u64>,
    /// Optional POSIX-time expiry.
    pub expires_at: Option<i64>,
}

// ─── Resource marker ────────────────────────────────────────────

/// Zero-sized marker for the WIT `restricted-outgoing-handler`
/// resource.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "fortunecookie:broker-http/http", name = "restricted-outgoing-handler")]
pub struct RestrictedOutgoingHandlerResource;

// ─── Host state ────────────────────────────────────────────────

struct HandlerState {
    handler: RestrictedOutgoingHandler,
    #[allow(dead_code)]
    grant: BrokerEffectiveGrant,
    transport: OutboundTransport,
}

struct Inner {
    templates: Vec<(RestrictedOutgoingHandler, BrokerEffectiveGrant, OutboundTransport)>,
    handlers: HashMap<u32, HandlerState>,
    default_transport: OutboundTransport,
    next_rep: u32,
}

/// Host state for the HTTP broker interface.
pub struct HttpBrokerHost {
    inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for HttpBrokerHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let g = self.inner.lock().expect("http broker host mutex poisoned");
        f.debug_struct("HttpBrokerHost")
            .field("templates", &g.templates.len())
            .field("live_handlers", &g.handlers.len())
            .finish_non_exhaustive()
    }
}

impl Default for HttpBrokerHost {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpBrokerHost {
    /// Construct a fresh host with no templates and a
    /// `refuse_all_transport` default.
    pub fn new() -> Self {
        Self::with_default_transport(refuse_all_transport())
    }

    /// Construct with a supplied default transport used by
    /// `grant-outgoing`-materialised handlers when they carry no
    /// per-template transport of their own.
    pub fn with_default_transport(default_transport: OutboundTransport) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                templates: Vec::new(),
                handlers: HashMap::new(),
                default_transport,
                next_rep: 1,
            })),
        }
    }

    /// Provision a handler template. Returns the number of
    /// templates now provisioned.
    pub fn insert(
        &self,
        handler: RestrictedOutgoingHandler,
        grant: BrokerEffectiveGrant,
        transport: OutboundTransport,
    ) -> usize {
        let mut g = self.inner.lock().expect("http broker host mutex poisoned");
        g.templates.push((handler, grant, transport));
        g.templates.len()
    }

    /// Number of provisioned templates.
    pub fn template_count(&self) -> usize {
        self.inner
            .lock()
            .expect("http broker host mutex poisoned")
            .templates
            .len()
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

// ─── Setup-time error ──────────────────────────────────────────

/// Setup-time errors surfaced by [`HttpBrokerHost::insert`].
#[derive(Debug, Error)]
pub enum HostSetupError {
    /// The host has no templates but a guest tried
    /// `open-primary`.
    #[error("no outgoing-handler template provisioned; call insert() before open-primary")]
    NoTemplate,
}

// ─── #[host_iface(sync)] — the wasmos-native lift ──────────────

#[host_iface(sync)]
impl HttpBrokerHost {
    /// `open-primary()`.
    #[method("open-primary")]
    fn open_primary(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Resource<RestrictedOutgoingHandlerResource>> {
        let mut g = self.inner.lock().expect("http broker host mutex poisoned");
        let Some((handler, grant, transport)) = g.templates.first().cloned() else {
            return Err(RuntimeError::msg(
                "fortunecookie:broker-http/http: open-primary called before any handler \
                 template was provisioned; host must call HttpBrokerHost::insert first",
            ));
        };
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.handlers.insert(
            rep,
            HandlerState {
                handler,
                grant,
                transport,
            },
        );
        Ok(Resource::<RestrictedOutgoingHandlerResource>::from_raw(
            rep, true,
        ))
    }

    /// `grant-outgoing(grant, now)`.
    #[method("grant-outgoing")]
    fn grant_outgoing(
        &self,
        _ctx: &mut HostCallContext<'_>,
        grant: EffectiveGrant,
        now: i64,
    ) -> RuntimeResult<Result<Resource<RestrictedOutgoingHandlerResource>, HttpError>> {
        let broker_grant = effective_grant_from_wit(grant);
        let handler = match RestrictedOutgoingHandler::materialise(&broker_grant, now) {
            Ok(h) => h,
            Err(e) => return Ok(Err(http_error_from_broker(e))),
        };
        let mut g = self.inner.lock().expect("http broker host mutex poisoned");
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        let transport = g.default_transport.clone();
        g.handlers.insert(
            rep,
            HandlerState {
                handler,
                grant: broker_grant,
                transport,
            },
        );
        Ok(Ok(Resource::<RestrictedOutgoingHandlerResource>::from_raw(
            rep, true,
        )))
    }

    /// `[method]restricted-outgoing-handler.send-request`.
    #[method("[method]restricted-outgoing-handler.send-request")]
    fn send_request(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<RestrictedOutgoingHandlerResource>,
        request: OutgoingRequest,
    ) -> RuntimeResult<Result<IncomingResponse, HttpError>> {
        // Clone the handler + transport out from under the mutex
        // so the actual outbound call runs unlocked.
        let (handler, transport) = {
            let g = self.inner.lock().expect("http broker host mutex poisoned");
            let Some(state) = g.handlers.get(&self_.handle()) else {
                return Err(RuntimeError::msg(
                    "restricted-outgoing-handler: invalid handle",
                ));
            };
            (state.handler.clone(), state.transport.clone())
        };
        let spec = outgoing_request_to_spec(request);
        match handler.send_request(spec, transport.as_ref()) {
            Ok(response) => Ok(Ok(incoming_response_from_spec(response))),
            Err(e) => Ok(Err(http_error_from_broker(e))),
        }
    }

    /// `[resource-drop]restricted-outgoing-handler`.
    #[method("[resource-drop]restricted-outgoing-handler")]
    fn drop_handler(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<RestrictedOutgoingHandlerResource>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().expect("http broker host mutex poisoned");
        g.handlers.remove(&self_.handle());
        Ok(())
    }
}

// ─── Value bridges ─────────────────────────────────────────────

fn outgoing_request_to_spec(r: OutgoingRequest) -> OutgoingRequestSpec {
    OutgoingRequestSpec {
        method: r.method,
        authority: r.authority,
        path: r.path,
        headers: r.headers.into_iter().map(|h| (h.key, h.value)).collect(),
        body: r.body,
    }
}

fn incoming_response_from_spec(r: IncomingResponseSpec) -> IncomingResponse {
    IncomingResponse {
        status: r.status,
        headers: r
            .headers
            .into_iter()
            .map(|(k, v)| Header { key: k, value: v })
            .collect(),
        body: r.body,
    }
}

fn http_error_from_broker(err: HttpBrokerError) -> HttpError {
    match err {
        HttpBrokerError::AuthorityBlocked(a) => HttpError::AuthorityBlocked(a),
        HttpBrokerError::MethodBlocked(m) => HttpError::MethodBlocked(m),
        HttpBrokerError::PathBlocked(p) => HttpError::PathBlocked(p),
        HttpBrokerError::BodyTooLarge { .. } => HttpError::BodyTooLarge,
        HttpBrokerError::TransportError(msg) => HttpError::TransportError(msg),
        // Materialise-time failures should not reach request
        // time; fold into TransportError for the guest.
        other => HttpError::TransportError(other.to_string()),
    }
}

fn effective_grant_from_wit(wit: EffectiveGrant) -> BrokerEffectiveGrant {
    let mut constraints = Vec::new();
    if !wit.authorities.is_empty() {
        constraints.push(Constraint::ListStringValue(
            CONSTRAINT_AUTHORITIES.into(),
            wit.authorities,
        ));
    }
    if !wit.methods.is_empty() {
        constraints.push(Constraint::ListStringValue(
            CONSTRAINT_METHODS.into(),
            wit.methods,
        ));
    }
    if let Some(prefix) = wit.path_prefix {
        constraints.push(Constraint::StringValue(
            CONSTRAINT_PATH_PREFIX.into(),
            prefix,
        ));
    }
    if let Some(cap) = wit.max_body_bytes {
        constraints.push(Constraint::IntegerValue(
            CONSTRAINT_MAX_BODY_BYTES.into(),
            i64::try_from(cap).unwrap_or(i64::MAX),
        ));
    }
    BrokerEffectiveGrant {
        interface: InterfaceId::new(
            wit.interface_namespace,
            wit.interface_package,
            wit.interface_name,
            wit.interface_version,
        ),
        resource: wit.resource_name,
        operations: wit.operations,
        constraints,
        expires_at: wit.expires_at,
        provenance: placeholder_provenance(),
        capability_ref: None,
    }
}

fn placeholder_provenance() -> GrantProvenance {
    GrantProvenance {
        cookie_id: [0u8; COOKIE_ID_LEN],
        signers: Vec::new(),
        delegation_chain: None,
        issued_at: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_name_pins_the_fc_0011_version() {
        assert_eq!(INTERFACE_NAME, "fortunecookie:broker-http/http@0.1.0");
    }

    #[test]
    fn host_starts_with_zero_templates() {
        let h = HttpBrokerHost::new();
        assert_eq!(h.template_count(), 0);
    }

    #[test]
    fn refuse_all_transport_refuses() {
        let t = refuse_all_transport();
        let spec = OutgoingRequestSpec {
            method: "GET".into(),
            authority: "example.com".into(),
            path: "/".into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let r = t(&spec);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("not-implemented"));
    }

    #[test]
    fn http_error_from_broker_maps_authority_and_method_arms() {
        assert!(matches!(
            http_error_from_broker(HttpBrokerError::AuthorityBlocked("evil.example".into())),
            HttpError::AuthorityBlocked(_)
        ));
        assert!(matches!(
            http_error_from_broker(HttpBrokerError::MethodBlocked("TRACE".into())),
            HttpError::MethodBlocked(_)
        ));
    }

    #[test]
    fn placeholder_provenance_is_zeroed() {
        let p = placeholder_provenance();
        assert_eq!(p.cookie_id, [0u8; COOKIE_ID_LEN]);
        assert!(p.signers.is_empty());
        assert_eq!(p.issued_at, 0);
    }
}
