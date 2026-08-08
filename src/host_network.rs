//! ADR-0025 S1 — identity-addressed transport registry + Layer-1
//! host wiring for `wasmos:host/network`.
//!
//! # Split-brain overview
//!
//! - The **registry** ([`TransportRegistry`], [`TransportProvider`],
//!   [`NullTransport`]) is pure Rust infrastructure — no wasmtime
//!   dependency. Downstream `wasmos-transport-*` provider crates (per
//!   ADR-0025 §Decision) depend on this module only for the trait.
//! - The **wasmtime bindgen** + [`Host`] / [`HostConnection`] impls
//!   translate between the guest-visible `wasmos:host/network` WIT
//!   surface and the registry. This is the S1c wiring landed on top
//!   of the S1 skeleton.
//!
//! # Landed in this slice (S3)
//!
//! - Grant check against the ambient
//!   [`crate::host_invocation::InvocationScope`] (ADR-0018) →
//!   `wasmos:host-network/connect` via
//!   [`wasmos_capability_authority::CapabilityAuthority::check_network_connect`]
//!   before dialling. Missing grant returns
//!   [`NetworkError::Unauthorized`] and emits a
//!   `network.connect.denied` audit record.
//! - Audit emission on `connect` (ADR-0016) — one of
//!   `network.connect.accepted` / `network.connect.denied` /
//!   `network.connect.failed` per outcome, stamped with peer,
//!   protocol, provider name, and (for accepted) the matched grant id.
//!
//! # Landed in the S3 extension
//!
//! - Per-op grant checks on `send` and `recv` against
//!   `wasmos:host-network/send` /
//!   `wasmos:host-network/recv`
//!   ([`wasmos_capability_authority::CapabilityAuthority::check_network_send`]
//!   / `check_network_recv`). Missing grant returns
//!   [`NetworkError::Unauthorized`] and emits a
//!   `wasmos.host.network.send`/`.recv` Denied audit record.
//! - Per-connection decision cache. Once a send (or recv) has been
//!   authority-checked on a given connection, the decision is
//!   cached on the [`HostNetworkConnection`] resource and reused for
//!   every subsequent verb on that connection. Denied decisions are
//!   also cached — a denied connection stays denied for the rest of
//!   its lifetime — so an attacker cannot burn round-trips hoping
//!   the authority stall or race.
//!   - **Revocation semantics.** A revoke landing on the send/recv
//!     grant mid-connection is NOT observed until the connection is
//!     torn down + re-opened. This matches how most networking
//!     stacks treat capability revocation on a byte-stream API, and
//!     it is the right tradeoff for the hot path — a per-verb
//!     authority call would swamp the connection.
//!   - **Audit-frequency policy.** Success audits emit exactly once
//!     per (connection, verb) — the first call that seeds the cache.
//!     Denied audits emit on every attempt so an attacker probing a
//!     revoked or missing grant leaves a full trail.
//!
//! # Not yet wired
//!
//! - `GuestStoreState` (nested wasmtime-store lane) impl. The current
//!   surface targets the outer store only. A nested-store consumer
//!   surfaces the mirror impl in a follow-up, matching the pattern
//!   `HostWsConnection for GuestStoreState` uses in `lib.rs`.
//! - Real transport providers (iroh, zenoh, wireguard) — S2+. Each
//!   ships as its own isolated crate implementing [`TransportProvider`].

use std::{
    fmt,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, RwLock},
};

use wasmos_audit::{AuditEvent, AuditSink, Outcome};
use wasmos_capability_authority::{
    CapabilityAuthority, Decision, Principal, PrincipalKind,
};
use wasmtime::component::{Linker, Resource};

use crate::{HostData, HostState};

wasmtime::component::bindgen!({
    inline: r#"
        package wasmos:host-network-bindings@0.1.0;
        world host-network {
            import wasmos:host/network@0.1.0;
        }
    "#,
    path: "wit",
    // Every op on the interface can block on transport I/O.
    imports: { "wasmos:host/network@0.1.0": async },
    with: {
        "wasmos:host/network.connection": HostNetworkConnection,
    },
});

pub use wasmos::host::network as network_wit;
pub use wasmos::host::network::NetworkError;

/// Bidirectional byte-stream. Backed by whatever concrete type the
/// provider returned; the runtime never inspects it. The trait
/// uses `Send + Sync` because the connection handle crosses the
/// wasmtime store boundary (owned by a resource table entry,
/// dispatched on the async runtime).
pub trait Connection: Send + Sync {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>>;

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>>;

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

pub type BoxConnection = Box<dyn Connection>;

/// Provider seam. Implementations register themselves in a
/// [`TransportRegistry`] at bootstrap; embedders that never register
/// any provider still see a [`NullTransport`] under the hood.
///
/// A provider's `dial` returns `None` to *decline* the identity so
/// the registry falls through to the next provider. Return
/// `Some(Err(_))` for "I claim this identity but dialing failed" —
/// the registry short-circuits in that case rather than trying
/// later providers.
pub trait TransportProvider: Send + Sync + 'static {
    fn name(&self) -> &str;

    fn dial<'a>(
        &'a self,
        peer: &'a str,
        protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>;
}

