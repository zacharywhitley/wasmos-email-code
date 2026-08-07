//! Compiler unit tests — rule → Authority shape assertions.

use wasmos_policy::compile::{compile, CAVEAT_KEY_EFFECT, CAVEAT_KEY_EXPR};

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
    let c = compile_ok(
        r#"policy "p" { allow *.read(id) if principal.role == "admin" }"#,
    );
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
    let c = compile_ok(
        r#"policy "p" { allow document.read(id) if principal.role == "editor" }"#,
    );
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
    let c = compile_ok(
        r#"policy "p" { allow document.read(id) if context.count == 42 }"#,
    );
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
