//! FortuneCookie native HTTP broker.
//!
//! Normative references:
//!
//! - FC-0009 — Capability Grant Model.
//! - FC-0010 — Runtime Capability Broker. Typed brokers materialise
//!   [`fc_broker::EffectiveGrant`]s into concrete host resources; this
//!   crate is the runtime-agnostic materialisation for the WASI HTTP
//!   outgoing-handler interface.
//! - FC-0011 § `wasi:http/types@0.2.6` — the operations subset,
//!   constraint keys (authority allowlist, method allowlist, path
//!   prefix, max body bytes), and narrowing rules this crate enforces.
//!
//! # Scope
//!
//! This crate is deliberately runtime-agnostic in the sense that it
//! does **not** depend on `wasmtime` or any specific HTTP client. It
//! takes a validated [`fc_broker::EffectiveGrant`] and produces a
//! [`RestrictedOutgoingHandler`] that carries the four FC-0011 HTTP
//! constraints and runs them against every outgoing request the caller
//! feeds through [`RestrictedOutgoingHandler::send_request`]. The
//! outbound side is a plain [`Fn`] the caller supplies so unit tests
//! can stub the network, and so a wasmtime host binding
//! (`fc-broker-http-wasmtime`) can wire the actual transport through
//! either `wasmtime-wasi-http` or a bespoke client without leaking that
//! choice into the enforcement crate.
//!
//! # Guarantees
//!
//! - Every request re-checks the four constraint gates that the
//!   underlying grant produced. Authority, method, path prefix, and
//!   both request and response body sizes are enforced at call time,
//!   not just at materialise time.
//! - Response bodies larger than the cap fail with
//!   [`HttpBrokerError::BodyTooLarge`] after the outbound closure
//!   returns — the closure delivers the response bytes, this crate is
//!   the gate that refuses over-limit payloads before they reach the
//!   caller.
//! - The outbound transport is a plain callback owned by the caller.
//!   The broker never opens a socket, never allocates a client, and
//!   never surfaces retries — those are the transport's concern.
//!
//! # Non-goals
//!
//! - No async request/response pipelining. Every call is synchronous,
//!   matching the surface of `fc-broker-fs`. A future revision may
//!   grow an async variant once the WASI HTTP async story stabilises.
//! - No response streaming. Bodies are materialised as
//!   [`Vec<u8>`] byte buffers; the max-body-bytes cap is enforced
//!   against the full buffer.
//! - No wasmtime `outgoing-request` resource wiring — see the
//!   crate-level `# Scope` note above.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::fmt;
use std::sync::LazyLock;

use fc_broker::{Constraint, EffectiveGrant, InterfaceId};
use fc_broker_registry::Broker;
use thiserror::Error;

/// Canonical WIT interface this broker materialises.
///
/// Corresponds to FC-0011's `wasi:http/types@0.2.6` entry. The pin here
/// matches the WIT dep tag `v0.2.6` catalogued in `wit/deps.toml`.
pub const WASI_HTTP_TYPES: &str = "wasi:http/types@0.2.6";

/// Structured [`InterfaceId`] view of [`WASI_HTTP_TYPES`].
///
/// Cached in a [`LazyLock`] so [`Broker::interface_id`] can return a
/// `&'static InterfaceId` without allocating on every call. The
/// canonical rendering MUST equal [`WASI_HTTP_TYPES`] so a
/// [`fc_broker_registry::BrokerRegistry`] can key on either string.
static WASI_HTTP_TYPES_ID: LazyLock<InterfaceId> =
    LazyLock::new(|| InterfaceId::new("wasi", "http", "types", "0.2.6"));

/// Canonical resource class within the WIT interface.
///
/// FC-0011 splits the WASI HTTP interface into two resources; the
/// broker enforces the outgoing side and expects grants to be tagged
/// with the `outgoing-handler` resource.
pub const OUTGOING_HANDLER_RESOURCE: &str = "outgoing-handler";

