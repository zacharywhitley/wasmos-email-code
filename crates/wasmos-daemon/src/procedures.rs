//! G2 — HTTP procedure surface.
//!
//! Wires `POST /procedures/<full.name>` through
//! `wasmos_runtime::sql::SqlService::dispatch_procedure`. The
//! [`ComponentManager`](wasmos_component_manager::ComponentManager)
//! + [`CapabilityAuthority`](wasmos_capability_authority::CapabilityAuthority)
//! + Chronos + scheduler providers are already registered by
//! `bootstrap::init` at boot — the daemon does NOT re-register anything
//! here; it just picks the right target off the FQN and forwards.
//!
//! # Wire format
//!
//! Request body: `{"args": [<arg0>, <arg1>, ...]}`. Positional per the
//! ADR-0010 CALL convention. Content-Type `application/json`.
//!
//! Response body on success: `{"ok": <result>}`. The `<result>` shape
//! mirrors [`ProcedureResult`]:
//!
//!   - [`ProcedureResult::Void`]           → `null`
//!   - [`ProcedureResult::Rows(rows)`]     → JSON array; each cell is
//!     rendered by [`value_to_json`] (strings stay strings, `Json(s)`
//!     cells are re-parsed so a `list()` row surfaces as a JSON object
//!     rather than a doubly-quoted string).
//!   - [`ProcedureResult::WorkflowId(id)`] → `{"workflow_id": "<uuid>"}`.
//!
//! Response body on error: `{"error": {"code": "<variant>", "message":
//! "<display>"}}`. Status code depends on the [`ProcedureError`]
//! variant (see [`error_response`]).
//!
//! # Auth
//!
//! **None** at G2. Every request is accepted. The underlying
//! `SqlService::dispatch_procedure` still runs the ADR-0011 §S7 central
//! check when enforcement is flipped on; a policy denial surfaces as
//! [`ProcedureError::Unauthorized`] → 401. G3 layers daemon-side
//! capability-authority auth in front of this handler; G4 wires audit.
//!
//! # Concurrency
//!
//! The handler locks the `Arc<Mutex<System>>` for the full duration of
//! `dispatch_procedure`. `SqlService`'s registered providers hold their
//! own interior state (a `Mutex<ComponentManagerState>` inside
//! `ComponentManager`, etc.), so serializing at the outer `System`
//! guard is redundant with the provider's own locking but keeps G2
//! correctness trivial. `System` is `Send` but not `Sync` because it
//! holds a `duckdb::Connection` (interior `RefCell`s) — held-across-
//! await would poison axum's `Send` bound; `dispatch_procedure` is
//! synchronous, so we never yield under the guard. Follow-up
//! optimization: swap the outer mutex for a `tokio::sync::Mutex` +
//! `spawn_blocking` so unrelated CALLs against distinct providers can
//! interleave.

use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureError, ProcedureResult,
};
use wasmos_sql_types::Value;

use crate::audit::{hash_args_body, RequestAuditRecord};
use crate::auth::AuthError;
use crate::server::AppState;

/// Fallback principal the daemon dispatches under when a request
/// is anonymous (only the health endpoint, which never reaches this
/// handler). Every request that hits [`call_procedure`] resolves a
/// real principal from the bearer token; this constant is retained
/// for tests / future non-authenticated code paths and to document
/// the fallback identity had one ever been needed.
pub const DAEMON_PRINCIPAL: &str = "service:wasmos-daemon";

/// Request body shape. `args` is the positional argument list — an
/// empty array is fine for zero-arg CALLs like `wasmos.components.list()`.
#[derive(Debug, Deserialize)]
pub struct CallRequest {
    #[serde(default)]
    pub args: Vec<JsonValue>,
}

/// Success envelope: `{"ok": <result-json>}`.
#[derive(Debug, Serialize)]
pub struct OkEnvelope {
    pub ok: JsonValue,
}