/// Registry consulted from the `wasmos:host/network` host impl.
///
/// Registration is bootstrap-only in S1 — the registry is built
/// once and cloned into `HostState`. A future slice may lift
/// dynamic registration if the deployment surface asks for it.
#[derive(Clone, Default)]
pub struct TransportRegistry {
    inner: Arc<RwLock<Vec<Arc<dyn TransportProvider>>>>,
}

impl TransportRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `provider` at the end of the match order.
    pub fn register(&self, provider: Arc<dyn TransportProvider>) {
        self.inner.write().expect("poisoned").push(provider);
    }

    /// Snapshot of currently-registered provider names, in match
    /// order.
    pub fn provider_names(&self) -> Vec<String> {
        self.inner
            .read()
            .expect("poisoned")
            .iter()
            .map(|p| p.name().to_string())
            .collect()
    }

    /// Dial `peer` with `protocol`, consulting providers in
    /// registration order. First match wins per ADR-0025 §Decision.
    pub async fn dial(&self, peer: &str, protocol: &str) -> Result<BoxConnection, NetworkError> {
        let providers: Vec<_> = self.inner.read().expect("poisoned").clone();
        for provider in providers {
            if let Some(result) = provider.dial(peer, protocol).await {
                return result;
            }
        }
        Err(NetworkError::Unresolved)
    }
}

impl fmt::Debug for TransportRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportRegistry")
            .field("providers", &self.provider_names())
            .finish()
    }
}

/// Default provider that declines every identity. Present so the
/// registry always has *some* provider registered and embedders that
/// forget to wire a real one see a well-defined `Unresolved` rather
/// than a silently-empty match loop.
pub struct NullTransport;

impl TransportProvider for NullTransport {
    fn name(&self) -> &str {
        "null"
    }

    fn dial<'a>(
        &'a self,
        _peer: &'a str,
        _protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>
    {
        Box::pin(async { None })
    }
}

/// Per-embedder network context surfaced through `wasmos:host/
/// network`. Kept in its own struct so a `HostState` that does not
/// want the transport primitive (embedders that never load an
/// adapter importing `wasmos:host/network`) can leave the field
/// `None`. The linker registration in [`crate::caps::host_network`]
/// still succeeds — a guest that calls `connect` before the
/// embedder attaches an [`HostNetworkCtx`] sees
/// [`NetworkError::Unresolved`] (the registry is empty, no provider
/// claims the identity).
///
/// ADR-0025 S3 adds two optional fields:
///
/// - `authority` — when present, [`network_wit::Host::connect`]
///   consults it via
///   [`CapabilityAuthority::check_network_connect`] before dialling.
///   When absent, the check is skipped (permissive shape — matches
///   the S7 pre-flip default the SqlService central check follows).
/// - `audit` — when present, each `connect` outcome emits one
///   record: `network.connect.accepted` on success,
///   `network.connect.denied` on a missing grant, or
///   `network.connect.failed` when the transport itself errors.
#[derive(Clone, Debug, Default)]
pub struct HostNetworkCtx {
    pub registry: TransportRegistry,
    /// Optional capability authority for the ADR-0025 S3 grant
    /// check. `None` skips the check (permissive shape).
    pub authority: Option<Arc<CapabilityAuthority>>,
    /// Optional audit sink for the ADR-0016 emission on each
    /// `connect` outcome. `None` skips emission.
    pub audit: Option<Arc<dyn AuditSink>>,
}

impl HostNetworkCtx {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_registry(registry: TransportRegistry) -> Self {
        Self {
            registry,
            ..Self::default()
        }
    }

    /// Attach a [`CapabilityAuthority`] so `connect` is grant-checked
    /// against `wasmos:host-network/connect` before dialling
    /// (ADR-0025 S3).
    #[must_use]
    pub fn with_authority(mut self, authority: Arc<CapabilityAuthority>) -> Self {
        self.authority = Some(authority);
        self
    }

    /// Attach an [`AuditSink`] so each `connect` outcome emits an
    /// ADR-0016 audit record (`network.connect.accepted` /
    /// `network.connect.denied` / `network.connect.failed`).
    #[must_use]
    pub fn with_audit(mut self, audit: Arc<dyn AuditSink>) -> Self {
        self.audit = Some(audit);
        self
    }
}

/// Cached per-op authority decision on a live connection. `Ok(())`
/// means a check has completed and permitted the verb; `Err(reason)`
/// means the check denied the verb and the same denial applies to
/// every subsequent attempt until the connection is torn down. See
/// the ADR-0025 §Consequences (S3 extension) revocation note on
/// [`HostNetworkConnection`] for why we don't re-check.
type OpDecision = Result<(), String>;