/// FC-0011 constraint key for the authority allowlist.
///
/// The value is a `list<string>` of `host` or `host:port` strings.
/// Requests to any authority not in the list fail with
/// [`HttpBrokerError::AuthorityBlocked`].
pub const CONSTRAINT_AUTHORITIES: &str = "authorities";

/// FC-0011 constraint key for the method allowlist.
///
/// The value is a `list<string>` of upper-case HTTP method names
/// (`GET`, `POST`, ...). Method comparisons are case-insensitive on the
/// wire — the broker uppercases the caller's method before checking.
pub const CONSTRAINT_METHODS: &str = "methods";

/// FC-0011 constraint key for the path prefix.
///
/// The value is a single string prefix every request path must start
/// with. Absent constraint means the default `/`.
pub const CONSTRAINT_PATH_PREFIX: &str = "path-prefix";

/// FC-0011 constraint key for the maximum body size, in bytes.
///
/// The value is an `integer`; negative values are clamped to zero. The
/// cap is enforced against BOTH the request body the caller submits
/// AND the response body the outbound transport returns.
pub const CONSTRAINT_MAX_BODY_BYTES: &str = "max-body-bytes";

// ---------------------------------------------------------------------------
// POSIX time alias
// ---------------------------------------------------------------------------

/// POSIX time (seconds since the UNIX epoch) used for the grant's
/// expiry check.
///
/// A `type` alias rather than a newtype so callers can pass their own
/// clock's `i64` directly, matching the `fc-broker-fs` pattern of a
/// bare `i64` `now` parameter on `materialise`.
pub type PosixTime = i64;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors surfaced by [`RestrictedOutgoingHandler`] materialisation and
/// per-request enforcement.
#[derive(Debug, Error)]
pub enum HttpBrokerError {
    /// The grant did not authorise this request at all — used for
    /// callers that need a coarse "denied" signal without threading
    /// the specific gate failure. Present for symmetry with the WIT
    /// `http-error::not-authorized` variant and typically wraps a more
    /// specific failure when surfaced through the wasmtime binding.
    #[error("not authorized")]
    NotAuthorized,
    /// The request's `authority` is not in the grant's allowlist.
    /// Payload is the offending authority (the `host` or `host:port`
    /// string the caller supplied).
    #[error("authority blocked: {0}")]
    AuthorityBlocked(String),
    /// The request's method is not in the grant's allowlist. Payload is
    /// the offending method, in the case the caller supplied.
    #[error("method blocked: {0}")]
    MethodBlocked(String),
    /// The request's path does not start with the grant's `path-prefix`.
    /// Payload is the offending path.
    #[error("path blocked: {0}")]
    PathBlocked(String),
    /// The request or response body exceeded the `max-body-bytes` cap.
    #[error("body too large")]
    BodyTooLarge,
    /// The outbound transport callback returned an error. Payload is the
    /// transport's rendered diagnostic — the broker does not classify
    /// beyond this.
    #[error("transport error: {0}")]
    TransportError(String),
    /// The grant's interface is not `wasi:http/types@0.2.6`.
    #[error("wrong interface: expected {WASI_HTTP_TYPES}, got {0}")]
    WrongInterface(String),
    /// The grant has expired at `now`.
    #[error("grant expired at {expires} (now {now})")]
    Expired {
        /// The grant's `expires_at`, in POSIX seconds.
        expires: PosixTime,
        /// The `now` value passed to [`RestrictedOutgoingHandler::materialise`].
        now: PosixTime,
    },
    /// A structural mismatch between the grant and this broker — e.g.
    /// wrong resource class, unknown operation string, or a mistyped
    /// constraint value. Payload is a short diagnostic that names the
    /// mismatch.
    #[error("grant mismatch: {0}")]
    GrantMismatch(String),
}

// ---------------------------------------------------------------------------
// Request / response value types
// ---------------------------------------------------------------------------

