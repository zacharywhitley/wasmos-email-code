//! Integration tests for the visualization IR — full source →
//! parse → validate → compile → JSON round-trip pipelines. Each test
//! exercises a scenario a real consumer (the CLI, `<vela-chart>`
//! setVisualization) would exercise.

use wasmos_viz_ir::{
    compile_source, ChartPaletteRoles, CompileSourceError, CompiledEncodingValue,
};

fn seed() -> ChartPaletteRoles {
    ChartPaletteRoles::seed()
}

#[test]
fn end_to_end_headline_example() {
    let src = r#"
visualization "request-latency" {
    source dataset {
        query: "SELECT bucket, service, latency FROM request_log"
        columns: [bucket: temporal, service: string, latency: number]
    }
    marks {
        line {
            x: bucket
            y: latency
            stroke: chart-categorical(service)
        }
    }
    interactions {
        hover: highlight-mark
        click: emit-selection
    }
    style {
        padding: 24
        axes { chart-axis-line, chart-grid }
    }
}
"#;
    let cv = compile_source(src, &seed()).expect("compile");
    let json = serde_json::to_string_pretty(&cv).expect("serialize");
    // Round-trip byte-identical.
    let decoded: wasmos_viz_ir::CompiledVisualization =
        serde_json::from_str(&json).expect("decode");
    assert_eq!(decoded, cv);
    assert_eq!(cv.name, "request-latency");
    assert_eq!(cv.sources.len(), 1);
    assert_eq!(cv.marks.len(), 1);
    assert_eq!(cv.marks[0].mark_type, "line");
    // stroke encoding is a role reference.
    let stroke = cv.marks[0]
        .encodings
        .iter()
        .find(|e| e.channel == "stroke")
        .expect("stroke encoding");
    match &stroke.value {
        CompiledEncodingValue::Role {
            role,
            domain_column,
        } => {
            assert_eq!(role, "chart-categorical");
            assert_eq!(domain_column, "service");
        }
        other => panic!("expected role encoding, got {other:?}"),
    }
    // required_roles picks up both mark colour + axis roles.
    assert!(cv.required_roles.contains(&"chart-categorical".to_string()));
    assert!(cv.required_roles.contains(&"chart-axis-line".to_string()));
    assert!(cv.required_roles.contains(&"chart-grid".to_string()));
}

#[test]
fn end_to_end_multi_mark_example() {
    let src = r#"
visualization "combined" {
    source data {
        query: "SELECT x, y1, y2, category FROM t"
        columns: [x: number, y1: number, y2: number, category: string]
    }
    marks {
        bar { x: x, y: y1, fill: chart-categorical(category) }
        line { x: x, y: y2, stroke: chart-categorical(category) }
    }
}
"#;
    let cv = compile_source(src, &seed()).expect("compile");
    assert_eq!(cv.marks.len(), 2);
    assert_eq!(cv.marks[0].mark_type, "bar");
    assert_eq!(cv.marks[1].mark_type, "line");
}

#[test]
fn end_to_end_static_source_no_interactions_no_style() {
    let src = r#"
visualization "minimal" {
    source d {
        query: "SELECT 1 AS x"
        columns: [x: number]
    }
    marks { point { x: x } }
}
"#;
    let cv = compile_source(src, &seed()).expect("compile");
    assert!(cv.interactions.is_empty());
    assert!(cv.style.padding.is_none());
    assert!(cv.style.axis_roles.is_empty());
    assert!(cv.required_roles.is_empty());
}

#[test]
fn end_to_end_rejects_undefined_columns_with_useful_message() {
    let src = r#"
visualization "bad" {
    source d {
        query: "SELECT x FROM t"
        columns: [x: number]
    }
    marks { bar { x: x, y: not_a_column } }
}
"#;
    let err = compile_source(src, &seed()).expect_err("should fail");
    let display = err.display(src);
    assert!(display.contains("not_a_column"), "{display}");
}

#[test]
fn end_to_end_rejects_unknown_role_at_style_layer() {
    let src = r#"
visualization "bad" {
    source d {
        query: "SELECT x FROM t"
        columns: [x: number]
    }
    marks { point { x: x } }
    style { axes { not-a-role } }
}
"#;
    let err = compile_source(src, &seed()).expect_err("should fail");
    match err {
        CompileSourceError::Compile(_) => {}
        other => panic!("expected compile error, got {other:?}"),
    }
}

#[test]
fn end_to_end_arc_mark_uses_polar_channels() {
    let src = r#"
visualization "donut" {
    source d {
        query: "SELECT slice, magnitude, category FROM t"
        columns: [slice: string, magnitude: number, category: string]
    }
    marks {
        arc {
            angle: magnitude
            radius: magnitude
            fill: chart-categorical(category)
        }
    }
}
"#;
    let cv = compile_source(src, &seed()).expect("compile");
    let channels: Vec<_> = cv.marks[0]
        .encodings
        .iter()
        .map(|e| e.channel.as_str())
        .collect();
    assert!(channels.contains(&"angle"));
    assert!(channels.contains(&"radius"));
    assert!(channels.contains(&"fill"));
}

#[test]
fn end_to_end_arc_mark_rejects_xy_channels() {
    let src = r#"
visualization "bad" {
    source d {
        query: "SELECT s FROM t"
        columns: [s: number]
    }
    marks { arc { x: s } }
}
"#;
    let err = compile_source(src, &seed()).expect_err("should fail");
    match err {
        CompileSourceError::Compile(_) => {}
        other => panic!("expected compile error, got {other:?}"),
    }
}

#[test]
fn end_to_end_source_query_preserved_verbatim() {
    let src = r#"
visualization "sql-verbatim" {
    source d {
        query: "SELECT COUNT(*), AVG(latency) FROM t WHERE ts > NOW() - INTERVAL '1 hour' GROUP BY service"
        columns: [count: number, avg_latency: number, service: string]
    }
    marks { bar { x: service, y: count } }
}
"#;
    let cv = compile_source(src, &seed()).expect("compile");
    assert!(cv.sources[0]
        .query
        .contains("INTERVAL '1 hour'"));
}

#[test]
fn end_to_end_json_matches_visualization_wit_shape_expectations() {
    // The compiled shape has stable field names; test them so a
    // downstream JS reader doesn't get surprised by field renames.
    let src = r#"
visualization "shape" {
    source d {
        query: "s"
        columns: [x: number, y: number]
    }
    marks { scatter { x: x, y: y } }
    style { padding: 12 }
}
"#;
    let cv = compile_source(src, &seed()).unwrap();
    let json: serde_json::Value = serde_json::to_value(&cv).unwrap();
    // Top-level camelCase.
    assert!(json.get("name").is_some());
    assert!(json.get("sources").is_some());
    assert!(json.get("marks").is_some());
    assert!(json.get("requiredRoles").is_some());
    // Mark encodings use `channel` + `value`.
    let enc = &json["marks"][0]["encodings"][0];
    assert!(enc.get("channel").is_some());
    assert!(enc.get("value").is_some());
    // Encoding value has a `kind` discriminant.
    assert!(enc["value"].get("kind").is_some());
    // Style is camelCased.
    assert!(json["style"].get("padding").is_some());
    assert!(json["style"].get("axisRoles").is_some());
}
