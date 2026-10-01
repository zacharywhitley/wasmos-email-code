//! Slice 6 golden test — the emitter's output for the fixture
//! WIT parses cleanly and contains every consumer-facing item
//! the arc plan promises.
//!
//! Fixture at `tests/wit-fixture/world.wit`. Small — enough to
//! exercise every emitter surface Slices 1-3 landed:
//!
//! - Value types: record, enum, variant, flags.
//! - Host-import interfaces: `types` (types only, no
//!   functions) + `greet` (functions with + without result).
//! - Guest-export functions: with + without result.
//!
//! ## Two-layer verification
//!
//! 1. **Syntactic** (`syn::parse_file`) — the emitter didn't
//!    produce garbage.
//! 2. **Structural** — the emitter produced EXACTLY the
//!    consumer-facing items the arc plan documents. If a
//!    slice regresses (e.g. Slice 3's `call_ping_pong`
//!    accessor disappears), a specific assertion fails and
//!    names the missing item.
//!
//! ## What waits for Slice 6b
//!
//! Actually COMPILING the emitter's output against
//! wasmos-runtime-api requires either:
//! - A build.rs setup (blocked on a crate split — the
//!   emitter's own build.rs can't depend on the emitter
//!   crate).
//! - A proc-macro façade (would eat this test).
//! - A separate `wasmos-runtime-bindgen-fixture` crate that
//!   consumes the fixture output via `include!` at build
//!   time from a checked-in generated file.
//!
//! Option 3 is the natural next step and lives in a
//! follow-on. Option 2 is the eventual proc-macro landing.

use std::fs;
use std::path::PathBuf;

use wasmos_runtime_bindgen::Bindgen;

fn generate_fixture() -> String {
    let wit_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/wit-fixture");
    let src = fs::read_to_string(wit_dir.join("world.wit")).expect("read wit");
    let mut resolve = wit_parser::Resolve::default();
    resolve
        .push_str(&wit_dir.join("world.wit"), &src)
        .expect("wit parses");
    // First (only) world in the fixture package.
    let world = resolve.worlds.iter().next().expect("world present").0;
    Bindgen::new(&resolve, world)
        .generate()
        .expect("bindgen ok")
}

#[test]
fn fixture_parses_as_valid_rust() {
    let out = generate_fixture();
    match syn::parse_file(&out) {
        Ok(_) => {}
        Err(e) => {
            let mut numbered = String::new();
            for (i, line) in out.lines().enumerate() {
                numbered.push_str(&format!("{:4}: {line}\n", i + 1));
            }
            panic!("fixture output invalid Rust:\n{e}\n\n{numbered}");
        }
    }
}

#[test]
fn fixture_contains_slice_1_value_types() {
    let out = generate_fixture();
    // Record
    assert!(
        out.contains("pub struct Point"),
        "Slice 1: Point struct missing"
    );
    assert!(out.contains("pub x: u32"));
    assert!(out.contains("pub y: u32"));
    // Enum
    assert!(
        out.contains("pub enum Color"),
        "Slice 1: Color enum missing"
    );
    assert!(out.contains("    Red,"));
    // Variant
    assert!(
        out.contains("pub enum MaybeNum"),
        "Slice 1: MaybeNum missing"
    );
    assert!(out.contains("    Some(u32),"));
    // Flags
    assert!(out.contains("pub struct Perms"), "Slice 1: Perms missing");
    assert!(out.contains("pub read: bool"));
    // Roundtrip impls
    assert!(
        out.contains("impl ::core::convert::TryFrom<::wasmos_runtime_api::Value> for Point"),
        "Slice 1: Point TryFrom missing"
    );
    assert!(
        out.contains("impl ::core::convert::From<Point> for ::wasmos_runtime_api::Value"),
        "Slice 1: Point From missing"
    );
}

#[test]
fn fixture_contains_slice_2_host_imports() {
    let out = generate_fixture();
    // Interface `greet` module + IFACE_NAME const
    assert!(
        out.contains(r#"pub const IFACE_NAME: &str = "demo:fixture/greet@0.1.0""#),
        "Slice 2: greet IFACE_NAME missing"
    );
    // Host trait
    assert!(
        out.contains("pub trait Host:"),
        "Slice 2: Host trait missing"
    );
    // Host trait methods
    assert!(
        out.contains("async fn hello(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, name: ::std::string::String)"),
        "Slice 2/5: hello method missing"
    );
    assert!(
        out.contains("async fn log(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, msg: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<()>;"),
        "Slice 2/5: log method (no-return) missing"
    );
    // Dispatcher
    assert!(
        out.contains("pub struct Dispatcher<T: Host>"),
        "Slice 2: Dispatcher missing"
    );
    assert!(
        out.contains("impl<T: Host> ::wasmos_runtime_api::HostCall for Dispatcher<T>"),
        "Slice 2: HostCall impl missing"
    );
    // Registration function
    assert!(
        out.contains("pub fn add_to_host_imports<T: Host>"),
        "Slice 2: add_to_host_imports missing"
    );
}

#[test]
fn fixture_contains_slice_3_guest_exports() {
    let out = generate_fixture();
    // World struct
    assert!(
        out.contains("pub struct DemoWorld<'a>"),
        "Slice 3: DemoWorld struct missing"
    );
    assert!(out.contains("instance: &'a mut ::wasmos_runtime_api::Instance"));
    // Constructor
    assert!(
        out.contains("pub fn new(instance: &'a mut ::wasmos_runtime_api::Instance)"),
        "Slice 3: DemoWorld::new missing"
    );
    // Typed export accessor with return
    assert!(
        out.contains("pub async fn call_ping_pong(&mut self, msg: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<::std::string::String>"),
        "Slice 3: call_ping_pong missing"
    );
    // Typed export accessor without return
    assert!(
        out.contains(
            "pub async fn call_tick(&mut self) -> ::wasmos_runtime_api::RuntimeResult<()>"
        ),
        "Slice 3: call_tick (no-arg no-return) missing"
    );
    // Underlying invocation site
    assert!(
        out.contains(r#"self.instance.call_export("ping-pong", &args).await"#),
        "Slice 3: call_export invocation missing"
    );
}

#[test]
fn fixture_output_stable_across_regeneration() {
    // Deterministic output — running the emitter twice on
    // the same input must produce byte-identical output.
    // Regression guard against nondeterministic HashMap
    // iteration leaking in through wit-parser or our own
    // walker.
    let a = generate_fixture();
    let b = generate_fixture();
    assert_eq!(a, b, "emitter output must be deterministic");
}
