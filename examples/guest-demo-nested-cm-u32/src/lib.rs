// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. On native hosts
// (macOS / Linux workspace builds) `bindings.rs` doesn't exist because
// `cargo component build` isn't part of `cargo build --workspace`.
// Gating the whole surface produces an empty native cdylib. Mirrors
// the pattern in crates/adapter-{wasmtime,js,wamr}.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks up
        // src/bindings.rs even though we're nested inside `mod component`.
        include!("bindings.rs");
    }

    use bindings::tegmentum::common::errors::ErrorCategory;
    use bindings::wasmos::runtime::component_model::{
        Component as CmComponent, Instance as CmInstance,
    };
    use bindings::wasmos::runtime::core::Runtime;
    use bindings::wasmos::runtime::types::{ResourceLimits, Value};

    const INNER_BYTES: &[u8] =
        include_bytes!("../../../tests/e2e-fixtures/inner-01-scalar.component.wasm");

    /// Encode step (1..=3) and error category (0..=7) into a sentinel:
    ///   -(step * 10 + category_offset)
    /// so from_bytes/InvalidArgument (step=1, cat=3) → -13.
    fn err_sentinel(step: i32, cat: ErrorCategory) -> i32 {
        let cat_i = match cat {
            ErrorCategory::NotFound => 0,
            ErrorCategory::AlreadyExists => 1,
            ErrorCategory::PermissionDenied => 2,
            ErrorCategory::InvalidArgument => 3,
            ErrorCategory::ResourceExhausted => 4,
            ErrorCategory::Io => 5,
            ErrorCategory::Unsupported => 6,
            ErrorCategory::Internal => 7,
        };
        -(step * 10 + cat_i)
    }

    struct Component;

    impl bindings::Guest for Component {
        fn run() -> i32 {
            let rt = Runtime::new(ResourceLimits {
                max_memory_bytes: Some(64 * 1024 * 1024),
                cycle_budget: None,
            });

            let cmp = match CmComponent::from_bytes(&rt, INNER_BYTES) {
                Ok(c) => c,
                Err(e) => return err_sentinel(1, e.category),
            };

            let inst = match CmInstance::from_component(&rt, &cmp, &[]) {
                Ok(i) => i,
                Err(e) => return err_sentinel(2, e.category),
            };

            // inner-01-scalar exports `add: func(u32, u32) -> u32`.
            // VI32(5) + VI32(7) forces adapter-wasmtime to consult
            // param-kinds and coerce to CvU32.
            let results = match inst.invoke("add", &[Value::VI32(5), Value::VI32(7)]) {
                Ok(r) => r,
                Err(e) => return err_sentinel(3, e.category),
            };

            match results.as_slice() {
                [Value::VI32(v)] => *v,
                [] => -84,
                _ => -85,
            }
        }
    }

    // Expected: 12 (add(5, 7) from inner-01-scalar's `add: func(u32, u32) -> u32`).

    bindings::export!(Component with_types_in bindings);
} // mod component
