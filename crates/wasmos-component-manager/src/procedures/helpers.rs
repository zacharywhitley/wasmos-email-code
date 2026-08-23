//! Shared per-procedure helpers.
//!
//! Grouped by role (mirrors the pre-split section banners in
//! `procedures.rs`):
//!
//! * **Argument decode** — [`decode_load_args`],
//!   [`decode_instantiate_args`], [`decode_single_uuid`],
//!   [`parse_requested_caps`], and their two primitives
//!   [`string_arg`] / [`value_to_uuid`].
//! * **Row serialization** — [`ComponentRow`] / [`InstanceRow`] and
//!   their `*_row_json` renderers, published by `list()` and
//!   `instances()` respectively.
//! * **Audit + metrics glue** — [`lane_str`],
//!   [`maybe_bump_denied`], and the two private tables
//!   [`denial_kind_for_procedure`] +
//!   [`required_capability_for_procedure`] that map the four
//!   atomic-class handlers onto their ADR-0012 capability strings
//!   and their ADR-0016 denial-counter kinds.
//! * **Error mapping** — [`registry_err`], [`loader_err`],
//!   [`poisoned`] — the three canonical
//!   `<crate-error> → ProcedureError` funnels every handler
//!   routes its failure paths through.
//!
//! Every symbol is `pub(super)`-visible so the sibling handler
//! files (`lifecycle`, `start`) and the sibling `tests` module
//! reach them via `super::helpers::...` (or via a re-export from
//! [`super`] for the ones the tests use through `use super::*;`).

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wasmos_metrics::DenialKey;
use wasmos_sql_types::procedures::ProcedureError;
use wasmos_sql_types::Value;

use crate::loader::LoaderError;
use crate::provider::ComponentManager;
use crate::registry::{ComponentRecord, InstanceRecord, RegistryError};

// ---------------------------------------------------------------------
// Argument decode helpers.
// ---------------------------------------------------------------------

pub(super) fn decode_load_args(
    args: &[Value],
) -> Result<(String, String, String), ProcedureError> {
    if args.len() != 3 {
        return Err(ProcedureError::InvalidArgument(format!(
            "expected 3 arguments (name, source, provenance|config), got {}",
            args.len()
        )));
    }
    let name = string_arg(&args[0], "name")?;
    let source = string_arg(&args[1], "source")?;
    let third = string_arg(&args[2], "provenance/config")?;
    Ok((name, source, third))
}

/// ADR-0026 §Rollout F.4 — parse the caller-supplied cap list out
/// of the policy-json config that comes with the
/// `wasmos.components.instantiate` args.
///
/// Accepts:
/// - empty string / whitespace-only → `Vec::new()` (backward-compat
///   with pre-F.4 callers that pass `""` or `"{}"`)
/// - `"{}"` or a JSON object without a `caps` field → `Vec::new()`
/// - `{"caps": [{"name": "...", "scope": "..."}, ...]}` → parsed
///   vec; `scope` is optional; unknown sibling fields are ignored
///
/// Errors:
/// - config is non-JSON or the `caps` field is not an array
/// - an entry lacks a `name` field or has a non-string `name`
/// - an entry's `scope` is present but not a string
///
/// All errors surface as [`ProcedureError::InvalidArgument`] so
/// operator mistakes fail the CALL before the dispatcher runs.
pub(super) fn parse_requested_caps(config: &str) -> Result<Vec<crate::RequestedCap>, ProcedureError> {
    let trimmed = config.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
        ProcedureError::InvalidArgument(format!(
            "instantiate config: not valid JSON: {e}"
        ))
    })?;
    let obj = match parsed {
        serde_json::Value::Object(m) => m,
        _ => {
            return Err(ProcedureError::InvalidArgument(
                "instantiate config: expected a JSON object".into(),
            ));
        }
    };
    let Some(caps_val) = obj.get("caps") else {
        return Ok(Vec::new());
    };
    let arr = match caps_val {
        serde_json::Value::Array(a) => a,
        _ => {
            return Err(ProcedureError::InvalidArgument(
                "instantiate config.caps: expected an array".into(),
            ));
        }
    };
    let mut out = Vec::with_capacity(arr.len());
    for (i, entry) in arr.iter().enumerate() {
        let e = match entry {
            serde_json::Value::Object(m) => m,
            _ => {
                return Err(ProcedureError::InvalidArgument(format!(
                    "instantiate config.caps[{i}]: expected an object with \
                     name+optional scope"
                )));
            }
        };
        let name = match e.get("name") {
            Some(serde_json::Value::String(s)) => s.clone(),
            _ => {
                return Err(ProcedureError::InvalidArgument(format!(
                    "instantiate config.caps[{i}]: missing string field 'name'"
                )));
            }
        };
        let scope = match e.get("scope") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            _ => {
                return Err(ProcedureError::InvalidArgument(format!(
                    "instantiate config.caps[{i}]: 'scope' must be a string \
                     or null if present"
                )));
            }
        };
        out.push(crate::RequestedCap::new(name, scope));
    }
    Ok(out)
}

