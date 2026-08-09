//! Per-procedure argument decode + dispatch for the §17 CALLs.
//!
//! One entry point ([`dispatch`]) fans out to five per-CALL handlers
//! (four §17 CALLs plus the Slice-S8 `sweep-expired`).
//! The shape mirrors `wasmos-component-manager::procedures::dispatch`
//! so the two providers read identically to future readers:
//!
//! 1. Decode positional [`Value`] arguments into typed fields.
//! 2. Perform the store mutation / read.
//! 3. Update the in-memory index (grant / revoke) or serialize rows
//!    (list) or return the S1 permissive `true` (check).
//!
//! # Slice-S3 semantics
//!
//! - `check` routes through
//!   [`crate::authority::CapabilityAuthority::check`] — real grant
//!   matching (revocation, expiry, exact-JSON constraint equality).
//!   The CALL surface returns `Bool(true)` on `Decision::Permit` and
//!   `Bool(false)` on `Decision::Deny(reason)`; the deny reason is
//!   INFO-logged via `log` (not surfaced to the caller as a distinct
//!   value — the bool-only shape stays fixed per ADR-0011).
//! - `grant` / `revoke` read wall-clock time from
//!   [`crate::authority::Clock`] via `auth.clock()` — the same
//!   clock `check(...)` uses for its expiry filter. Test-injected
//!   clocks therefore reach `granted_at` / `expires_at` / `revoked_at`
//!   consistently.
//! - `list` filters are best-effort — the caller passes stringly-
//!   typed principal / capability filters and this module hands them
//!   to the store; malformed filters surface as
//!   `ProcedureError::InvalidArgument`.
//! - No idempotency-cache. The four CALLs are either Atomic
//!   (grant/revoke) or Idempotent (list/check); grant fabricates a
//!   fresh UUIDv7 on every call by design, and revoke's soft-delete
//!   is naturally idempotent at the store level. If a persistent
//!   `operation-id → grant-id` memoisation is wanted later it can
//!   land the same way the CM crate does it.

use uuid::Uuid;
use wasmos_audit::{AuditEvent, Outcome};
use wasmos_capability::CapabilityId;
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureError, ProcedureResult,
};
use wasmos_sql_types::Value;

use crate::authority::{AuthorityError, CapabilityAuthority, Decision};
use crate::grant::{Constraint, Grant};
use crate::principal::{Principal, PrincipalKind};
use crate::store::{GrantFilter, StoreError};

/// Route a CALL to its per-procedure handler.
///
/// # Errors
///
/// Per-handler; see individual `handle_*` functions.
pub fn dispatch(
    auth: &CapabilityAuthority,
    procedure: &str,
    arguments: &[Value],
    context: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    match procedure {
        "grant" => handle_grant(auth, arguments, context),
        "revoke" => handle_revoke(auth, arguments, context),
        "list" => handle_list(auth, arguments),
        "check" => handle_check(auth, arguments),
        "sweep-expired" => handle_sweep_expired(auth, arguments),
        "bulk-grant" => handle_bulk_grant(auth, arguments, context),
        _ => Err(ProcedureError::NotFound),
    }
}

// ---------------------------------------------------------------------
// bulk-grant — ADR-0014 §S4 workflow-class CALL
// ---------------------------------------------------------------------

/// Handle `bulk-grant(grants_json)`. Parses a JSON array of grant
/// records, mints an `auth:<uuidv7>` workflow-id, and runs each grant
/// against the store while recording per-grant success/failure as
/// substrate step-records. Terminal status is
/// [`WorkflowStatus::Completed`] iff every grant succeeded;
/// [`WorkflowStatus::Failed`] if any grant failed. Partial-success
/// deliberately collapses to Failed — collapsing "5 of 100 grants
/// failed" to Completed would hide policy violations in the aggregate
/// view.
///
/// S4 scaffold — work happens synchronously inside this handler. A
/// follow-up slice can spawn a real async worker without changing
/// the substrate-visible surface (matches the CM §S3 landing shape).
fn handle_bulk_grant(
    auth: &CapabilityAuthority,
    args: &[Value],
    ctx: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    if args.len() != 1 {
        return Err(ProcedureError::InvalidArgument(format!(
            "bulk-grant(grants_json): expected 1 arg, got {}",
            args.len()
        )));
    }
    let grants_json = match &args[0] {
        Value::String(s) | Value::Json(s) => s.as_str(),
        other => {
            return Err(ProcedureError::InvalidArgument(format!(
                "bulk-grant: grants must be a JSON string, got {other:?}"
            )));
        }
    };
    let entries: Vec<serde_json::Value> = serde_json::from_str(grants_json)
        .map_err(|e| {
            ProcedureError::InvalidArgument(format!(
                "bulk-grant: grants_json must be a JSON array: {e}"
            ))
        })?;

    // Mint the workflow id + register the Pending record BEFORE
    // touching the store — a poisoned lock on the workflow state
    // must not leak partial state into the grants pass.
    let workflow_uuid = Uuid::now_v7();
    let start_ns = wall_clock_ns_for_workflow();
    auth.workflow_state()
        .insert(crate::workflow_provider::WorkflowRecord {
            id: workflow_uuid,
            origin: "wasmos.capabilities.bulk-grant".into(),
            principal: ctx.principal.clone(),
            status: wasmos_workflow::WorkflowStatus::Pending,
            started_at_ns: start_ns,
            updated_at_ns: start_ns,
            completed_at_ns: None,
            steps: vec![wasmos_workflow::StepRecord {
                seq: 0,
                timestamp_ns: start_ns,
                kind: "pending".into(),
                payload: Some(
                    serde_json::json!({ "grant_count": entries.len() }).to_string(),
                ),
                correlation_id: Some(ctx.correlation_id.clone()),
            }],
        });

    let running_ns = wall_clock_ns_for_workflow();
    auth.workflow_state().transition(
        workflow_uuid,
        wasmos_workflow::WorkflowStatus::Running,
        running_ns,
        false,
        wasmos_workflow::StepRecord {
            seq: 1,
            timestamp_ns: running_ns,
            kind: "running".into(),
            payload: None,
            correlation_id: Some(ctx.correlation_id.clone()),
        },
    );

    // Per-grant loop. Each entry gets a step record; any failure
    // flips the aggregate outcome to Failed but does not stop the
    // loop — the ADR's partial-success semantic (all-or-nothing at
    // the aggregate view; per-grant detail in the step history) is
    // what this loop implements.
    let mut all_ok = true;
    let mut seq: u32 = 2;
    for (idx, entry) in entries.iter().enumerate() {
        let step_ns = wall_clock_ns_for_workflow();
        let (kind, payload) = match apply_single_grant(auth, ctx, entry) {
            Ok(grant_id) => (
                "grant-applied".to_string(),
                serde_json::json!({
                    "index": idx,
                    "grant_id": grant_id.to_string(),
                })
                .to_string(),
            ),
            Err(msg) => {
                all_ok = false;
                (
                    "grant-failed".to_string(),
                    serde_json::json!({
                        "index": idx,
                        "error": msg,
                    })
                    .to_string(),
                )
            }
        };
        auth.workflow_state().append_step(
            workflow_uuid,
            step_ns,
            wasmos_workflow::StepRecord {
                seq,
                timestamp_ns: step_ns,
                kind,
                payload: Some(payload),
                correlation_id: Some(ctx.correlation_id.clone()),
            },
        );
        seq = seq.saturating_add(1);
    }

    // Terminal transition. Aggregate outcome determines the status.
    let complete_ns = wall_clock_ns_for_workflow();
    let (terminal_status, terminal_kind) = if all_ok {
        (wasmos_workflow::WorkflowStatus::Completed, "completed")
    } else {
        (wasmos_workflow::WorkflowStatus::Failed, "failed")
    };
    auth.workflow_state().transition(
        workflow_uuid,
        terminal_status,
        complete_ns,
        true,
        wasmos_workflow::StepRecord {
            seq,
            timestamp_ns: complete_ns,
            kind: terminal_kind.into(),
            payload: Some(
                serde_json::json!({ "grant_count": entries.len() }).to_string(),
            ),
            correlation_id: Some(ctx.correlation_id.clone()),
        },
    );

    Ok(ProcedureResult::WorkflowId(format!(
        "{}:{workflow_uuid}",
        crate::workflow_provider::AUTH_WORKFLOW_PREFIX
    )))
}

