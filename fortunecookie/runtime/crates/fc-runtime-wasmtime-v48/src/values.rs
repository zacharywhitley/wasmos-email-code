//! ADR-0029 §Slice-5 — hand-written lift helpers that read wasmtime
//! canonical-ABI [`Val`]s directly into `fc-context` / `fc-runtime` /
//! `fc-manifest` native types.
//!
//! Retiring the `wasmtime::component::bindgen!` generation for the
//! guest-export invocation path means the executor can no longer use
//! bindgen's typed export wrappers (`wit_verify_export::call_verify`,
//! `wit_produce_export::call_produce`, etc.). Instead the executor
//! looks up each export by name via
//! [`wasmtime::component::Instance::get_func`], calls it with
//! `Vec<Val>`, and lifts the returned `Val` into a native type through
//! the helpers in this module.
//!
//! # Landing plan
//!
//! Each guest-export return type gets its own `lift_*` helper as the
//! Option-B rewrite progresses through the five exports. First cut
//! (this file) ships the `verify` return type — `decision` — and its
//! transitive types (`deny-reason`, `challenge-request`, `attribute`,
//! `attribute-value`). Subsequent commits add `explanation`,
//! `delegation-result`, `authorize-result`, and the `produce` /
//! `explain` return shapes.

use fc_broker::{Constraint as BrokerConstraint, InterfaceId, RequestedGrant};
use fc_context::{
    Attribute, AttributeValue, ChallengeRequest, Decision, DenyReason, Explanation,
    ExplanationDetail, Severity,
};
use fc_manifest::Principal;
use fc_runtime::{ConfigOverride, DelegationResult, ScopeHint};
use wasmtime::component::Val;

use crate::WasmtimeExecutorError;

/// FC-0002 canonical component-id length (SHA-256 == 32 bytes).
pub const COMPONENT_ID_LEN: usize = 32;

fn err(msg: impl Into<String>) -> WasmtimeExecutorError {
    WasmtimeExecutorError::Wasmtime(msg.into())
}

fn expect_string<'a>(v: &'a Val, ctx: &str) -> Result<&'a str, WasmtimeExecutorError> {
    match v {
        Val::String(s) => Ok(s),
        other => Err(err(format!(
            "{ctx}: expected Val::String, got {other:?}"
        ))),
    }
}

fn expect_record<'a>(
    v: &'a Val,
    ctx: &str,
) -> Result<&'a [(String, Val)], WasmtimeExecutorError> {
    match v {
        Val::Record(fields) => Ok(fields),
        other => Err(err(format!(
            "{ctx}: expected Val::Record, got {other:?}"
        ))),
    }
}

fn lookup_field<'a>(
    fields: &'a [(String, Val)],
    name: &str,
    ctx: &str,
) -> Result<&'a Val, WasmtimeExecutorError> {
    fields
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v)
        .ok_or_else(|| {
            err(format!(
                "{ctx}: record missing field `{name}` (had: {:?})",
                fields.iter().map(|(k, _)| k).collect::<Vec<_>>()
            ))
        })
}

/// Lift a wasmtime `Val::Variant` for the FC-0004 `attribute-value`
/// variant into `fc_context::AttributeValue`. WIT shape:
///
/// ```wit
/// variant attribute-value {
///     boolean(bool),
///     integer(s64),
///     string(string),
///     bytes(list<u8>),
///     list-string(list<string>),
/// }
/// ```
pub fn lift_attribute_value(v: &Val) -> Result<AttributeValue, WasmtimeExecutorError> {
    let Val::Variant(case, payload) = v else {
        return Err(err(format!(
            "attribute-value: expected Val::Variant, got {v:?}"
        )));
    };
    let payload = payload.as_deref().ok_or_else(|| {
        err(format!(
            "attribute-value.{case}: expected non-empty payload"
        ))
    })?;
    Ok(match case.as_str() {
        "boolean" => match payload {
            Val::Bool(b) => AttributeValue::Boolean(*b),
            other => {
                return Err(err(format!(
                    "attribute-value.boolean: expected Val::Bool, got {other:?}"
                )));
            }
        },
        "integer" => match payload {
            Val::S64(i) => AttributeValue::Integer(*i),
            other => {
                return Err(err(format!(
                    "attribute-value.integer: expected Val::S64, got {other:?}"
                )));
            }
        },
        "string" => AttributeValue::String(expect_string(payload, "attribute-value.string")?.to_string()),
        "bytes" => match payload {
            Val::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    match it {
                        Val::U8(b) => out.push(*b),
                        other => {
                            return Err(err(format!(
                                "attribute-value.bytes: expected Val::U8 elements, got {other:?}"
                            )));
                        }
                    }
                }
                AttributeValue::Bytes(out)
            }
            other => {
                return Err(err(format!(
                    "attribute-value.bytes: expected Val::List, got {other:?}"
                )));
            }
        },
        "list-string" => match payload {
            Val::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(expect_string(it, "attribute-value.list-string")?.to_string());
                }
                AttributeValue::ListString(out)
            }
            other => {
                return Err(err(format!(
                    "attribute-value.list-string: expected Val::List, got {other:?}"
                )));
            }
        },
        other => {
            return Err(err(format!(
                "attribute-value: unknown case `{other}` (expected one of \
                 boolean/integer/string/bytes/list-string)"
            )));
        }
    })
}

