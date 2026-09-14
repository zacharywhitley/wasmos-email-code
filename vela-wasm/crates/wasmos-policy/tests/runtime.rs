//! Runtime evaluator tests — allow / deny outcomes for a spectrum of
//! predicates + facet accesses, plus end-to-end trait smoke through
//! `RuntimeAuth::authorize`.

use std::sync::Arc;

use wasmos_auth::{
    provider::RuntimeAuth, AuthorizationRequest, ContextEntry, Effect, PrincipalClaim,
    PrincipalKind, PrincipalRecord,
};
use wasmos_policy::PolicyProvider;

fn principal(id: &str) -> PrincipalRecord {
    PrincipalRecord::new(id, PrincipalKind::HumanUser, "test:idp")
}

#[allow(dead_code)]
fn principal_with_claims(id: &str, claims: &[(&str, &str)]) -> PrincipalRecord {
    let mut p = principal(id);
    p.claims = Some(
        claims
            .iter()
            .map(|(uri, value)| PrincipalClaim {
                uri: Arc::from(*uri),
                value: Arc::from(*value),
            })
            .collect(),
    );
    p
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
    let p =
        make_provider(r#"policy "docs" { allow document.read(id) if resource.id == "special" }"#);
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
    let p =
        make_provider(r#"policy "docs" { allow document.read(id) if context.tenant == "acme" }"#);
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
    req.context = ctx(&[("principal.role", "editor"), ("resource.owner", "alice")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);

    // Owner mismatch → Deny.
    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req2.context = ctx(&[("principal.role", "editor"), ("resource.owner", "bob")]);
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
    let p =
        make_provider(r#"policy "any-read" { allow *.read(id) if principal.role == "auditor" }"#);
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
    let p = make_provider(r#"policy "p" { allow document.read(id) if context.count == 5 }"#);
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    // Context values always arrive as strings on the WIT wire — the
    // evaluator should still compare against a numeric literal.
    req.context = ctx(&[("count", "5")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

#[tokio::test]
async fn ne_operator_flips_the_result() {
    let p =
        make_provider(r#"policy "p" { allow document.read(id) if principal.role != "banned" }"#);
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "editor")]);
    let (effect, _) = decide(&p, req).await;
    assert_eq!(effect, Effect::Allow);
}

#[tokio::test]
async fn boolean_literal_true_vs_string_true() {
    let p = make_provider(r#"policy "p" { allow document.read(id) if resource.public == true }"#);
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
    let p =
        make_provider(r#"policy "p" { allow document.read(id) if principal.role == "editor" }"#);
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
    let p =
        make_provider(r#"policy "p" { allow document.read(id) if principal.role != "banned" }"#);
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
    req.context = ctx(&[("principal.role", "editor"), ("resource.owner", "alice")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // Editor writing SOMEONE ELSE'S doc → Deny (no rule matches).
    let mut req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-2");
    req.context = ctx(&[("principal.role", "editor"), ("resource.owner", "bob")]);
    assert_eq!(decide(&p, req).await.0, Effect::Deny);

    // Admin writing any doc → Allow.
    let mut req = AuthorizationRequest::new(principal("root"), "document.write", "doc-1");
    req.context = ctx(&[("principal.role", "admin")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // Admin writing a LOCKED doc → Deny (deny-override).
    let mut req = AuthorizationRequest::new(principal("root"), "document.write", "doc-1");
    req.context = ctx(&[("principal.role", "admin"), ("resource.locked", "true")]);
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
    let g = d
        .grant
        .expect("allow decisions should surface the compiled authority");
    assert_eq!(g.operation.as_ref(), "read");
    assert_eq!(g.scope.as_deref().unwrap(), "document");
}

#[tokio::test]
async fn from_source_reports_parse_error() {
    let err = PolicyProvider::from_source("this is not a policy").unwrap_err();
    let s = format!("{err}");
    assert!(s.contains("parse error"), "was: {s}");
}

// ------------------------------------------------------------------
// D-017 Phase-2 — versioning
// ------------------------------------------------------------------

#[tokio::test]
async fn version_surfaces_on_provider() {
    let p = make_provider(r#"policy "docs" version "1.2.3" { allow document.read(id) }"#);
    assert_eq!(p.version(), Some("1.2.3"));
}

#[tokio::test]
async fn version_is_none_when_absent() {
    let p = make_provider(r#"policy "docs" { allow document.read(id) }"#);
    assert_eq!(p.version(), None);
}

// ------------------------------------------------------------------
// D-017 Phase-2 — import + predicate resolution
// ------------------------------------------------------------------

#[tokio::test]
async fn stdlib_roles_is_editor_matches_role_editor() {
    let p = make_provider(
        r#"policy "docs" {
            import "std/roles" as roles
            allow document.read(id) if roles.is_editor
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "editor")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req2.context = ctx(&[("principal.role", "viewer")]);
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

#[tokio::test]
async fn stdlib_roles_is_owner_matches_when_principal_owns_resource() {
    let p = make_provider(
        r#"policy "docs" {
            import "std/roles" as roles
            allow document.write(id) if roles.is_owner
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req.context = ctx(&[("resource.owner", "alice")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req2.context = ctx(&[("resource.owner", "bob")]);
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

#[tokio::test]
async fn stdlib_roles_auto_registered_without_explicit_import() {
    // No `import "std/roles"` — the runtime still resolves `roles.*`
    // because the stdlib alias is auto-provided.
    let p = make_provider(r#"policy "docs" { allow document.read(id) if roles.is_admin }"#);
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "admin")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);
}

#[tokio::test]
async fn custom_predicate_library_via_with_predicate_library() {
    use std::collections::HashMap;
    use std::sync::Arc as StdArc;

    let compiled = wasmos_policy::compile::compile(
        r#"policy "docs" {
            import "org/departments" as dept
            allow document.read(id) if dept.is_finance
        }"#,
    )
    .expect("compile");
    let mut lib: HashMap<String, wasmos_policy::PredicateFn> = HashMap::new();
    lib.insert(
        "is_finance".to_string(),
        StdArc::new(
            |req: &AuthorizationRequest, _args: &[wasmos_policy::PredicateValue]| {
                req.context.iter().any(|c| {
                    c.key.as_ref() == "principal.department" && c.value.as_ref() == "finance"
                })
            },
        ),
    );
    let p = PolicyProvider::from_compiled(compiled).with_predicate_library("org/departments", lib);

    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.department", "finance")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req2.context = ctx(&[("principal.department", "ops")]);
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

// ------------------------------------------------------------------
// D-017 Phase-2 — wildcard slots (operation + resource)
// ------------------------------------------------------------------

#[tokio::test]
async fn operation_wildcard_matches_any_operation_in_namespace() {
    let p = make_provider(r#"policy "p" { allow document.*(id) }"#);
    for op in ["read", "write", "delete", "share"] {
        let req = AuthorizationRequest::new(
            principal("alice"),
            format!("document.{op}").as_str(),
            "doc-1",
        );
        assert_eq!(decide(&p, req).await.0, Effect::Allow, "op {op}");
    }
    // Different namespace still doesn't match.
    let req = AuthorizationRequest::new(principal("alice"), "billing.read", "invoice-1");
    assert_eq!(decide(&p, req).await.0, Effect::Deny);
}

#[tokio::test]
async fn resource_wildcard_matches_any_resource() {
    let p = make_provider(r#"policy "p" { allow document.read(*) }"#);
    for res in ["doc-1", "doc-2", "any-thing"] {
        let req = AuthorizationRequest::new(principal("alice"), "document.read", res);
        assert_eq!(decide(&p, req).await.0, Effect::Allow, "res {res}");
    }
}

#[tokio::test]
async fn wildcard_deny_overrides_specific_allow() {
    // Deny-overrides-allow still holds when the deny uses wildcards.
    let p = make_provider(
        r#"policy "p" {
            allow document.write(id) if resource.owner == principal.id
            deny document.*(*) if principal.role == "suspended"
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req.context = ctx(&[("resource.owner", "alice"), ("principal.role", "editor")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req2.context = ctx(&[("resource.owner", "alice"), ("principal.role", "suspended")]);
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

// ------------------------------------------------------------------
// D-017 Phase-2 — temporal caveats (until / while)
// ------------------------------------------------------------------

#[tokio::test]
async fn until_absolute_deadline_deactivates_after_that_moment() {
    use std::sync::Arc as StdArc;
    use std::time::{Duration as StdDuration, UNIX_EPOCH};

    // Fixed "now" = 2026-01-01T00:00:00Z (unix 1767225600).
    let now_2026 = UNIX_EPOCH + StdDuration::from_secs(1_767_225_600);
    let now_2027 = UNIX_EPOCH + StdDuration::from_secs(1_798_761_600);
    let clock_2026: wasmos_policy::Clock = StdArc::new(move || now_2026);
    let clock_2027: wasmos_policy::Clock = StdArc::new(move || now_2027);

    let compiled = wasmos_policy::compile::compile(
        r#"policy "p" {
            allow document.read(id) until "2026-06-01T00:00:00Z"
        }"#,
    )
    .expect("compile");

    // Provider constructed with clock at 2026-01-01 — deadline in the future.
    let p_active = PolicyProvider::from_compiled_with_clock(compiled.clone(), clock_2026);
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    assert_eq!(decide(&p_active, req).await.0, Effect::Allow);

    // Provider constructed with clock at 2027 — deadline has passed.
    let p_expired = PolicyProvider::from_compiled_with_clock(compiled, clock_2027);
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    assert_eq!(decide(&p_expired, req).await.0, Effect::Deny);
}

#[tokio::test]
async fn until_duration_binds_at_load_time_not_request_time() {
    use std::sync::Arc as StdArc;
    use std::sync::Mutex;
    use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

    // The clock is mutable — first call returns "load time", later
    // calls return "request time" that's 2h past load.
    let epoch = UNIX_EPOCH + StdDuration::from_secs(2_000_000_000);
    let state: StdArc<Mutex<SystemTime>> = StdArc::new(Mutex::new(epoch));
    let clock_state = state.clone();
    let clock: wasmos_policy::Clock = StdArc::new(move || *clock_state.lock().unwrap());

    let compiled =
        wasmos_policy::compile::compile(r#"policy "p" { allow document.read(id) until 1h }"#)
            .expect("compile");

    // Construct at epoch → deadline = epoch + 1h.
    let p = PolicyProvider::from_compiled_with_clock(compiled, clock);

    // Advance the clock to +30min — rule should still be active.
    *state.lock().unwrap() = epoch + StdDuration::from_secs(30 * 60);
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // Advance to +2h — deadline has passed, rule is cold.
    *state.lock().unwrap() = epoch + StdDuration::from_secs(2 * 3600);
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    assert_eq!(decide(&p, req).await.0, Effect::Deny);
}

#[tokio::test]
async fn until_facet_lookup_is_per_request() {
    use std::sync::Arc as StdArc;
    use std::time::{Duration as StdDuration, UNIX_EPOCH};

    let now = UNIX_EPOCH + StdDuration::from_secs(1_767_225_600);
    let clock: wasmos_policy::Clock = StdArc::new(move || now);

    let compiled = wasmos_policy::compile::compile(
        r#"policy "p" { allow document.read(id) until context.deadline }"#,
    )
    .expect("compile");
    let p = PolicyProvider::from_compiled_with_clock(compiled, clock);

    // Deadline in the future → allow.
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("deadline", "2026-06-01T00:00:00Z")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // Deadline in the past → deny.
    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req2.context = ctx(&[("deadline", "2025-01-01T00:00:00Z")]);
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);

    // Missing / unparseable deadline → fail-closed.
    let req3 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    assert_eq!(decide(&p, req3).await.0, Effect::Deny);
}

#[tokio::test]
async fn while_clause_gates_rule_activity() {
    let p = make_provider(
        r#"policy "p" {
            allow document.read(id) while context.session_active == true
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("session_active", "true")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req2.context = ctx(&[("session_active", "false")]);
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

#[tokio::test]
async fn until_unparseable_rfc3339_deactivates_rule_fail_closed() {
    let p = make_provider(r#"policy "p" { allow document.read(id) until "not-a-timestamp" }"#);
    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    assert_eq!(decide(&p, req).await.0, Effect::Deny);
}

// ------------------------------------------------------------------
// End-to-end: all four Phase-2 extensions in one policy
// ------------------------------------------------------------------

#[tokio::test]
async fn phase2_full_extension_end_to_end() {
    use std::sync::Arc as StdArc;
    use std::time::{Duration as StdDuration, UNIX_EPOCH};

    // Fixed clock in early 2026 so the RFC3339 deadline is in the
    // future and the 30-day duration hasn't expired.
    let now = UNIX_EPOCH + StdDuration::from_secs(1_767_225_600);
    let clock: wasmos_policy::Clock = StdArc::new(move || now);

    let src = r#"
        policy "document-editor" version "2.0.0" {
            import "std/roles" as roles

            # Versioning + import: roles.is_editor is auto-resolved.
            # Wildcard operation: any operation on `document` for admins.
            # Temporal: the emergency override expires 30 days after load.
            allow document.*(*)
                if roles.is_admin
                until 30d

            # Standard read for editors, guarded by a while clause.
            allow document.read(id)
                if roles.is_editor
                while context.online == true

            # Deny-override with an absolute RFC3339 caveat — after this
            # date, the lock lifts (rare but useful for embargoes).
            deny document.write(id)
                if resource.locked == "true"
                until "2030-01-01T00:00:00Z"
        }
    "#;
    let compiled = wasmos_policy::compile::compile(src).expect("compile");
    let p = PolicyProvider::from_compiled_with_clock(compiled, clock);

    assert_eq!(p.version(), Some("2.0.0"));

    // Editor reads online → allow (rule 2).
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "editor"), ("online", "true")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // Editor offline → deny (while clause fails).
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "editor"), ("online", "false")]);
    assert_eq!(decide(&p, req).await.0, Effect::Deny);

    // Admin doing any op → allow (rule 1's operation wildcard).
    let mut req = AuthorizationRequest::new(principal("root"), "document.approve", "doc-1");
    req.context = ctx(&[("principal.role", "admin")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // Admin writing a locked doc → deny (rule 3's deny-override still
    // fires, since the RFC3339 deadline is in 2030).
    let mut req = AuthorizationRequest::new(principal("root"), "document.write", "doc-1");
    req.context = ctx(&[("principal.role", "admin"), ("resource.locked", "true")]);
    let (effect, name) = decide(&p, req).await;
    assert_eq!(effect, Effect::Deny);
    assert!(name.contains("rule-2"), "was: {name}");
}

// ------------------------------------------------------------------
// D-017 Phase-3 — facet-key wildcards in comparisons
// ------------------------------------------------------------------

#[tokio::test]
async fn indexed_claim_exact_key_matches_claim_uri() {
    let p = make_provider(
        r#"policy "docs" {
            allow document.read(id) if principal.claim["http://vela/role"] == "editor"
        }"#,
    );
    let req = AuthorizationRequest::new(
        principal_with_claims("alice", &[("http://vela/role", "editor")]),
        "document.read",
        "doc-1",
    );
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    let req2 = AuthorizationRequest::new(
        principal_with_claims("alice", &[("http://vela/role", "viewer")]),
        "document.read",
        "doc-1",
    );
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

#[tokio::test]
async fn indexed_claim_missing_key_denies() {
    let p = make_provider(
        r#"policy "docs" {
            allow document.read(id) if principal.claim["http://vela/role"] == "editor"
        }"#,
    );
    // No matching claim URI.
    let req = AuthorizationRequest::new(
        principal_with_claims("alice", &[("http://other/scope", "admin")]),
        "document.read",
        "doc-1",
    );
    assert_eq!(decide(&p, req).await.0, Effect::Deny);
}

#[tokio::test]
async fn indexed_claim_wildcard_existential_matches_any_key() {
    // `principal.claim["*"] == "editor"` — true iff SOME claim value
    // equals "editor" (regardless of its URI).
    let p = make_provider(
        r#"policy "docs" {
            allow document.read(id) if principal.claim["*"] == "editor"
        }"#,
    );
    let req = AuthorizationRequest::new(
        principal_with_claims(
            "alice",
            &[("http://vela/role", "editor"), ("http://vela/tier", "gold")],
        ),
        "document.read",
        "doc-1",
    );
    assert_eq!(decide(&p, req).await.0, Effect::Allow);
}

#[tokio::test]
async fn indexed_claim_wildcard_ne_reads_any_claim_present() {
    // The task's motivating case: `principal.claim["*"] != ""` — true
    // iff at least one claim has a non-empty value.
    let p = make_provider(
        r#"policy "docs" {
            allow document.read(id) if principal.claim["*"] != ""
        }"#,
    );
    // At least one non-empty claim → allow.
    let req = AuthorizationRequest::new(
        principal_with_claims("alice", &[("http://vela/role", "editor")]),
        "document.read",
        "doc-1",
    );
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // No claims → existential over empty set is false → deny.
    let req2 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);

    // Explicit empty claim → the claim value equals "" so `!= ""` is
    // false on THAT element; empty existential → deny.
    let req3 = AuthorizationRequest::new(
        principal_with_claims("alice", &[("http://vela/role", "")]),
        "document.read",
        "doc-1",
    );
    assert_eq!(decide(&p, req3).await.0, Effect::Deny);
}

#[tokio::test]
async fn indexed_context_facet_reads_composite_key() {
    // `context.tag["priority"] == "high"` reads context entry
    // `context.tag.priority == "high"`.
    let p = make_provider(
        r#"policy "p" {
            allow document.read(id) if context.tag["priority"] == "high"
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("context.tag.priority", "high")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // Different key → deny.
    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req2.context = ctx(&[("context.tag.priority", "low")]);
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

#[tokio::test]
async fn indexed_context_facet_wildcard_scans_composite_prefix() {
    // `resource.label["*"] == "restricted"` — true if any
    // `resource.label.<something> == "restricted"` in context.
    let p = make_provider(
        r#"policy "p" {
            allow document.read(id) if resource.label["*"] == "restricted"
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[
        ("resource.label.severity", "restricted"),
        ("resource.label.department", "finance"),
    ]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    // No matching label → deny.
    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req2.context = ctx(&[("resource.label.department", "finance")]);
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

#[tokio::test]
async fn indexed_wildcard_encoded_caveat_reads_idxw() {
    // The compiled Authority caveat must carry the wildcard as
    // `idxw` (not as the literal string "*"), so a downstream
    // FortuneCookie-shape receiver can distinguish the two forms.
    let compiled = wasmos_policy::compile::compile(
        r#"policy "p" { allow document.read(id) if principal.claim["*"] != "" }"#,
    )
    .expect("compile");
    let ev = compiled.authorities[0].caveats[0]
        .value
        .as_ref()
        .to_string();
    assert!(ev.contains("(idxw principal claim)"), "was: {ev}");
    assert!(!ev.contains("(idx principal claim \"*\")"), "was: {ev}");
}

// ------------------------------------------------------------------
// D-017 Phase-3 — predicate references with arguments
// ------------------------------------------------------------------

#[tokio::test]
async fn stdlib_is_owner_of_with_explicit_owner_arg() {
    // The Phase-3 shape: `roles.is_owner_of(resource.owner)` — the
    // owner value is passed as an argument instead of read implicitly
    // from `resource.owner`.
    let p = make_provider(
        r#"policy "docs" {
            import "std/roles" as roles
            allow document.write(id) if roles.is_owner_of(resource.owner)
        }"#,
    );
    let mut req = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req.context = ctx(&[("resource.owner", "alice")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.write", "doc-1");
    req2.context = ctx(&[("resource.owner", "bob")]);
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

#[tokio::test]
async fn stdlib_is_owner_of_accepts_multi_value_wildcard_arg() {
    // `roles.is_owner_of(principal.claim["*"])` — true iff ANY claim
    // value on the principal matches their `id`. Demonstrates that
    // predicate args carry the Phase-3 Multi shape through correctly.
    let p = make_provider(
        r#"policy "docs" {
            import "std/roles" as roles
            allow document.read(id) if roles.is_owner_of(principal.claim["*"])
        }"#,
    );
    let req = AuthorizationRequest::new(
        principal_with_claims(
            "alice",
            &[
                ("http://vela/role", "editor"),
                ("http://vela/self", "alice"),
            ],
        ),
        "document.read",
        "doc-1",
    );
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    let req2 = AuthorizationRequest::new(
        principal_with_claims("alice", &[("http://vela/role", "editor")]),
        "document.read",
        "doc-1",
    );
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

#[tokio::test]
async fn custom_predicate_receives_evaluated_args() {
    use std::collections::HashMap;
    use std::sync::Arc as StdArc;

    let compiled = wasmos_policy::compile::compile(
        r#"policy "docs" {
            import "org/perm" as perm
            allow document.read(id) if perm.matches(principal.id, "read", resource.id)
        }"#,
    )
    .expect("compile");
    let mut lib: HashMap<String, wasmos_policy::PredicateFn> = HashMap::new();
    lib.insert(
        "matches".to_string(),
        StdArc::new(
            |_req: &AuthorizationRequest, args: &[wasmos_policy::PredicateValue]| {
                if args.len() != 3 {
                    return false;
                }
                let subject = match &args[0] {
                    wasmos_policy::PredicateValue::Str(s) => s.as_str(),
                    _ => return false,
                };
                let action = match &args[1] {
                    wasmos_policy::PredicateValue::Str(s) => s.as_str(),
                    _ => return false,
                };
                let resource = match &args[2] {
                    wasmos_policy::PredicateValue::Str(s) => s.as_str(),
                    _ => return false,
                };
                // Simple ACL: alice can read doc-1.
                subject == "alice" && action == "read" && resource == "doc-1"
            },
        ),
    );
    let p = PolicyProvider::from_compiled(compiled).with_predicate_library("org/perm", lib);

    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    let req2 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-2");
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);

    let req3 = AuthorizationRequest::new(principal("bob"), "document.read", "doc-1");
    assert_eq!(decide(&p, req3).await.0, Effect::Deny);
}

#[tokio::test]
async fn predicate_arg_literal_string_is_passed_through() {
    use std::collections::HashMap;
    use std::sync::Arc as StdArc;

    let compiled = wasmos_policy::compile::compile(
        r#"policy "docs" {
            import "org/perm" as perm
            allow document.read(id) if perm.role_is("admin")
        }"#,
    )
    .expect("compile");
    let mut lib: HashMap<String, wasmos_policy::PredicateFn> = HashMap::new();
    lib.insert(
        "role_is".to_string(),
        StdArc::new(
            |req: &AuthorizationRequest, args: &[wasmos_policy::PredicateValue]| {
                let Some(wasmos_policy::PredicateValue::Str(want)) = args.first() else {
                    return false;
                };
                req.context
                    .iter()
                    .any(|c| c.key.as_ref() == "principal.role" && c.value.as_ref() == want)
            },
        ),
    );
    let p = PolicyProvider::from_compiled(compiled).with_predicate_library("org/perm", lib);

    let mut req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req.context = ctx(&[("principal.role", "admin")]);
    assert_eq!(decide(&p, req).await.0, Effect::Allow);

    let mut req2 = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    req2.context = ctx(&[("principal.role", "editor")]);
    assert_eq!(decide(&p, req2).await.0, Effect::Deny);
}

#[tokio::test]
async fn predicate_with_arg_count_mismatch_fails_closed() {
    use std::collections::HashMap;
    use std::sync::Arc as StdArc;

    // The predicate implementation checks `args.len() == 1`; the
    // policy calls it with two args. Should evaluate to false (fail-
    // closed) rather than panicking.
    let compiled = wasmos_policy::compile::compile(
        r#"policy "docs" {
            import "org/perm" as perm
            allow document.read(id) if perm.one_arg("a", "b")
        }"#,
    )
    .expect("compile");
    let mut lib: HashMap<String, wasmos_policy::PredicateFn> = HashMap::new();
    lib.insert(
        "one_arg".to_string(),
        StdArc::new(
            |_req: &AuthorizationRequest, args: &[wasmos_policy::PredicateValue]| args.len() == 1,
        ),
    );
    let p = PolicyProvider::from_compiled(compiled).with_predicate_library("org/perm", lib);

    let req = AuthorizationRequest::new(principal("alice"), "document.read", "doc-1");
    assert_eq!(decide(&p, req).await.0, Effect::Deny);
}

// ------------------------------------------------------------------
// D-017 Phase-3 — version-range matching
// ------------------------------------------------------------------

#[test]
fn version_semver_parses_valid_header() {
    let p = make_provider(r#"policy "docs" version "2.1.3" { allow document.read(id) }"#);
    let v = p.version_semver().expect("should parse");
    assert_eq!(v.major, 2);
    assert_eq!(v.minor, 1);
    assert_eq!(v.patch, 3);
}

#[test]
fn version_semver_none_when_header_missing() {
    let p = make_provider(r#"policy "docs" { allow document.read(id) }"#);
    assert!(p.version_semver().is_none());
}

#[test]
fn version_semver_none_when_header_not_valid_semver() {
    // `2.0` (missing patch) is not valid semver; runtime returns None.
    let p = make_provider(r#"policy "docs" version "2.0" { allow document.read(id) }"#);
    assert!(p.version_semver().is_none());
    // The raw string is still surfaced.
    assert_eq!(p.version(), Some("2.0"));
}

#[test]
fn require_version_ok_when_range_matches() {
    let p = make_provider(r#"policy "docs" version "2.1.0" { allow document.read(id) }"#);
    assert!(p.require_version(">=2.0.0, <3.0.0").is_ok());
    assert!(p.require_version("^2.1").is_ok());
    assert!(p.require_version("~2.1.0").is_ok());
    assert!(p.require_version("2.1.0").is_ok());
}

#[test]
fn require_version_mismatch_when_range_excludes_actual() {
    let p = make_provider(r#"policy "docs" version "1.5.0" { allow document.read(id) }"#);
    let err = p.require_version(">=2.0.0, <3.0.0").unwrap_err();
    match err {
        wasmos_policy::VersionError::Mismatch { required, actual } => {
            assert_eq!(required, ">=2.0.0, <3.0.0");
            assert_eq!(actual, "1.5.0");
        }
        other => panic!("expected Mismatch, got {other:?}"),
    }
}

#[test]
fn require_version_not_declared_when_header_absent() {
    let p = make_provider(r#"policy "docs" { allow document.read(id) }"#);
    let err = p.require_version(">=2.0.0").unwrap_err();
    assert!(matches!(err, wasmos_policy::VersionError::NotDeclared));
}

#[test]
fn require_version_unparseable_version_when_header_not_semver() {
    let p = make_provider(r#"policy "docs" version "not-a-version" { allow document.read(id) }"#);
    let err = p.require_version(">=2.0.0").unwrap_err();
    match err {
        wasmos_policy::VersionError::UnparseableVersion { version, .. } => {
            assert_eq!(version, "not-a-version");
        }
        other => panic!("expected UnparseableVersion, got {other:?}"),
    }
}

#[test]
fn require_version_unparseable_requirement_when_arg_malformed() {
    let p = make_provider(r#"policy "docs" version "2.0.0" { allow document.read(id) }"#);
    let err = p.require_version("gibberish!!!").unwrap_err();
    match err {
        wasmos_policy::VersionError::UnparseableRequirement { requirement, .. } => {
            assert_eq!(requirement, "gibberish!!!");
        }
        other => panic!("expected UnparseableRequirement, got {other:?}"),
    }
}

#[test]
fn require_version_supports_prerelease_semver() {
    let p = make_provider(r#"policy "docs" version "3.0.0-alpha.1" { allow document.read(id) }"#);
    // Pre-releases only match ranges that explicitly opt in per semver
    // rules — a plain `>=2.0.0` should NOT match a pre-release.
    assert!(p.require_version(">=2.0.0").is_err());
    // But an explicit pre-release-aware range does match.
    assert!(p.require_version(">=3.0.0-alpha, <4.0.0").is_ok());
}