/// Apply one entry from a bulk-grant JSON array. Returns the
/// resulting `grant_id` on success or a diagnostic message on
/// failure. Mirrors the core `handle_grant` sequence (parse →
/// build Grant → put → emit audit) but does not surface
/// ProcedureError; the bulk-grant loop captures the outcome in the
/// workflow's step history instead.
fn apply_single_grant(
    auth: &CapabilityAuthority,
    ctx: &InvocationContext,
    entry: &serde_json::Value,
) -> Result<Uuid, String> {
    let obj = entry.as_object().ok_or_else(|| {
        "bulk-grant entry must be a JSON object".to_string()
    })?;
    let principal_str = obj
        .get("principal")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "bulk-grant entry missing `principal` (string)".to_string())?;
    let capability_str = obj
        .get("capability")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "bulk-grant entry missing `capability` (string)".to_string())?;
    let constraints_value = obj
        .get("constraints")
        .ok_or_else(|| "bulk-grant entry missing `constraints`".to_string())?;
    let ttl_secs = obj
        .get("ttl_secs")
        .and_then(|v| v.as_u64())
        .and_then(|n| u32::try_from(n).ok());

    let principal = parse_wire_principal(principal_str)
        .map_err(|e| format!("principal {principal_str:?}: {e}"))?;
    let capability = wasmos_capability::CapabilityId::new(capability_str)
        .map_err(|e| format!("capability {capability_str:?}: {e:?}"))?;
    let constraints = decode_constraints_from_value(constraints_value)
        .map_err(|e| format!("constraints: {e}"))?;

    let granted_at = auth.clock().now_unix();
    let expires_at = ttl_secs
        .map(|s| granted_at.saturating_add(u64::from(s).saturating_mul(1_000_000_000)));
    let granted_by = ctx_principal(&ctx.principal);
    let grant = Grant {
        grant_id: Uuid::now_v7(),
        principal,
        capability,
        constraints,
        expires_at,
        granted_by,
        granted_at,
        revoked_at: None,
        provenance: None,
    };
    let grant_id = grant.grant_id;

    if let Err(e) = auth.store().put(&grant) {
        let err_str = format!("{e:?}");
        auth.audit().record(
            AuditEvent::new(
                "wasmos.capabilities.grant.create",
                "bulk-grant-entry",
                Outcome::Failure,
            )
            .with_subject(display_principal(&grant.granted_by))
            .with_resource(format!("grant:{}", grant.grant_id))
            .with_field("principal", display_principal(&grant.principal))
            .with_field("capability", grant.capability.as_str().to_string())
            .with_field("error", err_str.clone()),
        );
        return Err(err_str);
    }
    if let Ok(mut index) = auth.index.lock() {
        index.insert(grant.clone());
    }
    auth.audit().record(
        AuditEvent::new(
            "wasmos.capabilities.grant.create",
            "bulk-grant-entry",
            Outcome::Success,
        )
        .with_subject(display_principal(&grant.granted_by))
        .with_resource(format!("grant:{}", grant.grant_id))
        .with_field("principal", display_principal(&grant.principal))
        .with_field("capability", grant.capability.as_str().to_string()),
    );
    Ok(grant_id)
}

/// Parse a `serde_json::Value` (rather than a raw string) into a
/// `Vec<Constraint>`. Called by `apply_single_grant` after the outer
/// bulk-grant JSON has been decoded once. Reuses the same shape
/// `decode_constraints` supports (JSON array of `{key, value}`
/// objects); a null or missing constraints field maps to an empty
/// vector.
fn decode_constraints_from_value(
    value: &serde_json::Value,
) -> Result<Vec<crate::grant::Constraint>, String> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let arr = value
        .as_array()
        .ok_or_else(|| "constraints must be a JSON array".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let obj = entry
            .as_object()
            .ok_or_else(|| "constraint entry must be a JSON object".to_string())?;
        let key = obj
            .get("key")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "constraint missing `key` string".to_string())?;
        let val = obj
            .get("value")
            .ok_or_else(|| "constraint missing `value`".to_string())?;
        out.push(crate::grant::Constraint::new(key, val.clone()));
    }
    Ok(out)
}

/// Parse a `"kind:id"` wire-form principal string — mirrors
/// [`decode_principal`]'s inner logic but returns a `String` error
/// so the bulk-grant loop can capture it in the step-record payload
/// rather than surfacing it as a `ProcedureError`. Kept as a
/// standalone helper so a future refactor can hoist both callers
/// onto a shared parser.
fn parse_wire_principal(s: &str) -> Result<Principal, String> {
    let (kind_str, id) = s
        .split_once(':')
        .ok_or_else(|| format!("expected 'kind:id', got {s:?}"))?;
    let kind = parse_kind(kind_str).ok_or_else(|| format!("unknown kind {kind_str:?}"))?;
    if id.is_empty() {
        return Err("id must not be empty".into());
    }
    Ok(Principal::new(kind, id))
}

