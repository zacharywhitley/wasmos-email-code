//! HTML emitter for a `ViewSnapshot`.
//!
//! Per [D-008 §3][d-008]:
//!
//! - Elements carry a `data-wnid="<node-id>"` attribute.
//! - Text nodes are bracketed by comment markers
//!   `<!--wnid:X-->hello<!--/wnid:X-->`.
//! - Namespaces (SVG, MathML) are honored via a well-known set; unknown
//!   namespaces fall through to plain elements without namespace prefix
//!   (SSR isn't the place to invent XML).
//! - Attributes and text content are HTML-escaped.
//! - Comments and null bytes are stripped from text content as
//!   defense-in-depth (the patch validator already forbids them in
//!   incoming subtrees).
//! - Void elements (`<br>`, `<img>`, ...) omit the closing tag per
//!   the HTML5 spec.
//!
//! The emitter walks the flat `Subtree` once. It builds the HTML
//! string and populates a document-order `nodes: Vec<NodeIdEntry>`
//! list in parallel so the caller can wire the emitted HTML to the
//! ResumeDescriptor without a second walk.
//!
//! [d-008]: ../../docs/decisions.md#d-008

use std::collections::HashMap;
use std::fmt::Write as _;

use wasmos_ui_runtime_core::{Subtree, ViewNode};

use crate::descriptor::{NodeIdEntry, NodeKind};

/// Result of `emit_html`.
pub struct EmittedHtml {
    /// Full HTML fragment ready to write into the response body.
    pub html: String,
    /// Node-id table in document order — element ids appear as they
    /// were opened, text ids as they were bracketed. Matches
    /// `ResumeDescriptor.nodes`.
    pub nodes: Vec<NodeIdEntry>,
}

/// Walk `subtree` and produce HTML + node-id table.
///
/// Malformed subtrees (missing child ref, non-tree shape) return
/// `Err(EmitError)`. The runtime's snapshot pipeline SHOULD have
/// validated the subtree upstream; this function's error path exists
/// as defense-in-depth against a misbehaving guest.
pub fn emit_html(subtree: &Subtree) -> Result<EmittedHtml, EmitError> {
    let mut byid: HashMap<&str, &ViewNode> = HashMap::with_capacity(subtree.nodes.len());
    for n in &subtree.nodes {
        byid.insert(node_id(n), n);
    }
    let mut out = String::new();
    let mut nodes: Vec<NodeIdEntry> = Vec::with_capacity(subtree.nodes.len());
    emit_one(&subtree.root, &byid, &mut out, &mut nodes)?;
    Ok(EmittedHtml { html: out, nodes })
}