/// Failure envelope: `{"error": {"code": <str>, "message": <str>}}`.
#[derive(Debug, Serialize)]
pub struct ErrEnvelope {
    pub error: ErrBody,
}

#[derive(Debug, Serialize)]
pub struct ErrBody {
    pub code: &'static str,
    pub message: String,
}

/// `POST /procedures/<full.name>` handler. `full.name` is the ADR-0010
/// fully-qualified procedure name; last `.` splits schema from
/// procedure (matches [`parse_call`](../../src/sql.rs)).
///
/// # G3 auth
///
/// Every call runs through [`crate::auth`] before dispatch:
///
/// 1. Parse the `Authorization: Bearer <uuid>` header.
/// 2. Resolve the token to a live grant via the authority's
///    `wasmos.grants.grants` projection.
/// 3. Look up the target procedure's declared `required_capability`
///    on the SqlService catalog (`sql.procedures()` enumerates every
///    registered [`wasmos_sql_types::procedures::ProcedureDefinition`]).
/// 4. Verify the grant covers the required capability.
///
/// Failures short-circuit to 401 (auth failed) or 403 (auth OK but
/// scope insufficient). Success plants the resolved
/// `principal_wire` (e.g. `"user:alice"`) on
/// [`InvocationContext::principal`] so downstream provider handlers
/// + the SqlService central check (once enforce=true lands) both
/// see the real caller identity rather than the bare service
/// fallback.
pub async fn call_procedure(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // G4 — capture per-request instrumentation before we touch the
    // body. The handler emits ONE audit record on every code path
    // (success + every error branch) so an auditor can bucket
    // outcomes without dropping records; the closure below funnels
    // response construction through a single emission site.
    let started = Instant::now();
    let request_ctx = RequestCtx::new(&name, &body);

    // Missing / empty body is treated as `{"args": []}` — same shape
    // an operator would type for a zero-arg CALL. We parse ourselves
    // (rather than an `Option<Json<CallRequest>>` extractor) because
    // G4 needs the raw body bytes for [`hash_args_body`] before any
    // deserialization narrows them.
    let req = if body.is_empty() {
        CallRequest { args: Vec::new() }
    } else {
        match serde_json::from_slice::<CallRequest>(&body) {
            Ok(b) => b,
            Err(e) => {
                let resp = bad_request(format!("body: {e}"));
                return finalize(&state, request_ctx, None, started, resp);
            }
        }
    };

    // Split FQN on the LAST dot — schema names include dots
    // (`wasmos.components.list` → `wasmos.components` + `list`). Same
    // rule `SqlService::parse_call` applies to the CALL surface.
    let (schema, procedure) = match name.rsplit_once('.') {
        Some((s, p)) if !s.is_empty() && !p.is_empty() => (s.to_string(), p.to_string()),
        _ => {
            let resp = bad_request(format!(
                "procedure name `{name}` must be fully-qualified as `<schema>.<procedure>`"
            ));
            return finalize(&state, request_ctx, None, started, resp);
        }
    };

    // G3 — authenticate + authorize before argument decode. Doing
    // auth first (rather than decoding first) keeps the response
    // shape deterministic: a bad token never surfaces as an
    // `invalid-argument` 400 just because the body happened to
    // also be malformed. The authority handle + procedure catalog
    // both come out of the same `System` guard held briefly.
    let auth_outcome = {
        let guard = match state.system().lock() {
            Ok(g) => g,
            Err(_poisoned) => {
                let resp = internal_error(
                    "runtime System mutex poisoned (a prior handler panicked)"
                        .into(),
                );
                return finalize(&state, request_ctx, None, started, resp);
            }
        };
        // Look up the procedure definition first so a request for an
        // unknown procedure reports as 404 rather than 401 — a caller
        // typoing a procedure name should not be told "your token is
        // bad" as the first hint.
        let required_capability = match find_required_capability(
            guard.sql().procedures().as_slice(),
            &schema,
            &procedure,
        ) {
            Some(cap) => cap,
            None => {
                let resp = error_response(&name, ProcedureError::NotFound);
                return finalize(&state, request_ctx, None, started, resp);
            }
        };
        let authority = std::sync::Arc::clone(guard.authority());
        drop(guard);
        crate::auth::authenticate(&headers, authority, &required_capability)
    };
    let resolved = match auth_outcome {
        Ok(r) => r,
        Err(err) => {
            let resp = auth_error_response(err);
            return finalize(&state, request_ctx, None, started, resp);
        }
    };

    // Decode positional JSON args → typed `Value`s. Any per-arg
    // decode error surfaces as HTTP 400 (client-side protocol error).
    let mut args: Vec<Value> = Vec::with_capacity(req.args.len());
    for (idx, jv) in req.args.into_iter().enumerate() {
        match json_to_value(jv) {
            Ok(v) => args.push(v),
            Err(msg) => {
                let resp = bad_request(format!("args[{idx}]: {msg}"));
                return finalize(&state, request_ctx, Some(&resolved), started, resp);
            }
        }
    }

    // Central dispatch. Lock is held for the entire synchronous call —
    // see module-level concurrency note. The resolved token's wire
    // principal is the identity every downstream audit row (G4) and
    // every provider-side authorization check will observe.
    let ctx = InvocationContext {
        principal: resolved.principal_wire.clone(),
        capabilities: vec![resolved.capability.as_str().to_string()],
        correlation_id: format!("daemon-{schema}.{procedure}"),
        operation_id: None,
        cancel: Default::default(),
    };

    let dispatch_result = {
        let guard = match state.system().lock() {
            Ok(g) => g,
            Err(_poisoned) => {
                let resp = internal_error(
                    "runtime System mutex poisoned (a prior handler panicked)"
                        .into(),
                );
                return finalize(&state, request_ctx, Some(&resolved), started, resp);
            }
        };
        guard.sql().dispatch_procedure(&schema, &procedure, &args, &ctx)
    };

    let resp = match dispatch_result {
        Ok(result) => ok_response(procedure_result_to_json(result)),
        Err(err) => error_response(&name, err),
    };
    finalize(&state, request_ctx, Some(&resolved), started, resp)
}

