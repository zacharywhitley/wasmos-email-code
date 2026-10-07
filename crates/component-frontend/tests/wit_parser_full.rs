//! Item 3 — exercise the real `wit-parser` lowering path against a
//! richer-than-lite WIT source (resources, variants, records).

use component_frontend::decode_wit_text;

#[test]
fn resources_variants_records_round_trip() {
    let src = r#"
        package test:example@0.1.0;

        interface rich {
            resource counter {
                constructor();
                increment: func();
                value: func() -> u32;
            }

            variant status {
                ok,
                err(string),
            }

            record point {
                x: f64,
                y: f64,
            }

            compute: func(input: point) -> status;
        }

        world app {
            export rich;
        }
    "#;
    let program = decode_wit_text(src, "test.wit").unwrap();
    assert!(
        program.interfaces.len() >= 1,
        "at least the `rich` interface"
    );
    assert!(
        program.resources.len() >= 1,
        "counter resource present"
    );
    assert!(
        program.worlds.len() >= 1,
        "world `app` present"
    );
    // Compute function has one param and one result.
    let compute = program
        .functions
        .iter()
        .find(|(_, f)| f.name == "compute")
        .map(|(_, f)| f);
    let compute = compute.expect("compute function present");
    assert_eq!(compute.params.len(), 1);
    assert_eq!(compute.results.len(), 1);
}

#[test]
fn list_and_option_types() {
    let src = r#"
        package test:lists@0.1.0;
        interface x {
            each: func(xs: list<string>) -> option<u32>;
        }
    "#;
    let program = decode_wit_text(src, "lists.wit").unwrap();
    let each = program
        .functions
        .iter()
        .find(|(_, f)| f.name == "each")
        .map(|(_, f)| f)
        .expect("`each` function present");
    assert_eq!(each.params.len(), 1);
    assert_eq!(each.results.len(), 1);
}
