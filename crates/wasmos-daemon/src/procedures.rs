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
    body: Option<Json<CallRequest>>,
) -> Response {
    // Missing / empty body is treated as `{"args": []}` — same shape
    // an operator would type for a zero-arg CALL. Malformed JSON at
    // this layer is already caught by axum's `Json` extractor and
    // surfaces as a 4xx before we're called; the extractor's default
    // 400 body is opaque, so accepting `Option<Json<_>>` and defaulting
    // gives the daemon a consistent envelope for the common case.
    let req = body.map(|Json(b)| b).unwrap_or(CallRequest { args: Vec::new() });

    // Split FQN on the LAST dot — schema names include dots
    // (`wasmos.components.list` → `wasmos.components` + `list`). Same
    // rule `SqlService::parse_call` applies to the CALL surface.
    let (schema, procedure) = match name.rsplit_once('.') {
        Some((s, p)) if !s.is_empty() && !p.is_empty() => (s.to_string(), p.to_string()),
        _ => {
            return bad_request(format!(
                "procedure name `{name}` must be fully-qualified as `<schema>.<procedure>`"
            ));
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
                return internal_error(
                    "runtime System mutex poisoned (a prior handler panicked)"
                        .into(),
                );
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
                return error_response(&name, ProcedureError::NotFound);
            }
        };
        let authority = std::sync::Arc::clone(guard.authority());
        drop(guard);
        crate::auth::authenticate(&headers, authority, &required_capability)
    };
    let resolved = match auth_outcome {
        Ok(r) => r,
        Err(err) => return auth_error_response(err),
    };

    // Decode positional JSON args → typed `Value`s. Any per-arg
    // decode error surfaces as HTTP 400 (client-side protocol error).
    let mut args: Vec<Value> = Vec::with_capacity(req.args.len());
    for (idx, jv) in req.args.into_iter().enumerate() {
        match json_to_value(jv) {
            Ok(v) => args.push(v),
            Err(msg) => {
                return bad_request(format!("args[{idx}]: {msg}"));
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
                return internal_error(
                    "runtime System mutex poisoned (a prior handler panicked)"
                        .into(),
                );
            }
        };
        guard.sql().dispatch_procedure(&schema, &procedure, &args, &ctx)
    };

    match dispatch_result {
        Ok(result) => ok_response(procedure_result_to_json(result)),
        Err(err) => error_response(&name, err),
    }
}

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
    (
        status,
        Json(ErrEnvelope {
            error: ErrBody {
                code: err.code(),
                message: err.message(),
            },
        }),
    )
        .into_response()
}

/// Success 200 body — `{"ok": <result>}`.
fn ok_response(result: JsonValue) -> Response {
    (StatusCode::OK, Json(OkEnvelope { ok: result })).into_response()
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
    (
        status,
        Json(ErrEnvelope {
            error: ErrBody { code, message },
        }),
    )
        .into_response()
}

/// Convenience: 400 with a `bad-request` code. Used for wire-format
/// errors (malformed name, malformed args) before dispatch fires.
fn bad_request(message: String) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(ErrEnvelope {
            error: ErrBody {
                code: "bad-request",
                message,
            },
        }),
    )
        .into_response()
}

/// Convenience: 500 with an `internal` code. Reserved for daemon-side
/// invariants (poisoned mutex) rather than provider-side failures —
/// those flow through [`error_response`].
fn internal_error(message: String) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ErrEnvelope {
            error: ErrBody {
                code: "internal",
                message,
            },
        }),
    )
        .into_response()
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