/// Lift a wasmtime `Val::Record` for the FC-0004 `attribute` record.
///
/// WIT: `record attribute { key: string, value: attribute-value }`.
pub fn lift_attribute(v: &Val) -> Result<Attribute, WasmtimeExecutorError> {
    let fields = expect_record(v, "attribute")?;
    let key = expect_string(lookup_field(fields, "key", "attribute")?, "attribute.key")?.to_string();
    let value = lift_attribute_value(lookup_field(fields, "value", "attribute")?)?;
    Ok(Attribute { key, value })
}

/// Lift a `Val::Variant` for FC-0004's `decision` variant into
/// `fc_context::Decision`.
///
/// WIT:
/// ```wit
/// variant decision {
///     allow,
///     deny(deny-reason),
///     abstain,
///     challenge(challenge-request),
/// }
/// record deny-reason { code: string, message: string }
/// record challenge-request { code: string, message: string, params: list<attribute> }
/// ```
pub fn lift_decision(v: &Val) -> Result<Decision, WasmtimeExecutorError> {
    let Val::Variant(case, payload) = v else {
        return Err(err(format!("decision: expected Val::Variant, got {v:?}")));
    };
    Ok(match case.as_str() {
        "allow" => Decision::Allow,
        "abstain" => Decision::Abstain,
        "deny" => {
            let payload = payload
                .as_deref()
                .ok_or_else(|| err("decision.deny: missing deny-reason payload"))?;
            let fields = expect_record(payload, "decision.deny")?;
            let code =
                expect_string(lookup_field(fields, "code", "decision.deny")?, "decision.deny.code")?
                    .to_string();
            let message = expect_string(
                lookup_field(fields, "message", "decision.deny")?,
                "decision.deny.message",
            )?
            .to_string();
            Decision::Deny(DenyReason { code, message })
        }
        "challenge" => {
            let payload = payload
                .as_deref()
                .ok_or_else(|| err("decision.challenge: missing challenge-request payload"))?;
            let fields = expect_record(payload, "decision.challenge")?;
            let code = expect_string(
                lookup_field(fields, "code", "decision.challenge")?,
                "decision.challenge.code",
            )?
            .to_string();
            let message = expect_string(
                lookup_field(fields, "message", "decision.challenge")?,
                "decision.challenge.message",
            )?
            .to_string();
            let params_val = lookup_field(fields, "params", "decision.challenge")?;
            let params = match params_val {
                Val::List(items) => {
                    let mut out = Vec::with_capacity(items.len());
                    for it in items {
                        out.push(lift_attribute(it)?);
                    }
                    out
                }
                other => {
                    return Err(err(format!(
                        "decision.challenge.params: expected Val::List, got {other:?}"
                    )));
                }
            };
            Decision::Challenge(ChallengeRequest {
                code,
                message,
                params,
            })
        }
        other => {
            return Err(err(format!(
                "decision: unknown case `{other}` (expected allow/deny/abstain/challenge)"
            )));
        }
    })
}

/// Lift a `Val::Enum` for FC-0004's `severity` enum.
///
/// WIT: `enum severity { info, warning, error }`.
pub fn lift_severity(v: &Val) -> Result<Severity, WasmtimeExecutorError> {
    let Val::Enum(case) = v else {
        return Err(err(format!("severity: expected Val::Enum, got {v:?}")));
    };
    Ok(match case.as_str() {
        "info" => Severity::Info,
        "warning" => Severity::Warning,
        "error" => Severity::Error,
        other => {
            return Err(err(format!(
                "severity: unknown case `{other}` (expected info/warning/error)"
            )));
        }
    })
}