/// Wall-clock nanoseconds since Unix epoch — same helper the CM's
/// workflow path uses. Pre-1970 collapses to 0; overflow saturates.
fn wall_clock_ns_for_workflow() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

// ---------------------------------------------------------------------
// grant
// ---------------------------------------------------------------------

fn handle_grant(
    auth: &CapabilityAuthority,
    args: &[Value],
    ctx: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    if !(3..=4).contains(&args.len()) {
        return Err(ProcedureError::InvalidArgument(format!(
            "grant(principal, capability, constraints_json, ttl_secs?): expected 3-4 args, got {}",
            args.len()
        )));
    }
    let principal = decode_principal(&args[0], "principal")?;
    let capability = decode_capability(&args[1], "capability")?;
    let constraints = decode_constraints(&args[2], "constraints")?;
    let ttl_secs = if args.len() == 4 {
        decode_optional_u32(&args[3], "ttl_secs")?
    } else {
        None
    };

    let granted_at = auth.clock().now_unix();
    let expires_at =
        ttl_secs.map(|s| granted_at.saturating_add(u64::from(s).saturating_mul(1_000_000_000)));
    let granted_by = ctx_principal(&ctx.principal);

    let grant = Grant {
        grant_id: Uuid::now_v7(),
        principal,
        capability,
        constraints,
        expires_at,
        granted_by,
        granted_at,
        revoked_at: None,
        provenance: None,
    };

    // Store first, THEN emit — a failed put must not surface as a
    // Success audit row. On failure emit an explicit Failure event
    // (with the store error) BEFORE propagating so the audit trail
    // records the attempt. `AuditSink::record` may panic per ADR-0016;
    // that panic propagates by design — a failed audit is a failed
    // authorization operation. No `catch_unwind`; no log-and-swallow.
    if let Err(e) = auth.store().put(&grant) {
        let err_str = format!("{e:?}");
        auth.audit().record(
            AuditEvent::new(
                "wasmos.capabilities.grant.create",
                "grant-capability",
                Outcome::Failure,
            )
            .with_subject(display_principal(&grant.granted_by))
            .with_resource(format!("grant:{}", grant.grant_id))
            .with_field("principal", display_principal(&grant.principal))
            .with_field("capability", grant.capability.as_str().to_string())
            .with_field("error", err_str),
        );
        return Err(store_err_to_procedure_err(e));
    }
    auth.audit().record(
        AuditEvent::new(
            "wasmos.capabilities.grant.create",
            "grant-capability",
            Outcome::Success,
        )
        .with_subject(display_principal(&grant.granted_by))
        .with_resource(format!("grant:{}", grant.grant_id))
        .with_field("principal", display_principal(&grant.principal))
        .with_field("capability", grant.capability.as_str().to_string())
        .with_field(
            "expires-at",
            grant
                .expires_at
                .map_or_else(|| "never".to_string(), |n| n.to_string()),
        ),
    );
    // Mirror into the in-memory index.
    {
        let mut idx = auth.index.lock().map_err(poisoned)?;
        idx.insert(grant.clone());
    }
    Ok(ProcedureResult::Rows(vec![Value::String(
        grant.grant_id.to_string(),
    )]))
}

// ---------------------------------------------------------------------
// revoke
// ---------------------------------------------------------------------

fn handle_revoke(
    auth: &CapabilityAuthority,
    args: &[Value],
    ctx: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    let id = decode_single_uuid(args, "grant_id")?;
    let now = auth.clock().now_unix();
    let revoked_by = ctx_principal(&ctx.principal);
    // Load first so the Success audit row can carry the affected
    // principal + capability. The load-then-delete pair is not
    // transactional but a concurrent revoke lands the same effect
    // (a `revoked_at` stamp is idempotent-shaped) and the audit
    // record captures the attempt regardless.
    let grant = match auth.store().load(id) {
        Ok(g) => g,
        Err(StoreError::NotFound(_)) => {
            auth.audit().record(
                AuditEvent::new(
                    "wasmos.capabilities.grant.revoke",
                    "revoke-capability",
                    Outcome::Failure,
                )
                .with_subject(display_principal(&revoked_by))
                .with_resource(format!("grant:{id}"))
                .with_field("not-found", "true"),
            );
            return Err(ProcedureError::NotFound);
        }
        Err(other) => return Err(store_err_to_procedure_err(other)),
    };
    auth.store()
        .delete(id, now)
        .map_err(store_err_to_procedure_err)?;
    {
        let mut idx = auth.index.lock().map_err(poisoned)?;
        idx.revoke(id, now);
    }
    // Emit AFTER both store + index are in step so the audit trail
    // never records a revoke that partially applied.
    auth.audit().record(
        AuditEvent::new(
            "wasmos.capabilities.grant.revoke",
            "revoke-capability",
            Outcome::Success,
        )
        .with_subject(display_principal(&revoked_by))
        .with_resource(format!("grant:{id}"))
        .with_field("capability", grant.capability.as_str().to_string())
        .with_field("principal", display_principal(&grant.principal)),
    );
    Ok(ProcedureResult::Void)
}

// ---------------------------------------------------------------------
// list
// ---------------------------------------------------------------------

fn handle_list(
    auth: &CapabilityAuthority,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    // list(principal?, capability?) — both optional; positional
    // arity 0..=2. `Null` is treated as "no filter" so callers can
    // pass `(NULL, 'wasmos:...')` when the SQL parser insists on
    // filling every slot.
    let (principal_filter, cap_filter) = match args {
        [] => (None, None),
        [only] => (optional_string_filter(only, "principal")?, None),
        [p, c] => (
            optional_string_filter(p, "principal")?,
            optional_string_filter(c, "capability")?,
        ),
        _ => {
            return Err(ProcedureError::InvalidArgument(format!(
                "list(principal?, capability?): expected 0-2 args, got {}",
                args.len()
            )));
        }
    };
    let filter = GrantFilter {
        principal: principal_filter.as_deref(),
        capability: cap_filter.as_deref(),
    };
    let rows = auth
        .store()
        .list(filter)
        .map_err(store_err_to_procedure_err)?;
    let rendered: Vec<Value> = rows
        .into_iter()
        .map(|g| {
            // The row is JSON so the SqlService can flow it through
            // the `procedure-result::rows(list<value>)` shape today
            // without a per-column schema. Same convention CM uses.
            let json = serde_json::to_string(&g).unwrap_or_else(|_| "{}".into());
            Value::Json(json)
        })
        .collect();
    Ok(ProcedureResult::Rows(rendered))
}

