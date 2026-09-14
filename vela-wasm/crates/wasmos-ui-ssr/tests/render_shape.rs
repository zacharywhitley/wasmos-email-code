//! D-008 §3 test 5 — given a snapshot, the HTML emitter produces
//! output with correct `data-wnid` on every element and correct
//! comment brackets on every text; descriptor's `nodes` list matches
//! document-order walk of the HTML.

use wasmos_ui_ssr::{
    descriptor::NodeKind,
    html::emit_html,
    Attribute, ElementNode, Subtree, TextNode, ViewNode,
};

fn el(id: &str, tag: &str, attrs: Vec<(&str, &str)>, children: Vec<&str>) -> ViewNode {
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
fn html_and_descriptor_agree_on_node_order_and_shape() {
    // Mirrors the counter guest's snapshot shape.
    let subtree = Subtree {
        root: "counter:root".to_string(),
        nodes: vec![
            el(
                "counter:root",
                "div",
                vec![("class", "counter")],
                vec!["counter:label", "counter:display"],
            ),
            el(
                "counter:label",
                "span",
                vec![],
                vec!["counter:label:text"],
            ),
            tx("counter:label:text", "Count: "),
            el(
                "counter:display",
                "span",
                vec![("aria-live", "polite")],
                vec!["counter:display:text"],
            ),
            tx("counter:display:text", "0"),
        ],
    };
    let out = emit_html(&subtree).unwrap();

    // Every element in the emitted HTML MUST carry data-wnid.
    assert!(out.html.contains(r#"data-wnid="counter:root""#));
    assert!(out.html.contains(r#"data-wnid="counter:label""#));
    assert!(out.html.contains(r#"data-wnid="counter:display""#));

    // Every text MUST be bracketed by wnid comments.
    assert!(out.html.contains("<!--wnid:counter:label:text-->Count: <!--/wnid:counter:label:text-->"));
    assert!(out.html.contains("<!--wnid:counter:display:text-->0<!--/wnid:counter:display:text-->"));

    // Node table order equals document order.
    let ids: Vec<&str> = out.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "counter:root",
            "counter:label",
            "counter:label:text",
            "counter:display",
            "counter:display:text",
        ]
    );

    // Kinds line up.
    assert_eq!(out.nodes[0].kind, NodeKind::Element);
    assert_eq!(out.nodes[1].kind, NodeKind::Element);
    assert_eq!(out.nodes[2].kind, NodeKind::Text);
    assert_eq!(out.nodes[3].kind, NodeKind::Element);
    assert_eq!(out.nodes[4].kind, NodeKind::Text);
}

#[test]
fn html_length_bounds_are_sane_for_a_realistic_snapshot() {
    // Guard against accidental O(n^2) or exponential blowup.
    let mut nodes: Vec<ViewNode> = vec![el(
        "row-root",
        "ul",
        vec![],
        (0..100).map(|i| format!("li-{i}")).collect::<Vec<_>>().iter().map(String::as_str).collect(),
    )];
    for i in 0..100 {
        let li_id = format!("li-{i}");
        let tx_id = format!("li-{i}:text");
        nodes.push(el(&li_id, "li", vec![], vec![&tx_id]));
        nodes.push(tx(&tx_id, &format!("item {i}")));
    }
    let subtree = Subtree {
        root: "row-root".to_string(),
        nodes,
    };
    let out = emit_html(&subtree).unwrap();
    // 1 ul + 100 li + 100 text ≈ 201 entries.
    assert_eq!(out.nodes.len(), 201);
    // HTML should be O(nodes), not O(n^2). A tight upper bound is
    // 500 bytes per entry (element open+close+wnid+text bracket).
    assert!(out.html.len() < 200 * 500);
}