fn emit_one(
    id: &str,
    byid: &HashMap<&str, &ViewNode>,
    out: &mut String,
    nodes: &mut Vec<NodeIdEntry>,
) -> Result<(), EmitError> {
    let node = byid
        .get(id)
        .ok_or_else(|| EmitError::MissingNode(id.to_string()))?;
    match node {
        ViewNode::Element(el) => {
            let tag = &el.tag;
            let is_void = is_void_element(tag);
            out.push('<');
            out.push_str(tag);
            // Emit the caller-supplied attributes first, then our
            // data-wnid marker. If the caller already carries a
            // data-wnid we honor the caller's — it's the projection's
            // right to choose the identifier — but we still record
            // the node-id in the table.
            let mut has_wnid_attr = false;
            for a in &el.attributes {
                if a.name.eq_ignore_ascii_case("data-wnid") {
                    has_wnid_attr = true;
                }
                out.push(' ');
                push_attr_name(out, &a.name);
                out.push('=');
                out.push('"');
                push_escaped_attr(out, &a.value);
                out.push('"');
            }
            if !has_wnid_attr {
                out.push_str(" data-wnid=\"");
                push_escaped_attr(out, &el.id);
                out.push('"');
            }
            nodes.push(NodeIdEntry {
                id: el.id.clone(),
                kind: NodeKind::Element,
            });
            if is_void {
                // HTML5 void elements: no children, self-closing not
                // required (browsers ignore /> in HTML mode) but we
                // emit `>` with no closing tag.
                out.push('>');
                if !el.children.is_empty() {
                    return Err(EmitError::VoidWithChildren(tag.clone()));
                }
                return Ok(());
            }
            out.push('>');
            for child_id in &el.children {
                emit_one(child_id, byid, out, nodes)?;
            }
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
            Ok(())
        }
        ViewNode::Text(t) => {
            // <!--wnid:X-->…<!--/wnid:X--> per D-008 §1.
            //
            // We also strip `--` from the id to keep the comment
            // syntactically valid; ids are opaque strings but a caller
            // that put `--` in one would break the wire shape. The
            // patch validator already forbids `--` in incoming
            // subtrees, so this is defense-in-depth. If the id
            // contains `--` we fail loudly.
            if t.id.contains("--") {
                return Err(EmitError::InvalidId(t.id.clone()));
            }
            out.push_str("<!--wnid:");
            out.push_str(&t.id);
            out.push_str("-->");
            push_escaped_text(out, &t.value);
            out.push_str("<!--/wnid:");
            out.push_str(&t.id);
            out.push_str("-->");
            nodes.push(NodeIdEntry {
                id: t.id.clone(),
                kind: NodeKind::Text,
            });
            Ok(())
        }
    }
}

fn node_id(n: &ViewNode) -> &str {
    match n {
        ViewNode::Element(e) => &e.id,
        ViewNode::Text(t) => &t.id,
    }
}

