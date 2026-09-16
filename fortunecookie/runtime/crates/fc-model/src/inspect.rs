//! `fc-model inspect` — dump a compiled model's vocabulary.

use std::io::Write;
use std::path::Path;

use security_model_core::CompiledModel;
use serde::Serialize;

use crate::ExitCode;

/// Best-effort model loader used by every `fc-model` subcommand.
///
/// Detection order:
///
/// 1. If `path` is a **directory**, treat it as an FC-0031 §5
///    package (`model.{toml,json}` at the root, optional `wit/`
///    subdir), and dispatch to
///    [`security_model_compiler::compile_package`]. This is the
///    shape a real security-model author authors against.
/// 2. If `path` is a **file**, try to parse it as a pre-compiled
///    JSON [`CompiledModel`] (the interchange shape `serde_json`
///    derives produce). Fast path when a caller has already
///    materialised the compiled artefact.
/// 3. Otherwise fall back to the raw source compiler — extension
///    inference on `.toml` / `.tml` / `.json`.
pub(crate) fn load_or_compile_model(
    path: &Path,
    stderr: &mut dyn Write,
) -> Result<CompiledModel, ExitCode> {
    if path.is_dir() {
        return security_model_compiler::compile_package(path).map_err(|e| {
            let _ = writeln!(stderr, "fc-model: package: {e}");
            ExitCode::Framing
        });
    }
    let bytes = std::fs::read(path).map_err(|e| {
        let _ = writeln!(stderr, "fc-model: reading {}: {e}", path.display());
        ExitCode::Config
    })?;
    if let Ok(m) = serde_json::from_slice::<CompiledModel>(&bytes) {
        return Ok(m);
    }
    let format = security_model_compiler::SourceFormat::infer_from_path(path).map_err(|e| {
        let _ = writeln!(
            stderr,
            "fc-model: {} is not a compiled model and its extension is unknown: {e}",
            path.display()
        );
        ExitCode::Framing
    })?;
    let source = security_model_compiler::parse_source(&bytes, format).map_err(|e| {
        let _ = writeln!(stderr, "fc-model: parsing source: {e}");
        ExitCode::Framing
    })?;
    security_model_core::compile(&source).map_err(|e| {
        let _ = writeln!(stderr, "fc-model: compile: {e}");
        ExitCode::Framing
    })
}

/// Run `fc-model inspect` over the model at `path`.
///
/// The path can point at any of:
///
/// - A pre-compiled JSON [`CompiledModel`] (serde-derive form) —
///   detected by successful direct-parse.
/// - A raw source file (TOML or JSON) matching the
///   [`security_model_core::SecurityModel`] shape — detected by
///   `.toml` / `.tml` / `.json` extension and compiled through
///   [`security_model_compiler::compile_from_path`].
pub fn run(
    path: &Path,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let model = match load_or_compile_model(path, stderr) {
        Ok(m) => m,
        Err(code) => return code,
    };
    let report = Report::from_model(&model);
    if json {
        if let Err(e) = serde_json::to_writer_pretty(&mut *stdout, &report) {
            let _ = writeln!(stderr, "fc-model inspect: writing output: {e}");
            return ExitCode::Framing;
        }
        let _ = writeln!(stdout);
    } else if let Err(e) = write_human(stdout, &report) {
        let _ = writeln!(stderr, "fc-model inspect: writing output: {e}");
        return ExitCode::Framing;
    }
    ExitCode::Allow
}

/// The report shape `fc-model inspect` emits.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct Report {
    /// The model's SHA-256 id in hex.
    pub model_id: String,
    /// Model namespace (e.g. `ai.tegmentum.git`).
    pub namespace: String,
    /// Model version.
    pub version: String,
    /// Principal-category names.
    pub principals: Vec<String>,
    /// Attribute records `{principal, name, type}` in canonical
    /// order.
    pub attributes: Vec<AttributeRepr>,
    /// Relationship records `{name, from, to}`.
    pub relationships: Vec<RelationshipRepr>,
    /// Resource records `{name, wit_type}`.
    pub resources: Vec<ResourceRepr>,
    /// Capability records `{operation, resource_parameter}`.
    pub capabilities: Vec<CapabilityRepr>,
}

/// One attribute definition, rendered.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct AttributeRepr {
    /// Principal category the attribute is defined on.
    pub principal: String,
    /// Attribute name.
    pub name: String,
    /// Attribute type, string form (`bool`, `string`, `u64`, ...).
    #[serde(rename = "type")]
    pub ty: String,
}

/// One relationship definition, rendered.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct RelationshipRepr {
    /// Relationship name.
    pub name: String,
    /// Source endpoint category.
    pub from: String,
    /// Destination endpoint category.
    pub to: String,
}

/// One resource definition, rendered.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct ResourceRepr {
    /// Resource name.
    pub name: String,
    /// WIT type identity.
    pub wit_type: String,
}

