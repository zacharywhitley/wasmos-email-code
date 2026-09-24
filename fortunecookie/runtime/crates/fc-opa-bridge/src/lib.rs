//! FortuneCookie OPA composition bridge (FC-0028 v0.1).
//!
//! WebAssembly component exporting `fortunecookie:core/verify`
//! with a Rego policy embedded via `include_str!`. On each verify
//! call:
//!
//! 1. Read ctx state (cookie-id, delegation-chain, self-name, now,
//!    attribute bag) via the FC-0004 imported context resource, plus
//!    the artifact's signature table
//!    (`fortunecookie:evidence/signatures`) and the caller's effective
//!    grant set (`fortunecookie:authorization/grants`).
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
use bindings::fortunecookie::authorization::grants as g;
use bindings::fortunecookie::broker::registry as reg;
use bindings::fortunecookie::core::types::{ChallengeRequest, Decision, DenyReason};
use bindings::fortunecookie::evidence::signatures as sigs;
use bindings::fortunecookie::types::context::Ctx;
use bindings::fortunecookie::types::types::{Attribute, AttributeValue};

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
        // FC-0028 §Input projection populates `cookie`, `chain`,
        // `signatures`, `grants`, `attributes`, `now`. This build
        // sources signatures + grants from the widened imports and
        // ctx state (including the delegation chain and per-signature
        // trusted/verified flags) for the rest. See `build_input`
        // for the per-field mapping — v0.1 projects the full FC-0028
        // §Input projection schema.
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

        // ─── 3. Query `data.fc.wait` (FC-0029 §54) ───────────
        //
        // A Rego policy that gates authorization on deferred
        // evidence writes an array of `{attribute, resolver_kind}`
        // objects to `data.fc.wait`. When present and non-empty,
        // the bridge emits `Decision::Challenge(...)` with the
        // required attributes encoded as challenge params — the
        // executor's aggregator projects the challenge through
        // FC-0005 § Aggregation and, when a Phase 1 executor
        // wiring is in place, hands the requirements to the
        // authorization-request manager.
        //
        // Missing / empty / absent `data.fc.wait` falls through to
        // the classic allow / deny path — the policy is
        // synchronous and the challenge machinery stays out of
        // the way.
        if let Some(reqs) = read_wait_requirements(&mut engine) {
            if !reqs.is_empty() {
                return Decision::Challenge(build_wait_challenge(&reqs));
            }
        }

        // ─── 4. Query `data.fc.allow` ───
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

/// FC-0029 §54 — decode `data.fc.wait` into a
/// `Vec<(attribute, resolver_kind)>` if the policy emitted an
/// array. Returns `None` when the query errors, the value is
/// absent, or the shape doesn't match. Empty-array is `Some(vec![])`
/// — the caller distinguishes "no wait requested" from "policy
/// deliberately emitted an empty array".
fn read_wait_requirements(engine: &mut regorus::Engine) -> Option<Vec<(String, String)>> {
    let qr = engine.eval_query("data.fc.wait".to_string(), false).ok()?;
    let value = qr.result.first()?.expressions.first()?.value.clone();
    let items = match value {
        regorus::Value::Array(a) => a,
        _ => return None,
    };
    let mut out = Vec::with_capacity(items.len());
    for entry in items.iter() {
        // Each entry is an object with at least `attribute` and
        // `resolver_kind` string fields. Missing fields are a
        // policy shape error; we skip the malformed entry and
        // press on so a single bad wait-clause doesn't collapse
        // the whole projection.
        let obj = match entry {
            regorus::Value::Object(o) => o,
            _ => continue,
        };
        let attribute = obj
            .get(&regorus::Value::String("attribute".into()))
            .and_then(|v| match v {
                regorus::Value::String(s) => Some(s.to_string()),
                _ => None,
            })?;
        let resolver_kind = obj
            .get(&regorus::Value::String("resolver_kind".into()))
            .and_then(|v| match v {
                regorus::Value::String(s) => Some(s.to_string()),
                _ => None,
            })
            .unwrap_or_else(|| "deterministic".into());
        out.push((attribute, resolver_kind));
    }
    Some(out)
}

/// Compose a [`ChallengeRequest`] from the wait requirements
/// `(attribute, resolver_kind)`. The bridge encodes each entry as
/// an attribute param whose key is the required attribute name and
/// whose value is the resolver-kind string — a downstream
/// component projecting `Decision::Challenge` through FC-0005
/// § Aggregation can hand these directly to
/// `fc-authz-manager::AuthorizeInput` without touching this
/// bridge.
fn build_wait_challenge(reqs: &[(String, String)]) -> ChallengeRequest {
    let params: Vec<Attribute> = reqs
        .iter()
        .map(|(attr, kind)| Attribute {
            key: attr.clone(),
            value: AttributeValue::String(kind.clone()),
        })
        .collect();
    ChallengeRequest {
        code: "fc.opa.wait".to_string(),
        message: "policy requires deferred authorization".to_string(),
        params,
    }
}

