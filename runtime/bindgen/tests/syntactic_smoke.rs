//! Slice 3 syntactic smoke — the emitter output is well-formed
//! Rust source.
//!
//! Parses the generated code with `syn::parse_file`. Doesn't
//! type-check (that needs a real crate context with the
//! wasmos-runtime-api dep resolved), doesn't semantic-check
//! (Slice 6 owns end-to-end verification against a real
//! adapter). What this catches: unbalanced braces, missing
//! semicolons, malformed macro invocations, unclosed strings —
//! the emitter regressions most likely to slip past
//! structural `.contains(...)` checks.

use wasmos_runtime_bindgen::Bindgen;

fn assert_generates_valid_rust(src: &str) {
    let mut resolve = wit_parser::Resolve::default();
    resolve
        .push_str(std::path::Path::new("test.wit"), src)
        .expect("wit parses");
    let world = resolve.worlds.iter().next().unwrap().0;
    let emitted = Bindgen::new(&resolve, world).generate().expect("gen ok");

    match syn::parse_file(&emitted) {
        Ok(_) => {}
        Err(e) => {
            // Print the emitted code with line numbers so a
            // regression is diagnosable.
            let mut numbered = String::new();
            for (i, line) in emitted.lines().enumerate() {
                numbered.push_str(&format!("{:4}: {line}\n", i + 1));
            }
            panic!(
                "emitter output is not valid Rust:\n\nERROR: {e}\n\nOUTPUT:\n{numbered}"
            );
        }
    }
}

#[test]
fn empty_world_parses() {
    assert_generates_valid_rust(
        r#"
        package demo:empty@0.1.0;
        world w {}
        "#,
    );
}

#[test]
fn record_variant_enum_flags_parse() {
    assert_generates_valid_rust(
        r#"
        package demo:types@0.1.0;
        interface iface {
            record point { x: u32, y: u32 }
            variant maybe { none, some(u32) }
            enum color { red, green, blue }
            flags perms { read, write, execute }
        }
        world w { import iface; }
        "#,
    );
}

#[test]
fn host_imports_and_guest_exports_parse() {
    assert_generates_valid_rust(
        r#"
        package demo:full@0.1.0;
        interface greet {
            hello: func(name: string) -> string;
            info: func(msg: string);
        }
        world w {
            import greet;
            export ping-pong: func(msg: string) -> string;
            export log: func(msg: string);
        }
        "#,
    );
}

#[test]
fn composed_types_parse() {
    assert_generates_valid_rust(
        r#"
        package demo:compose@0.1.0;
        interface iface {
            record msg {
                headers: list<string>,
                body: option<string>,
                trailer: result<u32, string>,
                pair: tuple<u32, string>,
            }
        }
        world w { import iface; }
        "#,
    );
}