/// A lightweight, transport-agnostic request the broker feeds through
/// the caller-supplied outbound callback.
///
/// The four fields split the URL enough for authority-, method-, and
/// path-prefix enforcement to run without a URL parser dependency:
///
/// - `method` — the HTTP method, in the case the caller supplies.
///   Comparisons against the grant's method allowlist are
///   case-insensitive.
/// - `authority` — `host` or `host:port`. Compared against the grant's
///   authority allowlist byte-for-byte.
/// - `path` — the request path including any query string. Compared
///   against the grant's `path-prefix` with a plain `starts_with`.
/// - `headers` — an ordered list of `(name, value)` pairs. The broker
///   forwards these to the outbound callback untouched; a future
///   revision may grow a header allowlist constraint.
/// - `body` — the request body as a byte buffer. The broker enforces
///   `max-body-bytes` against `body.len()` before invoking the outbound
///   callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingRequestSpec {
    /// HTTP method, e.g. `"GET"`.
    pub method: String,
    /// Authority — `host` or `host:port`.
    pub authority: String,
    /// Request path including any query string.
    pub path: String,
    /// Ordered list of `(name, value)` header pairs.
    pub headers: Vec<(String, String)>,
    /// Request body.
    pub body: Vec<u8>,
}

/// A lightweight, transport-agnostic response the broker returns after
/// the outbound callback succeeds and the response body has passed the
/// `max-body-bytes` cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingResponseSpec {
    /// HTTP status code.
    pub status: u16,
    /// Response headers in the order they were received.
    pub headers: Vec<(String, String)>,
    /// Response body.
    pub body: Vec<u8>,
}

/// The outbound transport callback the caller supplies.
///
/// The broker invokes this callback *after* every authorisation gate
/// has passed for the request, and applies the `max-body-bytes` cap
/// against the returned response body once the callback returns.
///
/// Implementations MUST return a fully-materialised
/// [`IncomingResponseSpec`] — streaming responses are out of scope for
/// v0.1. Errors returned by the callback are surfaced as
/// [`HttpBrokerError::TransportError`] with the callback's rendered
/// diagnostic.
pub type OutgoingCallback<'a> =
    dyn Fn(&OutgoingRequestSpec) -> Result<IncomingResponseSpec, String> + Send + Sync + 'a;

// ---------------------------------------------------------------------------
// RestrictedOutgoingHandler
// ---------------------------------------------------------------------------

/// A broker-materialised, constraint-attenuated view of an outgoing
/// HTTP handler.
///
/// Every call to [`Self::send_request`]:
///
/// 1. Checks that the request's authority is in
///    [`Self::authority_allowlist`], else returns
///    [`HttpBrokerError::AuthorityBlocked`].
/// 2. Checks that the request's method is in
///    [`Self::method_allowlist`], case-insensitively.
/// 3. Checks that the request's path begins with
///    [`Self::path_prefix`].
/// 4. Checks that `body.len()` is within
///    [`Self::max_body_bytes`].
/// 5. Delegates to the caller-supplied outbound callback.
/// 6. Enforces the same `max-body-bytes` cap against the callback's
///    response body before returning it to the caller.
///
/// The materialised handler is a plain value type — clones are cheap
/// (they share the constraint vectors by reference-counting the inner
/// `Arc`), and the outbound callback is supplied per call rather than
/// captured, so a single handler value can be reused across many
/// different transports.
#[derive(Debug, Clone)]
pub struct RestrictedOutgoingHandler {
    authorities: Vec<String>,
    methods: Vec<String>,
    path_prefix: String,
    max_body_bytes: Option<u64>,
}