// ---------------------------------------------------------------------
// check — Slice-S3 real match (revocation, expiry, constraints)
// ---------------------------------------------------------------------
//
// # No audit emission here — by design.
//
// `check` is invoked on every capability-gated procedure call — a
// hot-path read that would swamp the secure-log with per-invocation
// rows if audited. Denials that matter (actual authorization refusals
// during real operations) surface as `Outcome::Denied` on the
// *caller-side* event (e.g. `chronos.execution.blocked` with the
// required-capability field). The mutation surface on this crate
// (grant / revoke / sweep-expired) is what an auditor pivots on for
// grant lifecycle; `check` is a read against the same state.
//
// Do NOT add `audit().record(...)` to this handler without an ADR
// amendment — the volume delta is not additive; it is multiplicative
// on every guest call.

fn handle_check(
    auth: &CapabilityAuthority,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    if args.len() != 3 {
        return Err(ProcedureError::InvalidArgument(format!(
            "check(principal, capability, constraints_json): expected 3 args, got {}",
            args.len()
        )));
    }
    let principal = decode_principal(&args[0], "principal")?;
    let capability = decode_capability(&args[1], "capability")?;
    let constraints = decode_constraints(&args[2], "constraints")?;
    // Route through the authority helper — this is the exact
    // function S7's central check will read.
    let decision = auth.check(&principal, &capability, &constraints);
    let permitted = match &decision {
        Decision::Permit { .. } => true,
        Decision::Deny(reason) => {
            // Operator-visible INFO — the caller only sees `false`
            // (contract stays bool-only per ADR-0011), so this is
            // the only place the reason is surfaced. Kept at INFO
            // (not WARN) because a denied check is a normal
            // authorization outcome, not an error condition.
            log::info!(
                target: "wasmos::capability_authority",
                "check denied: principal={} capability={} constraints={} reason={reason}",
                display_principal(&principal),
                capability,
                constraints.len(),
            );
            false
        }
    };
    Ok(ProcedureResult::Rows(vec![Value::Bool(permitted)]))
}

/// Compact `kind:id` renderer for INFO log lines. Same wire form
/// [`decode_principal`] parses in on the way in.
fn display_principal(p: &Principal) -> String {
    let kind = match p.kind {
        PrincipalKind::Boot => "boot",
        PrincipalKind::Component => "component",
        PrincipalKind::Session => "session",
        PrincipalKind::Service => "service",
        PrincipalKind::User => "user",
    };
    format!("{kind}:{}", p.id)
}

// ---------------------------------------------------------------------
// sweep-expired — Slice-S8 TTL sweep
// ---------------------------------------------------------------------

fn handle_sweep_expired(
    auth: &CapabilityAuthority,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    if !args.is_empty() {
        return Err(ProcedureError::InvalidArgument(format!(
            "sweep-expired(): expected 0 args, got {}",
            args.len()
        )));
    }
    // Route through the authority helper so the sweep policy stays
    // in one place — the CALL surface is a thin adapter.
    let report = auth.sweep_expired().map_err(sweep_err_to_procedure_err)?;
    // Return the swept count as a scalar so operators driving the
    // CALL from SQL see `SELECT * FROM CALL wasmos.capabilities.
    // sweep-expired()` yield a single-row `result` column. The
    // `at_unix` field is deliberately not surfaced through the CALL
    // — projections (wasmos.grants.revoked_at) carry the same
    // timestamp per-grant, and stapling both fields to a scalar
    // return would break the single-column shape S8 assumes.
    Ok(ProcedureResult::Rows(vec![Value::S64(i64::from(report.swept))]))
}

fn sweep_err_to_procedure_err(e: AuthorityError) -> ProcedureError {
    match e {
        AuthorityError::Sweep(inner) => store_err_to_procedure_err(inner),
        AuthorityError::SweepPoisoned => ProcedureError::Internal(
            "capability-authority: index mutex poisoned (a prior invoke panicked)"
                .into(),
        ),
        // The other AuthorityError variants only surface from
        // open() paths; sweep_expired cannot produce them, but map
        // defensively so a future refactor cannot silently panic.
        AuthorityError::Genesis(inner) | AuthorityError::Bootstrap(inner) => {
            ProcedureError::Internal(format!(
                "capability-authority: unexpected {inner:?} from sweep"
            ))
        }
    }
}

// ---------------------------------------------------------------------
// Argument decoders.
// ---------------------------------------------------------------------

fn decode_principal(v: &Value, name: &str) -> Result<Principal, ProcedureError> {
    let s = string_arg(v, name)?;
    // "kind:id" is the wire form. Kind is kebab-case (matches the
    // serde tag on PrincipalKind).
    let (kind, id) = s.split_once(':').ok_or_else(|| {
        ProcedureError::InvalidArgument(format!(
            "{name}: expected 'kind:id', got {s:?}"
        ))
    })?;
    let kind = parse_kind(kind).ok_or_else(|| {
        ProcedureError::InvalidArgument(format!("{name}: unknown kind {kind:?}"))
    })?;
    if id.is_empty() {
        return Err(ProcedureError::InvalidArgument(format!(
            "{name}: id must not be empty"
        )));
    }
    Ok(Principal::new(kind, id))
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

fn decode_capability(v: &Value, name: &str) -> Result<CapabilityId, ProcedureError> {
    let s = string_arg(v, name)?;
    CapabilityId::new(s).map_err(|e| {
        ProcedureError::InvalidArgument(format!("{name}: {e}"))
    })
}

fn decode_constraints(v: &Value, name: &str) -> Result<Vec<Constraint>, ProcedureError> {
    // Accept either the empty string or "null" as "no constraints"
    // so operator-driven CALLs don't have to shell-escape a JSON
    // literal for the common case.
    let s = string_arg(v, name)?;
    if s.is_empty() || s == "null" {
        return Ok(Vec::new());
    }
    serde_json::from_str::<Vec<Constraint>>(&s).map_err(|e| {
        ProcedureError::InvalidArgument(format!("{name}: {e}"))
    })
}

fn decode_optional_u32(v: &Value, name: &str) -> Result<Option<u32>, ProcedureError> {
    match v {
        Value::Null => Ok(None),
        Value::S32(i) if *i >= 0 => Ok(Some(u32::try_from(*i).unwrap_or(0))),
        Value::S64(i) if *i >= 0 && *i <= i64::from(u32::MAX) => {
            Ok(Some(u32::try_from(*i).unwrap_or(0)))
        }
        Value::String(s) => {
            let parsed: u32 = s.parse().map_err(|e| {
                ProcedureError::InvalidArgument(format!("{name}: {e}"))
            })?;
            Ok(Some(parsed))
        }
        other => Err(ProcedureError::InvalidArgument(format!(
            "{name}: expected u32 or NULL, got {other:?}"
        ))),
    }
}

fn optional_string_filter(v: &Value, name: &str) -> Result<Option<String>, ProcedureError> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) if s.is_empty() => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        Value::Json(s) if s.is_empty() => Ok(None),
        Value::Json(s) => Ok(Some(s.clone())),
        other => Err(ProcedureError::InvalidArgument(format!(
            "{name}: expected string or NULL, got {other:?}"
        ))),
    }
}