/// One capability definition, rendered.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct CapabilityRepr {
    /// The WIT-canonical operation string.
    pub operation: String,
    /// The resource-parameter name, when the capability is
    /// resource-scoped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_parameter: Option<String>,
}

impl Report {
    /// Build a rendered report from a compiled model.
    pub fn from_model(model: &CompiledModel) -> Self {
        Self {
            model_id: model.id.to_string(),
            namespace: model.source.namespace.clone(),
            version: model.source.version.clone(),
            principals: model
                .source
                .principals
                .iter()
                .map(|p| p.name.clone())
                .collect(),
            attributes: model
                .source
                .attributes
                .iter()
                .map(|a| AttributeRepr {
                    principal: a.principal.clone(),
                    name: a.name.clone(),
                    ty: a.ty.as_str().to_string(),
                })
                .collect(),
            relationships: model
                .source
                .relationships
                .iter()
                .map(|r| RelationshipRepr {
                    name: r.name.clone(),
                    from: r.from.clone(),
                    to: r.to.clone(),
                })
                .collect(),
            resources: model
                .source
                .resources
                .iter()
                .map(|r| ResourceRepr {
                    name: r.name.clone(),
                    wit_type: r.wit_type.clone(),
                })
                .collect(),
            capabilities: model
                .source
                .capabilities
                .iter()
                .map(|c| CapabilityRepr {
                    operation: c.operation.clone(),
                    resource_parameter: c.resource_parameter.clone(),
                })
                .collect(),
        }
    }
}

fn write_human(w: &mut dyn Write, r: &Report) -> std::io::Result<()> {
    writeln!(w, "model-id  : {}", r.model_id)?;
    writeln!(w, "namespace : {}", r.namespace)?;
    writeln!(w, "version   : {}", r.version)?;
    writeln!(w, "principals ({}):", r.principals.len())?;
    for p in &r.principals {
        writeln!(w, "  - {p}")?;
    }
    writeln!(w, "attributes ({}):", r.attributes.len())?;
    for a in &r.attributes {
        writeln!(w, "  - {}.{} : {}", a.principal, a.name, a.ty)?;
    }
    writeln!(w, "relationships ({}):", r.relationships.len())?;
    for e in &r.relationships {
        writeln!(w, "  - {}: {} -> {}", e.name, e.from, e.to)?;
    }
    writeln!(w, "resources ({}):", r.resources.len())?;
    for res in &r.resources {
        writeln!(w, "  - {} ({})", res.name, res.wit_type)?;
    }
    writeln!(w, "capabilities ({}):", r.capabilities.len())?;
    for c in &r.capabilities {
        match &c.resource_parameter {
            Some(rp) => writeln!(w, "  - {} (resource: {rp})", c.operation)?,
            None => writeln!(w, "  - {}", c.operation)?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_core::{
        compile, AttributeDef, AttributeType, CapabilityDef, ModelSource, PrincipalType,
        RelationshipDef, ResourceDef, SecurityModel,
    };

    fn build_model() -> CompiledModel {
        compile(&ModelSource {
            model: SecurityModel {
                namespace: "ai.tegmentum.git".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType {
                    name: "user".into(),
                }],
                attributes: vec![AttributeDef {
                    principal: "user".into(),
                    name: "verified".into(),
                    ty: AttributeType::Bool,
                }],
                relationships: vec![RelationshipDef {
                    name: "member-of".into(),
                    from: "user".into(),
                    to: "user".into(),
                }],
                resources: vec![ResourceDef {
                    name: "repository".into(),
                    wit_type: "tegmentum:git/types.repository-id".into(),
                }],
                capabilities: vec![CapabilityDef {
                    operation: "tegmentum:git/repository.read@1.0.0".into(),
                    resource_parameter: Some("repository".into()),
                }],
            },
        })
        .unwrap()
    }

    #[test]
    fn report_from_model_covers_every_category() {
        let m = build_model();
        let r = Report::from_model(&m);
        assert_eq!(r.namespace, "ai.tegmentum.git");
        assert_eq!(r.version, "1.0.0");
        assert_eq!(r.model_id, m.id.to_string());
        assert_eq!(r.principals, vec!["user".to_string()]);
        assert_eq!(r.attributes.len(), 1);
        assert_eq!(r.attributes[0].name, "verified");
        assert_eq!(r.relationships[0].name, "member-of");
        assert_eq!(r.resources[0].wit_type, "tegmentum:git/types.repository-id");
        assert_eq!(
            r.capabilities[0].operation,
            "tegmentum:git/repository.read@1.0.0"
        );
        assert_eq!(r.capabilities[0].resource_parameter.as_deref(), Some("repository"));
    }

    #[test]
    fn human_render_names_every_capability() {
        let m = build_model();
        let r = Report::from_model(&m);
        let mut buf = Vec::new();
        write_human(&mut buf, &r).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("tegmentum:git/repository.read@1.0.0"));
        assert!(s.contains("resource: repository"));
    }
}