/// G4 — per-request instrumentation the handler assembles once at
/// entry and threads through every response branch. Kept private —
/// it exists so [`finalize`] can seal an audit record without the
/// handler having to re-derive `args-hash` (already computed on the
/// way in) or the fully-qualified procedure name (already parsed
/// out of the axum `Path`).
///
/// The fields intentionally mirror the [`RequestAuditRecord`] shape;
/// [`finalize`] copies them across once the handler decides on the
/// response outcome.
struct RequestCtx {
    /// The `<schema>.<procedure>` string the client sent — used as
    /// the audit record's `procedure` field for every request that
    /// reached the handler (including the malformed-name branch,
    /// where the fully-qualified split fails but we still want the
    /// bad string on the audit row for the operator to spot the
    /// typo).
    fqn: String,
    /// Hex-encoded SHA-256 of the raw request body — see
    /// [`hash_args_body`]. Computed once at handler entry so a
    /// caller cannot slip a mutated body into the audit row by
    /// touching the buffer after we've parsed it.
    args_hash: String,
    /// Wall-clock nanoseconds when the request entered the handler.
    /// Persisted on the audit record so a consumer can filter on
    /// wall-clock time without correlating against the storage-
    /// side timestamp the substrate stamps.
    started_at_ns: u64,
    /// HTTP method — `"POST"` for every request that reaches this
    /// handler today; captured explicitly so a future
    /// `GET /procedures/*` (introspection endpoints) records the
    /// distinction without a handler-side rewrite.
    method: String,
    /// Request path, `/procedures/<name>`. Derived from `fqn` so a
    /// caller reading the audit row does not have to concatenate.
    path: String,
}

