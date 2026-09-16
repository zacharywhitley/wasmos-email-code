//! `fc-model visualize` — emit a compiled model's vocabulary as
//! a Graphviz `.dot` or a Mermaid `flowchart` graph.
//!
//! Two node classes:
//!
//! - **Principals + resources** — the vertices IAM facts terminate
//!   at.
//! - **Attributes + relationships + capabilities** — the edges +
//!   annotated leaves the vocabulary declares.
//!
//! The intent is a one-page reference an operator can pin to a
//! wall: at a glance, which principals hold which attributes,
//! which relationships connect them, and which capabilities gate
//! which resources.

use std::io::Write;

use security_model_core::CompiledModel;

use crate::ExitCode;

/// Command-line inputs for `fc-model visualize`.
#[derive(Clone, Debug)]
pub struct VisualizeArgs {
    /// Compiled-model JSON or raw source (TOML/JSON).
    pub model: std::path::PathBuf,
    /// Output format.
    pub format: Format,
}

/// Which graph format the visualizer emits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Graphviz `.dot` — pipe through `dot -Tpng` etc.
    Dot,
    /// Mermaid `flowchart TB` — paste into Markdown or a Mermaid
    /// live editor.
    Mermaid,
}

impl std::str::FromStr for Format {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dot" | "graphviz" => Ok(Format::Dot),
            "mermaid" | "mmd" => Ok(Format::Mermaid),
            other => Err(format!("unknown format `{other}` (expected dot|mermaid)")),
        }
    }
}

/// Run `fc-model visualize`.
pub fn run(args: &VisualizeArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    let model = match crate::inspect::load_or_compile_model(&args.model, stderr) {
        Ok(m) => m,
        Err(code) => return code,
    };
    let text = match args.format {
        Format::Dot => render_dot(&model),
        Format::Mermaid => render_mermaid(&model),
    };
    if let Err(e) = stdout.write_all(text.as_bytes()) {
        let _ = writeln!(stderr, "fc-model visualize: writing output: {e}");
        return ExitCode::Framing;
    }
    ExitCode::Allow
}

// ─── DOT ────────────────────────────────────────────────────────

/// Emit a Graphviz `.dot` graph. Deterministic — the input model's
/// canonical ordering means the same input produces byte-identical
/// output.
pub fn render_dot(model: &CompiledModel) -> String {
    let mut out = String::new();
    out.push_str("digraph security_model {\n");
    out.push_str(&format!(
        "  label=\"{}@{}\\n{}\";\n",
        model.source.namespace, model.source.version, model.id
    ));
    out.push_str("  labelloc=top;\n");
    out.push_str("  rankdir=LR;\n");
    out.push_str("  node [fontname=\"Helvetica\"];\n");

    // Principal + resource nodes — the real "things".
    for p in &model.source.principals {
        out.push_str(&format!(
            "  \"principal:{name}\" [label=\"{name}\", shape=ellipse, style=filled, fillcolor=\"#e0f2ff\"];\n",
            name = p.name
        ));
    }
    for r in &model.source.resources {
        out.push_str(&format!(
            "  \"resource:{name}\" [label=\"{name}\\n({wit})\", shape=box, style=filled, fillcolor=\"#fff4d6\"];\n",
            name = r.name,
            wit = escape_dot(&r.wit_type)
        ));
    }

    // Attributes as small notes anchored to a principal.
    for a in &model.source.attributes {
        let attr_id = format!("attr:{}:{}", a.principal, a.name);
        out.push_str(&format!(
            "  \"{attr_id}\" [label=\"{name}: {ty}\", shape=note, fontsize=10];\n",
            name = a.name,
            ty = a.ty.as_str()
        ));
        out.push_str(&format!(
            "  \"principal:{}\" -> \"{attr_id}\" [style=dotted, arrowhead=none];\n",
            a.principal
        ));
    }

    // Relationships — labelled directed edges from → to.
    for r in &model.source.relationships {
        out.push_str(&format!(
            "  \"{from_kind}:{from}\" -> \"{to_kind}:{to}\" [label=\"{name}\", color=\"#4b7fbf\"];\n",
            from_kind = endpoint_kind(model, &r.from),
            to_kind = endpoint_kind(model, &r.to),
            from = r.from,
            to = r.to,
            name = r.name,
        ));
    }

    // Capabilities — one node per operation, edge to its
    // resource-parameter's resource node when the capability is
    // resource-scoped.
    for c in &model.source.capabilities {
        let cap_id = format!("cap:{}", c.operation);
        out.push_str(&format!(
            "  \"{cap_id}\" [label=\"{op}\", shape=hexagon, style=filled, fillcolor=\"#d8f5c0\", fontsize=10];\n",
            op = escape_dot(&c.operation)
        ));
        if let Some(rp) = &c.resource_parameter {
            out.push_str(&format!(
                "  \"{cap_id}\" -> \"resource:{rp}\" [style=dashed, color=\"#5c9647\", label=\"scopes\"];\n"
            ));
        }
    }
    out.push_str("}\n");
    out
}

fn endpoint_kind(model: &CompiledModel, name: &str) -> &'static str {
    if model.source.principals.iter().any(|p| p.name == name) {
        "principal"
    } else if model.source.resources.iter().any(|r| r.name == name) {
        "resource"
    } else {
        "principal" // safe default — matches the compiler's
                    // validation that endpoints are declared
    }
}

