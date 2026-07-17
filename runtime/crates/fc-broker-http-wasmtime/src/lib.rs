//! FortuneCookie HTTP broker — wasmtime host binding.
//!
//! Normative references:
//!
//! - FC-0009 — Capability Grant Model.
//! - FC-0010 — Runtime Capability Broker. This crate wraps
//!   [`fc_broker_http::RestrictedOutgoingHandler`] (the pure-Rust
//!   materialisation) in the wasmtime component-model plumbing a guest
//!   actually calls.
//! - FC-0011 § `wasi:http/types@0.2.0` — the operations subset and
//!   constraint keys the underlying broker enforces.
//!
//! # Scope
//!
//! The public WIT facade is deliberately narrow: one operation
//! (`send-request`) on a `restricted-outgoing-handler` resource, plus a
//! host-facing `open-primary` function that hands the guest the
//! outgoing handler the host provisioned for it, and a `grant-outgoing`
//! entry point that materialises a guest-supplied grant record. Full
//! `wasi:http/types` — the many-resource incoming / outgoing / body
//! graph — is deliberately out of scope; that surface is large enough
//! to be its own crate and its own RFC.
//!
//! The outbound transport is a plain
//! [`Fn`] callback the embedder registers with the
//! [`HttpBrokerHost`], mirroring the `fc-broker-http` crate's
//! callback-driven design. This crate never opens a socket — the
//! transport decision (real HTTP client, in-memory stub, replay
//! fixture) lives with the embedder.
//!
//! # Cross-crate positioning
//!
//! - [`fc_broker`] provides the value types (`EffectiveGrant`,
//!   `Session`) this crate binds to guest-visible resources.
//! - [`fc_broker_http::RestrictedOutgoingHandler`] is the
//!   constraint-attenuated outgoing handler we hand to guests via a
//!   wasmtime [`Resource`]. Every request re-checks authority /
//!   method / path-prefix / body-size, so the wasmtime layer is a thin
//!   lift/lower shim.
//! - [`fc_runtime_wasmtime`] wires the FC-0004 verifier ABI; a
//!   real-world guest that also needs HTTP access adds
//!   [`add_to_linker`] to the same [`wasmtime::component::Linker`]
//!   before instantiation.
//!
//! [`fc_runtime_wasmtime`]: https://docs.rs/fc-runtime-wasmtime

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::fmt;
use std::sync::Arc;

use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, COOKIE_ID_LEN,
};
use fc_broker_http::{
    HttpBrokerError, IncomingResponseSpec, OutgoingRequestSpec, RestrictedOutgoingHandler,
    CONSTRAINT_AUTHORITIES, CONSTRAINT_MAX_BODY_BYTES, CONSTRAINT_METHODS,
    CONSTRAINT_PATH_PREFIX,
};
use thiserror::Error;
use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

// ---------------------------------------------------------------------------
// Generated bindings — the fortunecookie:broker-http world.
// ---------------------------------------------------------------------------

// bindgen! renders the WIT interface into a tree of generated modules,
// traits, and types. The crate-level #![deny(missing_docs)] would fault
// each one individually; wrapping the expansion in a private module lets
// us #[allow(missing_docs)] the generated surface once without spilling
// that allowance to hand-authored code.
#[allow(missing_docs)]
mod generated {
    // Point the `restricted-outgoing-handler` WIT resource at the
    // host-side wrapper type so bindgen generates `Resource<super::
    // RestrictedOutgoingHandlerResource>` in every method signature.
    // The resource key is `<ns>:<pkg>/<interface>[@<version>].<resource>`
    // — the same shape `fc-broker-fs-wasmtime` uses for its dir
    // resource.
    wasmtime::component::bindgen!({
        world: "broker-http-guest",
        path: "wit",
        with: {
            "fortunecookie:broker-http/http@0.1.0.restricted-outgoing-handler":
                super::RestrictedOutgoingHandlerResource,
        },
        // Every host import may fail with a bad resource handle. Mark
        // trappable so the generated trait signatures return
        // `wasmtime::Result<T>` instead of a bare `T`.
        imports: { default: trappable },
    });
}

use generated::fortunecookie::broker_http::http as wit_http;