/// Resource-table entry backing the `wasmos:host/network.connection`
/// resource. Wraps a [`BoxConnection`] the provider returned; the
/// runtime never inspects the transport handle itself.
///
/// ADR-0025 §Consequences (S3 extension) additions:
///
/// - `peer` + `protocol` are remembered from the `connect` call so
///   the send/recv authority checks reuse the exact same
///   (identity, protocol) key the connect gate authorised the
///   session against.
/// - `principal` is snapshotted at connect time. The connect gate
///   authorises the whole session; deriving a fresh principal on
///   each send/recv from the ambient invocation scope would let a
///   different upstream reuse the connection under an escalated
///   identity, which is not the intent.
/// - `authority` / `audit` are snapshotted for the same reason —
///   the session's gate is stable for the connection's lifetime.
/// - `send_cache` / `recv_cache` memoise the per-op check so a
///   chatty exchange does not multiply authority round-trips. Both
///   permit and deny decisions are cached. See the module doc for
///   the revocation + audit-frequency policies that fall out.
pub struct HostNetworkConnection {
    inner: BoxConnection,
    peer: String,
    protocol: String,
    principal: Principal,
    authority: Option<Arc<CapabilityAuthority>>,
    audit: Option<Arc<dyn AuditSink>>,
    send_cache: Mutex<Option<OpDecision>>,
    recv_cache: Mutex<Option<OpDecision>>,
}

impl HostNetworkConnection {
    /// Legacy constructor kept for callers that build a connection
    /// outside the `connect()` gate (test doubles, provider-crate
    /// examples that only exercise the transport half of the
    /// stack). Populates the S3-extension bookkeeping with empty
    /// strings + [`Principal::service("wasmos-runtime")`] + no
    /// authority + no audit, which yields the permissive-shape
    /// send/recv path — no authority means no check.
    #[must_use]
    pub fn new(inner: BoxConnection) -> Self {
        Self::with_session(
            inner,
            String::new(),
            String::new(),
            Principal::service(
                wasmos_capability_authority::BOOTSTRAP_SERVICE_ID,
            ),
            None,
            None,
        )
    }

    /// Build a connection wired for the S3-extension send/recv gate.
    /// Called by [`network_wit::Host::connect`] after the connect
    /// gate has authorised the session; the four snapshot params
    /// are the ones the send/recv checks must reuse verbatim so the
    /// (identity, protocol) key stays consistent across the
    /// connection's lifetime.
    #[must_use]
    pub fn with_session(
        inner: BoxConnection,
        peer: String,
        protocol: String,
        principal: Principal,
        authority: Option<Arc<CapabilityAuthority>>,
        audit: Option<Arc<dyn AuditSink>>,
    ) -> Self {
        Self {
            inner,
            peer,
            protocol,
            principal,
            authority,
            audit,
            send_cache: Mutex::new(None),
            recv_cache: Mutex::new(None),
        }
    }
}

fn table_err(kind: &'static str, err: wasmtime::component::ResourceTableError) -> NetworkError {
    NetworkError::Transport(format!("network resource table {kind}: {err}"))
}

impl network_wit::Host for HostState {
    async fn connect(
        &mut self,
        peer: String,
        protocol: String,
    ) -> std::result::Result<Resource<HostNetworkConnection>, NetworkError> {
        // Snapshot the ctx clone-ably up-front so we can drop the
        // borrow on `self` before awaiting the async dial.
        let (registry, authority, audit) = match &self.host_network {
            Some(ctx) => (
                ctx.registry.clone(),
                ctx.authority.clone(),
                ctx.audit.clone(),
            ),
            None => return Err(NetworkError::Unresolved),
        };

        // Derive the calling principal from the ambient invocation
        // scope. ADR-0018 stamps `producer` = component id; when it
        // is bound we treat the call as coming from that component
        // (PrincipalKind::Component). An empty producer means the
        // scope was never bound (boot path / test harness that did
        // not wrap with `invoke_with_scope`) — fall back to the
        // wasmos-runtime service principal so a runtime-owned dial
        // at boot can still be granted explicitly. The bootstrap-
        // paradox seed does NOT cover network.connect, so this
        // principal still needs an explicit grant.
        let principal = principal_from_scope(&self.invocation_scope);

        // ADR-0025 S3 grant check.
        let grant_id: Option<String> = match authority.as_ref() {
            Some(auth) => match auth.check_network_connect(&principal, &peer, &protocol) {
                Decision::Permit { grant_id } => grant_id.map(|id| id.to_string()),
                Decision::Deny(reason) => {
                    log::info!(
                        target: "wasmos::host_network",
                        "connect({peer}, {protocol}) denied: {reason}"
                    );
                    emit_connect_denied(audit.as_ref(), &principal, &peer, &protocol, &reason);
                    return Err(NetworkError::Unauthorized);
                }
            },
            // No authority attached — permissive path. Downstream
            // audit emission still fires so operators can observe
            // dials that would have been checked once an authority
            // was wired.
            None => None,
        };

        // Dial through the registry.
        let providers = registry.provider_names().join(",");
        match registry.dial(&peer, &protocol).await {
            Ok(conn) => {
                emit_connect_accepted(
                    audit.as_ref(),
                    &principal,
                    &peer,
                    &protocol,
                    &providers,
                    grant_id.as_deref(),
                );
                // Snapshot peer/protocol/principal + the authority +
                // audit handles onto the connection so the per-op
                // send/recv gate (ADR-0025 §Consequences S3 extension)
                // reuses the same key that authorised the session.
                self.table
                    .push(HostNetworkConnection::with_session(
                        conn,
                        peer.clone(),
                        protocol.clone(),
                        principal.clone(),
                        authority.clone(),
                        audit.clone(),
                    ))
                    .map_err(|e| table_err("push", e))
            }
            Err(err) => {
                emit_connect_failed(audit.as_ref(), &principal, &peer, &protocol, &err);
                Err(err)
            }
        }
    }
}