pub(super) fn decode_instantiate_args(
    args: &[Value],
) -> Result<(Uuid, String), ProcedureError> {
    if args.len() != 2 {
        return Err(ProcedureError::InvalidArgument(format!(
            "expected 2 arguments (component_id, config), got {}",
            args.len()
        )));
    }
    let cid = value_to_uuid(&args[0], "component_id")?;
    let config = string_arg(&args[1], "config")?;
    Ok((cid, config))
}

pub(super) fn decode_single_uuid(
    args: &[Value],
    name: &'static str,
) -> Result<Uuid, ProcedureError> {
    if args.len() != 1 {
        return Err(ProcedureError::InvalidArgument(format!(
            "expected 1 argument ({name}), got {}",
            args.len()
        )));
    }
    value_to_uuid(&args[0], name)
}

fn string_arg(v: &Value, name: &str) -> Result<String, ProcedureError> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Json(s) => Ok(s.clone()),
        other => Err(ProcedureError::InvalidArgument(format!(
            "{name}: expected string, got {other:?}"
        ))),
    }
}

pub(super) fn value_to_uuid(v: &Value, name: &str) -> Result<Uuid, ProcedureError> {
    let s = match v {
        Value::String(s) => s.as_str(),
        other => {
            return Err(ProcedureError::InvalidArgument(format!(
                "{name}: expected uuid string, got {other:?}"
            )));
        }
    };
    Uuid::parse_str(s)
        .map_err(|e| ProcedureError::InvalidArgument(format!("{name}: bad uuid: {e}")))
}

// ---------------------------------------------------------------------
// Row serialization.
// ---------------------------------------------------------------------

/// Row shape published by `list()`. Matches the ADR-0010 table
/// definition (`id, name, sha256, size, loaded_at, principal`) plus
/// the crate-internal `lane` field so tests can observe lane
/// selection.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ComponentRow<'a> {
    id: String,
    name: &'a str,
    sha256: &'a str,
    size: u64,
    loaded_at: u64,
    principal: &'a str,
    lane: &'static str,
}

pub(super) fn component_row_json(c: &ComponentRecord) -> String {
    let row = ComponentRow {
        id: c.id.to_string(),
        name: &c.name,
        sha256: &c.sha256,
        size: c.size,
        loaded_at: c.loaded_at_ns,
        principal: &c.principal,
        lane: match c.lane {
            crate::registry::LaneHint::Unresolved => "unresolved",
            crate::registry::LaneHint::Native => "native",
            crate::registry::LaneHint::WasmCm => "wasmcm",
        },
    };
    // serde_json::to_string over a struct backed by borrowed
    // references only fails on non-string map keys / non-finite
    // floats — this struct has neither, so the result is
    // always Ok. Fall back to a minimal JSON literal on the
    // pathological arm rather than unwrap so a bug never panics
    // a `list()` call.
    serde_json::to_string(&row).unwrap_or_else(|_| "{}".into())
}

/// Row shape published by `instances()`. Serialize-only — the
/// borrowed `grants: &'a [String]` field doesn't round-trip
/// through Deserialize, and nothing in the CM consumes rows via
/// serde today.
#[derive(Debug, Clone, Serialize)]
struct InstanceRow<'a> {
    instance_id: String,
    component_id: String,
    started_at: u64,
    principal: &'a str,
    /// ADR-0026 §Rollout F.6b — the router-resolved cap-strings
    /// granted at instantiate time. Empty array for
    /// pre-F.4 / no-caps instances (always emitted so downstream
    /// consumers see a stable field name). Operator-visible so
    /// dashboards can answer "what caps did instance X get?" from
    /// the `instances(...)` row alone.
    grants: &'a [String],
}

pub(super) fn instance_row_json<S: Send + 'static>(i: &InstanceRecord<S>) -> String {
    let row = InstanceRow {
        instance_id: i.id.to_string(),
        component_id: i.component_id.to_string(),
        started_at: i.started_at_ns,
        principal: &i.principal,
        grants: &i.grants,
    };
    serde_json::to_string(&row).unwrap_or_else(|_| "{}".into())
}

// ---------------------------------------------------------------------
// Audit helpers.
// ---------------------------------------------------------------------

/// Stringify a [`crate::registry::LaneHint`] into the same shape
/// `list()` emits — audit consumers filtering on lane can join
/// against the projection surface without a value-map dance.
pub(super) fn lane_str(lane: crate::registry::LaneHint) -> &'static str {
    match lane {
        crate::registry::LaneHint::Unresolved => "unresolved",
        crate::registry::LaneHint::Native => "native",
        crate::registry::LaneHint::WasmCm => "wasmcm",
    }
}