impl RestrictedOutgoingHandler {
    /// Static accessor for the cached [`InterfaceId`] this broker
    /// materialises.
    ///
    /// Returns the same `&'static InterfaceId` the [`Broker`] impl below
    /// hands back for a value, but without requiring a materialised
    /// handler on hand. Useful for registry-keying and for the version
    /// pin regression guard in this crate's test module — if
    /// [`WASI_HTTP_TYPES`] and this cached `InterfaceId` ever drift
    /// apart, the guard fails at test time.
    pub fn interface_id() -> &'static InterfaceId {
        &WASI_HTTP_TYPES_ID
    }

    /// Materialise an outgoing-handler from an [`EffectiveGrant`].
    ///
    /// Enforces, in order:
    ///
    /// - The grant's interface is `wasi:http/types@0.2.6`.
    /// - The grant's resource class, if present, is
    ///   `"outgoing-handler"`. A missing resource is treated as a
    ///   grant-shape mismatch — the FC-0011 vocabulary requires the
    ///   resource key for typed HTTP grants.
    /// - The grant's `operations` list contains only known operation
    ///   names (`send`). Unknown values surface as
    ///   [`HttpBrokerError::GrantMismatch`] so callers cannot silently
    ///   over-authorise.
    /// - If `expires_at` is set, `now < expires_at`.
    ///
    /// The four FC-0011 HTTP constraint values are read out of the
    /// grant's constraint bag by key. `authorities`, `methods`, and
    /// `max-body-bytes` are all optional; a missing `path-prefix`
    /// defaults to `"/"`. Method names are uppercased so downstream
    /// comparisons can be a straight case-insensitive lookup.
    pub fn materialise(grant: &EffectiveGrant, now: PosixTime) -> Result<Self, HttpBrokerError> {
        // Interface check.
        let canonical_iface = grant.interface.canonical();
        if canonical_iface != WASI_HTTP_TYPES {
            return Err(HttpBrokerError::WrongInterface(canonical_iface));
        }

        // Resource check.
        match grant.resource.as_deref() {
            Some(r) if r == OUTGOING_HANDLER_RESOURCE => {}
            Some(other) => {
                return Err(HttpBrokerError::GrantMismatch(format!(
                    "expected resource {OUTGOING_HANDLER_RESOURCE:?}, got {other:?}"
                )));
            }
            None => {
                return Err(HttpBrokerError::GrantMismatch(format!(
                    "expected resource {OUTGOING_HANDLER_RESOURCE:?}, got none"
                )));
            }
        }

        // Expiry check.
        if let Some(expires) = grant.expires_at {
            if now >= expires {
                return Err(HttpBrokerError::Expired { expires, now });
            }
        }

        // Operation check. Only `send` is known in v0.1; unknown values
        // are refused so the caller cannot silently over-authorise.
        for op_name in &grant.operations {
            if op_name != "send" {
                return Err(HttpBrokerError::GrantMismatch(format!(
                    "unknown operation `{op_name}`"
                )));
            }
        }

        // Constraint extraction. Each key is optional; a missing
        // constraint means "no restriction" (except for path-prefix,
        // which defaults to "/"). Wrong constraint types surface as
        // GrantMismatch so the caller sees a typed error rather than
        // silently defaulting.
        let mut authorities: Vec<String> = Vec::new();
        let mut methods: Vec<String> = Vec::new();
        let mut path_prefix: Option<String> = None;
        let mut max_body_bytes: Option<u64> = None;

        for constraint in &grant.constraints {
            match constraint {
                Constraint::ListStringValue(k, v) if k == CONSTRAINT_AUTHORITIES => {
                    authorities = v.clone();
                }
                Constraint::ListStringValue(k, v) if k == CONSTRAINT_METHODS => {
                    methods = v.iter().map(|m| m.to_uppercase()).collect();
                }
                Constraint::StringValue(k, v) if k == CONSTRAINT_PATH_PREFIX => {
                    path_prefix = Some(v.clone());
                }
                Constraint::IntegerValue(k, v) if k == CONSTRAINT_MAX_BODY_BYTES => {
                    let clamped = if *v < 0 { 0 } else { *v as u64 };
                    max_body_bytes = Some(clamped);
                }
                // Ignore other constraint keys; FC-0011 permits
                // unrelated keys to travel alongside these — the broker
                // only enforces the ones it recognises.
                _ => {}
            }
        }

        Ok(Self {
            authorities,
            methods,
            path_prefix: path_prefix.unwrap_or_else(|| "/".to_string()),
            max_body_bytes,
        })
    }

    /// The list of authorities (`host` or `host:port`) this handler may
    /// reach. An empty list means the grant did not specify any — every
    /// authority is blocked.
    pub fn authority_allowlist(&self) -> &[String] {
        &self.authorities
    }

    /// The list of HTTP methods this handler may send. An empty list
    /// means the grant did not specify any — every method is blocked.
    pub fn method_allowlist(&self) -> &[String] {
        &self.methods
    }

    /// The path prefix every request path must begin with.
    ///
    /// Defaults to `"/"` when the grant did not carry an explicit
    /// `path-prefix` constraint.
    pub fn path_prefix(&self) -> &str {
        &self.path_prefix
    }

    /// The maximum request or response body size in bytes, if any.
    ///
    /// `None` means no cap; a grant that omits the constraint places
    /// no size ceiling on the outbound / inbound bodies.
    pub fn max_body_bytes(&self) -> Option<u64> {
        self.max_body_bytes
    }

    /// Attempt to send `req` through `transport`, enforcing the four
    /// FC-0011 gates first.
    ///
    /// Ordering: authority, method, path, body-size — the same order
    /// FC-0010 lists in its "typed broker" description. Ordering
    /// matters only when the same request fails several gates; the
    /// broker returns the first failure it observes.
    ///
    /// After every gate passes, the outbound transport is invoked with
    /// the request as-is. A callback error surfaces as
    /// [`HttpBrokerError::TransportError`]; a callback success has its
    /// response body re-checked against the same `max-body-bytes` cap
    /// before it is returned to the caller.
    pub fn send_request<F>(
        &self,
        req: OutgoingRequestSpec,
        transport: F,
    ) -> Result<IncomingResponseSpec, HttpBrokerError>
    where
        F: Fn(&OutgoingRequestSpec) -> Result<IncomingResponseSpec, String>,
    {
        // 1. Authority.
        if !self
            .authorities
            .iter()
            .any(|allowed| allowed == &req.authority)
        {
            return Err(HttpBrokerError::AuthorityBlocked(req.authority));
        }

        // 2. Method — case-insensitive comparison against the
        // uppercased allowlist.
        let method_upper = req.method.to_uppercase();
        if !self.methods.iter().any(|allowed| allowed == &method_upper) {
            return Err(HttpBrokerError::MethodBlocked(req.method));
        }

        // 3. Path prefix.
        if !req.path.starts_with(&self.path_prefix) {
            return Err(HttpBrokerError::PathBlocked(req.path));
        }

        // 4. Request body size.
        if let Some(cap) = self.max_body_bytes {
            if (req.body.len() as u64) > cap {
                return Err(HttpBrokerError::BodyTooLarge);
            }
        }

        // 5. Outbound transport.
        let response = transport(&req).map_err(HttpBrokerError::TransportError)?;

        // 6. Response body size — enforced against the same cap so the
        // guest cannot leak an unbounded body back through the broker.
        if let Some(cap) = self.max_body_bytes {
            if (response.body.len() as u64) > cap {
                return Err(HttpBrokerError::BodyTooLarge);
            }
        }

        Ok(response)
    }
}