/// Derive a [`Principal`] from the ambient invocation scope. The
/// ADR-0018 scope carries `producer` (component id); when present we
/// treat the call as coming from that component. Empty producer
/// (boot path / unwrapped test harness) falls back to the
/// wasmos-runtime service principal.
fn principal_from_scope(
    scope: &Option<crate::host_invocation::InvocationScope>,
) -> Principal {
    match scope {
        Some(s) if !s.producer.is_empty() => {
            Principal::new(PrincipalKind::Component, s.producer.clone())
        }
        _ => Principal::service(
            wasmos_capability_authority::BOOTSTRAP_SERVICE_ID,
        ),
    }
}

/// Short `kind:id` renderer for the audit `subject` field —
/// mirrors the shape `wasmos-capability-authority` uses in its own
/// grant/revoke records.
fn subject_of(p: &Principal) -> String {
    let kind = match p.kind {
        PrincipalKind::Boot => "boot",
        PrincipalKind::Component => "component",
        PrincipalKind::Session => "session",
        PrincipalKind::Service => "service",
        PrincipalKind::User => "user",
    };
    format!("{kind}:{id}", id = p.id)
}

fn emit_connect_accepted(
    audit: Option<&Arc<dyn AuditSink>>,
    principal: &Principal,
    peer: &str,
    protocol: &str,
    providers: &str,
    grant_id: Option<&str>,
) {
    if let Some(sink) = audit {
        let mut event = AuditEvent::new(
            "wasmos.host.network.connect",
            "network-connect",
            Outcome::Success,
        )
        .with_subject(subject_of(principal))
        .with_resource(format!("network:{peer}"))
        .with_field("peer", peer.to_string())
        .with_field("protocol", protocol.to_string())
        .with_field("provider-names", providers.to_string());
        if let Some(id) = grant_id {
            event = event.with_field("grant-id", id.to_string());
        }
        sink.record(event);
    }
}

fn emit_connect_denied(
    audit: Option<&Arc<dyn AuditSink>>,
    principal: &Principal,
    peer: &str,
    protocol: &str,
    reason: &str,
) {
    if let Some(sink) = audit {
        sink.record(
            AuditEvent::new(
                "wasmos.host.network.connect",
                "network-connect",
                Outcome::Denied,
            )
            .with_subject(subject_of(principal))
            .with_resource(format!("network:{peer}"))
            .with_field("peer", peer.to_string())
            .with_field("protocol", protocol.to_string())
            .with_field("reason", reason.to_string()),
        );
    }
}

fn emit_connect_failed(
    audit: Option<&Arc<dyn AuditSink>>,
    principal: &Principal,
    peer: &str,
    protocol: &str,
    err: &NetworkError,
) {
    if let Some(sink) = audit {
        sink.record(
            AuditEvent::new(
                "wasmos.host.network.connect",
                "network-connect",
                Outcome::Failure,
            )
            .with_subject(subject_of(principal))
            .with_resource(format!("network:{peer}"))
            .with_field("peer", peer.to_string())
            .with_field("protocol", protocol.to_string())
            .with_field("error-variant", error_variant(err))
            .with_field("error", format!("{err:?}")),
        );
    }
}

/// Stable kebab-case variant name for [`NetworkError`] — matches
/// the ADR-0025 WIT variant order. The `Debug` string of a
/// transport-carrying variant leaks the provider-internal message;
/// this label is the operator-facing bucket the audit consumer
/// filters on (per ADR-0025 §Audit: "failures emit with `{peer,
/// protocol, error-variant}` — never provider-internal diagnostics").
fn error_variant(err: &NetworkError) -> String {
    match err {
        NetworkError::Unresolved => "unresolved".into(),
        NetworkError::Unauthorized => "unauthorized".into(),
        NetworkError::Transport(_) => "transport".into(),
        NetworkError::Closed => "closed".into(),
    }
}

impl network_wit::HostConnection for HostState {
    // ADR-0025 §Consequences (S3 extension) — every send/recv passes
    // through the authority the first time it runs on a given
    // connection resource. The decision is cached on the resource so
    // subsequent verbs skip the round-trip; a permit stays permit and
    // a deny stays deny for the connection's lifetime. See the module
    // doc for the revocation + audit-frequency policy the cache
    // implies.
    async fn send(
        &mut self,
        self_: Resource<HostNetworkConnection>,
        data: Vec<u8>,
    ) -> std::result::Result<(), NetworkError> {
        let conn = self.table.get(&self_).map_err(|e| table_err("get", e))?;
        match check_and_cache_send(conn, data.len()) {
            Ok(()) => conn.inner.send(&data).await,
            Err(err) => Err(err),
        }
    }