pub use generated::fortunecookie::broker_http::http::{
    HttpError as WitHttpError, IncomingResponse as WitIncomingResponse,
    OutgoingRequest as WitOutgoingRequest,
};
// The bindgen-generated world struct is re-exported for consumers that
// want to instantiate `broker-http-guest` components. Real production
// guests typically instantiate a different world (e.g. the FC-0004
// verifier world) and use `add_to_linker` from this crate to attach
// the http interface as an additional import.
pub use generated::BrokerHttpGuest;

// ---------------------------------------------------------------------------
// Outbound transport callback
// ---------------------------------------------------------------------------

/// The outbound transport callback the embedder registers with the
/// [`HttpBrokerHost`]. Invoked by
/// [`RestrictedOutgoingHandler::send_request`] after every gate has
/// passed for a request.
///
/// The callback is stored as an `Arc<dyn Fn>` so a single embedder
/// callback can be reused across many stores and clones cheaply. See
/// the crate-level `# Scope` note for the design rationale.
pub type OutboundTransport = Arc<
    dyn Fn(&OutgoingRequestSpec) -> Result<IncomingResponseSpec, String> + Send + Sync + 'static,
>;

/// A default outbound transport that refuses every request with
/// `not-implemented`. Useful as a placeholder when the embedder has not
/// yet chosen a concrete HTTP client but still wants to instantiate a
/// component that imports this interface.
pub fn refuse_all_transport() -> OutboundTransport {
    Arc::new(|_req| Err("not-implemented: no outbound transport registered".into()))
}

// ---------------------------------------------------------------------------
// Host-side wrapper type.
// ---------------------------------------------------------------------------

/// Host-side view of a [`RestrictedOutgoingHandler`] published into a
/// guest's [`wasmtime::component::ResourceTable`].
///
/// The wrapper keeps the originating [`EffectiveGrant`] alongside the
/// materialised handler so the host can, for example, log the grant's
/// provenance on every request without a second broker round trip. The
/// guest never sees the grant — it only holds the WIT resource handle.
pub struct RestrictedOutgoingHandlerResource {
    inner: RestrictedOutgoingHandler,
    grant: EffectiveGrant,
    transport: OutboundTransport,
}

impl fmt::Debug for RestrictedOutgoingHandlerResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RestrictedOutgoingHandlerResource")
            .field("handler", &self.inner)
            .finish_non_exhaustive()
    }
}

impl RestrictedOutgoingHandlerResource {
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
// HttpBrokerHost.
// ---------------------------------------------------------------------------

/// Host state for the `fortunecookie:broker-http/http` interface.
///
/// Embedders keep one of these in their [`wasmtime::Store`] data and
/// route the bindgen-generated trait implementations through it via
/// [`HttpBrokerContext`]. The host pre-provisions handlers with
/// [`Self::insert`]; each call to the guest's `open-primary` import
/// returns a fresh [`Resource`] handle that borrows the same underlying
/// [`RestrictedOutgoingHandler`] template.
///
/// # Template model
///
/// A "template" here is just the triple
/// `(RestrictedOutgoingHandler, EffectiveGrant, OutboundTransport)` —
/// the handler is a plain value type, the outbound transport is an
/// `Arc<dyn Fn>` so cloning it into a per-call resource is cheap.
/// This crate ships with a single primary slot; multiplexing several
/// templates per guest lands with FC-0012.
pub struct HttpBrokerHost {
    /// The resource table backing every guest-visible handler.
    table: ResourceTable,
    /// The templates the host has provisioned. `open-primary` returns
    /// a clone of index 0; production embedders will extend this to a
    /// keyed lookup once FC-0012 lands the naming story.
    templates: Vec<(RestrictedOutgoingHandler, EffectiveGrant, OutboundTransport)>,
    /// Default transport used by `grant-outgoing`'s materialised
    /// handlers when no other transport is registered.
    default_transport: OutboundTransport,
}

impl fmt::Debug for HttpBrokerHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpBrokerHost")
            .field("templates", &self.templates.len())
            .finish_non_exhaustive()
    }
}

