//! Slice 6b/proc-macro compile-verification.
//!
//! Invokes the actual `bindgen!` macro against a real WIT
//! file. If this test compiles, we've proven end-to-end:
//! WIT parse → codegen → macro expansion → generated code
//! compiles against wasmos-runtime-api and typechecks
//! against a real trait impl.
//!
//! This is the compile-verification the golden test in
//! `runtime/bindgen/tests/fixture_golden.rs` couldn't do
//! (because a crate's own build.rs can't depend on the
//! crate's own lib). The proc-macro path threads the needle:
//! the macro's build depends on the codegen library, and
//! consumer crates that use the macro compile against
//! wasmos-runtime-api on their own dep graph.

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_runtime_api::{
    HostCallContext, HostImports, RuntimeResult,
};

// The actual macro invocation. Reads WIT from
// `tests/expand-wit/`, generates code for the `demo-world`
// world, injects inline.
wasmos_runtime_bindgen_macro::bindgen!({
    path: "tests/expand-wit",
    world: "demo-world",
});

// Consumer implementation of the greet interface. If any of
// the emitter's trait signatures are wrong, this file
// wouldn't compile.
struct MyGreet;

#[async_trait]
impl demo::expand::greet::Host for MyGreet {
    async fn hello(
        &self,
        _ctx: &mut HostCallContext<'_>,
        name: String,
    ) -> RuntimeResult<String> {
        Ok(format!("hello, {name}"))
    }
}

#[test]
fn macro_expanded_types_compile() {
    // Point construction (Slice 1).
    let p = Point { x: 3, y: 7 };
    // Enum (Slice 1).
    let c = Color::Red;
    // Variant (Slice 1).
    let m = MaybeNum::Some(42);

    // Host impl (Slice 2).
    let imports = HostImports::new();
    let _imports =
        demo::expand::greet::add_to_host_imports(imports, Arc::new(MyGreet));

    // Compile-check names only — no runtime execution needed.
    let _ = p;
    let _ = c;
    let _ = m;
}

#[test]
fn slice_1_value_roundtrips_still_work() {
    // Confirm the roundtrip impls the Slice 1 emitter
    // produced work against real Value construction.
    use wasmos_runtime_api::Value;

    let p = Point { x: 10, y: 20 };
    let v: Value = p.clone().into();
    let p2: Point = Point::try_from(v).expect("roundtrip");
    assert_eq!(p, p2);

    let c = Color::Blue;
    let v: Value = c.into();
    let c2: Color = Color::try_from(v).expect("roundtrip");
    assert_eq!(c, c2);
}