    async fn recv(
        &mut self,
        self_: Resource<HostNetworkConnection>,
    ) -> std::result::Result<Vec<u8>, NetworkError> {
        let conn = self.table.get(&self_).map_err(|e| table_err("get", e))?;
        // Gate BEFORE reading — a denied recv must not have side
        // effects on the transport (no bytes drained). We cannot
        // stamp the audit's `bytes` field with the actual read
        // length in the denied path since no read happened; the
        // Denied record therefore reports `bytes=0`. On the
        // permitted path we stamp `bytes` with the returned chunk
        // length after the read, but only on the first-check
        // Success emission — see check_and_cache_recv.
        match check_and_cache_recv(conn) {
            Ok(FirstCheckOutcome::EmittedSuccess) => {
                // First-check success: caller-visible audit already
                // emitted with the placeholder bytes=0. The read
                // itself follows below; we stamp a second field via
                // a follow-up emission is intentionally avoided —
                // one audit per (connection, verb) is the whole
                // point of the caching contract. Operators that want
                // per-chunk telemetry attach a byte-stream metrics
                // sink on the transport, not the audit log.
                conn.inner.recv().await
            }
            Ok(FirstCheckOutcome::CacheHitPermit) => conn.inner.recv().await,
            Err(err) => Err(err),
        }
    }

    async fn close(&mut self, self_: Resource<HostNetworkConnection>) {
        if let Ok(conn) = self.table.get(&self_) {
            conn.inner.close().await;
        }
    }

    async fn drop(
        &mut self,
        rep: Resource<HostNetworkConnection>,
    ) -> wasmtime::Result<()> {
        self.table
            .delete(rep)
            .map(|_| ())
            .map_err(wasmtime::Error::from)
    }
}

/// Outcome of a first-touch cache lookup for send / recv. The
/// distinction between "just seeded" and "cache hit" is what drives
/// the ADR-0025 §Consequences (S3 extension) audit-frequency policy —
/// success audits emit once, on the seeding pass.
#[derive(Debug)]
enum FirstCheckOutcome {
    /// The cache was empty; we ran the authority check, it permitted,
    /// we seeded the cache with `Ok(())`, and we emitted the
    /// one-and-only `Success` audit for this (connection, verb) pair.
    EmittedSuccess,
    /// The cache already held `Ok(())`. No authority round-trip, no
    /// audit emission — the verb is permitted.
    CacheHitPermit,
}

/// Run the send-side authority gate for `conn`, seeding the per-
/// connection cache on the first call and emitting audits per the
/// ADR-0025 §Consequences (S3 extension) policy:
///
/// - **Success**: emitted once per (connection, verb) — on the
///   check that seeds the cache. Subsequent cache hits skip the
///   audit to keep chatty exchanges from swamping the log.
/// - **Denied**: emitted on every call (both the seeding call and
///   every subsequent cache-hit call) — a denied byte-stream verb
///   is an attacker signal and operators want the full trail.
fn check_and_cache_send(conn: &HostNetworkConnection, bytes: usize) -> Result<(), NetworkError> {
    let (decision, is_first_check) = {
        let mut cache = conn.send_cache.lock().expect("send_cache poisoned");
        match cache.as_ref() {
            Some(d) => (d.clone(), false),
            None => {
                let d = run_authority_check(
                    conn.authority.as_ref(),
                    NetworkOp::Send,
                    &conn.principal,
                    &conn.peer,
                    &conn.protocol,
                );
                *cache = Some(d.clone());
                (d, true)
            }
        }
    };
    match &decision {
        Ok(()) => {
            if is_first_check {
                emit_send_or_recv_accepted(
                    conn.audit.as_ref(),
                    NetworkOp::Send,
                    &conn.principal,
                    &conn.peer,
                    &conn.protocol,
                    bytes,
                );
            }
            Ok(())
        }
        Err(reason) => {
            // Denied audits emit every call.
            emit_send_or_recv_denied(
                conn.audit.as_ref(),
                NetworkOp::Send,
                &conn.principal,
                &conn.peer,
                &conn.protocol,
                reason,
                bytes,
            );
            Err(NetworkError::Unauthorized)
        }
    }
}

/// Sibling of [`check_and_cache_send`] for the recv verb. Returns a
/// [`FirstCheckOutcome`] so the caller can distinguish the seeding
/// pass from the cache-hit pass — the recv site does not stamp
/// `bytes` on the Success audit (see the callsite comment for why),
/// but keeping the shape symmetrical with send is what makes the
/// audit-frequency invariant testable.
fn check_and_cache_recv(conn: &HostNetworkConnection) -> Result<FirstCheckOutcome, NetworkError> {
    let (decision, is_first_check) = {
        let mut cache = conn.recv_cache.lock().expect("recv_cache poisoned");
        match cache.as_ref() {
            Some(d) => (d.clone(), false),
            None => {
                let d = run_authority_check(
                    conn.authority.as_ref(),
                    NetworkOp::Recv,
                    &conn.principal,
                    &conn.peer,
                    &conn.protocol,
                );
                *cache = Some(d.clone());
                (d, true)
            }
        }
    };
    match &decision {
        Ok(()) => {
            if is_first_check {
                // `bytes = 0` on the Success audit — the read has
                // not happened yet at emit time, and we deliberately
                // do NOT emit a second audit after the read (see the
                // audit-frequency policy on the caller). Operators
                // wanting per-chunk telemetry attach a metrics sink
                // to the transport, not the audit sink.
                emit_send_or_recv_accepted(
                    conn.audit.as_ref(),
                    NetworkOp::Recv,
                    &conn.principal,
                    &conn.peer,
                    &conn.protocol,
                    0,
                );
                Ok(FirstCheckOutcome::EmittedSuccess)
            } else {
                Ok(FirstCheckOutcome::CacheHitPermit)
            }
        }
        Err(reason) => {
            emit_send_or_recv_denied(
                conn.audit.as_ref(),
                NetworkOp::Recv,
                &conn.principal,
                &conn.peer,
                &conn.protocol,
                reason,
                0,
            );
            Err(NetworkError::Unauthorized)
        }
    }
}

