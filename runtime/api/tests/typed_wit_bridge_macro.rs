//! Priority 3 follow-up (2026-09-24): verify
//! `impl_typed_host_for_wit_bridge!` opts a user-defined
//! `#[derive(WitRecord)]` type into typed host + export dispatch
//! by round-tripping it through `TypedHostArgs::from_values` +
//! `TypedHostRet::to_values`.
//!
//! Also exercises a Variant type to prove the macro works over any
//! `WitBridge` shape, not just records.

use wasmos_runtime_api::{
    impl_typed_host_for_wit_bridge, TypedHostArgs, TypedHostRet, Value, WitRecord, WitVariant,
};

#[derive(Clone, Debug, PartialEq, WitRecord)]
struct Point {
    x: i32,
    y: i32,
}
impl_typed_host_for_wit_bridge!(Point);

#[derive(Clone, Debug, PartialEq, WitVariant)]
enum Shape {
    Circle(i32),
    Rect { w: u32, h: u32 },
    None,
}
impl_typed_host_for_wit_bridge!(Shape);

#[test]
fn record_round_trips_through_typed_lift_lower() {
    let p = Point { x: 3, y: 4 };
    let vals = <Point as TypedHostRet>::to_values(p.clone());
    assert_eq!(
        vals.len(),
        1,
        "record lowers to exactly one Value (the Value::Record variant)"
    );
    matches!(vals[0], Value::Record(_));
    let round = <Point as TypedHostArgs>::from_values(vals).expect("record round-trips");
    assert_eq!(round, p);
}

#[test]
fn variant_round_trips_through_typed_lift_lower_ok_arm() {
    let s = Shape::Circle(7);
    let vals = <Shape as TypedHostRet>::to_values(s.clone());
    assert_eq!(vals.len(), 1);
    let round = <Shape as TypedHostArgs>::from_values(vals).expect("variant round-trips (Circle)");
    assert_eq!(round, s);
}

#[test]
fn variant_round_trips_through_typed_lift_lower_record_arm() {
    let s = Shape::Rect { w: 100, h: 200 };
    let vals = <Shape as TypedHostRet>::to_values(s.clone());
    assert_eq!(vals.len(), 1);
    let round = <Shape as TypedHostArgs>::from_values(vals).expect("variant round-trips (Rect)");
    assert_eq!(round, s);
}

#[test]
fn variant_round_trips_through_typed_lift_lower_unit_arm() {
    let s = Shape::None;
    let vals = <Shape as TypedHostRet>::to_values(s.clone());
    assert_eq!(vals.len(), 1);
    let round = <Shape as TypedHostArgs>::from_values(vals).expect("variant round-trips (None)");
    assert_eq!(round, s);
}

#[test]
fn record_arity_mismatch_surfaces_as_clean_error() {
    let err = <Point as TypedHostArgs>::from_values(Vec::new())
        .expect_err("empty vec should not lift into a record");
    let msg = format!("{err}");
    assert!(
        msg.contains("Point") && msg.contains("expected 1 value"),
        "arity error names the type + expected count; got: {msg}"
    );
}

#[test]
fn point_composes_in_tuple_slot() {
    // Priority 3 scope check — after the impl_typed_host_for_wit_bridge!
    // opt-in, the record should be usable inside the tuple + Result +
    // Option + Vec container blankets. Compile-only assertions.
    fn args<T: TypedHostArgs>() {}
    fn ret<T: TypedHostRet>() {}
    args::<(Point, i32)>();
    args::<Option<Point>>();
    args::<Result<Point, i32>>();
    args::<Vec<Point>>();
    ret::<(Point,)>();
    ret::<Option<Point>>();
    ret::<Result<Point, String>>();
    ret::<Vec<Point>>();
}
