//! Runtime evaluator tests — allow / deny outcomes for a spectrum of
//! predicates + facet accesses, plus end-to-end trait smoke through
//! `RuntimeAuth::authorize`.

use std::sync::Arc;

use wasmos_auth::{
    provider::RuntimeAuth, AuthorizationRequest, ContextEntry, Effect, PrincipalKind,
    PrincipalRecord,
};
use wasmos_policy::PolicyProvider;

fn principal(id: &str) -> PrincipalRecord {
    PrincipalRecord::new(id, PrincipalKind::HumanUser, "test:idp")
}

fn ctx(pairs: &[(&str, &str)]) -> Vec<ContextEntry> {
    pairs
        .iter()
        .map(|(k, v)| ContextEntry {
            key: Arc::from(*k),
            value: Arc::from(*v),
        })
        .collect()
}

async fn decide(policy: &PolicyProvider, req: AuthorizationRequest) -> (Effect, String) {
    let d = policy.authorize(req).await.expect("provider should decide");
    (d.effect, d.policy.to_string())
}

fn make_provider(src: &str) -> PolicyProvider {
    PolicyProvider::from_source(src).expect("compile ok")
}

// ------------------------------------------------------------------
// Fail-closed default
// ------------------------------------------------------------------

#[tokio::test]
async fn no_matching_rule_denies_fail_closed() {
    let p = make_provider(r#"policy "docs" { allow document.read(id) }"#);
    let req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    let (effect, name) = decide(&p, req).await;
    assert_eq!(effect, Effect::Deny);
    assert_eq!(name, "docs#no-match");
}

// ------------------------------------------------------------------
// Basic allow paths
// ------------------------------------------------------------------

#[tokio::test]
async fn allow_unconditional() {
    let p = make_provider(r#"policy "docs" { allow document.read(id) }"#);
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

#[tokio::test]
async fn allow_with_principal_id_match() {
    let p = make_provider(
        r#"policy "docs" {
            allow document.read(id) if principal.id == "alice"
        }"#,
    );
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);

    let req_bob = AuthorizationRequest::new(principal("bob"), "document.read", "doc-1");
    let (effect_bob, _) = decide(&p, req_bob).await;
    assert_eq!(effect_bob, Effect::Deny);
}

#[tokio::test]
async fn principal_role_from_context() {
    let p = make_provider(
        r#"policy "docs" {
            allow document.read(id) if principal.role == "editor"
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "editor")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

#[tokio::test]
async fn resource_id_bound_to_request_resource() {
    let p = make_provider(
        r#"policy "docs" { allow document.read(id) if resource.id == "special" }"#,
    );
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "special");
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);

    let other = AuthorizationRequest::new(principal("alice"), "document.read", "normal");
    let (effect2, _) = decide(&p, other).await;
    assert_eq!(effect2, Effect::Deny);
}

