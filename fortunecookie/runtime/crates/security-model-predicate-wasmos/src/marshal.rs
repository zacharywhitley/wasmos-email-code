//! Lowering + lifting between [`IssuanceContext`] /
//! [`security_model_iam::Decision`] and the
//! `security-model:predicate@0.1.0` WIT wire shapes.
//!
//! The functions here are the ONLY place in this crate that
//! encodes the predicate WIT surface. If the WIT file evolves,
//! every rewrite lives here.

use wasmos_runtime_api::Value;

use security_model_iam::{
    AttributeValue, Decision, IssuanceContext, PrincipalRef, RelationshipEdge,
};

use crate::PredicateError;

// ─── Lower (host → guest) ───────────────────────────────────────

/// Convert an [`IssuanceContext`] into the `context` record shape
/// declared in `wit/predicate.wit`.
pub fn lower_context(ctx: &IssuanceContext<'_>) -> Value {
    Value::Record(vec![
        ("principal".into(), lower_principal(&ctx.identity.principal)),
        (
            "attributes".into(),
            Value::List(
                ctx.identity
                    .attributes
                    .iter()
                    .map(|(name, value)| lower_attribute_pair(name, value))
                    .collect(),
            ),
        ),
        (
            "relationships".into(),
            Value::List(
                ctx.identity
                    .relationships
                    .iter()
                    .map(lower_relationship_edge)
                    .collect(),
            ),
        ),
        ("now".into(), Value::S64(ctx.now)),
        (
            "resource".into(),
            Value::Option(
                ctx.resource
                    .as_ref()
                    .map(|r| Box::new(Value::String(r.clone()))),
            ),
        ),
    ])
}

fn lower_principal(p: &PrincipalRef) -> Value {
    Value::Record(vec![
        (
            "principal-type".into(),
            Value::String(p.principal_type.clone()),
        ),
        ("id".into(), Value::String(p.id.clone())),
    ])
}

fn lower_attribute_pair(name: &str, value: &AttributeValue) -> Value {
    Value::Record(vec![
        ("name".into(), Value::String(name.to_string())),
        ("value".into(), lower_attribute_value(value)),
    ])
}

fn lower_attribute_value(v: &AttributeValue) -> Value {
    // The WIT `attribute-value` variant case names are kebab-case
    // — `bool`, `string`, `u64`, `s64`, `datetime`, `bytes`,
    // `principal`, `resource`, `absent`.
    let (case, payload): (&str, Option<Value>) = match v {
        AttributeValue::Bool(b) => ("bool", Some(Value::Bool(*b))),
        AttributeValue::String(s) => ("string", Some(Value::String(s.clone()))),
        AttributeValue::U64(n) => ("u64", Some(Value::U64(*n))),
        AttributeValue::S64(n) => ("s64", Some(Value::S64(*n))),
        AttributeValue::Datetime(s) => ("datetime", Some(Value::String(s.clone()))),
        AttributeValue::Bytes(b) => ("bytes", Some(Value::Bytes(b.clone().into()))),
        AttributeValue::Principal(p) => ("principal", Some(lower_principal(p))),
        AttributeValue::Resource(r) => ("resource", Some(Value::String(r.clone()))),
        AttributeValue::Absent => ("absent", None),
    };
    Value::Variant {
        discriminant: case.into(),
        payload: payload.map(Box::new),
    }
}

fn lower_relationship_edge(e: &RelationshipEdge) -> Value {
    Value::Record(vec![
        ("name".into(), Value::String(e.name.clone())),
        ("from".into(), Value::String(e.from.clone())),
        ("to".into(), Value::String(e.to.clone())),
    ])
}

// ─── Lift (guest → host) ─────────────────────────────────────────

