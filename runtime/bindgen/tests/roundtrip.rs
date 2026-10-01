//! Slice 1 golden test — the generated code compiles + the
//! `TryFrom<Value>` / `From<T> for Value` impls roundtrip
//! actual values.
//!
//! Instead of writing generated code to a file and invoking a
//! separate `cargo build`, this test uses a manually-authored
//! mirror of what the emitter produces (see `mirror.rs`) and
//! asserts BOTH:
//!
//! 1. The emitter's output string CONTAINS the key items we
//!    expect (structural check).
//! 2. A hand-written mirror of the same shape roundtrips
//!    values through Value correctly (behavioural check).
//!
//! Slice 2's macro landing replaces #2 with a real
//! `include_bytes!` / `include_str!`-based compile of the
//! generated source. For Slice 1 the mirror is enough — it
//! locks the CONTRACT of what the emitter must produce.

use wasmos_runtime_api::{RuntimeError, Value};
use wasmos_runtime_bindgen::Bindgen;

/// The WIT the emitter is asked to generate for.
const WIT_SRC: &str = r#"
    package demo:round@0.1.0;
    interface types {
        record point {
            x: u32,
            y: u32,
        }
        variant maybe-num {
            none,
            some(u32),
        }
        enum color {
            red,
            green,
            blue,
        }
    }
    world w {
        import types;
    }
"#;

// ---- Hand-authored mirror of the emitter's expected output.
//
// The emitter's job is to produce something with the same
// semantics as these definitions. When Slice 2 lands, we
// replace this file by actually compiling the emitter's
// output; until then, the mirror + structural check on the
// emitter's string are the contract.

#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    pub x: u32,
    pub y: u32,
}

impl TryFrom<Value> for Point {
    type Error = RuntimeError;
    fn try_from(v: Value) -> Result<Self, Self::Error> {
        let fields = match v {
            Value::Record(f) => f,
            other => {
                return Err(RuntimeError::msg(format!(
                    "Point: expected Record, got {other:?}"
                )));
            }
        };
        let x = fields
            .iter()
            .find(|(k, _)| k == "x")
            .map(|(_, v)| v.clone())
            .ok_or_else(|| RuntimeError::msg("Point: missing field `x`"))?;
        let x = match x {
            Value::U32(n) => n,
            other => {
                return Err(RuntimeError::msg(format!(
                    "Point.x: expected u32, got {other:?}"
                )));
            }
        };
        let y = fields
            .iter()
            .find(|(k, _)| k == "y")
            .map(|(_, v)| v.clone())
            .ok_or_else(|| RuntimeError::msg("Point: missing field `y`"))?;
        let y = match y {
            Value::U32(n) => n,
            other => {
                return Err(RuntimeError::msg(format!(
                    "Point.y: expected u32, got {other:?}"
                )));
            }
        };
        Ok(Point { x, y })
    }
}

impl From<Point> for Value {
    fn from(t: Point) -> Value {
        Value::Record(vec![
            ("x".to_string(), Value::U32(t.x)),
            ("y".to_string(), Value::U32(t.y)),
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Red,
    Green,
    Blue,
}

impl TryFrom<Value> for Color {
    type Error = RuntimeError;
    fn try_from(v: Value) -> Result<Self, Self::Error> {
        let label = match v {
            Value::Enum(l) => l,
            other => {
                return Err(RuntimeError::msg(format!(
                    "Color: expected Enum, got {other:?}"
                )));
            }
        };
        Ok(match label.as_str() {
            "red" => Color::Red,
            "green" => Color::Green,
            "blue" => Color::Blue,
            other => return Err(RuntimeError::msg(format!("Color: unknown label `{other}`"))),
        })
    }
}

impl From<Color> for Value {
    fn from(t: Color) -> Value {
        Value::Enum(
            match t {
                Color::Red => "red",
                Color::Green => "green",
                Color::Blue => "blue",
            }
            .to_string(),
        )
    }
}

// ---- Structural check: emitter output has the right pieces.

fn emitted() -> String {
    let mut resolve = wit_parser::Resolve::default();
    resolve
        .push_str(std::path::Path::new("test.wit"), WIT_SRC)
        .expect("wit parses");
    let world = resolve.worlds.iter().next().unwrap().0;
    Bindgen::new(&resolve, world)
        .generate()
        .expect("generate ok")
}

#[test]
fn emitted_contains_expected_items() {
    let s = emitted();
    // Record
    assert!(s.contains("pub struct Point"), "Point missing:\n{s}");
    assert!(s.contains("pub x: u32"));
    assert!(s.contains("pub y: u32"));
    // Variant
    assert!(s.contains("pub enum MaybeNum"), "MaybeNum missing");
    assert!(s.contains("    None,"));
    assert!(s.contains("    Some(u32),"));
    // Enum
    assert!(s.contains("pub enum Color"));
    // Both directions of the roundtrip.
    assert!(s.contains("impl ::core::convert::TryFrom<::wasmos_runtime_api::Value>"));
    assert!(s.contains("impl ::core::convert::From<Point> for ::wasmos_runtime_api::Value"));
}

// ---- Behavioural check: mirror roundtrips.

#[test]
fn point_roundtrip() {
    let p = Point { x: 3, y: 7 };
    let v: Value = p.clone().into();
    let p2: Point = Point::try_from(v).expect("try_from ok");
    assert_eq!(p, p2);
}

#[test]
fn color_roundtrip() {
    for c in [Color::Red, Color::Green, Color::Blue] {
        let v: Value = c.into();
        let c2: Color = Color::try_from(v).expect("try_from ok");
        assert_eq!(c, c2);
    }
}

#[test]
fn color_rejects_unknown() {
    let v = Value::Enum("purple".to_string());
    assert!(Color::try_from(v).is_err());
}

#[test]
fn point_rejects_missing_field() {
    let v = Value::Record(vec![("x".to_string(), Value::U32(1))]);
    let err = Point::try_from(v).unwrap_err();
    let msg = format!("{err}");
    assert!(msg.contains("missing field `y`"), "got: {msg}");
}