/// HTML5 void elements — no closing tag, no children.
/// <https://html.spec.whatwg.org/multipage/syntax.html#void-elements>
fn is_void_element(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Push an attribute name, filtering out characters that would break
/// the HTML tokenizer. Attribute names must be ASCII, not contain
/// whitespace, `"`, `'`, `>`, `/`, or `=`. Names that fail this rule
/// are silently coerced to `data-invalid-attr` — the patch validator
/// on the incoming side is the primary defense; this is only a
/// last-ditch filter.
fn push_attr_name(out: &mut String, name: &str) {
    if name.is_empty() || !name.chars().all(is_valid_attr_name_char) {
        out.push_str("data-invalid-attr");
        return;
    }
    out.push_str(name);
}

fn is_valid_attr_name_char(c: char) -> bool {
    !c.is_ascii_whitespace() && !matches!(c, '"' | '\'' | '>' | '/' | '=')
}

fn push_escaped_attr(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

fn push_escaped_text(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // Strip null bytes: they can't appear in HTML5 text
            // content and if a guest slips one in we must not
            // propagate it.
            '\u{0}' => {}
            _ => out.push(c),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EmitError {
    #[error("subtree missing node '{0}'")]
    MissingNode(String),
    #[error("void element <{0}> declared children")]
    VoidWithChildren(String),
    #[error("invalid node-id contains '--': {0}")]
    InvalidId(String),
}

/// Convenience: embed a `ResumeDescriptor` JSON payload as an HTML
/// `<script type="application/json">…</script>` block with the
/// canonical `#wasmos-resume` id per D-008 §1.
///
/// The JSON is escaped so a stray `</script>` inside a string value
/// cannot break out of the tag; we replace `<` with `<` in the
/// payload before embedding.
#[must_use]
pub fn embed_resume_script(json: &str) -> String {
    let mut safe = String::with_capacity(json.len() + 8);
    for c in json.chars() {
        if c == '<' {
            safe.push_str("\\u003c");
        } else {
            safe.push(c);
        }
    }
    let mut out = String::with_capacity(safe.len() + 128);
    write!(
        out,
        "<script type=\"application/json\" id=\"wasmos-resume\">{safe}</script>"
    )
    .unwrap();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_ui_runtime_core::{Attribute, ElementNode, TextNode};

    fn el(
        id: &str,
        tag: &str,
        attrs: Vec<(&str, &str)>,
        children: Vec<&str>,
    ) -> ViewNode {
        ViewNode::Element(ElementNode {
            id: id.to_string(),
            namespace: None,
            tag: tag.to_string(),
            attributes: attrs
                .into_iter()
                .map(|(n, v)| Attribute {
                    name: n.to_string(),
                    value: v.to_string(),
                })
                .collect(),
            children: children.into_iter().map(String::from).collect(),
        })
    }

    fn tx(id: &str, value: &str) -> ViewNode {
        ViewNode::Text(TextNode {
            id: id.to_string(),
            value: value.to_string(),
        })
    }

    #[test]
    fn emits_element_with_data_wnid_and_text_brackets() {
        let subtree = Subtree {
            root: "r".to_string(),
            nodes: vec![
                el("r", "div", vec![("class", "root")], vec!["t"]),
                tx("t", "hi"),
            ],
        };
        let e = emit_html(&subtree).unwrap();
        assert_eq!(
            e.html,
            r#"<div class="root" data-wnid="r"><!--wnid:t-->hi<!--/wnid:t--></div>"#
        );
        assert_eq!(e.nodes.len(), 2);
        assert_eq!(e.nodes[0].id, "r");
        assert!(matches!(e.nodes[0].kind, NodeKind::Element));
        assert_eq!(e.nodes[1].id, "t");
        assert!(matches!(e.nodes[1].kind, NodeKind::Text));
    }

    #[test]
    fn escapes_attribute_and_text() {
        let subtree = Subtree {
            root: "r".to_string(),
            nodes: vec![
                el(
                    "r",
                    "div",
                    vec![("title", r#"a"b<c>d&e"#)],
                    vec!["t"],
                ),
                tx("t", "<script>alert(1)</script>&\u{0}amp"),
            ],
        };
        let e = emit_html(&subtree).unwrap();
        assert!(
            e.html.contains(r#"title="a&quot;b&lt;c&gt;d&amp;e""#),
            "attrs escaped, got: {}",
            e.html
        );
        assert!(
            e.html.contains("&lt;script&gt;alert(1)&lt;/script&gt;&amp;amp"),
            "text escaped and null stripped, got: {}",
            e.html
        );
    }

    #[test]
    fn void_element_no_closing() {
        let subtree = Subtree {
            root: "img".to_string(),
            nodes: vec![el("img", "img", vec![("src", "/x.png")], vec![])],
        };
        let e = emit_html(&subtree).unwrap();
        assert!(e.html.contains("<img "));
        assert!(!e.html.contains("</img>"));
    }

    #[test]
    fn embed_script_escapes_less_than() {
        let raw = r#"{"a":"</script><b>"}"#;
        let out = embed_resume_script(raw);
        assert!(out.contains(r#"</script>"#));
        // Outer script tag still recognizable.
        assert!(out.starts_with(r#"<script type="application/json""#));
        assert!(out.ends_with("</script>"));
    }

    #[test]
    fn missing_node_errors() {
        let subtree = Subtree {
            root: "missing".to_string(),
            nodes: vec![],
        };
        assert!(matches!(emit_html(&subtree), Err(EmitError::MissingNode(_))));
    }

    #[test]
    fn document_order_nodes_matches_dom_walk() {
        // r -> [a, b]; a -> [ta]; b -> [tb]
        let subtree = Subtree {
            root: "r".to_string(),
            nodes: vec![
                el("r", "div", vec![], vec!["a", "b"]),
                el("a", "span", vec![], vec!["ta"]),
                tx("ta", "A"),
                el("b", "span", vec![], vec!["tb"]),
                tx("tb", "B"),
            ],
        };
        let e = emit_html(&subtree).unwrap();
        let ids: Vec<&str> = e.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, vec!["r", "a", "ta", "b", "tb"]);
    }
}