/// Which verb is being gated — drives the capability id, the audit
/// `kind` string, and the operator-facing labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetworkOp {
    Send,
    Recv,
}

impl NetworkOp {
    fn audit_kind(self) -> &'static str {
        match self {
            NetworkOp::Send => "wasmos.host.network.send",
            NetworkOp::Recv => "wasmos.host.network.recv",
        }
    }

    fn audit_action(self) -> &'static str {
        match self {
            NetworkOp::Send => "network-send",
            NetworkOp::Recv => "network-recv",
        }
    }
}

/// Call the authority for the given per-op verb, translating a
/// [`Decision::Permit`] into `Ok(())` and a [`Decision::Deny`] into
/// `Err(reason)`. `None` authority is the permissive shape (matches
/// connect's semantics when no authority is attached to the ctx).
fn run_authority_check(
    authority: Option<&Arc<CapabilityAuthority>>,
    op: NetworkOp,
    principal: &Principal,
    peer: &str,
    protocol: &str,
) -> OpDecision {
    let Some(auth) = authority else {
        return Ok(());
    };
    let decision = match op {
        NetworkOp::Send => auth.check_network_send(principal, peer, protocol),
        NetworkOp::Recv => auth.check_network_recv(principal, peer, protocol),
    };
    match decision {
        Decision::Permit { .. } => Ok(()),
        Decision::Deny(reason) => {
            log::info!(
                target: "wasmos::host_network",
                "{op:?}({peer}, {protocol}) denied: {reason}"
            );
            Err(reason)
        }
    }
}

fn emit_send_or_recv_accepted(
    audit: Option<&Arc<dyn AuditSink>>,
    op: NetworkOp,
    principal: &Principal,
    peer: &str,
    protocol: &str,
    bytes: usize,
) {
    if let Some(sink) = audit {
        let event = AuditEvent::new(op.audit_kind(), op.audit_action(), Outcome::Success)
            .with_subject(subject_of(principal))
            .with_resource(format!("network:{peer}"))
            .with_field("peer", peer.to_string())
            .with_field("protocol", protocol.to_string())
            .with_field("bytes", bytes.to_string());
        sink.record(event);
    }
}

fn emit_send_or_recv_denied(
    audit: Option<&Arc<dyn AuditSink>>,
    op: NetworkOp,
    principal: &Principal,
    peer: &str,
    protocol: &str,
    reason: &str,
    bytes: usize,
) {
    if let Some(sink) = audit {
        let event = AuditEvent::new(op.audit_kind(), op.audit_action(), Outcome::Denied)
            .with_subject(subject_of(principal))
            .with_resource(format!("network:{peer}"))
            .with_field("peer", peer.to_string())
            .with_field("protocol", protocol.to_string())
            .with_field("bytes", bytes.to_string())
            .with_field("reason", reason.to_string());
        sink.record(event);
    }
}