/// Kind string for the aggregate denial counter bumps emitted from
/// each handler's [`ProcedureError::Unauthorized`] arm. One kind per
/// procedure so operator dashboards can slice by (kind, tenant,
/// capability). Deliberately parallels the audit event kind
/// (`wasmos.components.component.{load,remove}`,
/// `wasmos.components.instance.{create,stop}`), suffixed with
/// `.denied` so the two do not collide on filters keyed by kind.
///
/// Unreachable today per ADR-0010 §Central capability enforcement —
/// the central check flips separately (task-brief §2c). When it
/// does, this counter activates automatically alongside the sibling
/// audit-emission `Outcome::Denied` branch.
fn denial_kind_for_procedure(procedure: &str) -> &'static str {
    match procedure {
        "load" => "wasmos.components.load.denied",
        "unload" => "wasmos.components.unload.denied",
        "instantiate" => "wasmos.components.instantiate.denied",
        "stop" => "wasmos.components.stop.denied",
        // `start` is workflow-class and its stub does not surface
        // Unauthorized today; a bump kind is defined so a future
        // real capability check has an existing name to reach for.
        "start" => "wasmos.components.start.denied",
        // list / instances are read-side; if a future flip guards
        // them with `wasmos:component-manager/read` denials, the
        // fallback kind still routes through here without a code
        // change.
        _ => "wasmos.components.denied",
    }
}

/// Required capability string per handler, matching the
/// `required_capability` declared on each [`ProcedureDefinition`] in
/// [`crate::provider::build_definitions`]. Kept local so the bump
/// site does not have to import the definitions vec — the strings
/// are grammar-conformant ADR-0012 literals stable across slices.
fn required_capability_for_procedure(procedure: &str) -> &'static str {
    match procedure {
        "load" => "wasmos:component-manager/load",
        "unload" => "wasmos:component-manager/unload",
        "instantiate" => "wasmos:component-manager/instantiate",
        "stop" => "wasmos:component-manager/stop",
        "start" => "wasmos:component-manager/start",
        "list" | "instances" => "wasmos:component-manager/read",
        _ => "wasmos:component-manager/read",
    }
}

/// If `err` is [`ProcedureError::Unauthorized`], bump the manager's
/// aggregate denial counter with the identity operator dashboards
/// pivot on. No-op otherwise — the counter tracks policy denials,
/// not system failures (mirrors the audit-emission side's
/// `Outcome::Denied` vs `Outcome::Failure` split).
///
/// `subject_kind` is `None` today: the SqlService lifts the wire
/// principal into `InvocationContext.principal` as an opaque string
/// without a structured kind, so the manager cannot cheaply derive
/// one. When the runtime threads a typed principal through the
/// context (deferred to a separate ADR follow-up), this call site
/// picks the kind up without a signature change.
pub(super) fn maybe_bump_denied<S: Send + 'static>(
    cm: &ComponentManager<S>,
    procedure: &str,
    err: &ProcedureError,
) {
    if !matches!(err, ProcedureError::Unauthorized) {
        return;
    }
    cm.metrics().bump(DenialKey {
        kind: denial_kind_for_procedure(procedure).to_string(),
        tenant: cm.tenant().to_string(),
        capability: required_capability_for_procedure(procedure).to_string(),
        subject_kind: None,
    });
}

// ---------------------------------------------------------------------
// Error mapping.
// ---------------------------------------------------------------------

pub(super) fn registry_err(e: RegistryError) -> ProcedureError {
    match e {
        RegistryError::NotFound { .. } => ProcedureError::NotFound,
        RegistryError::ComponentNotLoaded(_) => {
            ProcedureError::InvalidArgument(format!("{e}"))
        }
    }
}

/// Slice-B mapping: every loader failure is caller-fixable
/// (bad source string, unreadable file, unparseable bytes), so
/// they all surface as `InvalidArgument` rather than `Internal`.
/// Slice C+ may split I/O errors out as a distinct provider-
/// retryable class if a retry semantic emerges.
pub(super) fn loader_err(e: LoaderError) -> ProcedureError {
    ProcedureError::InvalidArgument(format!("{e}"))
}

/// Mutex poison → Internal. A poisoned mutex means an earlier
/// `invoke` panicked mid-mutation; safest is to refuse further
/// operations rather than potentially observe partial state.
pub(super) fn poisoned<T>(_e: std::sync::PoisonError<T>) -> ProcedureError {
    ProcedureError::Internal(
        "component-manager: registry mutex poisoned (a prior invoke panicked)".into(),
    )
}