impl RequestCtx {
    /// Assemble the ctx from the parsed request bits available at
    /// handler entry.
    fn new(fqn: &str, body: &Bytes) -> Self {
        Self {
            fqn: fqn.to_string(),
            args_hash: hash_args_body(body.as_ref()),
            started_at_ns: audit_now_ns(),
            method: "POST".into(),
            path: format!("/procedures/{fqn}"),
        }
    }
}

/// Seal one [`RequestAuditRecord`] against the daemon's request
/// auditor (if one is installed on [`AppState`]) and return the
/// response verbatim. Called from every exit branch of
/// [`call_procedure`] so every path emits exactly one record.
///
/// `resolved` is `None` on the branches that failed before auth
/// resolved (bad name, unknown procedure, poisoned mutex before
/// dispatch): the record still lands, `principal` reads as
/// `"anonymous"`, `grant-id` is omitted.
///
/// # Panics
///
/// Panics if the sink refuses the append — per ADR-0016's fail-
/// closed contract a failed audit is a failed request. axum turns
/// the panic into a 500 for the caller and the audit trail carries
/// the pre-panic state for triage.
fn finalize(
    state: &AppState,
    ctx: RequestCtx,
    resolved: Option<&crate::auth::ResolvedToken>,
    started: Instant,
    resp: Response,
) -> Response {
    // No auditor wired (unit-test AppState::new paths) → skip
    // emission and return the response verbatim.
    let Some(auditor) = state.auditor() else {
        return resp;
    };
    let status = resp.status().as_u16();
    let result_kind = result_kind_from_response(&resp);
    let duration_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let (principal, grant_id) = match resolved {
        Some(r) => (r.principal_wire.clone(), Some(r.grant_id.to_string())),
        None => ("anonymous".to_string(), None),
    };
    let record = RequestAuditRecord {
        timestamp_ns: ctx.started_at_ns,
        principal,
        grant_id,
        procedure: ctx.fqn.clone(),
        args_hash: ctx.args_hash.clone(),
        result_kind,
        duration_ns,
        method: ctx.method.clone(),
        path: ctx.path.clone(),
        status,
    };
    // Wrap the audit emit in an AuditContext scope so the SecureLog
    // envelope's `invocation-id` field is populated. Without this, the
    // sink logs a WARN on every request ("recorded an event ... with no
    // ambient AuditContext"). Uses UUIDv7 (time-ordered) so audit rows
    // sorted by invocation-id order roughly by arrival time. The scope
    // is synchronous — record_request contains no awaits — so the
    // multi-worker migration caveat in AuditContext::scope's docs
    // doesn't apply.
    let correlation_id = uuid::Uuid::now_v7().to_string();
    wasmos_audit::AuditContext::scope(
        wasmos_audit::AuditContext::new(correlation_id),
        || auditor.record_request(&record),
    );
    resp
}

/// Wall-clock nanoseconds since Unix epoch. Duplicated from
/// [`crate::auth::now_ns`] so this module does not have to reach
/// through `auth` for a timestamp; both helpers saturate on the
/// same edge cases.
fn audit_now_ns() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Extract the daemon's stable error-code kebab-case string from a
/// finished response by decoding its `X-Wasmos-Result-Kind` header,
/// with fallback to a status-code-derived string when the header is
/// missing (the health endpoint, future non-procedure handlers).
///
/// The header is stamped in every response body constructor
/// ([`ok_response`], [`bad_request`], [`error_response`],
/// [`auth_error_response`], [`internal_error`]) so this decode
/// never has to reparse the JSON envelope.
fn result_kind_from_response(resp: &Response) -> String {
    if let Some(v) = resp.headers().get(RESULT_KIND_HEADER) {
        if let Ok(s) = v.to_str() {
            return s.to_string();
        }
    }
    // Fallback — status-code family. Kept coarse; the header path
    // is the load-bearing one.
    let s = resp.status();
    if s.is_success() {
        "ok".to_string()
    } else if s == StatusCode::UNAUTHORIZED {
        "unauthenticated".to_string()
    } else if s == StatusCode::FORBIDDEN {
        "forbidden".to_string()
    } else if s == StatusCode::NOT_FOUND {
        "not-found".to_string()
    } else if s.is_client_error() {
        "bad-request".to_string()
    } else {
        "internal".to_string()
    }
}