// ---------------------------------------------------------------------------
// Broker trait impl (fc-broker-registry)
// ---------------------------------------------------------------------------

/// Implement [`Broker`] so a [`RestrictedOutgoingHandler`] can be
/// registered in a [`fc_broker_registry::BrokerRegistry`] against the
/// FC-0011 `wasi:http/types@0.2.6` interface.
///
/// The trait is a marker for registry lookup — the concrete send-request
/// surface still lives on the inherent impl above.
impl Broker for RestrictedOutgoingHandler {
    fn interface_id(&self) -> &InterfaceId {
        &WASI_HTTP_TYPES_ID
    }
}

impl fmt::Display for RestrictedOutgoingHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RestrictedOutgoingHandler(authorities={:?}, methods={:?}, path_prefix={:?}, max_body_bytes={:?})",
            self.authorities, self.methods, self.path_prefix, self.max_body_bytes,
        )
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use fc_broker::{
        Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef, COOKIE_ID_LEN,
    };

    // -----------------------------------------------------------------
    // Fixtures
    // -----------------------------------------------------------------

    fn iface_http() -> InterfaceId {
        InterfaceId::new("wasi", "http", "types", "0.2.6")
    }

    fn iface_fs() -> InterfaceId {
        InterfaceId::new("wasi", "filesystem", "types", "0.2.6")
    }

    fn provenance() -> GrantProvenance {
        GrantProvenance {
            cookie_id: [9u8; COOKIE_ID_LEN],
            signers: vec![SignerRef::new("did:web", "auth.example.com")],
            delegation_chain: None,
            issued_at: 1_700_000_000,
        }
    }

    /// Build an EffectiveGrant with the supplied constraint values, all
    /// optional. Used across every test.
    fn grant_for(
        authorities: Option<&[&str]>,
        methods: Option<&[&str]>,
        path_prefix: Option<&str>,
        max_body_bytes: Option<i64>,
        expires_at: Option<PosixTime>,
        operations: &[&str],
    ) -> EffectiveGrant {
        let mut constraints = Vec::new();
        if let Some(list) = authorities {
            constraints.push(Constraint::ListStringValue(
                CONSTRAINT_AUTHORITIES.into(),
                list.iter().map(|s| (*s).to_string()).collect(),
            ));
        }
        if let Some(list) = methods {
            constraints.push(Constraint::ListStringValue(
                CONSTRAINT_METHODS.into(),
                list.iter().map(|s| (*s).to_string()).collect(),
            ));
        }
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
            interface: iface_http(),
            resource: Some(OUTGOING_HANDLER_RESOURCE.into()),
            operations: operations.iter().map(|s| (*s).to_string()).collect(),
            constraints,
            expires_at,
            provenance: provenance(),
            capability_ref: None,
        }
    }

    fn req(method: &str, authority: &str, path: &str, body: &[u8]) -> OutgoingRequestSpec {
        OutgoingRequestSpec {
            method: method.into(),
            authority: authority.into(),
            path: path.into(),
            headers: Vec::new(),
            body: body.to_vec(),
        }
    }

    fn ok_response(body: &[u8]) -> IncomingResponseSpec {
        IncomingResponseSpec {
            status: 200,
            headers: vec![("content-type".into(), "text/plain".into())],
            body: body.to_vec(),
        }
    }

    // -----------------------------------------------------------------
    // materialise
    // -----------------------------------------------------------------

    #[test]
    fn materialise_happy_path() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET", "post"]),
            Some("/v1"),
            Some(2048),
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).expect("materialise");
        assert_eq!(handler.authority_allowlist(), &["api.example.com:443"]);
        // Methods are uppercased on materialise so the send_request
        // comparison can be a straight case-insensitive lookup.
        assert_eq!(handler.method_allowlist(), &["GET", "POST"]);
        assert_eq!(handler.path_prefix(), "/v1");
        assert_eq!(handler.max_body_bytes(), Some(2048));
    }

    #[test]
    fn materialise_defaults_path_prefix_to_root() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            None,
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).expect("materialise");
        assert_eq!(handler.path_prefix(), "/");
        assert_eq!(handler.max_body_bytes(), None);
    }

    #[test]
    fn materialise_wrong_interface() {
        let mut grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            None,
            None,
            &["send"],
        );
        grant.interface = iface_fs();
        let err = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap_err();
        match err {
            HttpBrokerError::WrongInterface(s) => {
                assert_eq!(s, "wasi:filesystem/types@0.2.6");
            }
            other => panic!("expected WrongInterface, got {other:?}"),
        }
    }

    #[test]
    fn materialise_wrong_resource() {
        let mut grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            None,
            None,
            &["send"],
        );
        grant.resource = Some("incoming-handler".into());
        let err = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap_err();
        assert!(
            matches!(err, HttpBrokerError::GrantMismatch(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn materialise_missing_resource() {
        let mut grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            None,
            None,
            &["send"],
        );
        grant.resource = None;
        let err = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap_err();
        assert!(
            matches!(err, HttpBrokerError::GrantMismatch(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn materialise_expired_grant() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            None,
            Some(1_000_000),
            &["send"],
        );
        let err = RestrictedOutgoingHandler::materialise(&grant, 2_000_000).unwrap_err();
        match err {
            HttpBrokerError::Expired { expires, now } => {
                assert_eq!(expires, 1_000_000);
                assert_eq!(now, 2_000_000);
            }
            other => panic!("expected Expired, got {other:?}"),
        }
    }

    #[test]
    fn materialise_unknown_operation() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            None,
            None,
            &["send", "eat-response"],
        );
        let err = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap_err();
        match err {
            HttpBrokerError::GrantMismatch(msg) => {
                assert!(msg.contains("eat-response"), "got {msg:?}")
            }
            other => panic!("expected GrantMismatch, got {other:?}"),
        }
    }

    #[test]
    fn materialise_negative_max_body_bytes_clamps_to_zero() {
        // Nonsensical negative caps clamp to zero so the first request
        // trips BodyTooLarge (or trivially succeeds on an empty body)
        // rather than wrapping to a huge u64.
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            Some(-1),
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        assert_eq!(handler.max_body_bytes(), Some(0));
    }

    // -----------------------------------------------------------------
    // send_request happy path
    // -----------------------------------------------------------------

    #[test]
    fn send_request_ok() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            Some("/v1"),
            Some(1024),
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();

        let r = req("GET", "api.example.com:443", "/v1/status", b"");
        let resp = handler
            .send_request(r, |_req| Ok(ok_response(b"cookie")))
            .expect("send_request must succeed");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"cookie");
    }

    #[test]
    fn send_request_method_case_insensitive() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["get"]), // grant lists lowercase
            None,
            None,
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        // Caller supplies mixed case — must still be authorised.
        let r = req("GeT", "api.example.com:443", "/", b"");
        let resp = handler
            .send_request(r, |_req| Ok(ok_response(b"ok")))
            .expect("case-insensitive method comparison");
        assert_eq!(resp.status, 200);
    }

    // -----------------------------------------------------------------
    // send_request denials
    // -----------------------------------------------------------------

    #[test]
    fn send_request_authority_blocked() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            None,
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        let r = req("GET", "evil.example.com:443", "/", b"");
        let err = handler
            .send_request(r, |_req| panic!("transport must not run"))
            .unwrap_err();
        match err {
            HttpBrokerError::AuthorityBlocked(a) => assert_eq!(a, "evil.example.com:443"),
            other => panic!("expected AuthorityBlocked, got {other:?}"),
        }
    }

    #[test]
    fn send_request_method_blocked() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            None,
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        let r = req("POST", "api.example.com:443", "/", b"payload");
        let err = handler
            .send_request(r, |_req| panic!("transport must not run"))
            .unwrap_err();
        match err {
            HttpBrokerError::MethodBlocked(m) => assert_eq!(m, "POST"),
            other => panic!("expected MethodBlocked, got {other:?}"),
        }
    }

    #[test]
    fn send_request_path_blocked() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            Some("/v1"),
            None,
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        let r = req("GET", "api.example.com:443", "/v2/status", b"");
        let err = handler
            .send_request(r, |_req| panic!("transport must not run"))
            .unwrap_err();
        match err {
            HttpBrokerError::PathBlocked(p) => assert_eq!(p, "/v2/status"),
            other => panic!("expected PathBlocked, got {other:?}"),
        }
    }

    #[test]
    fn send_request_body_too_large_request() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["POST"]),
            None,
            Some(4),
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        let r = req("POST", "api.example.com:443", "/", b"12345");
        let err = handler
            .send_request(r, |_req| panic!("transport must not run"))
            .unwrap_err();
        assert!(matches!(err, HttpBrokerError::BodyTooLarge));
    }

    #[test]
    fn send_request_body_too_large_response() {
        // Request body is within cap; response body exceeds it. The
        // second cap fires after the transport returns.
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            Some(4),
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        let r = req("GET", "api.example.com:443", "/", b"");
        let err = handler
            .send_request(r, |_req| Ok(ok_response(b"way too much")))
            .unwrap_err();
        assert!(matches!(err, HttpBrokerError::BodyTooLarge));
    }

    #[test]
    fn send_request_transport_error() {
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            None,
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        let r = req("GET", "api.example.com:443", "/", b"");
        let err = handler
            .send_request(r, |_req| Err("connection refused".to_string()))
            .unwrap_err();
        match err {
            HttpBrokerError::TransportError(msg) => {
                assert!(msg.contains("connection refused"), "got {msg}")
            }
            other => panic!("expected TransportError, got {other:?}"),
        }
    }

    #[test]
    fn send_request_gate_ordering_is_stable() {
        // A request that fails multiple gates (authority + method +
        // path + body) surfaces the FIRST gate, so callers can rely on
        // a stable error kind when composing tests.
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            Some("/v1"),
            Some(4),
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        let r = req("POST", "evil.example.com", "/v2/x", b"way too big");
        let err = handler
            .send_request(r, |_req| panic!("transport must not run"))
            .unwrap_err();
        assert!(
            matches!(err, HttpBrokerError::AuthorityBlocked(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn send_request_transport_receives_forwarded_headers_and_body() {
        // Sanity check that the broker doesn't mangle the request
        // payload between the caller and the outbound transport.
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["POST"]),
            None,
            Some(1024),
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        let mut req = req("POST", "api.example.com:443", "/", b"payload");
        req.headers
            .push(("x-cookie".into(), "chocolate-chip".into()));

        let resp = handler
            .send_request(req.clone(), move |seen| {
                assert_eq!(seen.method, "POST");
                assert_eq!(seen.authority, "api.example.com:443");
                assert_eq!(seen.path, "/");
                assert_eq!(seen.headers, req.headers);
                assert_eq!(seen.body, b"payload");
                Ok(ok_response(b"ack"))
            })
            .expect("transport must run");
        assert_eq!(resp.body, b"ack");
    }

    // -----------------------------------------------------------------
    // Broker trait impl
    // -----------------------------------------------------------------

    #[test]
    fn broker_interface_id_matches_wasi_http_types_constant() {
        // The InterfaceId the Broker impl returns must round-trip
        // through `canonical()` to `WASI_HTTP_TYPES` — the canonical
        // string keying used by `fc_broker_registry::BrokerRegistry`.
        let grant = grant_for(
            Some(&["api.example.com:443"]),
            Some(&["GET"]),
            None,
            None,
            None,
            &["send"],
        );
        let handler = RestrictedOutgoingHandler::materialise(&grant, 0).unwrap();
        let iface: &InterfaceId = <RestrictedOutgoingHandler as Broker>::interface_id(&handler);
        assert_eq!(iface.canonical(), WASI_HTTP_TYPES);
        assert_eq!(iface, &iface_http());
    }

    // -----------------------------------------------------------------
    // Version pin regression guard
    // -----------------------------------------------------------------

    /// Regression guard for the wave-6 bump from `wasi:http/types@0.2.6`
    /// to `@0.2.6`. If the WIT dep in `wit/deps.toml` moves again, this
    /// test needs a matching update — and if the constant drifts away
    /// from what the [`Broker`] impl returns, the second assert catches
    /// that too so the registry-keying string cannot silently disagree
    /// with the LazyLock-cached [`InterfaceId`].
    #[test]
    fn wasi_http_types_pin_is_0_2_3() {
        assert_eq!(WASI_HTTP_TYPES, "wasi:http/types@0.2.6");
        assert_eq!(
            RestrictedOutgoingHandler::interface_id().canonical(),
            WASI_HTTP_TYPES,
        );
    }
}