impl Default for HttpBrokerHost {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpBrokerHost {
    /// Construct a fresh host, with no handlers provisioned and the
    /// default "refuse all" outbound transport.
    pub fn new() -> Self {
        Self::with_default_transport(refuse_all_transport())
    }

    /// Construct a fresh host, with no handlers provisioned but the
    /// supplied default outbound transport.
    ///
    /// The default transport is used by the guest-facing
    /// `grant-outgoing` entry point's materialised handlers and by any
    /// [`Self::insert`] call that does not carry its own transport.
    pub fn with_default_transport(default_transport: OutboundTransport) -> Self {
        Self {
            table: ResourceTable::new(),
            templates: Vec::new(),
            default_transport,
        }
    }

    /// The resource table backing the guest-visible handler handles.
    ///
    /// Exposed so a wrapping host state (e.g. one that also needs to
    /// route wasi resources through the same table) can share the
    /// underlying table if it chooses.
    pub fn table(&mut self) -> &mut ResourceTable {
        &mut self.table
    }

    /// The default outbound transport this host hands to
    /// `grant-outgoing`-materialised handlers.
    pub fn default_transport(&self) -> &OutboundTransport {
        &self.default_transport
    }

    /// Provision an outgoing-handler template.
    ///
    /// The returned [`Resource`] handle can be handed straight to a
    /// guest — for example by an embedder that constructs the world's
    /// import set manually rather than going through `open-primary`.
    /// The template is also stored internally so subsequent calls to
    /// `open-primary` return a fresh handle over the same underlying
    /// handler + transport pair.
    ///
    /// # Errors
    ///
    /// [`HttpBrokerHostError::Table`] if the resource table refuses
    /// the push (e.g. `Resource::MAX` handles already outstanding —
    /// vanishingly rare in practice).
    pub fn insert(
        &mut self,
        handler: RestrictedOutgoingHandler,
        grant: EffectiveGrant,
        transport: OutboundTransport,
    ) -> Result<Resource<RestrictedOutgoingHandlerResource>, HttpBrokerHostError> {
        self.templates
            .push((handler.clone(), grant.clone(), transport.clone()));
        let resource = RestrictedOutgoingHandlerResource {
            inner: handler,
            grant,
            transport,
        };
        self.table
            .push(resource)
            .map_err(|e| HttpBrokerHostError::Table(e.to_string()))
    }

    /// Number of handler templates currently provisioned.
    pub fn template_count(&self) -> usize {
        self.templates.len()
    }

    /// The primary template, if any.
    pub fn primary_template(
        &self,
    ) -> Option<&(RestrictedOutgoingHandler, EffectiveGrant, OutboundTransport)> {
        self.templates.first()
    }
}

// ---------------------------------------------------------------------------
// HttpBrokerContext + HasData plumbing.
// ---------------------------------------------------------------------------

/// Trait an embedder's store-data type implements to route the
/// generated `fortunecookie:broker-http/http` trait implementations at
/// their [`HttpBrokerHost`].
///
/// The blanket impl on [`HttpBrokerHost`] itself means test code that
/// stores nothing except the host can use `Store<HttpBrokerHost>`
/// directly, while embedders that need to combine several host modules
/// implement the trait on their own aggregate state struct.
pub trait HttpBrokerContext: Send + 'static {
    /// Return a mutable borrow of the [`HttpBrokerHost`] living inside
    /// the store's data.
    fn http_host(&mut self) -> &mut HttpBrokerHost;
}

impl HttpBrokerContext for HttpBrokerHost {
    fn http_host(&mut self) -> &mut HttpBrokerHost {
        self
    }
}

// HasData marker so the bindgen-generated `add_to_linker` can lift a
// `&mut T` (the store's data) down to a `&mut HttpBrokerHost` (the type
// carrying the trait implementations).
struct HttpBrokerData;

impl HasData for HttpBrokerData {
    type Data<'a> = &'a mut HttpBrokerHost;
}

// ---------------------------------------------------------------------------
// Errors.
// ---------------------------------------------------------------------------

