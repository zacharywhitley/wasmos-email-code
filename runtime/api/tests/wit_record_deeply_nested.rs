//! Test whether `#[derive(WitRecord)]` accepts fields with deeply-
//! nested containers (`Option<Vec<T>>`, `Vec<Option<T>>`,
//! `Vec<Vec<T>>`). Historically flagged as "wrap in intermediate
//! WitRecord" workaround; this test proves whether the field-by-
//! field WitBridge delegation actually composes.

use wasmos_runtime_api::{Value, WitBridge, WitRecord};

#[derive(Debug, Clone, PartialEq, WitRecord)]
struct OptionOfVec {
    xs: Option<Vec<u32>>,
    name: String,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
struct VecOfOption {
    xs: Vec<Option<u32>>,
    name: String,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
struct VecOfVec {
    matrix: Vec<Vec<u32>>,
}

#[test]
fn option_of_vec_round_trips() {
    let some = OptionOfVec {
        xs: Some(vec![1, 2, 3]),
        name: "s".into(),
    };
    let v = some.to_value();
    let back = OptionOfVec::from_value(v).unwrap();
    assert_eq!(back, some);

    let none = OptionOfVec {
        xs: None,
        name: "n".into(),
    };
    let v = none.to_value();
    let back = OptionOfVec::from_value(v).unwrap();
    assert_eq!(back, none);
}

#[test]
fn vec_of_option_round_trips() {
    let orig = VecOfOption {
        xs: vec![Some(1), None, Some(3)],
        name: "mixed".into(),
    };
    let v = orig.to_value();
    let back = VecOfOption::from_value(v).unwrap();
    assert_eq!(back, orig);
}

#[test]
fn vec_of_vec_round_trips() {
    let orig = VecOfVec {
        matrix: vec![vec![1, 2], vec![3, 4, 5], vec![]],
    };
    let v = orig.to_value();
    let back = VecOfVec::from_value(v).unwrap();
    assert_eq!(back, orig);
}

#[test]
fn option_of_vec_wire_shape_is_option_of_list() {
    let some = OptionOfVec {
        xs: Some(vec![10, 20]),
        name: "s".into(),
    };
    let v = some.to_value();
    // Value::Record with field xs = Option(Some(List(...))).
    match v {
        Value::Record(fields) => {
            let xs_field = fields
                .iter()
                .find(|(k, _)| k == "xs")
                .expect("xs field")
                .clone();
            match xs_field.1 {
                Value::Option(Some(boxed)) => match *boxed {
                    Value::List(items) => {
                        assert_eq!(items.len(), 2);
                        assert!(matches!(items[0], Value::U32(10)));
                        assert!(matches!(items[1], Value::U32(20)));
                    }
                    other => panic!("xs inner: expected Value::List, got {other:?}"),
                },
                other => panic!("xs: expected Value::Option(Some), got {other:?}"),
            }
        }
        other => panic!("expected Value::Record, got {other:?}"),
    }
}
