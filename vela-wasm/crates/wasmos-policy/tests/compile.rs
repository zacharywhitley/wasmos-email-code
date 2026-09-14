//! Compiler unit tests — rule → Authority shape assertions.

use wasmos_policy::compile::{
    compile, CompileError, CAVEAT_KEY_EFFECT, CAVEAT_KEY_EXPR, CAVEAT_KEY_UNTIL, CAVEAT_KEY_WHILE,
};

fn compile_ok(src: &str) -> wasmos_policy::compile::Compiled {
    compile(src).unwrap_or_else(|e| panic!("compile failed: {e}"))
}

#[test]
fn emits_one_authority_per_rule() {
    let c = compile_ok(
        r#"policy "p" {
            allow document.read(id)
            allow document.write(id)
            deny  document.delete(id)
        }"#,
    );
    assert_eq!(c.authorities.len(), 3);
    assert_eq!(c.predicates.len(), 3);
}

#[test]
fn allow_rule_authority_shape() {
    let c = compile_ok(
        r#"policy "docs" {
            allow document.read(id) if principal.role == "editor"
        }"#,
    );
    let a = &c.authorities[0];
    assert_eq!(a.subject.as_ref(), "*");
    assert_eq!(a.resource.as_ref(), "id");
    assert_eq!(a.operation.as_ref(), "read");
    assert_eq!(a.scope.as_deref().unwrap(), "document");
    assert_eq!(a.issuer.as_ref(), "vela:policy-dsl");
    assert!(a.audience.is_none());
    assert_eq!(a.revocation_id.as_ref(), "docs#rule-0");
    assert!(a.provenance.as_ref().unwrap().contains("docs"));

    // Should have exactly one caveat: the compiled predicate.
    assert_eq!(a.caveats.len(), 1);
    assert_eq!(a.caveats[0].key.as_ref(), CAVEAT_KEY_EXPR);
    let ev = a.caveats[0].value.as_ref();
    assert!(ev.contains("=="));
    assert!(ev.contains("editor"));
}

#[test]
fn deny_rule_carries_effect_caveat() {
    let c = compile_ok(
        r#"policy "docs" {
            deny document.write(id) if resource.locked == "true"
        }"#,
    );
    let a = &c.authorities[0];
    let effect_caveat = a
        .caveats
        .iter()
        .find(|c| c.key.as_ref() == CAVEAT_KEY_EFFECT)
        .expect("deny rule should carry the effect caveat");
    assert_eq!(effect_caveat.value.as_ref(), "deny");
}

