//! G3 — capability-authority-backed daemon auth.
//!
//! The G1/G2 daemon accepted every request. G3 replaces that with a
//! bearer-token gate in front of every `POST /procedures/<name>`:
//!
//! 1. Parse the `Authorization: Bearer <uuid>` header.
//! 2. Resolve the token to a grant via
//!    [`wasmos_capability_authority::AuthorityProjections`] —
//!    read-only scan of the `wasmos.grants.grants` projection whose
//!    rows the projection module materialises from the authority's
//!    in-memory `GrantIndex`. Same source of truth
//!    [`wasmos_capability_authority::CapabilityAuthority::check`]
//!    reads from, so this lookup and the authorization decision the
//!    caller-side handler runs never disagree on liveness.
//! 3. Reject revoked / expired grants as 401.
//! 4. Look up the target procedure's declared `required_capability`
//!    on the SqlService catalog ([`wasmos_sql_types::procedures::
//!    ProcedureDefinition`]) — the daemon does NOT reimplement
//!    procedure → capability mapping locally; it reads whatever the
//!    provider declares.
//! 5. Verify the resolved grant's `capability` exactly matches the
//!    procedure's `required_capability`. Mismatch is 403.
//!
//! # Why grant-id-as-token and not a signed JWT
//!
//! Capability-authority has no first-class "token" concept — grants
//! are the ground truth. Introducing a separate signed handle here
//! would create a second identity plane that could drift from the
//! authority's revoke/sweep state. The grant-id IS the handle:
//! possession of a grant-id proves the grant exists (nobody else can
//! guess a UUIDv7 with entropy > 2^64), and every liveness question
//! (revoked? expired?) is answered by the authority's own state on
//! every request.
//!
//! # Why strict grant-scope
//!
//! An alternative would be: resolve the token to a principal, then
//! call `authority.check(principal, required_cap, &[])`. That would
//! let a caller who holds two grants (cap A, cap B) present grant-A's
//! token and still invoke procedures gated on B. The task brief for
//! G3 is explicit that "the token must map to a grant that covers the
//! capability the target procedure requires" — strict grant-scope. A
//! caller who needs both caps holds one token per cap, and the CLI
//! `issue-token` subcommand mints them one at a time.
//!
//! The strict shape also matches how downstream audit correlates a
//! call to a grant: the grant-id is the `capability-id` ADR-0018
//! stamps on every downstream audit record. If the token stopped
//! naming a specific grant, the audit trail would lose that thread.

use std::sync::Arc;

use axum::http::HeaderMap;
use uuid::Uuid;
use wasmos_capability::CapabilityId;
use wasmos_capability_authority::{
    AuthorityProjections, CapabilityAuthority, Principal, PrincipalKind, RELATION_GRANTS,
    SCHEMA_GRANTS,
};
use wasmos_sql_types::projections::{ProjectionProvider, ScanRequest};
use wasmos_sql_types::Value;

/// A validated bearer token, resolved back to the grant it names + a
/// typed [`Principal`] the handler threads into
/// [`wasmos_sql_types::procedures::InvocationContext::principal`].
///
/// `principal_wire` is the `kind:id` string form the sibling
/// [`wasmos_capability_authority::procedures::dispatch`] and the
/// SqlService's own `parse_principal_wire` accept — kept alongside
/// the typed `principal` so the handler can pass one string down to
/// the CALL surface without re-formatting.
#[derive(Debug, Clone)]
pub struct ResolvedToken {
    /// The grant-id the bearer names. UUIDv7 by construction.
    pub grant_id: Uuid,
    /// The principal the grant is issued to.
    pub principal: Principal,
    /// `kind:id` wire form of `principal` (kebab-case kind). The
    /// [`wasmos_sql_types::procedures::InvocationContext`] takes a
    /// stringly-typed principal today, so the handler forwards this
    /// exact form.
    pub principal_wire: String,
    /// The capability the grant confers. Must exactly match the
    /// procedure's declared `required_capability` for the request to
    /// dispatch — see [`check_scope`].
    pub capability: CapabilityId,
}

