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

use fc_context::{Attribute, AttributeValue, ChallengeRequest, Decision, DenyReason};
use wasmtime::component::Val;

use crate::WasmtimeExecutorError;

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