/// Header name the response constructors stamp with the stable
/// error-code the audit row surfaces as `result-kind`. Not part of
/// the daemon's wire contract (no HTTP client reads it); an
/// internal-only signal from a response constructor to
/// [`finalize`].
pub(crate) const RESULT_KIND_HEADER: &str = "x-wasmos-result-kind";

/// Look up the `required_capability` a procedure declares. The
/// SqlService assembles the catalog by fanning across every
/// registered [`wasmos_sql_types::procedures::ProcedureProvider`] at
/// boot; the daemon reads that assembled list rather than importing
/// the individual provider crates and hardcoding a map. New procedure
/// declarations under existing providers therefore pick up daemon-
/// side auth for free.
///
/// Returns `None` when no provider owns the (schema, procedure) pair
/// — the handler surfaces that as 404, matching the shape a wrong
/// procedure name gets today.
fn find_required_capability(
    defs: &[wasmos_sql_types::procedures::ProcedureDefinition],
    schema: &str,
    procedure: &str,
) -> Option<String> {
    defs.iter()
        .find(|d| d.schema_name == schema && d.procedure_name == procedure)
        .map(|d| d.required_capability.clone())
}

/// Map an [`AuthError`] to the HTTP status + envelope shape the
/// daemon publishes. Every 401 shape matches the code
/// `"unauthenticated"` (Bearer missing / malformed / unknown / revoked
/// / expired); 403 uses `"forbidden"` (grant present but wrong
/// scope). Sibling to [`error_response`] — kept separate so a future
/// audit-tagging pass can hang WWW-Authenticate off the 401 shape
/// without touching the [`ProcedureError`] mapping.
fn auth_error_response(err: AuthError) -> Response {
    let status = if err.is_forbidden() {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::UNAUTHORIZED
    };
    let code = err.code();
    let mut resp = (
        status,
        Json(ErrEnvelope {
            error: ErrBody {
                code,
                message: err.message(),
            },
        }),
    )
        .into_response();
    stamp_result_kind(&mut resp, code);
    resp
}

/// Success 200 body — `{"ok": <result>}`.
fn ok_response(result: JsonValue) -> Response {
    let mut resp = (StatusCode::OK, Json(OkEnvelope { ok: result })).into_response();
    stamp_result_kind(&mut resp, "ok");
    resp
}

/// Stamp the [`RESULT_KIND_HEADER`] on `resp` so [`finalize`] can
/// read it back out for the audit record without reparsing the body.
/// Kept as a helper (rather than a per-constructor duplicated line)
/// so a future response constructor lands with one call.
fn stamp_result_kind(resp: &mut Response, kind: &'static str) {
    if let Ok(v) = axum::http::HeaderValue::from_str(kind) {
        resp.headers_mut().insert(RESULT_KIND_HEADER, v);
    }
}

/// Map a [`ProcedureError`] to HTTP status + envelope. Status choices
/// match the G2 wire-format doc: NotFound → 404, Conflict → 409,
/// Unauthorized → 401, InvalidArgument → 400, Internal → 500.
fn error_response(fqn: &str, err: ProcedureError) -> Response {
    let (status, code, message) = match &err {
        ProcedureError::NotFound => (
            StatusCode::NOT_FOUND,
            "not-found",
            format!("no procedure `{fqn}`"),
        ),
        ProcedureError::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            err.to_string(),
        ),
        ProcedureError::InvalidArgument(_) => (
            StatusCode::BAD_REQUEST,
            "invalid-argument",
            err.to_string(),
        ),
        ProcedureError::Conflict(_) => (
            StatusCode::CONFLICT,
            "conflict",
            err.to_string(),
        ),
        ProcedureError::Internal(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            err.to_string(),
        ),
    };
    let mut resp = (
        status,
        Json(ErrEnvelope {
            error: ErrBody { code, message },
        }),
    )
        .into_response();
    stamp_result_kind(&mut resp, code);
    resp
}