/// Auth failure taxonomy. The handler maps these to HTTP status +
/// error code envelopes at the [`crate::procedures`] boundary.
///
/// - `MissingAuthorization` / `MalformedAuthorization` / `UnknownToken`
///   / `RevokedToken` / `ExpiredToken` → 401. Every 401 is
///   "authentication failed": the caller either sent nothing, sent
///   garbage, or sent a token the authority no longer honors.
/// - `ScopeMismatch` → 403. The token is authentic and live, but the
///   grant it names doesn't cover the capability this procedure
///   requires — the caller is authenticated but not authorised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    /// No `Authorization` header at all.
    MissingAuthorization,
    /// Header present but not a valid `Bearer <uuid>` string.
    MalformedAuthorization,
    /// UUID parsed but no grant with that id exists in the authority.
    UnknownToken,
    /// Grant exists but its `revoked_at` is stamped.
    RevokedToken,
    /// Grant exists and is not revoked but its `expires_at` is <=
    /// now.
    ExpiredToken,
    /// Grant is live but names a different capability than the
    /// target procedure requires.
    ScopeMismatch {
        /// The capability the procedure declared in its
        /// [`wasmos_sql_types::procedures::ProcedureDefinition::required_capability`].
        required: String,
        /// The capability the resolved grant actually covers.
        granted: String,
    },
}

impl AuthError {
    /// Short stable error code the handler puts in the JSON envelope.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            AuthError::MissingAuthorization | AuthError::MalformedAuthorization => {
                "unauthenticated"
            }
            AuthError::UnknownToken | AuthError::RevokedToken | AuthError::ExpiredToken => {
                "invalid-token"
            }
            AuthError::ScopeMismatch { .. } => "forbidden",
        }
    }

    /// Operator-facing message. Deliberately terse — the code is the
    /// machine-parseable half; the message is the "why" a curl/log
    /// grep needs to distinguish a revoke from a scope mismatch
    /// without pattern-matching the code.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            AuthError::MissingAuthorization => {
                "missing Authorization header (Bearer <grant-id> required)".into()
            }
            AuthError::MalformedAuthorization => {
                "malformed Authorization header (expected `Bearer <uuid>`)".into()
            }
            AuthError::UnknownToken => "token does not name a known grant".into(),
            AuthError::RevokedToken => "token names a revoked grant".into(),
            AuthError::ExpiredToken => "token names an expired grant".into(),
            AuthError::ScopeMismatch { required, granted } => {
                format!("token grants {granted}; procedure requires {required}")
            }
        }
    }

    /// Whether this variant maps to HTTP 403 (true) or 401 (false).
    /// Kept as a helper on the enum so the handler stays a thin
    /// mapping table without another `match`.
    #[must_use]
    pub fn is_forbidden(&self) -> bool {
        matches!(self, AuthError::ScopeMismatch { .. })
    }
}

/// Parse the bearer grant-id out of an `Authorization` header.
///
/// The daemon accepts exactly one shape — `Authorization: Bearer
/// <uuid>` — case-sensitive on the scheme, single space, trimmed
/// UUID. That is the shape every curl invocation the operator will
/// run produces, and the shape the CLI subcommand emits.
///
/// # Errors
///
/// - [`AuthError::MissingAuthorization`] — no `Authorization` header.
/// - [`AuthError::MalformedAuthorization`] — non-ASCII header value,
///   missing `Bearer ` prefix, or a token that does not parse as a
///   UUID.
pub fn parse_bearer(headers: &HeaderMap) -> Result<Uuid, AuthError> {
    let v = headers
        .get(axum::http::header::AUTHORIZATION)
        .ok_or(AuthError::MissingAuthorization)?;
    let s = v.to_str().map_err(|_| AuthError::MalformedAuthorization)?;
    let token = s
        .strip_prefix("Bearer ")
        .ok_or(AuthError::MalformedAuthorization)?
        .trim();
    if token.is_empty() {
        return Err(AuthError::MalformedAuthorization);
    }
    Uuid::parse_str(token).map_err(|_| AuthError::MalformedAuthorization)
}