fn escape_dot(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

// ─── Mermaid ────────────────────────────────────────────────────

/// Emit a Mermaid `flowchart TB` diagram. Same graph as DOT with a
/// Markdown-native syntax.
pub fn render_mermaid(model: &CompiledModel) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "%% {}@{} — {}\n",
        model.source.namespace, model.source.version, model.id
    ));
    out.push_str("flowchart TB\n");

    for p in &model.source.principals {
        out.push_str(&format!(
            "  {id}((\"{name}\"))\n",
            id = mermaid_id("p", &p.name),
            name = mermaid_label(&p.name)
        ));
    }
    for r in &model.source.resources {
        out.push_str(&format!(
            "  {id}[\"{name}<br/><small>{wit}</small>\"]\n",
            id = mermaid_id("r", &r.name),
            name = mermaid_label(&r.name),
            wit = mermaid_label(&r.wit_type)
        ));
    }
    for a in &model.source.attributes {
        let aid = mermaid_id("a", &format!("{}_{}", a.principal, a.name));
        out.push_str(&format!(
            "  {aid}>\"{name}: {ty}\"]\n",
            name = mermaid_label(&a.name),
            ty = a.ty.as_str()
        ));
        out.push_str(&format!(
            "  {p} -.-> {aid}\n",
            p = mermaid_id("p", &a.principal)
        ));
    }
    for r in &model.source.relationships {
        let from_id = match endpoint_kind(model, &r.from) {
            "principal" => mermaid_id("p", &r.from),
            _ => mermaid_id("r", &r.from),
        };
        let to_id = match endpoint_kind(model, &r.to) {
            "principal" => mermaid_id("p", &r.to),
            _ => mermaid_id("r", &r.to),
        };
        out.push_str(&format!(
            "  {from_id} -->|{name}| {to_id}\n",
            name = mermaid_label(&r.name)
        ));
    }
    for c in &model.source.capabilities {
        let cid = mermaid_id("c", &c.operation);
        out.push_str(&format!(
            "  {cid}{{{{\"{op}\"}}}}\n",
            op = mermaid_label(&c.operation)
        ));
        if let Some(rp) = &c.resource_parameter {
            out.push_str(&format!(
                "  {cid} -. scopes .-> {r}\n",
                r = mermaid_id("r", rp)
            ));
        }
    }
    out
}

fn mermaid_id(prefix: &str, raw: &str) -> String {
    let mut safe = String::with_capacity(prefix.len() + raw.len() + 1);
    safe.push_str(prefix);
    safe.push('_');
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            safe.push(ch);
        } else {
            safe.push('_');
        }
    }
    safe
}

fn mermaid_label(s: &str) -> String {
    s.replace('"', "&quot;")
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
                namespace: "test.ns".into(),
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
                    name: "repo".into(),
                    wit_type: "wit:x/types.repo".into(),
                }],
                capabilities: vec![CapabilityDef {
                    operation: "wit:x/repo.read@1.0.0".into(),
                    resource_parameter: Some("repo".into()),
                }],
            },
        })
        .unwrap()
    }

    #[test]
    fn dot_output_has_digraph_header_and_all_categories() {
        let s = render_dot(&build_model());
        assert!(s.starts_with("digraph security_model"));
        assert!(s.contains("principal:user"));
        assert!(s.contains("resource:repo"));
        assert!(s.contains("attr:user:verified"));
        assert!(s.contains("member-of"));
        assert!(s.contains("cap:wit:x/repo.read@1.0.0"));
        assert!(s.contains("scopes"));
    }

    #[test]
    fn dot_output_escapes_double_quotes_in_labels() {
        // Contrived WIT type with a quote character.
        use security_model_core::ResourceDef;
        let mut m = build_model();
        m.source.resources.push(ResourceDef {
            name: "quoted".into(),
            wit_type: r#"wit:x/types."odd""#.into(),
        });
        let s = render_dot(&m);
        // The backslash escapes the internal quote.
        assert!(s.contains(r#"\"odd\""#));
    }

    #[test]
    fn mermaid_output_starts_with_flowchart_and_lists_nodes() {
        let s = render_mermaid(&build_model());
        assert!(s.contains("flowchart TB"));
        assert!(s.contains("p_user"));
        assert!(s.contains("r_repo"));
        // Attribute anchored to its principal via dotted edge.
        assert!(s.contains("p_user -.->"));
        // Capability node hexagon shape.
        assert!(s.contains("c_wit_x_repo_read_1_0_0"));
        // Capability -> resource scoping edge uses dashed arrow.
        assert!(s.contains("scopes"));
    }

    #[test]
    fn mermaid_id_replaces_non_alnum_with_underscores() {
        assert_eq!(mermaid_id("p", "user"), "p_user");
        assert_eq!(mermaid_id("c", "wit:x/repo.read@1.0.0"), "c_wit_x_repo_read_1_0_0");
    }

    #[test]
    fn format_from_str_accepts_aliases() {
        use std::str::FromStr;
        assert_eq!(Format::from_str("dot").unwrap(), Format::Dot);
        assert_eq!(Format::from_str("Graphviz").unwrap(), Format::Dot);
        assert_eq!(Format::from_str("mermaid").unwrap(), Format::Mermaid);
        assert_eq!(Format::from_str("MMD").unwrap(), Format::Mermaid);
        assert!(Format::from_str("svg").is_err());
    }
}
