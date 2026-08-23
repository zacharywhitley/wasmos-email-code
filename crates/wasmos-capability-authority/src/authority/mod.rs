//! [`CapabilityAuthority`] — the crate's public handle.
//!
//! Owns:
//!
//! - An `Arc<dyn GrantStore>` for durable grant persistence.
//! - An `Arc<dyn Clock>` — the reference clock `check(...)` uses for
//!   expiry filtering. Defaults to [`SystemClock`] via
//!   [`CapabilityAuthority::open`]; tests inject a controllable clock
//!   via [`CapabilityAuthority::open_with_clock`].
//! - A `Mutex<GrantIndex>` — an in-memory mirror of live grants
//!   populated on `open()` (via genesis replay + a `list()` sweep of
//!   any pre-existing store rows) and kept in step by `grant` /
//!   `revoke` calls. The index carries a primary `by_id` map plus a
//!   secondary `by_pk` map keyed by `(principal, capability)` so
//!   `check(...)` is O(1) in the principal+capability lookup and
//!   O(matches) in constraint / expiry / revocation filtering.
//! - A precomputed `Vec<ProcedureDefinition>` — the four §17 CALLs
//!   under the `wasmos.capabilities` schema.
//!
//! # `check(...)` semantics — Slice S3
//!
//! Slice S3 promotes `check(...)` from the S1 always-`Permit` stub to
//! real grant matching. For a request `(principal, capability,
//! constraints)`:
//!
//! 1. The secondary index `by_pk[(principal, capability)]` supplies
//!    every grant id that could satisfy the request.
//! 2. Grants whose `revoked_at` is set are skipped.
//! 3. Grants whose `expires_at` is `<= clock.now_unix()` are skipped.
//! 4. Grants whose stored `constraints` do NOT satisfy every request
//!    constraint (exact `key + value` equality — see
//!    [`constraints_satisfy`]) are skipped.
//!
//! First surviving grant returns [`Decision::Permit`]; an empty
//! survivor set returns [`Decision::Deny`] with a reason string. Reason
//! strings are for operator debugging (INFO-logged at the CALL
//! surface), not for grammar parsing — the S7 central check is
//! contractually bool-only.
//!
//! Typed constraint matching + partial matching (subset / wildcard /
//! typed comparators) are Slice-12+ per ADR-0011 §Non-goals; S3 ships
//! exact `serde_json::Value` equality as the v1 shape.

mod decision;
mod definitions;
mod handle;
mod helpers;
mod index;

#[cfg(test)]
mod tests;

pub use decision::{Clock, Decision, GenesisPolicy, SystemClock};
pub use handle::CapabilityAuthority;
pub use helpers::{constraints_satisfy, identity_pattern_matches, network_grant_matches};
pub use index::{AuthorityError, SweepReport};
pub(crate) use definitions::build_definitions;
pub(crate) use index::GrantIndex;

/// Schema every procedure this provider publishes lives under.
///
/// Fixed by ADR-0011 §The four procedures. Exposed as a constant so
/// tests can reference the canonical string without a typo risk.
pub const SCHEMA: &str = "wasmos.capabilities";

/// Central capability the mutating + list procedures gate on. Per
/// ADR-0012 grammar `<ns>:<subsystem>/<action>`; per ADR-0012
/// §Migration, the pre-grammar `wasmos.capability-authority` string
/// rewrites to this form.
pub const CAP_ADMIN: &str = "wasmos:capability-authority/admin";
/// Central capability the `check` procedure gates on (read-only
/// sibling — see ADR-0011 §The four procedures).
pub const CAP_READ: &str = "wasmos:capability-authority/read";

/// ADR-0012 namespace prefix for every `wasmos:capability-authority/*`
/// capability the bootstrap-paradox seed (see
/// [`CapabilityAuthority::check`]) blanket-permits for the
/// well-known genesis principals. Kept as a separate constant so a
/// future `wasmos:capability-authority/subscribe` or similar sub-cap
/// picks up the seed without editing the check path.
pub const CAP_AUTHORITY_PREFIX: &str = "wasmos:capability-authority/";

/// ADR-0025 §Consequences (Capability authority) — capability id
/// grants gate on when a component calls
/// `wasmos:host/network.connect(peer, protocol)`. Matches the
/// ADR-0012 `<namespace>:<subsystem>/<action>` grammar; the
/// constraint set on each grant carries the
/// [`NETWORK_CONNECT_IDENTITY_KEY`] pattern +
/// [`NETWORK_CONNECT_PROTOCOL_KEY`] that scope the grant. Consumers
/// call [`CapabilityAuthority::check_network_connect`] rather than
/// the generic [`CapabilityAuthority::check`] — the specialised path
/// handles the pattern glob and protocol wildcard the generic
/// exact-equality matcher deliberately does not.
pub const CAP_NETWORK_CONNECT: &str = "wasmos:host-network/connect";

/// ADR-0025 §Consequences (S3 extension) — capability id gating per-
/// op `wasmos:host/network.connection.send` calls. Same constraint
/// shape as [`CAP_NETWORK_CONNECT`] (identity-pattern + protocol) so
/// grant authors write a familiar scope; the distinct capability id
/// lets operators grant "may open" without "may write". Consumers
/// call [`CapabilityAuthority::check_network_send`] rather than
/// [`CapabilityAuthority::check`] for the same pattern-matching
/// reasons documented on `check_network_connect`.
pub const CAP_NETWORK_SEND: &str = "wasmos:host-network/send";

/// ADR-0025 §Consequences (S3 extension) — capability id gating per-
/// op `wasmos:host/network.connection.recv` calls. See
/// [`CAP_NETWORK_SEND`] for the shape rationale; separating send
/// from recv lets operators grant read-only or write-only halves of
/// a byte stream, matching the way the WIT surface splits the two.
pub const CAP_NETWORK_RECV: &str = "wasmos:host-network/recv";

/// Constraint key on a `network.connect` grant naming the ADR-0012
/// cap-string pattern the requested `peer` must match. Supports
/// segment-wise glob (`*` matches one `/`-delimited segment) and a
/// bare `*` wildcard that matches any identity — per ADR-0025
/// §Consequences (Capability authority) `wasmos:actor/*/cart`
/// example.
///
/// Reused verbatim by [`CAP_NETWORK_SEND`] / [`CAP_NETWORK_RECV`]
/// grants (ADR-0025 §Consequences S3 extension). A well-formed
/// grant on any of the three capabilities carries this key.
pub const NETWORK_CONNECT_IDENTITY_KEY: &str = "identity-pattern";

/// Constraint key on a `network.connect` grant naming the
/// protocol label the request must match. Literal string OR the
/// bare wildcard `"*"` (matches any protocol) per ADR-0025 §Decision.
///
/// Reused verbatim by [`CAP_NETWORK_SEND`] / [`CAP_NETWORK_RECV`]
/// grants (ADR-0025 §Consequences S3 extension).
pub const NETWORK_CONNECT_PROTOCOL_KEY: &str = "protocol";

/// Well-known service name for the wasmos-runtime process. The
/// bootstrap-paradox seed treats
/// [`PrincipalKind::Service`]`("wasmos-runtime")` as an admin over
/// the authority's own capabilities so genesis replay + enforce=true
/// can bootstrap (see [`CapabilityAuthority::check`]).
pub const BOOTSTRAP_SERVICE_ID: &str = "wasmos-runtime";