/// Look up the grant a bearer token names + check liveness.
///
/// Reads through [`AuthorityProjections`] rather than the store
/// directly: the store handle on
/// [`CapabilityAuthority`](wasmos_capability_authority::CapabilityAuthority)
/// is `pub(crate)`, but the projection surface is a public
/// [`ProjectionProvider`] every consumer of the crate is expected to
/// hold. The row order of the `wasmos.grants.grants` relation is
/// fixed by
/// [`wasmos_capability_authority::projections::AuthorityProjections::schemas`]:
///
/// ```text
///   [0] grant_id       : String (uuid)
///   [1] principal_kind : String (kebab-case)
///   [2] principal_id   : String
///   [3] capability_id  : String
///   [4] constraints    : String (JSON)
///   [5] expires_at     : Nullable S64 (unix ns)
///   [6] granted_by_kind: String
///   [7] granted_by_id  : String
///   [8] granted_at     : S64
///   [9] revoked_at     : Nullable S64
///   [10] provenance    : Nullable String
/// ```
///
/// The scan does not push down a `grant_id` filter — the projection
/// docs are explicit that filters are handled by the SQL layer, not
/// the provider. For a daemon holding an administrative-sized grant
/// set (dozens, not millions) the per-request O(n) walk is
/// acceptable and lands the auth path with zero new APIs on
/// capability-authority.
///
/// # Errors
///
/// - [`AuthError::UnknownToken`] — no row matched the grant-id.
/// - [`AuthError::RevokedToken`] — row's `revoked_at` populated.
/// - [`AuthError::ExpiredToken`] — row's `expires_at` populated and
///   `<= now_ns`.
///
/// `now_ns` is passed in (not read from a system clock here) so
/// tests can inject a deterministic time source, matching the same
/// discipline capability-authority itself uses via its `Clock`
/// trait.
pub fn lookup_grant(
    authority: Arc<CapabilityAuthority>,
    grant_id: Uuid,
    now_ns: u64,
) -> Result<ResolvedToken, AuthError> {
    let projections = AuthorityProjections::new(authority);
    // The scan is unauthenticated at the projection layer — the
    // provider does not gate; row-level auth would happen at the
    // SQL layer, which the daemon is bypassing here. `principal`
    // and `capabilities` are passed for shape stability only.
    let scan = ScanRequest {
        schema_name: SCHEMA_GRANTS.into(),
        relation_name: RELATION_GRANTS.into(),
        filter: None,
        limit: None,
        principal: "service:wasmos-daemon".into(),
        capabilities: Vec::new(),
    };
    let stream = projections
        .scan(&scan)
        .map_err(|_| AuthError::UnknownToken)?;
    let want = grant_id.to_string();
    for row in stream.rows {
        if !row_id_matches(&row.columns, &want) {
            continue;
        }
        // Revoked? `revoked_at` is column 9; populated (S64) →
        // revoked, Null → live.
        if let Some(Value::S64(_)) = row.columns.get(9) {
            return Err(AuthError::RevokedToken);
        }
        // Expired? `expires_at` is column 5; populated (S64) means
        // a TTL was set, Null means "never". `<= now_ns` matches
        // the same rule `CapabilityAuthority::check` applies, so a
        // grant the authority considers expired never dispatches
        // through this path.
        if let Some(Value::S64(exp)) = row.columns.get(5) {
            let exp_u = i64_to_u64_saturating(*exp);
            if exp_u <= now_ns {
                return Err(AuthError::ExpiredToken);
            }
        }
        let kind_s = column_string(&row.columns, 1)?;
        let id_s = column_string(&row.columns, 2)?;
        let cap_s = column_string(&row.columns, 3)?;
        let kind = parse_kind(kind_s).ok_or(AuthError::UnknownToken)?;
        let principal = Principal::new(kind, id_s.clone());
        let capability = CapabilityId::new(cap_s.clone()).map_err(|_| AuthError::UnknownToken)?;
        return Ok(ResolvedToken {
            grant_id,
            principal_wire: format!("{}:{}", kind_s, id_s),
            principal,
            capability,
        });
    }
    Err(AuthError::UnknownToken)
}

/// One-shot auth entry point the [`crate::procedures::call_procedure`]
/// handler calls per request. Composes [`parse_bearer`], [`lookup_grant`],
/// and [`check_scope`] against `now_ns()` in the order that keeps the
/// error taxonomy sensible: bad-header before bad-grant before bad-scope.
///
/// # Errors
///
/// Every variant [`AuthError`] carries. The handler maps 401 vs 403
/// via [`AuthError::is_forbidden`].
pub fn authenticate(
    headers: &HeaderMap,
    authority: Arc<CapabilityAuthority>,
    required_capability: &str,
) -> Result<ResolvedToken, AuthError> {
    let grant_id = parse_bearer(headers)?;
    let resolved = lookup_grant(authority, grant_id, now_ns())?;
    check_scope(&resolved, required_capability)?;
    Ok(resolved)
}

/// Enforce that the resolved token's grant covers the procedure's
/// declared `required_capability`. Strict byte-equality — see the
/// module-level "why strict grant-scope" note.
///
/// # Errors
///
/// [`AuthError::ScopeMismatch`] with both capability strings for the
/// operator to see the diff in the response body.
pub fn check_scope(resolved: &ResolvedToken, required_capability: &str) -> Result<(), AuthError> {
    if resolved.capability.as_str() == required_capability {
        Ok(())
    } else {
        Err(AuthError::ScopeMismatch {
            required: required_capability.to_string(),
            granted: resolved.capability.as_str().to_string(),
        })
    }
}