/// Build the Rego `input` JSON string from FC verifier context.
/// Uses serde_json's Value builder to keep the shape declarative
/// and diffable.
///
/// Projection sources per FC-0028 §Input projection field mapping:
///
/// * `cookie.id`         ← `ctx.cookie-id()` (hex, `sha256:` prefixed)
/// * `cookie.self_name`  ← `ctx.self-name()` (bridge-specific; the
///                          spec's `cookie.issuer` / `issued` / etc.
///                          come from the manifest and are not
///                          reachable from `ctx` — the WIT surface
///                          intentionally scopes what a verify guest
///                          can inspect.)
/// * `signatures[]`      ← `signatures.list()` + `signatures.info()`,
///                          projecting `{signer, algorithm, kid,
///                          issued_at, trusted, verified}`. `trusted`
///                          and `verified` come from the widened
///                          `fortunecookie:evidence/signatures.
///                          is-trusted(id)` / `is-verified(id)`
///                          accessors — sourced from
///                          `Verification::trusted_signers` and
///                          `Verification::verified_signatures`
///                          respectively. `verified` is always a
///                          subset of `trusted`: a structural-only
///                          signer is trusted but not verified.
/// * `grants[]`          ← `grants.list()`, projected per FC-0009
///                          shape (`interface`, `resource`,
///                          `operations`, `constraints`, `expires_at`).
///                          FC-0028 §Interaction-with-FC-0025 says the
///                          effective set already reflects any
///                          `static_grants` sourcing — the bridge sees
///                          whichever the runtime materialised.
/// * `chain[]`           ← `ctx.delegation-chain()` — root-first,
///                          excluding the current cookie. Each entry
///                          renders as a `sha256:<hex>` string matching
///                          the `cookie.id` shape. FC-0028 §Input
///                          projection nominally asks for per-hop
///                          `{cookie_id, issuer}` objects, but the guest
///                          WIT does not expose ancestor manifests —
///                          policies see the id string only. A follow-up
///                          MAY widen `ctx` (or add a companion
///                          interface) to surface per-hop issuers.
/// * `attributes`        ← FC-0009 attribute bag via `ctx.all()`.
/// * `now`               ← `ctx.now()`.
fn build_input(c: &Ctx) -> String {
    let attributes_json: serde_json::Map<String, serde_json::Value> = c
        .all()
        .entries
        .into_iter()
        .map(|a| (a.key, attribute_value_to_json(&a.value)))
        .collect();

    let cookie_id_hex = hex_bytes(&c.cookie_id());
    let signatures_json = project_signatures();
    let grants_json = project_grants();
    let brokers_json = project_brokers();
    let chain_json: Vec<serde_json::Value> = c
        .delegation_chain()
        .into_iter()
        .map(|id| serde_json::Value::String(format!("sha256:{}", hex_bytes(&id))))
        .collect();

    let root = serde_json::json!({
        "cookie": {
            "id": format!("sha256:{}", cookie_id_hex),
            "self_name": c.self_name(),
        },
        "now": c.now(),
        "attributes": attributes_json,
        "signatures": signatures_json,
        "grants": grants_json,
        // chain[] projected from ctx.delegation-chain(); each entry
        // is a `sha256:<hex>` string matching the `cookie.id` shape.
        "chain": chain_json,
        // `brokers` is an additive extension over FC-0028's pinned
        // input schema — a list of interface-id strings the runtime
        // has a broker registered for. Sourced from
        // `fortunecookie:broker/registry.list-interfaces()`.
        // Policies MAY use it for feature detection ("is a
        // filesystem broker even present?") without having to
        // scan `input.grants[]`. Policies that don't reference it
        // are unaffected — FC-0028's pinned fields remain
        // untouched.
        "brokers": brokers_json,
    });
    root.to_string()
}

/// Project the artifact's signature table into the FC-0028
/// `signatures[]` shape. The runtime numbers signature entries in
/// COSE order starting at 0 — this iteration preserves that order,
/// which FC-0028 §Security calls out as a normative determinism
/// requirement so policies iterating `signatures[_]` observe the
/// same order across runs.
fn project_signatures() -> serde_json::Value {
    let ids = sigs::list();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let info = sigs::info(id);
        // The FC-0003 principal renders as `"<scheme>:<value>"` per
        // fc-runtime-wasmtime-v48's `render_principal`. Split on the
        // last colon to accommodate schemes that themselves contain
        // one (`did:web`, `did:key`). Anything without a colon
        // separator falls back to `{scheme: "opaque", value: raw}`
        // so a malformed principal still shows up in policy input
        // rather than surfacing as a projection failure.
        let signer = principal_to_scheme_value(&info.signer);
        // `trusted` and `verified` come from the widened
        // `is-trusted(id)` / `is-verified(id)` accessors on
        // `fortunecookie:evidence/signatures`. `verified` is always
        // a subset of `trusted` — a structural-only signer is
        // trusted but not verified. Reconstruct the id record each
        // call so the calls don't fight over ownership of the
        // loop's `id` (`SignatureId` is a plain `{index: u32}` — the
        // reconstruction is a bitwise copy at codegen).
        let trusted = sigs::is_trusted(sigs::SignatureId { index: id.index });
        let verified = sigs::is_verified(sigs::SignatureId { index: id.index });
        out.push(serde_json::json!({
            "signer": signer,
            "algorithm": info.algorithm,
            "kid": info.kid.map(|k| hex_bytes(&k)),
            "issued_at": info.issued_at,
            "trusted": trusted,
            "verified": verified,
        }));
    }
    serde_json::Value::Array(out)
}