#[tokio::test]
async fn action_name_bound_to_full_action_string() {
    let p = make_provider(
        r#"policy "docs" { allow document.read(id) if action.name == "document.read" }"#,
    );
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

#[tokio::test]
async fn context_lookup_direct() {
    let p = make_provider(
        r#"policy "docs" { allow document.read(id) if context.tenant == "acme" }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("tenant", "acme")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

// ------------------------------------------------------------------
// Logical connectives
// ------------------------------------------------------------------

#[tokio::test]
async fn or_short_circuits_when_first_is_true() {
    let p = make_provider(
        r#"policy "docs" {
            allow document.read(id)
                if principal.role == "editor" or principal.role == "admin"
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "editor")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

#[tokio::test]
async fn and_requires_both_sides() {
    let p = make_provider(
        r#"policy "docs" {
            allow document.write(id)
                if principal.role == "editor" and resource.owner == principal.id
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req.context = ctx(&[
        ("principal.role", "editor"),
        ("resource.owner", "alice"),
    ]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);

    // Owner mismatch → Deny.
    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req2.context = ctx(&[
        ("principal.role", "editor"),
        ("resource.owner", "bob"),
    ]);
    let (effect2, _) = decide(&p, req2).await;
    assert_eq!(effect2, Effect::Deny);
}

#[tokio::test]
async fn not_inverts_result() {
    let p = make_provider(
        r#"policy "docs" {
            allow document.read(id) if not principal.role == "banned"
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "editor")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);

    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req2.context = ctx(&[("principal.role", "banned")]);
    let (effect2, _) = decide(&p, req2).await;
    assert_eq!(effect2, Effect::Deny);
}

// ------------------------------------------------------------------
// Deny-overrides-allow precedence
// ------------------------------------------------------------------

#[tokio::test]
async fn deny_overrides_matching_allow() {
    let p = make_provider(
        r#"policy "docs" {
            allow document.write(id)
            deny document.write(id) if resource.locked == "true"
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req.context = ctx(&[("resource.locked", "true")]);
    let (effect, name) = decide(&p, req).await;
    assert_eq!(effect, Effect::Deny);
    assert_eq!(name, "docs#rule-1");
}

#[tokio::test]
async fn deny_does_not_fire_when_condition_false() {
    let p = make_provider(
        r#"policy "docs" {
            allow document.write(id)
            deny document.write(id) if resource.locked == "true"
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req.context = ctx(&[("resource.locked", "false")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

#[tokio::test]
async fn deny_before_allow_still_overrides() {
    // Order should not matter — deny wins wherever it appears.
    let p = make_provider(
        r#"policy "docs" {
            deny document.write(id) if resource.locked == "true"
            allow document.write(id)
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req.context = ctx(&[("resource.locked", "true")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Deny);
}

// ------------------------------------------------------------------
// Wildcard namespace
// ------------------------------------------------------------------

#[tokio::test]
async fn wildcard_namespace_matches_any_action_ns_with_same_operation() {
    let p = make_provider(
        r#"policy "any-read" { allow *.read(id) if principal.role == "auditor" }"#,
    );
    let mut req = AuthorizationRequest::new(principal("audit-bot"), "billing.read", "invoice-1");
    req.context = ctx(&[("principal.role", "auditor")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);

    let mut req2 = AuthorizationRequest::new(principal("audit-bot"), "document.read", "doc-1");
    req2.context = ctx(&[("principal.role", "auditor")]);
    let (effect2, _) = decide(&p, req2).await;
    assert_eq!(effect2, Effect::Allow);
}

#[tokio::test]
async fn wildcard_namespace_does_not_match_different_operation() {
    let p = make_provider(r#"policy "any-read" { allow *.read(id) }"#);
    let req = AuthorizationRequest::new(principal("x"), "document.write", "doc-1");
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Deny);
}

// ------------------------------------------------------------------
// String / number / boolean comparisons
// ------------------------------------------------------------------

#[tokio::test]
async fn number_string_cross_compare() {
    let p = make_provider(
        r#"policy "p" { allow document.read(id) if context.count == 5 }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    // Context values always arrive as strings on the WIT wire — the
    // evaluator should still compare against a numeric literal.
    req.context = ctx(&[("count", "5")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

#[tokio::test]
async fn ne_operator_flips_the_result() {
    let p = make_provider(
        r#"policy "p" { allow document.read(id) if principal.role != "banned" }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "editor")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

#[tokio::test]
async fn boolean_literal_true_vs_string_true() {
    let p = make_provider(
        r#"policy "p" { allow document.read(id) if resource.public == true }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("resource.public", "true")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

// ------------------------------------------------------------------
// Missing-field semantics
// ------------------------------------------------------------------

#[tokio::test]
async fn missing_field_never_equals_a_literal() {
    let p = make_provider(
        r#"policy "p" { allow document.read(id) if principal.role == "editor" }"#,
    );
    // No context, so principal.role is Missing. Should not match "editor".
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Deny);
}

#[tokio::test]
async fn missing_field_ne_returns_true() {
    // Missing != "banned" should be TRUE — the invariant "we're not
    // banned" holds if we don't have the field at all.
    // (Note: values_equal returns false for Missing, so != returns true.)
    let p = make_provider(
        r#"policy "p" { allow document.read(id) if principal.role != "banned" }"#,
    );
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

// ------------------------------------------------------------------
// End-to-end: full happy + deny path through the trait
// ------------------------------------------------------------------

#[tokio::test]
async fn document_editor_end_to_end() {
    let src = r#"
        policy "document-editor" {
            allow document.read(id)
                if principal.role == "editor" or principal.role == "admin"
            allow document.write(id)
                if principal.role == "admin"
                or (principal.role == "editor" and resource.owner == principal.id)
            deny document.write(id) if resource.locked == "true"
        }
    "#;
    let p = make_provider(src);

    // Editor reading a document → Allow.
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "editor")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // Non-editor / non-admin reading → Deny.
    let mut req = AuthorizationRequest::new(principal("bob"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "viewer")]);
    assert_eq!(decide(&p, req).await.0, Effect::Deny);

    // Editor writing OWN doc → Allow.
    let mut req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req.context = ctx(&[
        ("principal.role", "editor"),
        ("resource.owner", "alice"),
    ]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // Editor writing SOMEONE ELSE'S doc → Deny (no rule matches).
    let mut req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-2");
    req.context = ctx(&[
        ("principal.role", "editor"),
        ("resource.owner", "bob"),
    ]);
    assert_eq!(decide(&p, req).await.0, Effect::Deny);

    // Admin writing any doc → Allow.
    let mut req = AuthorizationRequest::new(principal("root"), "document.write", "doc-1");
    req.context = ctx(&[("principal.role", "admin")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // Admin writing a LOCKED doc → Deny (deny-override).
    let mut req = AuthorizationRequest::new(principal("root"), "document.write", "doc-1");
    req.context = ctx(&[
        ("principal.role", "admin"),
        ("resource.locked", "true"),
    ]);
    let (effect, name) = decide(&p, req).await;
    assert_eq!(effect, Effect::Deny);
    assert_eq!(name, "document-editor#rule-2");
}

#[tokio::test]
async fn allow_decision_carries_derived_grant() {
    let p = make_provider(r#"policy "docs" { allow document.read(id) }"#);
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    let d = p.authorize(req).await.unwrap();
    assert_eq!(d.effect, Effect::Allow);
    let g = d.grant.expect("allow decisions should surface the compiled authority");
    assert_eq!(g.operation.as_ref(), "read");
    assert_eq!(g.scope.as_deref().unwrap(), "document");
}

#[tokio::test]
async fn from_source_reports_parse_error() {
    let err = PolicyProvider::from_source("this is not a policy").unwrap_err();
    let s = format!("{err}");
    assert!(s.contains("parse error"), "was: {s}");
}