/// Current wall-clock nanoseconds since Unix epoch. Same shape
/// capability-authority's own [`wasmos_capability_authority::SystemClock`]
/// exposes — kept as a free fn here so the daemon does not have to
/// depend on the crate's Clock trait just to sample the wall clock.
///
/// Saturates at 0 (clock before epoch) or `u64::MAX` (clock past
/// 2554, well outside the daemon's operational lifetime).
#[must_use]
pub fn now_ns() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn row_id_matches(cols: &[Value], want: &str) -> bool {
    matches!(cols.first(), Some(Value::String(id)) if id == want)
}

fn column_string(cols: &[Value], idx: usize) -> Result<&String, AuthError> {
    match cols.get(idx) {
        Some(Value::String(s)) => Ok(s),
        _ => Err(AuthError::UnknownToken),
    }
}

fn parse_kind(s: &str) -> Option<PrincipalKind> {
    Some(match s {
        "boot" => PrincipalKind::Boot,
        "component" => PrincipalKind::Component,
        "session" => PrincipalKind::Session,
        "service" => PrincipalKind::Service,
        "user" => PrincipalKind::User,
        _ => return None,
    })
}

fn i64_to_u64_saturating(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn header(value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            axum::http::header::AUTHORIZATION,
            HeaderValue::from_str(value).unwrap(),
        );
        h
    }

    #[test]
    fn parse_bearer_missing_header_errs() {
        let h = HeaderMap::new();
        assert_eq!(parse_bearer(&h), Err(AuthError::MissingAuthorization));
    }

    #[test]
    fn parse_bearer_wrong_scheme_errs() {
        let h = header("Basic dXNlcjpwYXNz");
        assert_eq!(parse_bearer(&h), Err(AuthError::MalformedAuthorization));
    }

    #[test]
    fn parse_bearer_empty_token_errs() {
        let h = header("Bearer ");
        assert_eq!(parse_bearer(&h), Err(AuthError::MalformedAuthorization));
    }

    #[test]
    fn parse_bearer_non_uuid_errs() {
        let h = header("Bearer garbage");
        assert_eq!(parse_bearer(&h), Err(AuthError::MalformedAuthorization));
    }

    #[test]
    fn parse_bearer_accepts_valid_uuid() {
        let id = Uuid::now_v7();
        let h = header(&format!("Bearer {id}"));
        assert_eq!(parse_bearer(&h), Ok(id));
    }

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(AuthError::MissingAuthorization.code(), "unauthenticated");
        assert_eq!(AuthError::MalformedAuthorization.code(), "unauthenticated");
        assert_eq!(AuthError::UnknownToken.code(), "invalid-token");
        assert_eq!(AuthError::RevokedToken.code(), "invalid-token");
        assert_eq!(AuthError::ExpiredToken.code(), "invalid-token");
        assert_eq!(
            AuthError::ScopeMismatch {
                required: "wasmos:x/y".into(),
                granted: "wasmos:a/b".into(),
            }
            .code(),
            "forbidden"
        );
    }

    #[test]
    fn scope_mismatch_is_the_only_403() {
        assert!(!AuthError::MissingAuthorization.is_forbidden());
        assert!(!AuthError::MalformedAuthorization.is_forbidden());
        assert!(!AuthError::UnknownToken.is_forbidden());
        assert!(!AuthError::RevokedToken.is_forbidden());
        assert!(!AuthError::ExpiredToken.is_forbidden());
        assert!(AuthError::ScopeMismatch {
            required: String::new(),
            granted: String::new(),
        }
        .is_forbidden());
    }

    #[test]
    fn check_scope_permits_byte_exact_match() {
        let resolved = ResolvedToken {
            grant_id: Uuid::now_v7(),
            principal: Principal::user("alice"),
            principal_wire: "user:alice".into(),
            capability: CapabilityId::new("wasmos:component-manager/read").unwrap(),
        };
        assert!(check_scope(&resolved, "wasmos:component-manager/read").is_ok());
    }

    #[test]
    fn check_scope_rejects_mismatch() {
        let resolved = ResolvedToken {
            grant_id: Uuid::now_v7(),
            principal: Principal::user("alice"),
            principal_wire: "user:alice".into(),
            capability: CapabilityId::new("wasmos:component-manager/read").unwrap(),
        };
        let err = check_scope(&resolved, "wasmos:component-manager/load").unwrap_err();
        assert_eq!(
            err,
            AuthError::ScopeMismatch {
                required: "wasmos:component-manager/load".into(),
                granted: "wasmos:component-manager/read".into(),
            }
        );
    }
}