/// Register `wasmos:host/network` on `linker`. Called from
/// [`crate::caps::host_network`]. Safe to call on any embedder;
/// guests that call `connect` before the embedder attaches an
/// [`HostNetworkCtx`] via [`HostState::with_host_network`] see
/// [`NetworkError::Unresolved`].
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    network_wit::add_to_linker::<T, HostData>(linker, getter)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test provider that claims every identity with a canned
    /// diagnostic — exercises the "claimed-but-failed" branch.
    struct AlwaysFail;
    impl TransportProvider for AlwaysFail {
        fn name(&self) -> &str {
            "always-fail"
        }
        fn dial<'a>(
            &'a self,
            _peer: &'a str,
            _protocol: &'a str,
        ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>
        {
            Box::pin(async { Some(Err(NetworkError::Transport("canned".into()))) })
        }
    }

    fn expect_err(result: Result<BoxConnection, NetworkError>) -> NetworkError {
        match result {
            Ok(_) => panic!("expected Err, got Ok"),
            Err(e) => e,
        }
    }

    #[tokio::test]
    async fn empty_registry_returns_unresolved() {
        let registry = TransportRegistry::new();
        let err = expect_err(registry.dial("wasmos:actor/x", "test/1").await);
        assert!(matches!(err, NetworkError::Unresolved));
    }

    #[tokio::test]
    async fn null_only_registry_returns_unresolved() {
        let registry = TransportRegistry::new();
        registry.register(Arc::new(NullTransport));
        let err = expect_err(registry.dial("wasmos:actor/x", "test/1").await);
        assert!(matches!(err, NetworkError::Unresolved));
    }

    #[tokio::test]
    async fn claimed_failure_short_circuits() {
        let registry = TransportRegistry::new();
        registry.register(Arc::new(AlwaysFail));
        registry.register(Arc::new(NullTransport));
        let err = expect_err(registry.dial("wasmos:actor/x", "test/1").await);
        match err {
            NetworkError::Transport(msg) => assert_eq!(msg, "canned"),
            other => panic!("expected Transport(canned), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn null_falls_through_to_next_provider() {
        let registry = TransportRegistry::new();
        registry.register(Arc::new(NullTransport));
        registry.register(Arc::new(AlwaysFail));
        let err = expect_err(registry.dial("wasmos:actor/x", "test/1").await);
        assert!(matches!(err, NetworkError::Transport(_)));
    }

    #[test]
    fn provider_names_reports_registration_order() {
        let registry = TransportRegistry::new();
        registry.register(Arc::new(NullTransport));
        registry.register(Arc::new(AlwaysFail));
        assert_eq!(registry.provider_names(), vec!["null", "always-fail"]);
    }

    // ---- ADR-0025 §Consequences (S3 extension) — send/recv gate ----

    use std::sync::Mutex as StdMutex;
    use wasmos_audit::{AuditEvent, AuditId, AuditSink};
    use wasmos_capability_authority::{
        CapabilityAuthority, CapabilityId, Constraint, GenesisPolicy, Grant, GrantStore,
        Principal, SqliteGrantStore, CAP_NETWORK_RECV, CAP_NETWORK_SEND,
        NETWORK_CONNECT_IDENTITY_KEY, NETWORK_CONNECT_PROTOCOL_KEY,
    };

    /// Test-only sink that records everything into an
    /// `Arc<StdMutex<Vec<_>>>` so tests can assert on kind + outcome
    /// counts without pulling in the real secure-log backend.
    #[derive(Clone, Debug, Default)]
    struct RecordingSink {
        events: Arc<StdMutex<Vec<AuditEvent>>>,
    }
    impl RecordingSink {
        fn events(&self) -> Vec<AuditEvent> {
            self.events.lock().unwrap().clone()
        }
        fn count(&self, kind: &str, outcome: wasmos_audit::Outcome) -> usize {
            self.events()
                .into_iter()
                .filter(|e| e.kind == kind && e.outcome == outcome)
                .count()
        }
    }
    impl AuditSink for RecordingSink {
        fn record(&self, event: AuditEvent) -> AuditId {
            self.events.lock().unwrap().push(event);
            vec![0u8; 32]
        }
    }

    /// Test transport that never errors: `send` records bytes into a
    /// shared buffer, `recv` yields a fixed reply once then `Closed`.
    struct EchoConn {
        sent: Arc<StdMutex<Vec<Vec<u8>>>>,
        replies: Arc<StdMutex<Vec<Vec<u8>>>>,
    }
    impl Connection for EchoConn {
        fn send<'a>(
            &'a self,
            data: &'a [u8],
        ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>>
        {
            Box::pin(async move {
                self.sent.lock().unwrap().push(data.to_vec());
                Ok(())
            })
        }
        fn recv<'a>(
            &'a self,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>>
        {
            Box::pin(async move {
                match self.replies.lock().unwrap().pop() {
                    Some(r) => Ok(r),
                    None => Err(NetworkError::Closed),
                }
            })
        }
        fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            Box::pin(async {})
        }
    }

    /// Build an authority + store pair with the given send/recv
    /// grants pre-seeded. Returns the authority for authority calls
    /// and the store so tests can seed additional grants dynamically.
    fn authority_with_grants(
        principal: &Principal,
        peer: &str,
        protocol: &str,
        with_send: bool,
        with_recv: bool,
    ) -> (Arc<CapabilityAuthority>, Arc<dyn GrantStore>) {
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        if with_send {
            let g = Grant {
                grant_id: uuid::Uuid::now_v7(),
                principal: principal.clone(),
                capability: CapabilityId::new(CAP_NETWORK_SEND).unwrap(),
                constraints: vec![
                    Constraint::new(NETWORK_CONNECT_IDENTITY_KEY, serde_json::json!(peer)),
                    Constraint::new(NETWORK_CONNECT_PROTOCOL_KEY, serde_json::json!(protocol)),
                ],
                expires_at: None,
                granted_by: Principal::service("wasmos-runtime"),
                granted_at: 1,
                revoked_at: None,
                provenance: None,
            };
            store.put(&g).unwrap();
        }
        if with_recv {
            let g = Grant {
                grant_id: uuid::Uuid::now_v7(),
                principal: principal.clone(),
                capability: CapabilityId::new(CAP_NETWORK_RECV).unwrap(),
                constraints: vec![
                    Constraint::new(NETWORK_CONNECT_IDENTITY_KEY, serde_json::json!(peer)),
                    Constraint::new(NETWORK_CONNECT_PROTOCOL_KEY, serde_json::json!(protocol)),
                ],
                expires_at: None,
                granted_by: Principal::service("wasmos-runtime"),
                granted_at: 1,
                revoked_at: None,
                provenance: None,
            };
            store.put(&g).unwrap();
        }
        let auth =
            Arc::new(CapabilityAuthority::open(store.clone(), GenesisPolicy::None).unwrap());
        (auth, store)
    }

    /// Build a connection resource for direct-driver tests. Bypasses
    /// the wasmtime resource table so we can drive
    /// `check_and_cache_{send,recv}` in isolation from the linker.
    fn conn_for_tests(
        peer: &str,
        protocol: &str,
        principal: Principal,
        authority: Option<Arc<CapabilityAuthority>>,
        audit: Option<Arc<dyn AuditSink>>,
    ) -> HostNetworkConnection {
        let inner: BoxConnection = Box::new(EchoConn {
            sent: Arc::new(StdMutex::new(Vec::new())),
            replies: Arc::new(StdMutex::new(vec![b"world".to_vec(), b"hello".to_vec()])),
        });
        HostNetworkConnection::with_session(
            inner,
            peer.to_string(),
            protocol.to_string(),
            principal,
            authority,
            audit,
        )
    }

    #[test]
    fn send_permit_emits_success_once_across_many_calls() {
        let principal = Principal::component("comp-1");
        let (auth, _store) =
            authority_with_grants(&principal, "iroh://peer", "echo/1", true, true);
        let audit = Arc::new(RecordingSink::default());
        let conn = conn_for_tests(
            "iroh://peer",
            "echo/1",
            principal.clone(),
            Some(auth.clone()),
            Some(audit.clone() as Arc<dyn AuditSink>),
        );
        // Ten sends → one Success audit (cache-seeding call).
        for i in 0..10 {
            let bytes = 4 + i;
            assert!(
                check_and_cache_send(&conn, bytes).is_ok(),
                "send #{i} should be permitted"
            );
        }
        assert_eq!(
            audit.count("wasmos.host.network.send", Outcome::Success),
            1,
            "success must emit exactly once per (connection, verb)"
        );
        assert_eq!(
            audit.count("wasmos.host.network.send", Outcome::Denied),
            0,
        );
    }

    #[test]
    fn recv_permit_emits_success_once_across_many_calls() {
        let principal = Principal::component("comp-1");
        let (auth, _store) =
            authority_with_grants(&principal, "iroh://peer", "echo/1", true, true);
        let audit = Arc::new(RecordingSink::default());
        let conn = conn_for_tests(
            "iroh://peer",
            "echo/1",
            principal.clone(),
            Some(auth.clone()),
            Some(audit.clone() as Arc<dyn AuditSink>),
        );
        for _ in 0..10 {
            let _ = check_and_cache_recv(&conn);
        }
        assert_eq!(
            audit.count("wasmos.host.network.recv", Outcome::Success),
            1,
        );
    }

    #[test]
    fn send_deny_returns_unauthorized_and_emits_denied_every_call() {
        let principal = Principal::component("comp-1");
        // recv grant present, send grant absent — send must deny.
        let (auth, _store) =
            authority_with_grants(&principal, "iroh://peer", "echo/1", false, true);
        let audit = Arc::new(RecordingSink::default());
        let conn = conn_for_tests(
            "iroh://peer",
            "echo/1",
            principal.clone(),
            Some(auth.clone()),
            Some(audit.clone() as Arc<dyn AuditSink>),
        );
        for _ in 0..3 {
            match check_and_cache_send(&conn, 8) {
                Err(NetworkError::Unauthorized) => {}
                other => panic!("expected Unauthorized, got {other:?}"),
            }
        }
        assert_eq!(
            audit.count("wasmos.host.network.send", Outcome::Denied),
            3,
            "denied audits emit every call — attacker-probe signal"
        );
        assert_eq!(
            audit.count("wasmos.host.network.send", Outcome::Success),
            0,
        );
    }

    #[test]
    fn recv_deny_returns_unauthorized_and_emits_denied_every_call() {
        let principal = Principal::component("comp-1");
        let (auth, _store) =
            authority_with_grants(&principal, "iroh://peer", "echo/1", true, false);
        let audit = Arc::new(RecordingSink::default());
        let conn = conn_for_tests(
            "iroh://peer",
            "echo/1",
            principal.clone(),
            Some(auth.clone()),
            Some(audit.clone() as Arc<dyn AuditSink>),
        );
        for _ in 0..3 {
            match check_and_cache_recv(&conn) {
                Err(NetworkError::Unauthorized) => {}
                other => panic!("expected Unauthorized, got {other:?}"),
            }
        }
        assert_eq!(
            audit.count("wasmos.host.network.recv", Outcome::Denied),
            3,
        );
    }

    #[test]
    fn permissive_shape_skips_authority_check_and_still_emits_success_once() {
        // No authority attached — permissive path (matches connect's
        // shape when the ctx has no authority set).
        let principal = Principal::component("comp-1");
        let audit = Arc::new(RecordingSink::default());
        let conn = conn_for_tests(
            "iroh://peer",
            "echo/1",
            principal,
            None,
            Some(audit.clone() as Arc<dyn AuditSink>),
        );
        for _ in 0..5 {
            assert!(check_and_cache_send(&conn, 1).is_ok());
        }
        // Even the permissive path emits the seeding Success audit —
        // operators still want to see the first byte-stream verb on
        // a session.
        assert_eq!(
            audit.count("wasmos.host.network.send", Outcome::Success),
            1,
        );
    }

}