/// Errors surfaced by [`add_to_linker`] and [`HttpBrokerHost::insert`].
///
/// Runtime request failures reach the guest through the WIT `http-error`
/// variant instead — this type only covers host-side plumbing failures.
#[derive(Debug, Error)]
pub enum HttpBrokerHostError {
    /// The wasmtime linker refused a host-function registration. The
    /// payload is wasmtime's rendered diagnostic.
    #[error("wasmtime linker: {0}")]
    Wasmtime(String),

    /// The resource table refused a `push`. In practice this only fires
    /// if the store has more than [`u32::MAX`] outstanding resource
    /// handles.
    #[error("resource table: {0}")]
    Table(String),
}

/// Attach the `fortunecookie:broker-http/http` interface to `linker`.
///
/// The embedder supplies a store-data type `T` that carries an
/// [`HttpBrokerHost`] and implements [`HttpBrokerContext`]. The
/// generated host-trait implementations then reach the shared host
/// state via [`HttpBrokerContext::http_host`].
///
/// # Errors
///
/// [`HttpBrokerHostError::Wasmtime`] if the linker refuses the host
/// registration — usually because a name collision with an already-added
/// interface.
pub fn add_to_linker<T: HttpBrokerContext>(
    linker: &mut Linker<T>,
) -> Result<(), HttpBrokerHostError> {
    wit_http::add_to_linker::<T, HttpBrokerData>(linker, |t| t.http_host())
        .map_err(|e| HttpBrokerHostError::Wasmtime(e.to_string()))
}

// ---------------------------------------------------------------------------
// Value bridges: HttpBrokerError <-> WIT http-error / request / response.
// ---------------------------------------------------------------------------

fn http_error_to_wit(err: HttpBrokerError) -> wit_http::HttpError {
    match err {
        HttpBrokerError::NotAuthorized => wit_http::HttpError::NotAuthorized,
        HttpBrokerError::AuthorityBlocked(a) => wit_http::HttpError::AuthorityBlocked(a),
        HttpBrokerError::MethodBlocked(m) => wit_http::HttpError::MethodBlocked(m),
        HttpBrokerError::PathBlocked(p) => wit_http::HttpError::PathBlocked(p),
        HttpBrokerError::BodyTooLarge => wit_http::HttpError::BodyTooLarge,
        HttpBrokerError::TransportError(msg) => wit_http::HttpError::TransportError(msg),
        // Materialise-time failures should not reach a send-request
        // call — the grant has already been checked. Surface them as
        // transport-error(...) so the guest sees a well-typed error
        // rather than a trap; the wire name gives the host something to
        // grep for.
        other @ (HttpBrokerError::WrongInterface(_)
        | HttpBrokerError::Expired { .. }
        | HttpBrokerError::GrantMismatch(_)) => {
            wit_http::HttpError::TransportError(other.to_string())
        }
    }
}

fn request_from_wit(req: wit_http::OutgoingRequest) -> OutgoingRequestSpec {
    OutgoingRequestSpec {
        method: req.method,
        authority: req.authority,
        path: req.path,
        headers: req.headers,
        body: req.body,
    }
}

fn response_to_wit(resp: IncomingResponseSpec) -> wit_http::IncomingResponse {
    wit_http::IncomingResponse {
        status: resp.status,
        headers: resp.headers,
        body: resp.body,
    }
}

/// Translate the guest-authored WIT `effective-grant` record into a
/// host-side [`EffectiveGrant`] the pure-Rust broker can materialise.
///
/// The four `interface-*` fields are joined into an [`InterfaceId`] —
/// the WIT record splits the canonical `<ns>:<pkg>/<iface>@<ver>` form
/// into four typed strings so the guest doesn't need to parse the
/// canonical rendering itself. `authorities`, `methods`, `path-prefix`,
/// and `max-body-bytes` become the standard FC-0011 constraint keys
/// (`authorities`, `methods`, `path-prefix`, `max-body-bytes`) so
/// [`RestrictedOutgoingHandler::materialise`] picks them up unchanged.
///
/// The stamped [`GrantProvenance`] is a deliberate placeholder — see
/// the WIT `effective-grant` doc comment. It is stable across calls so
/// tests can assert on it if desired, but callers MUST NOT treat it as
/// evidence of a real cookie-authorized grant.
fn effective_grant_from_wit(wit: wit_http::EffectiveGrant) -> EffectiveGrant {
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
        // The pure-Rust broker uses i64 for its integer constraints so
        // it can share the FC-0009 `Constraint::IntegerValue` variant
        // with negative signals. Cap at i64::MAX for the extraordinary
        // case of a guest passing >2^63 bytes — the materialise step
        // then clamps to a plain u64.
        let signed = i64::try_from(cap).unwrap_or(i64::MAX);
        constraints.push(Constraint::IntegerValue(
            CONSTRAINT_MAX_BODY_BYTES.into(),
            signed,
        ));
    }
    EffectiveGrant {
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
    }
}

