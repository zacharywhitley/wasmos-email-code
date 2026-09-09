//! Async sibling of `guest-demo-nested-cm`. Same nested-component
//! pipeline — see that crate's docstring — but the terminal
//! invocation goes through `Instance::invoke_async` so
//! `tests/e2e_nested_cm_async.rs` can exercise the Phase 7 real
//! body (`host:wasmtime/component-func.call-async`).

// wit-bindgen expansion in bindings.rs (wasm target only).
#![allow(unsafe_code)]

#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        include!("bindings.rs");
    }

    use bindings::tegmentum::common::errors::ErrorCategory;
    use bindings::wasmos::runtime::component_model::{
        Component as CmComponent, Instance as CmInstance,
    };
    use bindings::wasmos::runtime::core::Runtime;
    use bindings::wasmos::runtime::types::{ResourceLimits, Value};

    const INNER_BYTES: &[u8] =
        include_bytes!("../../../tests/e2e-fixtures/inner-noop.component.wasm");

    /// Encode step (1..=3) and error category (0..=7) into a sentinel:
    ///   -(step * 10 + category_offset)
    /// so from_bytes/InvalidArgument (step=1, cat=3) → -13. Matches
    /// the sibling sync fixture's convention so the runtime tests
    /// can decode either the same way.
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

            // The only difference from the sibling sync fixture: this
            // path uses `invoke_async` rather than `invoke`. Under
            // adapter-wasmtime, this routes through
            // `host:wasmtime/component-func.call-async` — see
            // `crates/adapter-wasmtime/src/lib.rs::invoke_via` for
            // the switch.
            let results = match inst.invoke_async("answer", &[]) {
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

    // Expected: 42 (from inner-noop.component.wasm's `answer: func() -> s32`).

    bindings::export!(Component with_types_in bindings);
} // mod component