/// Convenience: 400 with a `bad-request` code. Used for wire-format
/// errors (malformed name, malformed args) before dispatch fires.
fn bad_request(message: String) -> Response {
    let mut resp = (
        StatusCode::BAD_REQUEST,
        Json(ErrEnvelope {
            error: ErrBody {
                code: "bad-request",
                message,
            },
        }),
    )
        .into_response();
    stamp_result_kind(&mut resp, "bad-request");
    resp
}

/// Convenience: 500 with an `internal` code. Reserved for daemon-side
/// invariants (poisoned mutex) rather than provider-side failures —
/// those flow through [`error_response`].
fn internal_error(message: String) -> Response {
    let mut resp = (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ErrEnvelope {
            error: ErrBody {
                code: "internal",
                message,
            },
        }),
    )
        .into_response();
    stamp_result_kind(&mut resp, "internal");
    resp
}

/// Render a [`ProcedureResult`] into the JSON payload the `ok` envelope
/// carries. Shape choices per the module doc:
///
///   - `Void` → `null` so a caller can `.ok === null` to test for a
///     side-effect-only success.
///   - `Rows` → array; each cell rendered by [`value_to_json`].
///   - `WorkflowId` → `{"workflow_id": "<uuid>"}` so the shape is self-
///     describing without a caller-side format lookup.
pub fn procedure_result_to_json(r: ProcedureResult) -> JsonValue {
    match r {
        ProcedureResult::Void => JsonValue::Null,
        ProcedureResult::Rows(rows) => {
            JsonValue::Array(rows.into_iter().map(value_to_json).collect())
        }
        ProcedureResult::WorkflowId(id) => json!({ "workflow_id": id }),
    }
}

/// Map a [`Value`] cell to JSON. `Bytes` become a base64 string so the
/// payload stays valid JSON (JSON has no native byte-array type).
/// `Json(s)` cells re-parse — the component-manager's `list()` /
/// `instances()` publish their rows as `Value::Json(serde_json_string)`,
/// and unwrapping means the HTTP client sees `[{"id":..., ...}]` rather
/// than `["{\"id\":...}"]`. If the embedded string is not valid JSON
/// (should not happen given the producer serializes real structs), we
/// fall back to a plain string.
pub fn value_to_json(v: Value) -> JsonValue {
    match v {
        Value::Null => JsonValue::Null,
        Value::Bool(b) => JsonValue::Bool(b),
        Value::S32(i) => JsonValue::Number(i.into()),
        Value::S64(i) => JsonValue::Number(i.into()),
        Value::F64(f) => serde_json::Number::from_f64(f)
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null),
        Value::String(s) => JsonValue::String(s),
        Value::Bytes(b) => {
            use base64::Engine as _;
            JsonValue::String(base64::engine::general_purpose::STANDARD.encode(&b))
        }
        Value::TimestampNs(ns) => JsonValue::Number(ns.into()),
        Value::Json(s) => serde_json::from_str(&s).unwrap_or(JsonValue::String(s)),
    }
}