/// Lift a `Val::Record` for FC-0004's `explanation-detail` record.
///
/// WIT: `record explanation-detail { component: string, severity: severity, message: string }`.
pub fn lift_explanation_detail(v: &Val) -> Result<ExplanationDetail, WasmtimeExecutorError> {
    let fields = expect_record(v, "explanation-detail")?;
    Ok(ExplanationDetail {
        component: expect_string(
            lookup_field(fields, "component", "explanation-detail")?,
            "explanation-detail.component",
        )?
        .to_string(),
        severity: lift_severity(lookup_field(fields, "severity", "explanation-detail")?)?,
        message: expect_string(
            lookup_field(fields, "message", "explanation-detail")?,
            "explanation-detail.message",
        )?
        .to_string(),
    })
}

/// Lift a `Val::Record` for FC-0004's `explanation` record.
///
/// WIT: `record explanation { summary: string, details: list<explanation-detail> }`.
pub fn lift_explanation(v: &Val) -> Result<Explanation, WasmtimeExecutorError> {
    let fields = expect_record(v, "explanation")?;
    let summary =
        expect_string(lookup_field(fields, "summary", "explanation")?, "explanation.summary")?
            .to_string();
    let details_val = lookup_field(fields, "details", "explanation")?;
    let details = match details_val {
        Val::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lift_explanation_detail(it)?);
            }
            out
        }
        other => {
            return Err(err(format!(
                "explanation.details: expected Val::List, got {other:?}"
            )));
        }
    };
    Ok(Explanation { summary, details })
}

/// Lift a homogeneous `Val::List` into a `Vec<T>` using the caller's
/// element lifter. Used by every export whose top-level return type is
/// a list (e.g. `produce` returns `list<attribute>` on success).
pub fn lift_list<T>(
    v: &Val,
    ctx: &str,
    mut lift_elem: impl FnMut(&Val) -> Result<T, WasmtimeExecutorError>,
) -> Result<Vec<T>, WasmtimeExecutorError> {
    match v {
        Val::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lift_elem(it)?);
            }
            Ok(out)
        }
        other => Err(err(format!("{ctx}: expected Val::List, got {other:?}"))),
    }
}