/// Interpret the result of `evaluate` as a [`Decision`]. The WIT
/// variant has exactly two cases (`allow`, `deny`) and no payload.
pub fn lift_decision(id: &str, results: &[Value]) -> Result<Decision, PredicateError> {
    let value = match results {
        [single] => single,
        [] => {
            return Err(PredicateError::RuntimeFailure {
                id: id.to_string(),
                reason: "predicate returned nothing (expected one `decision`)".into(),
            });
        }
        many => {
            return Err(PredicateError::RuntimeFailure {
                id: id.to_string(),
                reason: format!(
                    "predicate returned {} values (expected one `decision`)",
                    many.len()
                ),
            });
        }
    };
    // The predicate WIT declares `decision` as a payloadless
    // variant. wasmtime lifts payloadless variants as
    // `Value::Enum(case)`, but callers sometimes wrap through
    // `Value::Variant { payload: None }` — accept both.
    let case = match value {
        Value::Enum(c) => c.as_str(),
        Value::Variant { discriminant, payload: None } => discriminant.as_str(),
        other => {
            return Err(PredicateError::RuntimeFailure {
                id: id.to_string(),
                reason: format!("predicate returned {:?}, expected decision variant", other.kind()),
            });
        }
    };
    match case {
        "allow" => Ok(Decision::Allow),
        "deny" => Ok(Decision::Deny),
        other => Err(PredicateError::RuntimeFailure {
            id: id.to_string(),
            reason: format!("predicate returned unknown decision case `{other}`"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_core::{
        compile, AttributeDef, AttributeType, CapabilityDef, ModelSource, PrincipalType,
        RelationshipDef, SecurityModel,
    };
    use security_model_iam::IdentityContext;
    use std::collections::BTreeMap;

    fn build_model() -> security_model_core::CompiledModel {
        compile(&ModelSource {
            model: SecurityModel {
                namespace: "test".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType {
                    name: "user".into(),
                }],
                attributes: vec![
                    AttributeDef {
                        principal: "user".into(),
                        name: "verified".into(),
                        ty: AttributeType::Bool,
                    },
                    AttributeDef {
                        principal: "user".into(),
                        name: "age".into(),
                        ty: AttributeType::U64,
                    },
                ],
                relationships: vec![RelationshipDef {
                    name: "member-of".into(),
                    from: "user".into(),
                    to: "user".into(),
                }],
                resources: Vec::new(),
                capabilities: vec![CapabilityDef {
                    operation: "test:svc/op@1".into(),
                    resource_parameter: None,
                }],
            },
        })
        .unwrap()
    }

    fn alice_ctx() -> IdentityContext {
        let mut attributes = BTreeMap::new();
        attributes.insert("verified".into(), AttributeValue::Bool(true));
        attributes.insert("age".into(), AttributeValue::U64(30));
        IdentityContext {
            principal: PrincipalRef::new("user", "alice"),
            attributes,
            relationships: vec![RelationshipEdge::new("member-of", "user:alice", "user:tegmentum")],
        }
    }

    fn ctx<'m>(m: &'m security_model_core::CompiledModel) -> IssuanceContext<'m> {
        IssuanceContext::new(m, alice_ctx(), 1_800_000_000).with_resource("repo:wasmos")
    }

    // ── lower_context: field-by-field structural checks ────────

    #[test]
    fn lower_context_produces_a_five_field_record() {
        let model = build_model();
        let out = lower_context(&ctx(&model));
        let rec = match out {
            Value::Record(r) => r,
            other => panic!("expected Record, got {other:?}"),
        };
        assert_eq!(
            rec.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            vec!["principal", "attributes", "relationships", "now", "resource"],
        );
    }

    #[test]
    fn lower_context_now_and_resource_round_trip() {
        let model = build_model();
        let out = lower_context(&ctx(&model));
        let rec = match out {
            Value::Record(r) => r,
            _ => unreachable!(),
        };
        let now = &rec.iter().find(|(k, _)| k == "now").unwrap().1;
        assert_eq!(now, &Value::S64(1_800_000_000));
        let resource = &rec.iter().find(|(k, _)| k == "resource").unwrap().1;
        match resource {
            Value::Option(Some(inner)) => {
                assert_eq!(inner.as_ref(), &Value::String("repo:wasmos".into()));
            }
            other => panic!("expected Option::Some(String), got {other:?}"),
        }
    }

    #[test]
    fn lower_context_missing_resource_yields_option_none() {
        let model = build_model();
        let mut c = IssuanceContext::new(&model, alice_ctx(), 0);
        // no with_resource — resource stays None
        c.resource = None;
        let out = lower_context(&c);
        let rec = match out {
            Value::Record(r) => r,
            _ => unreachable!(),
        };
        let resource = &rec.iter().find(|(k, _)| k == "resource").unwrap().1;
        assert_eq!(resource, &Value::Option(None));
    }

    #[test]
    fn lower_principal_carries_type_and_id_as_kebab_named_fields() {
        let out = lower_principal(&PrincipalRef::new("user", "alice"));
        assert_eq!(
            out,
            Value::Record(vec![
                ("principal-type".into(), Value::String("user".into())),
                ("id".into(), Value::String("alice".into())),
            ])
        );
    }

    // ── attribute_value variant coverage ────────────────────────

    #[test]
    fn lower_attribute_value_covers_every_variant() {
        // Each case: verify the variant discriminant + payload shape.
        let cases: Vec<(AttributeValue, &str, Option<Value>)> = vec![
            (AttributeValue::Bool(true), "bool", Some(Value::Bool(true))),
            (
                AttributeValue::String("x".into()),
                "string",
                Some(Value::String("x".into())),
            ),
            (AttributeValue::U64(9), "u64", Some(Value::U64(9))),
            (AttributeValue::S64(-3), "s64", Some(Value::S64(-3))),
            (
                AttributeValue::Datetime("2025-01-01T00:00:00Z".into()),
                "datetime",
                Some(Value::String("2025-01-01T00:00:00Z".into())),
            ),
            (
                AttributeValue::Bytes(vec![1, 2, 3]),
                "bytes",
                Some(Value::Bytes(vec![1, 2, 3].into())),
            ),
            (
                AttributeValue::Resource("r".into()),
                "resource",
                Some(Value::String("r".into())),
            ),
            (AttributeValue::Absent, "absent", None),
        ];
        for (input, expected_case, expected_payload) in cases {
            let out = lower_attribute_value(&input);
            match out {
                Value::Variant {
                    discriminant,
                    payload,
                } => {
                    assert_eq!(discriminant, expected_case, "case for {input:?}");
                    let unbox = payload.map(|p| *p);
                    assert_eq!(unbox, expected_payload, "payload for {input:?}");
                }
                other => panic!("expected Variant for {input:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn lower_attribute_value_principal_variant_carries_lowered_principal() {
        let av = AttributeValue::Principal(PrincipalRef::new("service", "build-bot"));
        let out = lower_attribute_value(&av);
        match out {
            Value::Variant {
                discriminant,
                payload,
            } => {
                assert_eq!(discriminant, "principal");
                assert_eq!(
                    payload.map(|p| *p),
                    Some(lower_principal(&PrincipalRef::new("service", "build-bot")))
                );
            }
            other => panic!("expected Variant, got {other:?}"),
        }
    }

    #[test]
    fn lower_relationship_edge_uses_name_from_to() {
        let out = lower_relationship_edge(&RelationshipEdge::new("member-of", "user:x", "user:y"));
        assert_eq!(
            out,
            Value::Record(vec![
                ("name".into(), Value::String("member-of".into())),
                ("from".into(), Value::String("user:x".into())),
                ("to".into(), Value::String("user:y".into())),
            ])
        );
    }

    // ── lift_decision ──────────────────────────────────────────

    #[test]
    fn lift_decision_accepts_enum_shape() {
        assert_eq!(
            lift_decision("p", &[Value::Enum("allow".into())]).unwrap(),
            Decision::Allow
        );
        assert_eq!(
            lift_decision("p", &[Value::Enum("deny".into())]).unwrap(),
            Decision::Deny
        );
    }

    #[test]
    fn lift_decision_accepts_variant_shape() {
        // Some runtimes may lift a payloadless variant as Variant
        // instead of Enum — both MUST be accepted.
        assert_eq!(
            lift_decision(
                "p",
                &[Value::Variant {
                    discriminant: "allow".into(),
                    payload: None,
                }],
            )
            .unwrap(),
            Decision::Allow
        );
    }

    #[test]
    fn lift_decision_empty_results_is_runtime_failure() {
        let err = lift_decision("p", &[]).unwrap_err();
        assert!(matches!(
            err,
            PredicateError::RuntimeFailure { .. }
        ));
    }

    #[test]
    fn lift_decision_multiple_results_is_runtime_failure() {
        let err = lift_decision(
            "p",
            &[Value::Enum("allow".into()), Value::Enum("deny".into())],
        )
        .unwrap_err();
        assert!(matches!(
            err,
            PredicateError::RuntimeFailure { .. }
        ));
    }

    #[test]
    fn lift_decision_unknown_case_is_runtime_failure() {
        let err = lift_decision("p", &[Value::Enum("maybe".into())]).unwrap_err();
        assert!(matches!(
            err,
            PredicateError::RuntimeFailure { .. }
        ));
    }

    #[test]
    fn lift_decision_wrong_shape_is_runtime_failure() {
        let err = lift_decision("p", &[Value::Bool(true)]).unwrap_err();
        assert!(matches!(
            err,
            PredicateError::RuntimeFailure { .. }
        ));
    }
}