/// Map an incoming JSON arg → typed [`Value`]. Numeric coercion picks
/// the tightest variant (`S32` if it fits, else `S64`, else `F64`);
/// arrays / objects surface as `Value::Json(<serialized>)` so providers
/// that expect an opaque JSON config string see the shape they already
/// accept.
///
/// Returns the JSON message string on error rather than a
/// [`ProcedureError`] because argument decoding at this layer is a
/// wire-format concern, not a provider concern — the caller wraps the
/// message in a `bad-request` envelope.
pub fn json_to_value(j: JsonValue) -> Result<Value, String> {
    match j {
        JsonValue::Null => Ok(Value::Null),
        JsonValue::Bool(b) => Ok(Value::Bool(b)),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                if let Ok(i32v) = i32::try_from(i) {
                    Ok(Value::S32(i32v))
                } else {
                    Ok(Value::S64(i))
                }
            } else if let Some(u) = n.as_u64() {
                // u64 that overflows i64 loses precision as f64 — reject
                // rather than silently coerce.
                if u <= i64::MAX as u64 {
                    Ok(Value::S64(u as i64))
                } else {
                    Err(format!(
                        "u64 {u} exceeds i64 range; use a smaller number \
                         or pass as a string"
                    ))
                }
            } else if let Some(f) = n.as_f64() {
                Ok(Value::F64(f))
            } else {
                Err(format!("unrepresentable number: {n}"))
            }
        }
        JsonValue::String(s) => Ok(Value::String(s)),
        arr @ JsonValue::Array(_) | arr @ JsonValue::Object(_) => {
            // Providers that want structured input accept it as an
            // opaque JSON string via `Value::Json` (e.g. the component-
            // manager `instantiate(component_id, config_json)` takes
            // the config as a string; passing `{}` as a JSON object
            // here serializes into the same `"{}"` the provider
            // expects). This keeps wire compatibility with callers
            // that write `{"args": [id, {}]}` naturally.
            serde_json::to_string(&arr)
                .map(Value::Json)
                .map_err(|e| format!("cannot serialize nested JSON: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_to_value_covers_scalars_and_containers() {
        assert!(matches!(json_to_value(json!(null)).unwrap(), Value::Null));
        assert!(matches!(json_to_value(json!(true)).unwrap(), Value::Bool(true)));
        assert!(matches!(json_to_value(json!(42)).unwrap(), Value::S32(42)));
        assert!(matches!(
            json_to_value(json!(9_000_000_000i64)).unwrap(),
            Value::S64(9_000_000_000)
        ));
        assert!(matches!(json_to_value(json!(1.5)).unwrap(), Value::F64(_)));
        match json_to_value(json!("hi")).unwrap() {
            Value::String(s) => assert_eq!(s, "hi"),
            other => panic!("expected String, got {other:?}"),
        }
        match json_to_value(json!({"a": 1})).unwrap() {
            Value::Json(s) => assert!(s.contains("\"a\":1")),
            other => panic!("expected Json, got {other:?}"),
        }
    }

    #[test]
    fn value_to_json_unwraps_json_cells() {
        // A `Value::Json("{\"id\":\"x\"}")` from a provider should
        // surface as a real JSON object, not a double-quoted string.
        let v = Value::Json(r#"{"id":"x"}"#.into());
        assert_eq!(value_to_json(v), json!({ "id": "x" }));
    }

    #[test]
    fn value_to_json_bytes_base64() {
        let v = Value::Bytes(vec![0x00, 0x61, 0x73, 0x6d]);
        match value_to_json(v) {
            JsonValue::String(s) => assert_eq!(s, "AGFzbQ=="),
            other => panic!("expected string, got {other:?}"),
        }
    }

    #[test]
    fn procedure_result_shapes() {
        assert_eq!(procedure_result_to_json(ProcedureResult::Void), JsonValue::Null);
        assert_eq!(
            procedure_result_to_json(ProcedureResult::Rows(vec![Value::String(
                "hello".into()
            )])),
            json!(["hello"])
        );
        assert_eq!(
            procedure_result_to_json(ProcedureResult::WorkflowId("wf-1".into())),
            json!({ "workflow_id": "wf-1" })
        );
    }
}