#[test]
fn wildcard_namespace_has_no_scope() {
    let c = compile_ok(r#"policy "p" { allow *.read(id) if principal.role == "admin" }"#);
    let a = &c.authorities[0];
    assert!(a.scope.is_none());
    assert_eq!(a.operation.as_ref(), "read");
}

#[test]
fn condition_absent_no_predicate_caveat() {
    let c = compile_ok(r#"policy "p" { allow document.read(id) }"#);
    let a = &c.authorities[0];
    // No condition → no vela:policy caveat.
    assert!(a.caveats.iter().all(|c| c.key.as_ref() != CAVEAT_KEY_EXPR));
    assert!(c.predicates[0].is_none());
}

#[test]
fn predicate_is_kept_on_compiled_predicates_field() {
    let c = compile_ok(r#"policy "p" { allow document.read(id) if principal.role == "editor" }"#);
    assert!(c.predicates[0].is_some());
}

#[test]
fn encoded_expression_encodes_and_or_not() {
    let c = compile_ok(
        r#"policy "p" {
            allow document.read(id)
                if not (principal.role == "a" and principal.role == "b")
                or  principal.role == "admin"
        }"#,
    );
    let ev = c.authorities[0]
        .caveats
        .iter()
        .find(|c| c.key.as_ref() == "vela:policy")
        .unwrap()
        .value
        .clone();
    let ev = ev.as_ref();
    assert!(ev.contains("(or"), "expected top-level Or, got: {ev}");
    assert!(ev.contains("(not"), "expected Not, got: {ev}");
    assert!(ev.contains("(and"), "expected And, got: {ev}");
}

#[test]
fn integer_literal_encoded_without_trailing_zero() {
    let c = compile_ok(r#"policy "p" { allow document.read(id) if context.count == 42 }"#);
    let ev = c.authorities[0].caveats[0].value.as_ref().to_string();
    assert!(ev.contains("(num 42)"), "was: {ev}");
    assert!(!ev.contains("42.0"), "should not carry trailing .0: {ev}");
}

#[test]
fn revocation_id_stable_per_rule_index() {
    let c = compile_ok(
        r#"policy "docs" {
            allow document.read(id)
            allow document.write(id)
        }"#,
    );
    assert_eq!(c.authorities[0].revocation_id.as_ref(), "docs#rule-0");
    assert_eq!(c.authorities[1].revocation_id.as_ref(), "docs#rule-1");
}

// ------------------------------------------------------------------
// D-017 Phase-2 — versioning + imports validation
// ------------------------------------------------------------------

#[test]
fn version_flows_through_to_compiled() {
    let c = compile_ok(r#"policy "p" version "3.0.0" { allow document.read(id) }"#);
    assert_eq!(c.policy.version.as_deref(), Some("3.0.0"));
}

#[test]
fn duplicate_import_alias_is_a_compile_error() {
    let err = compile(
        r#"policy "p" {
            import "std/roles" as roles
            import "org/roles" as roles
            allow document.read(id)
        }"#,
    )
    .unwrap_err();
    assert!(
        matches!(err, CompileError::DuplicateImportAlias { .. }),
        "was: {err}"
    );
}

#[test]
fn unknown_predicate_alias_is_a_compile_error() {
    let err = compile(
        r#"policy "p" {
            allow document.read(id) if department.is_finance
        }"#,
    )
    .unwrap_err();
    assert!(
        matches!(err, CompileError::UnknownPredicateAlias { .. }),
        "was: {err}"
    );
}

#[test]
fn stdlib_roles_alias_is_auto_provided_without_import() {
    // No import line; `roles.is_editor` still compiles because
    // `std/roles` is auto-registered.
    let c = compile_ok(r#"policy "p" { allow document.read(id) if roles.is_editor }"#);
    assert_eq!(c.authorities.len(), 1);
}

// ------------------------------------------------------------------
// D-017 Phase-2 — wildcard slots on Authority
// ------------------------------------------------------------------

#[test]
fn operation_wildcard_flows_to_authority_operation() {
    let c = compile_ok(r#"policy "p" { allow document.*(id) }"#);
    assert_eq!(c.authorities[0].operation.as_ref(), "*");
    assert_eq!(c.authorities[0].scope.as_deref().unwrap(), "document");
}

#[test]
fn resource_wildcard_flows_to_authority_resource() {
    let c = compile_ok(r#"policy "p" { allow document.read(*) }"#);
    assert_eq!(c.authorities[0].resource.as_ref(), "*");
}

// ------------------------------------------------------------------
// D-017 Phase-2 — temporal caveats
// ------------------------------------------------------------------

#[test]
fn until_rfc3339_encodes_to_caveat() {
    let c = compile_ok(r#"policy "p" { allow document.read(id) until "2027-01-01T00:00:00Z" }"#);
    let cav = c.authorities[0]
        .caveats
        .iter()
        .find(|c| c.key.as_ref() == CAVEAT_KEY_UNTIL)
        .expect("until caveat");
    assert_eq!(cav.value.as_ref(), "rfc3339:2027-01-01T00:00:00Z");
}

#[test]
fn until_duration_encodes_to_caveat_as_seconds() {
    let c = compile_ok(r#"policy "p" { allow document.read(id) until 24h }"#);
    let cav = c.authorities[0]
        .caveats
        .iter()
        .find(|c| c.key.as_ref() == CAVEAT_KEY_UNTIL)
        .expect("until caveat");
    assert_eq!(cav.value.as_ref(), "duration:86400");
}

#[test]
fn while_expression_encodes_to_caveat() {
    let c = compile_ok(r#"policy "p" { allow document.read(id) while context.active == true }"#);
    let cav = c.authorities[0]
        .caveats
        .iter()
        .find(|c| c.key.as_ref() == CAVEAT_KEY_WHILE)
        .expect("while caveat");
    let v = cav.value.as_ref();
    assert!(v.contains("=="), "was: {v}");
    assert!(v.contains("active"), "was: {v}");
}

#[test]
fn predicate_reference_encodes_to_pred_caveat() {
    let c = compile_ok(
        r#"policy "p" {
            import "std/roles" as roles
            allow document.read(id) if roles.is_editor
        }"#,
    );
    let cav = c.authorities[0]
        .caveats
        .iter()
        .find(|c| c.key.as_ref() == CAVEAT_KEY_EXPR)
        .expect("expr caveat");
    assert!(
        cav.value.as_ref().contains("(pred roles is_editor)"),
        "was: {}",
        cav.value
    );
}

// ------------------------------------------------------------------
// D-017 Phase-3 — facet-key wildcards in comparisons
// ------------------------------------------------------------------

#[test]
fn exact_indexed_access_encodes_to_idx() {
    let c = compile_ok(
        r#"policy "p" {
            allow document.read(id) if principal.claim["role"] == "editor"
        }"#,
    );
    let ev = c.authorities[0].caveats[0].value.as_ref().to_string();
    assert!(ev.contains("(idx principal claim \"role\")"), "was: {ev}");
}

#[test]
fn wildcard_indexed_access_encodes_to_idxw() {
    let c = compile_ok(
        r#"policy "p" {
            allow document.read(id) if principal.claim["*"] != ""
        }"#,
    );
    let ev = c.authorities[0].caveats[0].value.as_ref().to_string();
    assert!(ev.contains("(idxw principal claim)"), "was: {ev}");
    // Wildcard encoding must NOT carry the literal "*" as a string arg
    // — it's the whole point of the two forms being distinct.
    assert!(!ev.contains("(idx principal claim \"*\")"), "was: {ev}");
}

#[test]
fn indexed_access_on_context_facet_encodes_facet_name() {
    let c = compile_ok(
        r#"policy "p" {
            allow document.read(id) if context.tag["priority"] == "high"
        }"#,
    );
    let ev = c.authorities[0].caveats[0].value.as_ref().to_string();
    assert!(ev.contains("(idx context tag \"priority\")"), "was: {ev}");
}

// ------------------------------------------------------------------
// D-017 Phase-3 — predicate references with arguments
// ------------------------------------------------------------------

#[test]
fn predicate_with_single_arg_encodes_arg_in_caveat() {
    let c = compile_ok(
        r#"policy "p" {
            import "std/roles" as roles
            allow document.write(id) if roles.is_owner_of(resource.owner)
        }"#,
    );
    let ev = c.authorities[0].caveats[0].value.as_ref().to_string();
    assert!(
        ev.contains("(pred roles is_owner_of (var resource owner))"),
        "was: {ev}"
    );
}

#[test]
fn predicate_with_multiple_args_encodes_all() {
    let c = compile_ok(
        r#"policy "p" {
            import "org/perm" as perm
            allow document.read(id) if perm.matches("finance", 42)
        }"#,
    );
    let ev = c.authorities[0].caveats[0].value.as_ref().to_string();
    assert!(
        ev.contains("(pred perm matches (str \"finance\") (num 42))"),
        "was: {ev}"
    );
}

#[test]
fn predicate_with_zero_args_encoded_same_shape_as_phase2() {
    let c = compile_ok(
        r#"policy "p" {
            import "std/roles" as roles
            allow document.read(id) if roles.is_editor
        }"#,
    );
    let ev = c.authorities[0].caveats[0].value.as_ref().to_string();
    // No trailing space or arg block for zero-arg — the encoding
    // stays byte-identical to Phase-2 for existing predicates.
    assert!(ev.contains("(pred roles is_editor)"), "was: {ev}");
}

#[test]
fn predicate_with_zero_args_and_empty_parens_encoded_same_way() {
    let c = compile_ok(
        r#"policy "p" {
            import "std/roles" as roles
            allow document.read(id) if roles.is_editor()
        }"#,
    );
    let ev = c.authorities[0].caveats[0].value.as_ref().to_string();
    assert!(ev.contains("(pred roles is_editor)"), "was: {ev}");
}

#[test]
fn predicate_alias_validation_still_fires_with_args() {
    let err = compile(
        r#"policy "p" {
            allow document.write(id) if unknown.helper(resource.owner)
        }"#,
    )
    .unwrap_err();
    assert!(
        matches!(err, CompileError::UnknownPredicateAlias { .. }),
        "was: {err}"
    );
}
