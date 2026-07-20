//! Minimal nested guest — a component with a single `add` export
//! and zero imports. Loaded by `guest-demo-loader` through the
//! portable `tegmentum:runtime` surface at run time.
//!
//! Kept small on purpose. The point is proving the outer control
//! plane → adapter → JS host → nested-component invocation path,
//! not exercising component-model container types.

#[allow(warnings)]
mod bindings;

struct Component;

impl bindings::Guest for Component {
    fn add(a: i32, b: i32) -> i32 {
        a + b
    }
}

bindings::export!(Component with_types_in bindings);