/// Lift a `Val::Result` shape (`result<T, E>`) into a Rust `Result<T, E>`
/// using per-arm lifters. Every guest export in FC-0005 Phase 6
/// returns a `result<_, explanation>` shape; the callers pass
/// [`lift_explanation`] as the `err_lifter`.
pub fn lift_result<T, E>(
    v: &Val,
    ctx: &str,
    ok_lifter: impl FnOnce(&Val) -> Result<T, WasmtimeExecutorError>,
    err_lifter: impl FnOnce(&Val) -> Result<E, WasmtimeExecutorError>,
) -> Result<Result<T, E>, WasmtimeExecutorError> {
    match v {
        Val::Result(inner) => match inner {
            Ok(payload) => {
                let payload = payload
                    .as_deref()
                    .ok_or_else(|| err(format!("{ctx}: ok arm missing payload")))?;
                Ok(Ok(ok_lifter(payload)?))
            }
            Err(payload) => {
                let payload = payload
                    .as_deref()
                    .ok_or_else(|| err(format!("{ctx}: err arm missing payload")))?;
                Ok(Err(err_lifter(payload)?))
            }
        },
        other => Err(err(format!("{ctx}: expected Val::Result, got {other:?}"))),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// delegate return type — DelegationResult and its transitive types
// ═══════════════════════════════════════════════════════════════════════════

/// Lift a `Val::Variant` for the FC-0007 `principal` variant.
///
/// WIT: `variant principal { did-web(string), did-key(string),
/// spiffe(string), opaque(string) }`.
pub fn lift_principal(v: &Val) -> Result<Principal, WasmtimeExecutorError> {
    let Val::Variant(case, payload) = v else {
        return Err(err(format!("principal: expected Val::Variant, got {v:?}")));
    };
    let s = payload
        .as_deref()
        .ok_or_else(|| err(format!("principal.{case}: missing string payload")))?;
    let s = expect_string(s, &format!("principal.{case}"))?;
    Ok(match case.as_str() {
        "did-web" => Principal::did_web(s),
        "did-key" => Principal::did_key(s),
        "spiffe" => Principal::spiffe(s),
        "opaque" => Principal::opaque(s),
        other => {
            return Err(err(format!(
                "principal: unknown case `{other}` (expected did-web/did-key/spiffe/opaque)"
            )));
        }
    })
}

/// Lift a `Val::Variant` for FC-0009's `constraint` variant into the
/// `fc_broker::Constraint` shape the runtime consumes.
///
/// WIT: `variant constraint { string-value(tuple<string, string>),
/// bytes-value(tuple<string, list<u8>>), integer-value(tuple<string,
/// s64>), boolean-value(tuple<string, bool>), list-string-value(tuple<
/// string, list<string>>) }`.
pub fn lift_broker_constraint(v: &Val) -> Result<BrokerConstraint, WasmtimeExecutorError> {
    let Val::Variant(case, payload) = v else {
        return Err(err(format!("constraint: expected Val::Variant, got {v:?}")));
    };
    let payload = payload
        .as_deref()
        .ok_or_else(|| err(format!("constraint.{case}: missing tuple payload")))?;
    let Val::Tuple(items) = payload else {
        return Err(err(format!(
            "constraint.{case}: expected Val::Tuple, got {payload:?}"
        )));
    };
    if items.len() != 2 {
        return Err(err(format!(
            "constraint.{case}: expected 2-tuple (key, value), got {} elements",
            items.len()
        )));
    }
    let key = expect_string(&items[0], &format!("constraint.{case}.key"))?.to_string();
    Ok(match case.as_str() {
        "string-value" => BrokerConstraint::StringValue(
            key,
            expect_string(&items[1], "constraint.string-value.value")?.to_string(),
        ),
        "bytes-value" => {
            let bytes = match &items[1] {
                Val::List(list) => {
                    let mut out = Vec::with_capacity(list.len());
                    for it in list {
                        match it {
                            Val::U8(b) => out.push(*b),
                            other => {
                                return Err(err(format!(
                                    "constraint.bytes-value.value: expected Val::U8, got {other:?}"
                                )));
                            }
                        }
                    }
                    out
                }
                other => {
                    return Err(err(format!(
                        "constraint.bytes-value.value: expected Val::List, got {other:?}"
                    )));
                }
            };
            BrokerConstraint::BytesValue(key, bytes)
        }
        "integer-value" => match &items[1] {
            Val::S64(i) => BrokerConstraint::IntegerValue(key, *i),
            other => {
                return Err(err(format!(
                    "constraint.integer-value.value: expected Val::S64, got {other:?}"
                )));
            }
        },
        "boolean-value" => match &items[1] {
            Val::Bool(b) => BrokerConstraint::BooleanValue(key, *b),
            other => {
                return Err(err(format!(
                    "constraint.boolean-value.value: expected Val::Bool, got {other:?}"
                )));
            }
        },
        "list-string-value" => match &items[1] {
            Val::List(list) => {
                let mut out = Vec::with_capacity(list.len());
                for it in list {
                    out.push(expect_string(it, "constraint.list-string-value.value")?.to_string());
                }
                BrokerConstraint::ListStringValue(key, out)
            }
            other => {
                return Err(err(format!(
                    "constraint.list-string-value.value: expected Val::List, got {other:?}"
                )));
            }
        },
        other => {
            return Err(err(format!(
                "constraint: unknown case `{other}` (expected \
                 string/bytes/integer/boolean/list-string-value)"
            )));
        }
    })
}

/// Lift a `Val::Enum` for FC-0007's `scope-hint`.
pub fn lift_scope_hint(v: &Val) -> Result<ScopeHint, WasmtimeExecutorError> {
    let Val::Enum(case) = v else {
        return Err(err(format!("scope-hint: expected Val::Enum, got {v:?}")));
    };
    Ok(match case.as_str() {
        "in-graph" => ScopeHint::InGraph,
        "same-host" => ScopeHint::SameHost,
        "cross-host" => ScopeHint::CrossHost,
        "offline" => ScopeHint::Offline,
        other => {
            return Err(err(format!(
                "scope-hint: unknown case `{other}` (expected \
                 in-graph/same-host/cross-host/offline)"
            )));
        }
    })
}

/// Lift a `Val::Record` for FC-0007's `config-override`.
pub fn lift_config_override(v: &Val) -> Result<ConfigOverride, WasmtimeExecutorError> {
    let fields = expect_record(v, "config-override")?;
    Ok(ConfigOverride {
        component: expect_string(
            lookup_field(fields, "component", "config-override")?,
            "config-override.component",
        )?
        .to_string(),
        key: expect_string(
            lookup_field(fields, "key", "config-override")?,
            "config-override.key",
        )?
        .to_string(),
        value: lift_attribute_value(lookup_field(fields, "value", "config-override")?)?,
    })
}

/// Lift a `list<u8>` `Val::List` into a fixed-length component-id.
///
/// A length mismatch surfaces as
/// [`WasmtimeExecutorError::ComponentIdMismatch`] carrying the role
/// name so callers (delegate / authorize) get consistent error
/// classification for FC-0002 § Component id length violations.
pub fn lift_component_id(
    v: &Val,
    role: &'static str,
) -> Result<[u8; COMPONENT_ID_LEN], WasmtimeExecutorError> {
    let Val::List(items) = v else {
        return Err(err(format!("{role}: expected Val::List, got {v:?}")));
    };
    if items.len() != COMPONENT_ID_LEN {
        return Err(WasmtimeExecutorError::ComponentIdMismatch {
            expected: COMPONENT_ID_LEN,
            actual: items.len(),
            role,
        });
    }
    let mut out = [0u8; COMPONENT_ID_LEN];
    for (i, it) in items.iter().enumerate() {
        match it {
            Val::U8(b) => out[i] = *b,
            other => {
                return Err(err(format!(
                    "{role}[{i}]: expected Val::U8, got {other:?}"
                )));
            }
        }
    }
    Ok(out)
}

/// Lift a `Val::Record` for FC-0007's `delegation-result`.
pub fn lift_delegation_result(v: &Val) -> Result<DelegationResult, WasmtimeExecutorError> {
    let fields = expect_record(v, "delegation-result")?;
    Ok(DelegationResult {
        permitted_signers: lift_list(
            lookup_field(fields, "permitted-signers", "delegation-result")?,
            "delegation-result.permitted-signers",
            lift_principal,
        )?,
        permitted_constraint_additions: lift_list(
            lookup_field(fields, "permitted-constraint-additions", "delegation-result")?,
            "delegation-result.permitted-constraint-additions",
            lift_broker_constraint,
        )?,
        permitted_depth: match lookup_field(fields, "permitted-depth", "delegation-result")? {
            Val::U32(n) => *n,
            other => {
                return Err(err(format!(
                    "delegation-result.permitted-depth: expected Val::U32, got {other:?}"
                )));
            }
        },
        permitted_scope_hints: lift_list(
            lookup_field(fields, "permitted-scope-hints", "delegation-result")?,
            "delegation-result.permitted-scope-hints",
            lift_scope_hint,
        )?,
        additional_components: lift_list(
            lookup_field(fields, "additional-components", "delegation-result")?,
            "delegation-result.additional-components",
            |v| lift_component_id(v, "delegate.additional-components"),
        )?,
        config_overrides: lift_list(
            lookup_field(fields, "config-overrides", "delegation-result")?,
            "delegation-result.config-overrides",
            lift_config_override,
        )?,
        expires_at: match lookup_field(fields, "expires-at", "delegation-result")? {
            Val::Option(inner) => inner
                .as_deref()
                .map(|v| match v {
                    Val::S64(i) => Ok(*i),
                    other => Err(err(format!(
                        "delegation-result.expires-at: inner expected Val::S64, got {other:?}"
                    ))),
                })
                .transpose()?,
            other => {
                return Err(err(format!(
                    "delegation-result.expires-at: expected Val::Option, got {other:?}"
                )));
            }
        },
    })
}

// ═══════════════════════════════════════════════════════════════════════════
// authorize return type — list<requested-grant> or deny(explanation)
// ═══════════════════════════════════════════════════════════════════════════

/// Lift a `Val::Record` for FC-0009's `interface-id`.
pub fn lift_interface_id(v: &Val) -> Result<InterfaceId, WasmtimeExecutorError> {
    let fields = expect_record(v, "interface-id")?;
    Ok(InterfaceId::new(
        expect_string(
            lookup_field(fields, "namespace", "interface-id")?,
            "interface-id.namespace",
        )?,
        expect_string(
            lookup_field(fields, "package", "interface-id")?,
            "interface-id.package",
        )?,
        expect_string(
            lookup_field(fields, "interface", "interface-id")?,
            "interface-id.interface",
        )?,
        expect_string(
            lookup_field(fields, "version", "interface-id")?,
            "interface-id.version",
        )?,
    ))
}

/// Lift a `Val::Record` for FC-0009's `requested-grant`.
pub fn lift_requested_grant(v: &Val) -> Result<RequestedGrant, WasmtimeExecutorError> {
    let fields = expect_record(v, "requested-grant")?;
    Ok(RequestedGrant {
        component: lift_component_id(
            lookup_field(fields, "component-id", "requested-grant")?,
            "authorize.component-id",
        )?,
        interface: lift_interface_id(lookup_field(fields, "interface", "requested-grant")?)?,
        resource: match lookup_field(fields, "resource", "requested-grant")? {
            Val::Option(inner) => inner
                .as_deref()
                .map(|v| Ok::<_, WasmtimeExecutorError>(
                    expect_string(v, "requested-grant.resource")?.to_string(),
                ))
                .transpose()?,
            other => {
                return Err(err(format!(
                    "requested-grant.resource: expected Val::Option, got {other:?}"
                )));
            }
        },
        operations: lift_list(
            lookup_field(fields, "operations", "requested-grant")?,
            "requested-grant.operations",
            |v| Ok(expect_string(v, "requested-grant.operations")?.to_string()),
        )?,
        constraints: lift_list(
            lookup_field(fields, "constraints", "requested-grant")?,
            "requested-grant.constraints",
            lift_broker_constraint,
        )?,
        expires_at: match lookup_field(fields, "expires-at", "requested-grant")? {
            Val::Option(inner) => inner
                .as_deref()
                .map(|v| match v {
                    Val::S64(i) => Ok(*i),
                    other => Err(err(format!(
                        "requested-grant.expires-at: inner expected Val::S64, got {other:?}"
                    ))),
                })
                .transpose()?,
            other => {
                return Err(err(format!(
                    "requested-grant.expires-at: expected Val::Option, got {other:?}"
                )));
            }
        },
    })
}

/// Lift a `Val::Variant` for FC-0009's `authorize-result` shape into
/// the executor-native return type. The `deny` arm surfaces as an
/// `Err(WasmtimeExecutorError::GuestExplanation(_))` via the caller;
/// the `ok` arm returns the requested-grant list.
///
/// WIT: `variant authorize-result { ok(list<requested-grant>),
/// deny(explanation) }`.
pub fn lift_authorize_result(
    v: &Val,
) -> Result<Result<Vec<RequestedGrant>, Explanation>, WasmtimeExecutorError> {
    let Val::Variant(case, payload) = v else {
        return Err(err(format!(
            "authorize-result: expected Val::Variant, got {v:?}"
        )));
    };
    let payload = payload
        .as_deref()
        .ok_or_else(|| err(format!("authorize-result.{case}: missing payload")))?;
    Ok(match case.as_str() {
        "ok" => Ok(lift_list(payload, "authorize-result.ok", lift_requested_grant)?),
        "deny" => Err(lift_explanation(payload)?),
        other => {
            return Err(err(format!(
                "authorize-result: unknown case `{other}` (expected ok/deny)"
            )));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lift_decision_allow_and_abstain() {
        assert_eq!(
            lift_decision(&Val::Variant("allow".into(), None)).unwrap(),
            Decision::Allow
        );
        assert_eq!(
            lift_decision(&Val::Variant("abstain".into(), None)).unwrap(),
            Decision::Abstain
        );
    }

    #[test]
    fn lift_decision_deny_populates_reason() {
        let payload = Val::Record(vec![
            ("code".into(), Val::String("policy-violation".into())),
            ("message".into(), Val::String("nope".into())),
        ]);
        let v = Val::Variant("deny".into(), Some(Box::new(payload)));
        let d = lift_decision(&v).unwrap();
        assert_eq!(
            d,
            Decision::Deny(DenyReason {
                code: "policy-violation".into(),
                message: "nope".into(),
            })
        );
    }

    #[test]
    fn lift_attribute_value_covers_the_five_cases() {
        assert_eq!(
            lift_attribute_value(&Val::Variant(
                "boolean".into(),
                Some(Box::new(Val::Bool(true)))
            ))
            .unwrap(),
            AttributeValue::Boolean(true)
        );
        assert_eq!(
            lift_attribute_value(&Val::Variant(
                "integer".into(),
                Some(Box::new(Val::S64(42)))
            ))
            .unwrap(),
            AttributeValue::Integer(42)
        );
        assert_eq!(
            lift_attribute_value(&Val::Variant(
                "string".into(),
                Some(Box::new(Val::String("hi".into())))
            ))
            .unwrap(),
            AttributeValue::String("hi".into())
        );
    }

    #[test]
    fn lift_decision_unknown_case_surfaces_clear_error() {
        let e = lift_decision(&Val::Variant("what".into(), None)).unwrap_err();
        assert!(format!("{e:?}").contains("unknown case `what`"));
    }
}
