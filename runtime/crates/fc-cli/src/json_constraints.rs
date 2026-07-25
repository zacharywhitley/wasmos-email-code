//! Shared JSON parsing for the `delegation_constraints[]` field on the
//! producer subcommands.
//!
//! `fc issue` and `fc delegate` both accept a `delegation_constraints[]`
//! array on their JSON manifest / delegation-spec input; on both surfaces
//! the entries follow the same shape, so the schema and translation
//! logic live here once. Each entry pairs a canonical WIT interface id
//! (`namespace:package/interface@version`) with a list of typed
//! `(key, value)` constraints. Value kinds mirror the attribute-value
//! vocabulary the producer subcommands already accept for `attributes[]`
//! (`string`, `integer`, `boolean`, `bytes-hex`, `list-string`).
//!
//! Semantic notes:
//!
//! * `fc issue` uses this to pre-narrow a root cookie (there is no
//!   parent to widen against, so the CLI only enforces schema shape).
//! * `fc delegate` uses this to declare *additional* narrowing on top of
//!   the parent envelope's set. `fc_issuer::issue_delegate` intersects
//!   the parent's and the child's constraints and rejects widenings
//!   (FC-0009 §Narrowing constraints).
//!
//! Duplicate interfaces and duplicate keys within an interface are both
//! Framing-class rejections so operator typos surface at the CLI
//! boundary rather than as silent overrides.

use std::collections::BTreeMap;

use fc_manifest::{Constraint, InterfaceId, StaticGrant};
use serde::Deserialize;

use crate::issue::IssueError;

/// Delegation narrowing constraint description parsed from JSON.
/// `interface` is the canonical `namespace:package/interface@version`
/// string; `constraints[]` is a list of typed (key, value) pairs.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JsonDelegationConstraint {
    pub interface: String,
    #[serde(default)]
    pub constraints: Vec<JsonInterfaceConstraint>,
}

/// One typed (key, value) constraint under a
/// [`JsonDelegationConstraint`].
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JsonInterfaceConstraint {
    pub key: String,
    pub value: JsonConstraintValue,
}

/// The typed value carried by a [`JsonInterfaceConstraint`]. Mirrors the
/// `JsonAttrValue` shape `fc issue` uses for attribute values so an
/// operator learns one JSON schema and reuses it for both surfaces.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum JsonConstraintValue {
    /// A `(key, string)` constraint, e.g. `("root", "/allowed")`.
    String { value: String },
    /// A `(key, integer)` constraint.
    Integer { value: i64 },
    /// A `(key, boolean)` constraint.
    Boolean { value: bool },
    /// A `(key, bytes)` constraint carried as a hex string on the wire.
    BytesHex { value: String },
    /// A `(key, list<string>)` constraint.
    ListString { value: Vec<String> },
}

impl JsonConstraintValue {
    fn into_constraint(self, key: String) -> Result<Constraint, IssueError> {
        Ok(match self {
            JsonConstraintValue::String { value } => Constraint::StringValue(key, value),
            JsonConstraintValue::Integer { value } => Constraint::IntegerValue(key, value),
            JsonConstraintValue::Boolean { value } => Constraint::BooleanValue(key, value),
            JsonConstraintValue::BytesHex { value } => {
                let bytes = hex::decode(&value).map_err(|e| {
                    IssueError::Framing(format!(
                        "delegation_constraints[].constraints[].value bytes-hex decode: {e}",
                    ))
                })?;
                Constraint::BytesValue(key, bytes)
            }
            JsonConstraintValue::ListString { value } => Constraint::ListStringValue(key, value),
        })
    }
}

/// Translate the JSON `delegation_constraints[]` array into the
/// [`fc_manifest::Manifest::delegation_constraints`] shape.
///
/// Every entry MUST parse to a canonical interface id, and every
/// constraint key MUST be unique within its interface. Duplicate
/// interfaces and duplicate keys are both Framing-class rejections so
/// operator typos surface at the CLI boundary rather than as silent
/// overrides.
pub(crate) fn build_delegation_constraints(
    input: Vec<JsonDelegationConstraint>,
) -> Result<BTreeMap<InterfaceId, Vec<Constraint>>, IssueError> {
    let mut out: BTreeMap<InterfaceId, Vec<Constraint>> = BTreeMap::new();
    for entry in input {
        let iface = InterfaceId::parse(&entry.interface).map_err(|e| {
            IssueError::Framing(format!(
                "delegation_constraints[].interface `{}`: {e}",
                entry.interface,
            ))
        })?;
        let mut constraints: Vec<Constraint> = Vec::with_capacity(entry.constraints.len());
        let mut seen_keys: BTreeMap<String, ()> = BTreeMap::new();
        for c in entry.constraints {
            if seen_keys.insert(c.key.clone(), ()).is_some() {
                return Err(IssueError::Framing(format!(
                    "delegation_constraints[interface=`{}`] has duplicate key `{}`",
                    entry.interface, c.key,
                )));
            }
            let key = c.key;
            constraints.push(c.value.into_constraint(key)?);
        }
        if out.insert(iface, constraints).is_some() {
            return Err(IssueError::Framing(format!(
                "delegation_constraints[] has duplicate interface `{}`",
                entry.interface,
            )));
        }
    }
    Ok(out)
}

