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

use fc_manifest::{Constraint, InterfaceId};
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
}