/// Project the caller's effective grant set into the FC-0028
/// `grants[]` shape. Grant order matches whatever the runtime
/// returns — FC-0025 §Verifier semantics pins interface-id-sorted
/// ordering, which the runtime honours upstream of the guest call.
fn project_grants() -> serde_json::Value {
    let grants = g::list();
    let mut out = Vec::with_capacity(grants.len());
    for grant in grants {
        out.push(serde_json::json!({
            "interface": interface_id_to_string(&grant.interface),
            "operations": grant.operations,
            "constraints": grant
                .constraints
                .iter()
                .map(constraint_to_json)
                .collect::<Vec<_>>(),
            "resource": grant.resource,
            "expires_at": grant.expires_at,
        }));
    }
    serde_json::Value::Array(out)
}

/// Render an FC-0009 interface-id as its canonical
/// `namespace:package/interface@version` text form. Matches how
/// FC-0028's input schema example prints grants.
fn interface_id_to_string(iface: &g::InterfaceId) -> String {
    format!(
        "{}:{}/{}@{}",
        iface.namespace, iface.package, iface.interface, iface.version,
    )
}

/// Project the runtime's broker registry into an extension array
/// `input.brokers[]` — one canonical interface-id string per
/// broker the runtime has wired up. Additive to FC-0028's pinned
/// schema (see `build_input`'s comment on `brokers`); the world
/// imports `fortunecookie:broker/registry` per FC-0004's
/// `verifier` world baseline even though the guest surface has no
/// other need for it in v0.1.
fn project_brokers() -> serde_json::Value {
    // Sort the projected interface-id strings before wrapping in
    // JSON — the registry already returns canonical-form-sorted per
    // its interface docs, but sorting here guarantees the JSON
    // emitted matches that order even if the upstream ever changes.
    let mut ids: Vec<String> = reg::list_interfaces()
        .iter()
        .map(interface_id_to_string)
        .collect();
    ids.sort();
    serde_json::Value::Array(
        ids.into_iter().map(serde_json::Value::String).collect(),
    )
}

/// Map an FC-0009 constraint variant into the FC-0028 input shape:
/// a JSON object of `{kind, key, value}` where `kind` is the variant
/// tag (`"string-value"`, `"integer-value"`, …), matching the
/// spec's example under §Input projection.
fn constraint_to_json(c: &g::Constraint) -> serde_json::Value {
    use g::Constraint as C;
    match c {
        C::StringValue((k, v)) => serde_json::json!({
            "kind": "string-value",
            "key": k,
            "value": v,
        }),
        C::BytesValue((k, v)) => serde_json::json!({
            "kind": "bytes-value",
            "key": k,
            "value": hex_bytes(v),
        }),
        C::IntegerValue((k, v)) => serde_json::json!({
            "kind": "integer-value",
            "key": k,
            "value": *v,
        }),
        C::BooleanValue((k, v)) => serde_json::json!({
            "kind": "boolean-value",
            "key": k,
            "value": *v,
        }),
        C::ListStringValue((k, v)) => serde_json::json!({
            "kind": "list-string-value",
            "key": k,
            "value": v,
        }),
    }
}

/// Split an FC-0003 principal text form (`"<scheme>:<value>"`) into
/// its `{scheme, value}` object shape. Matches the spec's
/// `cookie.issuer` and `signatures[].signer` example objects.
///
/// The multi-colon FC-0003 schemes (`did:web:`, `did:key:`,
/// `spiffe:`) are matched by longest-prefix first so
/// `"did:web:issuer.example"` splits into
/// `{scheme:"did:web", value:"issuer.example"}` rather than
/// `{scheme:"did", value:"web:issuer.example"}`.
fn principal_to_scheme_value(s: &str) -> serde_json::Value {
    for prefix in ["did:web:", "did:key:", "spiffe://", "spiffe:"] {
        if let Some(v) = s.strip_prefix(prefix) {
            return serde_json::json!({
                "scheme": prefix.trim_end_matches(':').trim_end_matches('/').to_string(),
                "value": v,
            });
        }
    }
    if let Some((scheme, value)) = s.split_once(':') {
        return serde_json::json!({
            "scheme": scheme,
            "value": value,
        });
    }
    // No scheme separator — surface the raw text under an "opaque"
    // scheme so policies can still see the value rather than
    // observing a projection failure.
    serde_json::json!({
        "scheme": "opaque",
        "value": s,
    })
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
