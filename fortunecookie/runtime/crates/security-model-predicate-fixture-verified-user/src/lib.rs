//! FC-0031 Phase 6 fixture — a minimal wasm predicate.
//!
//! Evaluates the caller's `verified` attribute:
//!
//! - Attribute present as `Bool(true)` → [`Decision::Allow`].
//! - Attribute present as `Bool(false)`, any other type, or absent
//!   → [`Decision::Deny`].
//!
//! Deliberately small — the point of this fixture is to prove the
//! wasmos-runtime-api → wasmtime-v48 → predicate loop end-to-end,
//! not to demonstrate policy expressiveness. Real predicates layer
//! richer rules on top of the same wire shape.

#[allow(warnings)]
mod bindings;

use bindings::exports::security_model::predicate::predicate::{
    AttributeValue, Context, Decision, Guest,
};

struct Component;

impl Guest for Component {
    fn evaluate(ctx: Context) -> Decision {
        for pair in &ctx.attributes {
            if pair.name == "verified" {
                if matches!(pair.value, AttributeValue::Bool(true)) {
                    return Decision::Allow;
                }
                return Decision::Deny;
            }
        }
        Decision::Deny
    }
}

bindings::export!(Component with_types_in bindings);