/// Placeholder [`GrantProvenance`] stamped by [`effective_grant_from_wit`].
///
/// The WIT `effective-grant` record does not carry provenance because
/// the guest cannot forge it — FC-0010 requires provenance to be
/// host-stamped and unforgeable. A guest-supplied grant record cannot
/// prove its lineage, so the host attaches a zeroed placeholder and
/// documents that this path is a materialisation convenience, not a
/// substitute for the real FC-0012 grant-handle plumbing.
fn placeholder_provenance() -> GrantProvenance {
    GrantProvenance {
        cookie_id: [0u8; COOKIE_ID_LEN],
        signers: Vec::new(),
        delegation_chain: None,
        issued_at: 0,
    }
}

// ---------------------------------------------------------------------------
// Host trait implementations.
// ---------------------------------------------------------------------------

impl wit_http::Host for &mut HttpBrokerHost {
    fn open_primary(&mut self) -> wasmtime::Result<Resource<RestrictedOutgoingHandlerResource>> {
        let (handler, grant, transport) = self
            .templates
            .first()
            .ok_or_else(|| {
                wasmtime::Error::msg(
                    "fortunecookie:broker-http/http: open-primary called before any handler \
                     was provisioned; host must call HttpBrokerHost::insert first",
                )
            })?
            .clone();
        let resource = RestrictedOutgoingHandlerResource {
            inner: handler,
            grant,
            transport,
        };
        let handle = self
            .table
            .push(resource)
            .map_err(|e| wasmtime::Error::msg(format!("resource table push failed: {e}")))?;
        Ok(handle)
    }

    fn grant_outgoing(
        &mut self,
        grant: wit_http::EffectiveGrant,
        now: i64,
    ) -> wasmtime::Result<Result<Resource<RestrictedOutgoingHandlerResource>, wit_http::HttpError>>
    {
        let grant = effective_grant_from_wit(grant);
        let handler = match RestrictedOutgoingHandler::materialise(&grant, now) {
            Ok(h) => h,
            Err(e) => return Ok(Err(http_error_to_wit(e))),
        };
        let transport = self.default_transport.clone();
        let resource = RestrictedOutgoingHandlerResource {
            inner: handler,
            grant,
            transport,
        };
        let handle = self
            .table
            .push(resource)
            .map_err(|e| wasmtime::Error::msg(format!("resource table push failed: {e}")))?;
        Ok(Ok(handle))
    }
}

impl wit_http::HostRestrictedOutgoingHandler for &mut HttpBrokerHost {
    fn send_request(
        &mut self,
        this: Resource<RestrictedOutgoingHandlerResource>,
        req: wit_http::OutgoingRequest,
    ) -> wasmtime::Result<Result<wit_http::IncomingResponse, wit_http::HttpError>> {
        let resource = self.table.get(&this)?;
        let request = request_from_wit(req);
        let transport = resource.transport.clone();
        let outcome = resource
            .inner
            .send_request(request, move |r| transport(r));
        match outcome {
            Ok(resp) => Ok(Ok(response_to_wit(resp))),
            Err(e) => Ok(Err(http_error_to_wit(e))),
        }
    }

    fn drop(
        &mut self,
        this: Resource<RestrictedOutgoingHandlerResource>,
    ) -> wasmtime::Result<()> {
        let _ = self.table.delete(this)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// wasi:http variant — real wasi:http/types + outgoing-handler binding.
// ---------------------------------------------------------------------------

pub mod wasi_http;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

#[cfg(test)]
mod wasi_http_tests;
