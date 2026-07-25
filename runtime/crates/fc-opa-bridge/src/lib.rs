//! FortuneCookie OPA composition bridge (FC-0028 v0.1).
//!
//! WebAssembly component exporting `fortunecookie:core/verify`
//! with a Rego policy embedded via `include_str!`. On each verify
//! call:
//!
//! 1. Read ctx state (cookie-id, self-name, now, attribute bag) via
//!    the FC-0004 imported context resource.
//! 2. Project into a JSON `input` document per FC-0028 §Input
//!    projection.
//! 3. Evaluate the embedded Rego policy against the input.
//! 4. Lift the policy's `allow`/`deny_reason` into
//!    `fortunecookie:core/verify::decision` per FC-0028 §Output
//!    mapping.
//!
//! The policy lives at `policy.rego` in this crate and is
//! `include_str!`d at compile time — swapping the policy requires
//! rebuilding the bridge, which changes the component's
//! content-addressed digest and lets FC-0002 integrity checks catch
//! any manifest still referencing the old digest.

#[allow(warnings)]
mod bindings;

// Fail-closed getrandom backend. Regorus is deterministic when
// evaluating a fixed policy against fixed input; if getrandom is
// ever invoked it's a policy bug (a `rand()` call in Rego), not a
// runtime need. Same rationale as fc-admission-component.
getrandom::register_custom_getrandom!(fail_closed_getrandom);
fn fail_closed_getrandom(_dest: &mut [u8]) -> Result<(), getrandom::Error> {
    Err(getrandom::Error::UNSUPPORTED)
}

use bindings::exports::fortunecookie::core::verify::Guest;
use bindings::fortunecookie::core::types::{Decision, DenyReason};
use bindings::fortunecookie::types::context::Ctx;

/// The Rego policy this bridge evaluates. Embedded at build time so
/// the policy participates in FC-0002 component integrity.
const POLICY_SRC: &str = include_str!("../policy.rego");

/// Filename recorded in regorus's policy source table. Diagnostic
/// only — surfaces in error messages when policy evaluation fails.
const POLICY_NAME: &str = "policy.rego";

struct Component;

impl Guest for Component {
    fn verify(c: &Ctx) -> Decision {
        // ─── 1. Project ctx into a Rego input JSON document ───
        //
        // MVP scope: cookie-id (hex), self-name, now, and the
        // attribute bag. Signatures / chain / grants projection
        // is deferred until the bridge widens its world to
        // include fortunecookie:evidence + fortunecookie:authorization
        // (a follow-up commit — the current v0.1 world imports only
        // context + types per its declaration in wit/world.wit).
        let input = build_input(c);

        // ─── 2. Set up + evaluate ───
        let mut engine = regorus::Engine::new();

        if let Err(e) = engine.add_policy(POLICY_NAME.to_string(), POLICY_SRC.to_string()) {
            return deny_from_error("policy load", &e.to_string());
        }
        let rego_input = match regorus::Value::from_json_str(&input) {
            Ok(v) => v,
            Err(e) => return deny_from_error("input serialize", &e.to_string()),
        };
        // Engine::set_input returns () in regorus 0.11 — no error path.
        engine.set_input(rego_input);

        // ─── 3. Query `data.fc.allow` ───
        //
        // FC-0028 §Output mapping requires the policy to define
        // `allow` (boolean). Abstain-on-error preserves FC-0005
        // §Decision aggregation semantics — a broken policy
        // doesn't force a denial when other verifiers could still
        // succeed. Operators MUST monitor abstain rates per
        // FC-0028 §Security.
        let allow_result = engine.eval_query("data.fc.allow".to_string(), false);
        let allow = match allow_result {
            Ok(qr) => extract_first_bool(&qr).unwrap_or(false),
            Err(_) => return Decision::Abstain,
        };

        if allow {
            Decision::Allow
        } else {
            // Try to read `data.fc.deny_reason` for a specific
            // message; fall back to a generic reason when the
            // policy didn't define one.
            let reason_msg = match engine.eval_query("data.fc.deny_reason".to_string(), false) {
                Ok(qr) => extract_first_string(&qr)
                    .unwrap_or_else(|| "policy denied".to_string()),
                Err(_) => "policy denied".to_string(),
            };
            Decision::Deny(DenyReason {
                code: "fc.opa.denied".to_string(),
                message: reason_msg,
            })
        }
    }
}

/// Build the Rego `input` JSON string from FC verifier context.
/// Uses serde_json's Value builder to keep the shape declarative
/// and diffable.
fn build_input(c: &Ctx) -> String {
    let attributes_json: serde_json::Map<String, serde_json::Value> = c
        .all()
        .entries
        .into_iter()
        .map(|a| (a.key, attribute_value_to_json(&a.value)))
        .collect();

    let cookie_id_hex = hex_bytes(&c.cookie_id());

    let root = serde_json::json!({
        "cookie": {
            "id": format!("sha256:{}", cookie_id_hex),
            "self_name": c.self_name(),
        },
        "now": c.now(),
        "attributes": attributes_json,
        // Fields deferred to a later commit when the world widens:
        // chain, signatures, grants. Emitting them as empty arrays
        // now lets policies be written against a stable input shape
        // without breaking when the projection grows.
        "chain": [],
        "signatures": [],
        "grants": [],
    });
    root.to_string()
}

/// Convert the FC-0004 attribute-value variant into a JSON value.
/// Regorus consumes standard JSON; the variant's five arms map
/// naturally onto JSON's string / integer / boolean / bytes-as-hex /
/// array shapes.
fn attribute_value_to_json(
    v: &bindings::fortunecookie::types::types::AttributeValue,
) -> serde_json::Value {
    use bindings::fortunecookie::types::types::AttributeValue as A;
    // Variant names come from bindgen'd kebab-case → CamelCase
    // without the `-value` suffix.
    match v {
        A::String(s) => serde_json::Value::String(s.clone()),
        A::Integer(n) => serde_json::Value::Number((*n).into()),
        A::Boolean(b) => serde_json::Value::Bool(*b),
        A::Bytes(b) => serde_json::Value::String(hex_bytes(b)),
        A::ListString(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|s| serde_json::Value::String(s.clone()))
                .collect(),
        ),
    }
}

fn extract_first_bool(qr: &regorus::QueryResults) -> Option<bool> {
    // regorus returns QueryResults containing one QueryResult per
    // matched binding. For a value query like `data.fc.allow` the
    // first result's expressions[0].value is the answer.
    qr.result
        .first()
        .and_then(|r| r.expressions.first())
        .and_then(|e| match &e.value {
            regorus::Value::Bool(b) => Some(*b),
            _ => None,
        })
}

fn extract_first_string(qr: &regorus::QueryResults) -> Option<String> {
    qr.result
        .first()
        .and_then(|r| r.expressions.first())
        .and_then(|e| match &e.value {
            regorus::Value::String(s) => Some(s.to_string()),
            _ => None,
        })
}

fn deny_from_error(where_: &str, msg: &str) -> Decision {
    Decision::Deny(DenyReason {
        code: format!("fc.opa.{}", where_.replace(' ', "-")),
        message: msg.to_string(),
    })
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

bindings::export!(Component with_types_in bindings);