fn decode_single_uuid(args: &[Value], name: &'static str) -> Result<Uuid, ProcedureError> {
    if args.len() != 1 {
        return Err(ProcedureError::InvalidArgument(format!(
            "expected 1 argument ({name}), got {}",
            args.len()
        )));
    }
    let s = string_arg(&args[0], name)?;
    Uuid::parse_str(&s)
        .map_err(|e| ProcedureError::InvalidArgument(format!("{name}: bad uuid: {e}")))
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

fn ctx_principal(raw: &str) -> Principal {
    // The InvocationContext.principal is a stringly-typed slot;
    // parse it as our wire form when possible, otherwise fall back
    // to Service(raw) so a legacy caller (Slice-11 SqlService today
    // hands a bare "session" string) still produces a well-typed
    // granted_by column rather than crashing.
    if let Some((kind, id)) = raw.split_once(':') {
        if let Some(kind) = parse_kind(kind) {
            if !id.is_empty() {
                return Principal::new(kind, id);
            }
        }
    }
    Principal::service(raw)
}

fn store_err_to_procedure_err(e: StoreError) -> ProcedureError {
    match e {
        StoreError::NotFound(_) => ProcedureError::NotFound,
        StoreError::IdConflict(id) => {
            ProcedureError::Conflict(format!("grant id conflict: {id}"))
        }
        StoreError::InvalidFilter(msg) => {
            ProcedureError::InvalidArgument(format!("filter: {msg}"))
        }
        StoreError::Codec(msg) => ProcedureError::Internal(format!("codec: {msg}")),
        StoreError::Sqlite(err) => ProcedureError::Internal(format!("sqlite: {err}")),
        StoreError::Poisoned => {
            ProcedureError::Internal("store mutex poisoned".into())
        }
        // `Io` only surfaces from `SqliteGrantStore::open(path)` at
        // authority construction time, never from a CRUD call — but
        // the enum is exhaustive so map defensively rather than
        // widen the API contract.
        StoreError::Io(err) => ProcedureError::Internal(format!("io: {err}")),
    }
}

/// Same recovery posture as the CM `poisoned` helper — refuse
/// further mutations rather than observe partial state after a
/// prior panic.
fn poisoned<T>(_e: std::sync::PoisonError<T>) -> ProcedureError {
    ProcedureError::Internal(
        "capability-authority: index mutex poisoned (a prior invoke panicked)".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authority::{CapabilityAuthority, GenesisPolicy};
    use crate::store::{GrantStore, SqliteGrantStore};
    use std::sync::Arc;
    use wasmos_sql_types::procedures::ProcedureProvider;

    fn open() -> Arc<CapabilityAuthority> {
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        Arc::new(CapabilityAuthority::open(store, GenesisPolicy::None).unwrap())
    }

    fn ctx() -> InvocationContext {
        InvocationContext {
            principal: "service:wasmos-runtime".into(),
            capabilities: vec!["wasmos:capability-authority/admin".into()],
            correlation_id: "corr-unit".into(),
            operation_id: None,
            cancel: Default::default(),
        }
    }

    #[test]
    fn grant_returns_uuidv7_and_list_sees_it() {
        let auth = open();
        let out = auth
            .invoke(
                "grant",
                &[
                    Value::String("user:alice".into()),
                    Value::String("wasmos:component-manager/load".into()),
                    Value::String("[]".into()),
                ],
                &ctx(),
            )
            .expect("grant");
        let ProcedureResult::Rows(rows) = out else {
            panic!("Rows");
        };
        assert_eq!(rows.len(), 1);
        let Value::String(id_str) = &rows[0] else {
            panic!("string");
        };
        let id = Uuid::parse_str(id_str).unwrap();
        assert_eq!(id.get_version_num(), 7);

        // list sees the grant.
        let ProcedureResult::Rows(list_rows) =
            auth.invoke("list", &[], &ctx()).unwrap()
        else {
            panic!("Rows");
        };
        assert_eq!(list_rows.len(), 1);
        let Value::Json(row) = &list_rows[0] else {
            panic!("Json");
        };
        assert!(row.contains(id_str));
        assert!(row.contains("\"kind\":\"user\""));
    }

    #[test]
    fn revoke_soft_deletes_and_list_still_sees_row() {
        let auth = open();
        let out = auth
            .invoke(
                "grant",
                &[
                    Value::String("user:bob".into()),
                    Value::String("wasmos:capability-authority/read".into()),
                    Value::String("null".into()),
                ],
                &ctx(),
            )
            .unwrap();
        let ProcedureResult::Rows(rows) = out else {
            panic!("Rows");
        };
        let Value::String(id) = &rows[0] else {
            panic!("string");
        };
        auth.invoke("revoke", &[Value::String(id.clone())], &ctx())
            .expect("revoke");
        let ProcedureResult::Rows(list_rows) =
            auth.invoke("list", &[], &ctx()).unwrap()
        else {
            panic!("Rows");
        };
        assert_eq!(list_rows.len(), 1, "soft-revoke keeps the row visible");
        let Value::Json(row) = &list_rows[0] else {
            panic!("Json");
        };
        // revoked_at must be populated post-revoke.
        assert!(
            !row.contains("\"revoked_at\":null"),
            "revoked_at must be stamped: {row}"
        );
    }

    // Slice-S3 replaces the old `check_is_bool_true_regardless_of_grants`
    // stub (S1 always-true) with three real-check cases via the CALL
    // surface: no-grant → false, grant → true, revoke → false. The
    // authority-module unit tests exercise the constraint / expiry
    // branches; here we validate the CALL-shaped bool round-trip.

    #[test]
    fn check_returns_false_when_no_grant() {
        let auth = open();
        let out = auth
            .invoke(
                "check",
                &[
                    Value::String("user:nobody".into()),
                    Value::String("wasmos:whatever/x".into()),
                    Value::String("[]".into()),
                ],
                &ctx(),
            )
            .expect("check");
        let ProcedureResult::Rows(rows) = out else {
            panic!("Rows");
        };
        assert_eq!(rows, vec![Value::Bool(false)]);
    }

    #[test]
    fn check_returns_true_after_grant_and_false_after_revoke() {
        let auth = open();
        // Grant it.
        let out = auth
            .invoke(
                "grant",
                &[
                    Value::String("user:frank".into()),
                    Value::String("wasmos:component-manager/load".into()),
                    Value::String("[]".into()),
                ],
                &ctx(),
            )
            .unwrap();
        let ProcedureResult::Rows(rows) = out else {
            panic!("Rows");
        };
        let Value::String(id) = &rows[0] else {
            panic!("string");
        };

        // check → true.
        let out = auth
            .invoke(
                "check",
                &[
                    Value::String("user:frank".into()),
                    Value::String("wasmos:component-manager/load".into()),
                    Value::String("[]".into()),
                ],
                &ctx(),
            )
            .unwrap();
        match out { ProcedureResult::Rows(rows) => assert_eq!(rows, vec![Value::Bool(true)]), other => panic!("expected Rows, got {other:?}") }

        // Revoke it.
        auth.invoke("revoke", &[Value::String(id.clone())], &ctx())
            .unwrap();

        // check → false.
        let out = auth
            .invoke(
                "check",
                &[
                    Value::String("user:frank".into()),
                    Value::String("wasmos:component-manager/load".into()),
                    Value::String("[]".into()),
                ],
                &ctx(),
            )
            .unwrap();
        match out { ProcedureResult::Rows(rows) => assert_eq!(rows, vec![Value::Bool(false)]), other => panic!("expected Rows, got {other:?}") }
    }

    #[test]
    fn check_returns_false_when_constraints_dont_match() {
        let auth = open();
        // Seed a constrained grant.
        auth.invoke(
            "grant",
            &[
                Value::String("user:gina".into()),
                Value::String("wasmos:component-manager/instantiate".into()),
                Value::String(
                    serde_json::json!([{"key":"env","value":"prod"}]).to_string(),
                ),
            ],
            &ctx(),
        )
        .unwrap();

        // Ask with staging → false.
        let out = auth
            .invoke(
                "check",
                &[
                    Value::String("user:gina".into()),
                    Value::String("wasmos:component-manager/instantiate".into()),
                    Value::String(
                        serde_json::json!([{"key":"env","value":"staging"}]).to_string(),
                    ),
                ],
                &ctx(),
            )
            .unwrap();
        match out { ProcedureResult::Rows(rows) => assert_eq!(rows, vec![Value::Bool(false)]), other => panic!("expected Rows, got {other:?}") }

        // Ask with prod → true.
        let out = auth
            .invoke(
                "check",
                &[
                    Value::String("user:gina".into()),
                    Value::String("wasmos:component-manager/instantiate".into()),
                    Value::String(
                        serde_json::json!([{"key":"env","value":"prod"}]).to_string(),
                    ),
                ],
                &ctx(),
            )
            .unwrap();
        match out { ProcedureResult::Rows(rows) => assert_eq!(rows, vec![Value::Bool(true)]), other => panic!("expected Rows, got {other:?}") }
    }

    #[test]
    fn ttl_secs_populates_expires_at() {
        let auth = open();
        let out = auth
            .invoke(
                "grant",
                &[
                    Value::String("user:carol".into()),
                    Value::String("wasmos:component-manager/read".into()),
                    Value::String("[]".into()),
                    Value::S32(60),
                ],
                &ctx(),
            )
            .unwrap();
        let ProcedureResult::Rows(rows) = out else {
            panic!("Rows");
        };
        let Value::String(id_str) = &rows[0] else {
            panic!("string");
        };
        let id = Uuid::parse_str(id_str).unwrap();
        let loaded = auth.store().load(id).unwrap();
        assert!(
            loaded.expires_at.is_some(),
            "ttl_secs must populate expires_at"
        );
    }

    #[test]
    fn grant_rejects_bad_capability_grammar() {
        let auth = open();
        let err = auth
            .invoke(
                "grant",
                &[
                    Value::String("user:alice".into()),
                    Value::String("has whitespace".into()),
                    Value::String("[]".into()),
                ],
                &ctx(),
            )
            .expect_err("must reject whitespace in capability");
        assert!(matches!(err, ProcedureError::InvalidArgument(_)), "{err:?}");
    }

    #[test]
    fn list_filter_by_capability() {
        let auth = open();
        for (who, cap) in [
            ("user:alice", "wasmos:component-manager/load"),
            ("user:bob", "wasmos:component-manager/load"),
            ("user:alice", "wasmos:capability-authority/admin"),
        ] {
            auth.invoke(
                "grant",
                &[
                    Value::String(who.into()),
                    Value::String(cap.into()),
                    Value::String("[]".into()),
                ],
                &ctx(),
            )
            .unwrap();
        }
        let ProcedureResult::Rows(rows) = auth
            .invoke(
                "list",
                &[
                    Value::Null,
                    Value::String("wasmos:component-manager/load".into()),
                ],
                &ctx(),
            )
            .unwrap()
        else {
            panic!("Rows");
        };
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn revoke_missing_reports_not_found() {
        let auth = open();
        let missing = Uuid::now_v7().to_string();
        let err = auth
            .invoke("revoke", &[Value::String(missing)], &ctx())
            .expect_err("must be not-found");
        assert_eq!(err, ProcedureError::NotFound);
    }

    #[test]
    fn unknown_procedure_is_not_found() {
        let auth = open();
        let err = auth
            .invoke("nope", &[], &ctx())
            .expect_err("unknown must NotFound");
        assert_eq!(err, ProcedureError::NotFound);
    }

    // ---- Slice-S8 sweep-expired CALL surface -------------------------

    #[test]
    fn sweep_expired_from_invoke_returns_swept_count_scalar() {
        // Grant a 1s-TTL cap, then invoke sweep-expired through the
        // CALL surface — because grant() reads granted_at from
        // SystemClock, the grant is guaranteed to expire in the past
        // by the time we invoke the sweep from wall-clock (test
        // waits are unnecessary — SystemClock advances between the
        // two calls and the sweep's `now` far exceeds `granted_at +
        // 1s` for any granted-at prior to 2554).
        let auth = open();
        auth.invoke(
            "grant",
            &[
                Value::String("user:sam".into()),
                Value::String("wasmos:component-manager/load".into()),
                Value::String("[]".into()),
                Value::S32(0),
            ],
            &ctx(),
        )
        .expect("grant with 0s TTL");

        // ttl=0 → expires_at = granted_at (immediately expired by
        // the `exp <= now` rule since now advances past granted_at).
        // Any subsequent wall-clock read from SystemClock will trip
        // the sweep condition.
        let out = auth
            .invoke("sweep-expired", &[], &ctx())
            .expect("sweep-expired");
        let rows = match out {
            ProcedureResult::Rows(r) => r,
            other => panic!("expected Rows, got {other:?}"),
        };
        assert_eq!(rows.len(), 1, "one-row scalar shape");
        match &rows[0] {
            Value::S64(n) => {
                assert_eq!(*n, 1, "one grant with ttl=0 should be swept");
            }
            other => panic!("sweep-expired must return S64, got {other:?}"),
        }
    }

    #[test]
    fn sweep_expired_rejects_extra_arguments() {
        let auth = open();
        let err = auth
            .invoke("sweep-expired", &[Value::S32(1)], &ctx())
            .expect_err("must reject non-zero arity");
        assert!(
            matches!(err, ProcedureError::InvalidArgument(_)),
            "unexpected error: {err:?}"
        );
    }

    // ---- ADR-0016 audit emission (grant/revoke/sweep) ----------------
    //
    // Threads an `Arc<RecorderSink>` through
    // `CapabilityAuthority::open_with_audit` and asserts on the exact
    // shape of the events emitted at each mutation boundary. `check`
    // is exercised separately as a regression guard — a future change
    // that adds emission there would swamp the audit log on every
    // capability-gated procedure call, so the test pins the "zero
    // events from check" invariant explicitly.

    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex as StdMutex;
    use wasmos_audit::{AuditEvent, AuditId, AuditSink, Outcome};

    #[derive(Debug, Default)]
    struct RecorderSink {
        events: StdMutex<Vec<AuditEvent>>,
    }
    impl RecorderSink {
        fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }
        fn events(&self) -> Vec<AuditEvent> {
            self.events.lock().unwrap().clone()
        }
    }
    impl AuditSink for RecorderSink {
        fn record(&self, event: AuditEvent) -> AuditId {
            self.events.lock().unwrap().push(event);
            vec![0u8; 32]
        }
    }

    #[derive(Debug, Default)]
    struct TestClock(AtomicU64);
    impl TestClock {
        fn at(t: u64) -> Arc<Self> {
            Arc::new(Self(AtomicU64::new(t)))
        }
        fn set(&self, t: u64) {
            self.0.store(t, Ordering::SeqCst);
        }
    }
    impl crate::authority::Clock for TestClock {
        fn now_unix(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn open_with_recorder() -> (Arc<CapabilityAuthority>, Arc<RecorderSink>) {
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let sink = RecorderSink::new();
        let auth = Arc::new(
            CapabilityAuthority::open_with_audit(
                store,
                GenesisPolicy::None,
                sink.clone(),
            )
            .unwrap(),
        );
        (auth, sink)
    }

    fn field(event: &AuditEvent, key: &str) -> Option<String> {
        event
            .fields
            .iter()
            .find(|f| f.key == key)
            .map(|f| f.value.clone())
    }

    #[test]
    fn grant_success_emits_one_audit_event_with_expected_shape() {
        let (auth, sink) = open_with_recorder();
        let out = auth
            .invoke(
                "grant",
                &[
                    Value::String("user:alice".into()),
                    Value::String("wasmos:component-manager/load".into()),
                    Value::String("[]".into()),
                ],
                &ctx(),
            )
            .expect("grant");
        let ProcedureResult::Rows(rows) = out else {
            panic!("Rows");
        };
        let Value::String(id_str) = &rows[0] else {
            panic!("string");
        };

        let events = sink.events();
        assert_eq!(events.len(), 1, "exactly one audit event per grant");
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.capabilities.grant.create");
        assert_eq!(e.action, "grant-capability");
        assert_eq!(e.outcome, Outcome::Success);
        // Subject = caller (granted_by). ctx() sets principal to
        // "service:wasmos-runtime" and the handler re-parses that
        // through ctx_principal + display_principal.
        assert_eq!(e.subject.as_deref(), Some("service:wasmos-runtime"));
        assert_eq!(e.resource.as_deref(), Some(&*format!("grant:{id_str}")));
        assert_eq!(field(e, "principal").as_deref(), Some("user:alice"));
        assert_eq!(
            field(e, "capability").as_deref(),
            Some("wasmos:component-manager/load"),
        );
        // No ttl → expires-at reads "never".
        assert_eq!(field(e, "expires-at").as_deref(), Some("never"));
    }

    #[test]
    fn grant_with_ttl_emits_numeric_expires_at() {
        let (auth, sink) = open_with_recorder();
        auth.invoke(
            "grant",
            &[
                Value::String("user:carol".into()),
                Value::String("wasmos:component-manager/read".into()),
                Value::String("[]".into()),
                Value::S32(60),
            ],
            &ctx(),
        )
        .expect("grant with ttl");
        let events = sink.events();
        assert_eq!(events.len(), 1);
        let expires = field(&events[0], "expires-at").expect("expires-at");
        assert_ne!(expires, "never", "ttl_secs must produce a numeric value");
        // Not asserting the exact nanoseconds (SystemClock-derived);
        // shape check + parseable-as-u64 is the pinned contract.
        expires
            .parse::<u64>()
            .expect("expires-at must be a u64 string");
    }

    #[test]
    fn revoke_success_emits_one_audit_event_with_expected_shape() {
        let (auth, sink) = open_with_recorder();
        // Seed a grant, then discard its audit row so the revoke
        // assertion isolates the second event cleanly.
        let out = auth
            .invoke(
                "grant",
                &[
                    Value::String("user:bob".into()),
                    Value::String("wasmos:capability-authority/read".into()),
                    Value::String("null".into()),
                ],
                &ctx(),
            )
            .unwrap();
        let ProcedureResult::Rows(rows) = out else {
            panic!("Rows");
        };
        let Value::String(id) = &rows[0] else {
            panic!("string");
        };
        // Sanity: grant produced its Success row.
        assert_eq!(sink.events().len(), 1);

        auth.invoke("revoke", &[Value::String(id.clone())], &ctx())
            .expect("revoke");

        let events = sink.events();
        assert_eq!(events.len(), 2, "grant + revoke should each emit once");
        let e = &events[1];
        assert_eq!(e.kind, "wasmos.capabilities.grant.revoke");
        assert_eq!(e.action, "revoke-capability");
        assert_eq!(e.outcome, Outcome::Success);
        assert_eq!(e.subject.as_deref(), Some("service:wasmos-runtime"));
        assert_eq!(e.resource.as_deref(), Some(&*format!("grant:{id}")));
        assert_eq!(
            field(e, "capability").as_deref(),
            Some("wasmos:capability-authority/read"),
        );
        assert_eq!(field(e, "principal").as_deref(), Some("user:bob"));
    }

    #[test]
    fn revoke_missing_grant_emits_failure_with_not_found_field() {
        let (auth, sink) = open_with_recorder();
        let missing = Uuid::now_v7().to_string();
        let err = auth
            .invoke("revoke", &[Value::String(missing.clone())], &ctx())
            .expect_err("revoke on unknown id must be NotFound");
        assert_eq!(err, ProcedureError::NotFound);

        let events = sink.events();
        assert_eq!(events.len(), 1, "even a not-found revoke leaves a trail");
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.capabilities.grant.revoke");
        assert_eq!(e.outcome, Outcome::Failure);
        assert_eq!(e.resource.as_deref(), Some(&*format!("grant:{missing}")));
        assert_eq!(field(e, "not-found").as_deref(), Some("true"));
    }

    #[test]
    fn sweep_expired_emits_one_summary_event_with_swept_count() {
        // Three grants at ttl=1s (from the SystemClock at grant time)
        // — the sweep_expired call reads the SystemClock again which
        // has advanced past every expires_at, so all three are swept
        // in a single pass.
        let (auth, sink) = open_with_recorder();
        for who in ["user:a", "user:b", "user:c"] {
            auth.invoke(
                "grant",
                &[
                    Value::String(who.into()),
                    Value::String("wasmos:component-manager/load".into()),
                    Value::String("[]".into()),
                    Value::S32(0),
                ],
                &ctx(),
            )
            .unwrap();
        }
        // Three grant-create audit rows so far.
        assert_eq!(sink.events().len(), 3, "one audit row per grant");

        auth.invoke("sweep-expired", &[], &ctx())
            .expect("sweep-expired");

        let events = sink.events();
        assert_eq!(
            events.len(),
            4,
            "sweep-expired emits exactly one summary event, not one per swept grant",
        );
        let e = events.last().unwrap();
        assert_eq!(e.kind, "wasmos.capabilities.grant.sweep");
        assert_eq!(e.action, "sweep-expired");
        assert_eq!(e.outcome, Outcome::Success);
        assert_eq!(
            e.subject.as_deref(),
            Some("wasmos.capability-authority.sweep"),
        );
        assert_eq!(
            field(e, "swept-count").as_deref(),
            Some("3"),
            "swept-count must reflect the exact number of grants soft-revoked in the pass",
        );
        // now-ns is present + parseable — value depends on SystemClock.
        field(e, "now-ns")
            .expect("now-ns field")
            .parse::<u64>()
            .expect("now-ns is u64");
    }

    #[test]
    fn sweep_expired_empty_pass_still_emits_one_success_event() {
        // A sweep with nothing to do still emits — operators pivot on
        // sweep cadence as a liveness signal.
        let (auth, sink) = open_with_recorder();
        auth.invoke("sweep-expired", &[], &ctx())
            .expect("sweep-expired");
        let events = sink.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "wasmos.capabilities.grant.sweep");
        assert_eq!(events[0].outcome, Outcome::Success);
        assert_eq!(field(&events[0], "swept-count").as_deref(), Some("0"));
    }

    #[test]
    fn check_invocation_emits_zero_audit_events() {
        // Regression guard for the "check does not emit" invariant in
        // the handle_check doc-comment. Emitting here would swamp the
        // audit log on every capability-gated procedure call.
        let (auth, sink) = open_with_recorder();
        // Seed a grant (produces 1 audit row) so check has a positive
        // path AND a negative path to walk.
        auth.invoke(
            "grant",
            &[
                Value::String("user:dave".into()),
                Value::String("wasmos:component-manager/load".into()),
                Value::String("[]".into()),
            ],
            &ctx(),
        )
        .unwrap();
        assert_eq!(sink.events().len(), 1, "seed grant emits one event");

        // Positive check (permit) — must not emit.
        auth.invoke(
            "check",
            &[
                Value::String("user:dave".into()),
                Value::String("wasmos:component-manager/load".into()),
                Value::String("[]".into()),
            ],
            &ctx(),
        )
        .unwrap();
        // Negative check (deny) — must not emit either.
        auth.invoke(
            "check",
            &[
                Value::String("user:nobody".into()),
                Value::String("wasmos:whatever/x".into()),
                Value::String("[]".into()),
            ],
            &ctx(),
        )
        .unwrap();

        assert_eq!(
            sink.events().len(),
            1,
            "check must not emit — regression guard for the ADR-0016 volume budget",
        );
    }

    #[test]
    fn grant_and_revoke_share_grant_id_resource() {
        // Threading check: the resource strings of the grant + revoke
        // events for the same grant_id must match, so an auditor can
        // reconstruct a grant's lifecycle by filtering on `resource`.
        let (auth, sink) = open_with_recorder();
        let out = auth
            .invoke(
                "grant",
                &[
                    Value::String("user:eve".into()),
                    Value::String("wasmos:component-manager/load".into()),
                    Value::String("[]".into()),
                ],
                &ctx(),
            )
            .unwrap();
        let ProcedureResult::Rows(rows) = out else {
            panic!("Rows");
        };
        let Value::String(id) = &rows[0] else {
            panic!("string");
        };
        auth.invoke("revoke", &[Value::String(id.clone())], &ctx())
            .unwrap();

        let events = sink.events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].resource, events[1].resource);
        assert_eq!(events[0].resource.as_deref(), Some(&*format!("grant:{id}")));
    }

    #[test]
    fn open_with_clock_and_audit_wires_both_dependencies() {
        // Sanity for the full-fidelity constructor: injected clock is
        // observable through granted_at / expires_at (via the emitted
        // audit row's expires-at field), and the injected sink
        // receives the event.
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let sink = RecorderSink::new();
        let clock = TestClock::at(1_000_000);
        let auth = Arc::new(
            CapabilityAuthority::open_with_clock_and_audit(
                store,
                GenesisPolicy::None,
                clock.clone(),
                sink.clone(),
            )
            .expect("open"),
        );
        auth.invoke(
            "grant",
            &[
                Value::String("user:frank".into()),
                Value::String("wasmos:component-manager/load".into()),
                Value::String("[]".into()),
                Value::S32(1),
            ],
            &ctx(),
        )
        .unwrap();
        let events = sink.events();
        assert_eq!(events.len(), 1);
        let expires = field(&events[0], "expires-at").unwrap();
        // granted_at = 1_000_000, ttl = 1s = 1_000_000_000 ns, so
        // expires_at = 1_001_000_000. Test-clock injection reaches
        // through the audit event.
        assert_eq!(expires, "1001000000");
        // Advance clock past expiry and sweep — the swept-count
        // reflects it.
        clock.set(2_000_000_000);
        auth.invoke("sweep-expired", &[], &ctx()).unwrap();
        let events = sink.events();
        let sweep = events.last().unwrap();
        assert_eq!(sweep.kind, "wasmos.capabilities.grant.sweep");
        assert_eq!(field(sweep, "swept-count").as_deref(), Some("1"));
        assert_eq!(field(sweep, "now-ns").as_deref(), Some("2000000000"));
    }
}