// ─── FC-0025 static_grants ────────────────────────────────────────────────

/// FC-0025 static grant declaration parsed from JSON. Mirrors the
/// [`JsonDelegationConstraint`] shape but adds `operations`,
/// `resource`, and `expires_at` — the fields a static grant carries
/// beyond a narrowing constraint (see FC-0025 §Manifest addition).
///
/// The JSON schema is:
///
/// ```json
/// {
///   "interface": "wasmos:storage/types@0.1.0",
///   "operations": ["read", "stat"],
///   "constraints": [
///     { "key": "root", "value": { "kind": "string", "value": "/allowed" } }
///   ],
///   "resource": "descriptor-0",
///   "expires_at": 1800000000
/// }
/// ```
///
/// `constraints[]` reuses [`JsonInterfaceConstraint`] verbatim so
/// operators writing `static_grants[]` learn the same
/// `{key, value: {kind, value}}` shape they already know from
/// `delegation_constraints[]`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JsonStaticGrant {
    pub interface: String,
    #[serde(default)]
    pub operations: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<JsonInterfaceConstraint>,
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

/// Translate the JSON `static_grants[]` array into the
/// [`fc_manifest::Manifest::static_grants`] shape.
///
/// Every entry MUST parse to a canonical interface id; every
/// operation within an entry MUST be unique; every constraint key
/// within an entry MUST be unique; the outer map MUST NOT list the
/// same interface twice. All duplicate cases are Framing-class
/// rejections so operator typos surface at the CLI boundary rather
/// than as silent overrides.
///
/// An empty input vector yields `None` — the JSON's presence with an
/// empty array reads as "no static declaration", which is the same
/// as omitting the key altogether. Callers that want to declare an
/// empty grant set (semantically distinct from "no declaration" per
/// FC-0025) must go through the crate API directly and set
/// `Manifest::static_grants = Some(BTreeMap::new())` themselves.
pub(crate) fn build_static_grants(
    input: Vec<JsonStaticGrant>,
) -> Result<Option<BTreeMap<InterfaceId, StaticGrant>>, IssueError> {
    if input.is_empty() {
        return Ok(None);
    }
    let mut out: BTreeMap<InterfaceId, StaticGrant> = BTreeMap::new();
    for entry in input {
        let iface = InterfaceId::parse(&entry.interface).map_err(|e| {
            IssueError::Framing(format!(
                "static_grants[].interface `{}`: {e}",
                entry.interface,
            ))
        })?;

        let mut ops_seen: BTreeMap<String, ()> = BTreeMap::new();
        for op in &entry.operations {
            if ops_seen.insert(op.clone(), ()).is_some() {
                return Err(IssueError::Framing(format!(
                    "static_grants[interface=`{}`] has duplicate operation `{}`",
                    entry.interface, op,
                )));
            }
        }

        let mut constraints: Vec<Constraint> =
            Vec::with_capacity(entry.constraints.len());
        let mut c_seen: BTreeMap<String, ()> = BTreeMap::new();
        for c in entry.constraints {
            if c_seen.insert(c.key.clone(), ()).is_some() {
                return Err(IssueError::Framing(format!(
                    "static_grants[interface=`{}`] has duplicate constraint key `{}`",
                    entry.interface, c.key,
                )));
            }
            let key = c.key;
            constraints.push(c.value.into_constraint(key)?);
        }

        let grant = StaticGrant {
            operations: entry.operations,
            constraints,
            resource: entry.resource,
            expires_at: entry.expires_at,
        };
        if out.insert(iface, grant).is_some() {
            return Err(IssueError::Framing(format!(
                "static_grants[] has duplicate interface `{}`",
                entry.interface,
            )));
        }
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_yields_empty_map() {
        let out = build_delegation_constraints(vec![]).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn single_string_constraint_projects_through() {
        let input = vec![JsonDelegationConstraint {
            interface: "wasi:filesystem/types@0.2.3".into(),
            constraints: vec![JsonInterfaceConstraint {
                key: "root".into(),
                value: JsonConstraintValue::String {
                    value: "/allowed".into(),
                },
            }],
        }];
        let out = build_delegation_constraints(input).unwrap();
        let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
        let list = out.get(&iface).expect("interface preserved");
        assert!(list
            .iter()
            .any(|c| matches!(c, Constraint::StringValue(k, v) if k == "root" && v == "/allowed")));
    }

    #[test]
    fn duplicate_interface_is_rejected() {
        let input = vec![
            JsonDelegationConstraint {
                interface: "wasi:filesystem/types@0.2.3".into(),
                constraints: vec![],
            },
            JsonDelegationConstraint {
                interface: "wasi:filesystem/types@0.2.3".into(),
                constraints: vec![],
            },
        ];
        let err = build_delegation_constraints(input).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("duplicate interface")),
            "expected duplicate-interface framing error, got {err:?}",
        );
    }

    #[test]
    fn duplicate_key_within_interface_is_rejected() {
        let input = vec![JsonDelegationConstraint {
            interface: "wasi:filesystem/types@0.2.3".into(),
            constraints: vec![
                JsonInterfaceConstraint {
                    key: "root".into(),
                    value: JsonConstraintValue::String {
                        value: "/a".into(),
                    },
                },
                JsonInterfaceConstraint {
                    key: "root".into(),
                    value: JsonConstraintValue::String {
                        value: "/b".into(),
                    },
                },
            ],
        }];
        let err = build_delegation_constraints(input).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("duplicate key")),
            "expected duplicate-key framing error, got {err:?}",
        );
    }

    #[test]
    fn malformed_interface_id_is_rejected() {
        let input = vec![JsonDelegationConstraint {
            interface: "not-canonical".into(),
            constraints: vec![],
        }];
        let err = build_delegation_constraints(input).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("interface")),
            "expected interface-parse framing error, got {err:?}",
        );
    }

    #[test]
    fn bytes_hex_value_decodes() {
        let input = vec![JsonDelegationConstraint {
            interface: "wasi:filesystem/types@0.2.3".into(),
            constraints: vec![JsonInterfaceConstraint {
                key: "token".into(),
                value: JsonConstraintValue::BytesHex {
                    value: "deadbeef".into(),
                },
            }],
        }];
        let out = build_delegation_constraints(input).unwrap();
        let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
        let list = out.get(&iface).unwrap();
        assert!(list.iter().any(|c| matches!(
            c,
            Constraint::BytesValue(k, v) if k == "token" && v == &[0xde, 0xad, 0xbe, 0xef],
        )));
    }

    // ─── static_grants ─────────────────────────────────────────────────

    #[test]
    fn static_grants_empty_input_yields_none() {
        let out = build_static_grants(vec![]).unwrap();
        assert!(out.is_none());
    }

    #[test]
    fn static_grants_full_shape_projects_through() {
        let input = vec![JsonStaticGrant {
            interface: "wasi:filesystem/types@0.2.3".into(),
            operations: vec!["read".into(), "stat".into()],
            constraints: vec![JsonInterfaceConstraint {
                key: "root".into(),
                value: JsonConstraintValue::String {
                    value: "/allowed".into(),
                },
            }],
            resource: Some("descriptor-0".into()),
            expires_at: Some(1_800_000_000),
        }];
        let out = build_static_grants(input).unwrap().unwrap();
        let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
        let grant = out.get(&iface).expect("interface preserved");
        assert_eq!(grant.operations, vec!["read", "stat"]);
        assert_eq!(grant.resource.as_deref(), Some("descriptor-0"));
        assert_eq!(grant.expires_at, Some(1_800_000_000));
        assert!(grant.constraints.iter().any(|c| matches!(
            c,
            Constraint::StringValue(k, v) if k == "root" && v == "/allowed",
        )));
    }

    #[test]
    fn static_grants_duplicate_interface_rejected() {
        let input = vec![
            JsonStaticGrant {
                interface: "wasi:filesystem/types@0.2.3".into(),
                operations: vec![],
                constraints: vec![],
                resource: None,
                expires_at: None,
            },
            JsonStaticGrant {
                interface: "wasi:filesystem/types@0.2.3".into(),
                operations: vec![],
                constraints: vec![],
                resource: None,
                expires_at: None,
            },
        ];
        let err = build_static_grants(input).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("duplicate interface")),
            "expected duplicate-interface framing error, got {err:?}",
        );
    }

    #[test]
    fn static_grants_duplicate_operation_rejected() {
        let input = vec![JsonStaticGrant {
            interface: "wasi:filesystem/types@0.2.3".into(),
            operations: vec!["read".into(), "read".into()],
            constraints: vec![],
            resource: None,
            expires_at: None,
        }];
        let err = build_static_grants(input).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("duplicate operation")),
            "expected duplicate-operation framing error, got {err:?}",
        );
    }

    #[test]
    fn static_grants_duplicate_constraint_key_rejected() {
        let input = vec![JsonStaticGrant {
            interface: "wasi:filesystem/types@0.2.3".into(),
            operations: vec![],
            constraints: vec![
                JsonInterfaceConstraint {
                    key: "root".into(),
                    value: JsonConstraintValue::String { value: "/a".into() },
                },
                JsonInterfaceConstraint {
                    key: "root".into(),
                    value: JsonConstraintValue::String { value: "/b".into() },
                },
            ],
            resource: None,
            expires_at: None,
        }];
        let err = build_static_grants(input).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("duplicate constraint key")),
            "expected duplicate-constraint-key framing error, got {err:?}",
        );
    }

    #[test]
    fn static_grants_malformed_interface_rejected() {
        let input = vec![JsonStaticGrant {
            interface: "not-canonical".into(),
            operations: vec![],
            constraints: vec![],
            resource: None,
            expires_at: None,
        }];
        let err = build_static_grants(input).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("interface")),
            "expected interface-parse framing error, got {err:?}",
        );
    }
}
