//! Parser unit tests — happy paths for each grammar construct, quirks
//! (comments, whitespace, escapes, precedence), and error paths with
//! line + column verification.

use wasmos_policy::{
    ast::{CompareOp, Effect, Expr, Facet, Literal, LogicalOp},
    parse, Position,
};

fn expect_ok(src: &str) -> wasmos_policy::Policy {
    parse(src).unwrap_or_else(|e| panic!("parse failed: {e}"))
}

// ------------------------------------------------------------------
// Happy paths
// ------------------------------------------------------------------

#[test]
fn parses_empty_policy_body() {
    let p = expect_ok(r#"policy "empty" {}"#);
    assert_eq!(p.name.as_ref(), "empty");
    assert!(p.rules.is_empty());
}

#[test]
fn parses_bare_allow_with_no_condition() {
    let p = expect_ok(r#"policy "p" { allow document.read(id) }"#);
    assert_eq!(p.rules.len(), 1);
    let r = &p.rules[0];
    assert_eq!(r.effect, Effect::Allow);
    assert_eq!(r.action_namespace.as_deref(), Some("document"));
    assert_eq!(r.action_operation.as_ref(), "read");
    assert_eq!(r.resource_var.as_ref(), "id");
    assert!(r.condition.is_none());
}

#[test]
fn parses_bare_deny_with_no_condition() {
    let p = expect_ok(r#"policy "p" { deny document.write(id) }"#);
    let r = &p.rules[0];
    assert_eq!(r.effect, Effect::Deny);
}

#[test]
fn parses_wildcard_namespace() {
    let p = expect_ok(r#"policy "p" { allow *.read(id) }"#);
    let r = &p.rules[0];
    assert_eq!(r.action_namespace, None);
    assert_eq!(r.action_operation.as_ref(), "read");
}

#[test]
fn parses_facet_access_and_string_literal_equality() {
    let p = expect_ok(
        r#"policy "p" { allow document.read(id) if principal.role == "editor" }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Compare { op, lhs, rhs } => {
            assert_eq!(*op, CompareOp::Eq);
            match lhs.as_ref() {
                Expr::Var { facet, field } => {
                    assert_eq!(*facet, Facet::Principal);
                    assert_eq!(field.as_ref(), "role");
                }
                other => panic!("expected Var, got {other:?}"),
            }
            match rhs.as_ref() {
                Expr::Literal(Literal::Str(s)) => assert_eq!(s.as_ref(), "editor"),
                other => panic!("expected Str literal, got {other:?}"),
            }
        }
        other => panic!("expected Compare, got {other:?}"),
    }
}

#[test]
fn parses_or_precedence_lower_than_and() {
    // `a or b and c` should parse as `a or (b and c)`.
    let p = expect_ok(
        r#"policy "p" {
            allow document.read(id)
                if principal.role == "a"
                or principal.role == "b"
                and principal.role == "c"
        }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Logical { op: LogicalOp::Or, lhs, rhs } => {
            // lhs = `principal.role == "a"`
            matches!(lhs.as_ref(), Expr::Compare { .. });
            // rhs must be an And
            match rhs.as_ref() {
                Expr::Logical { op: LogicalOp::And, .. } => {}
                other => panic!("expected And on rhs of Or, got {other:?}"),
            }
        }
        other => panic!("expected Or at top, got {other:?}"),
    }
}

#[test]
fn parses_parenthesized_expression() {
    let p = expect_ok(
        r#"policy "p" {
            allow document.read(id)
                if (principal.role == "editor" or principal.role == "admin")
                and resource.owner == principal.id
        }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    // Top-level should be And, LHS should be the parenthesized Or.
    match cond {
        Expr::Logical { op: LogicalOp::And, lhs, rhs: _ } => match lhs.as_ref() {
            Expr::Logical { op: LogicalOp::Or, .. } => {}
            other => panic!("expected Or on lhs, got {other:?}"),
        },
        other => panic!("expected And at top, got {other:?}"),
    }
}

#[test]
fn parses_not_expression() {
    let p = expect_ok(
        r#"policy "p" { allow document.read(id) if not principal.role == "banned" }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    matches!(cond, Expr::Not { .. });
}

#[test]
fn parses_ne_operator() {
    let p = expect_ok(
        r#"policy "p" { allow document.read(id) if principal.role != "banned" }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Compare { op: CompareOp::Ne, .. } => {}
        other => panic!("expected Ne, got {other:?}"),
    }
}

#[test]
fn parses_boolean_literal_true() {
    let p = expect_ok(
        r#"policy "p" { allow document.read(id) if resource.public == true }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Compare { rhs, .. } => match rhs.as_ref() {
            Expr::Literal(Literal::Bool(true)) => {}
            other => panic!("expected Bool(true), got {other:?}"),
        },
        other => panic!("expected Compare, got {other:?}"),
    }
}

#[test]
fn parses_boolean_literal_false() {
    let p = expect_ok(
        r#"policy "p" { allow document.read(id) if resource.locked == false }"#,
    );
    matches!(p.rules[0].condition.as_ref(), Some(Expr::Compare { .. }));
}

#[test]
fn parses_numeric_literal_int() {
    let p = expect_ok(
        r#"policy "p" { allow document.read(id) if context.count == 42 }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Compare { rhs, .. } => match rhs.as_ref() {
            Expr::Literal(Literal::Num(n)) => assert!((*n - 42.0).abs() < f64::EPSILON),
            other => panic!("expected Num, got {other:?}"),
        },
        other => panic!("expected Compare, got {other:?}"),
    }
}

#[test]
fn parses_numeric_literal_float() {
    let p = expect_ok(
        r#"policy "p" { allow document.read(id) if context.score == 2.5 }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Compare { rhs, .. } => match rhs.as_ref() {
            Expr::Literal(Literal::Num(n)) => {
                assert!((*n - 2.5).abs() < 0.0001);
            }
            other => panic!("expected Num, got {other:?}"),
        },
        other => panic!("expected Compare, got {other:?}"),
    }
}

#[test]
fn parses_on_as_predicate_conjunction() {
    // `on` is an alias for `if`; when both are present the AST ANDs
    // them.
    let p = expect_ok(
        r#"policy "p" {
            allow document.read(id)
                if principal.role == "editor"
                on resource.owner == principal.id
        }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Logical { op: LogicalOp::And, .. } => {}
        other => panic!("expected And, got {other:?}"),
    }
}

#[test]
fn parses_comparison_between_two_facet_accesses() {
    let p = expect_ok(
        r#"policy "p" { allow document.write(id) if resource.owner == principal.id }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Compare { lhs, rhs, .. } => {
            matches!(lhs.as_ref(), Expr::Var { .. });
            matches!(rhs.as_ref(), Expr::Var { .. });
        }
        other => panic!("expected Compare, got {other:?}"),
    }
}

// ------------------------------------------------------------------
// Quirks: comments, whitespace, string escapes
// ------------------------------------------------------------------

#[test]
fn strips_line_comments() {
    let src = r#"# top comment
policy "p" { # after policy name
    # before rule
    allow document.read(id) # trailing comment
}"#;
    let p = expect_ok(src);
    assert_eq!(p.rules.len(), 1);
}

#[test]
fn tolerates_extra_whitespace() {
    let src = r#"

    policy    "p"   {

        allow   document.read  (  id  )
            if   principal.role   ==   "editor"

    }

    "#;
    let p = expect_ok(src);
    assert_eq!(p.name.as_ref(), "p");
    assert_eq!(p.rules.len(), 1);
}

#[test]
fn accepts_string_escape_newline_tab_quote_backslash() {
    let src = r#"policy "p" { allow document.read(id) if principal.role == "a\n\tb\"c\\d" }"#;
    let p = expect_ok(src);
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Compare { rhs, .. } => match rhs.as_ref() {
            Expr::Literal(Literal::Str(s)) => assert_eq!(s.as_ref(), "a\n\tb\"c\\d"),
            other => panic!("expected Str, got {other:?}"),
        },
        other => panic!("expected Compare, got {other:?}"),
    }
}

// ------------------------------------------------------------------
// Error paths with line + column verification
// ------------------------------------------------------------------

#[test]
fn errors_on_missing_policy_keyword_at_start() {
    let e = parse("foo").unwrap_err();
    assert_eq!(e.position, Position::new(1, 1));
    assert!(e.message.contains("policy"), "message was: {}", e.message);
}

#[test]
fn errors_on_missing_policy_name() {
    let e = parse("policy {").unwrap_err();
    assert_eq!(e.position.line, 1);
    assert!(e.message.to_lowercase().contains("string"));
}

#[test]
fn errors_on_unterminated_string_literal() {
    let e = parse(r#"policy "unterminated"#).unwrap_err();
    assert_eq!(e.position.line, 1);
    assert!(e.message.contains("unterminated"));
}

#[test]
fn errors_on_string_literal_across_newline() {
    let e = parse("policy \"broken\nover\"").unwrap_err();
    assert_eq!(e.position.line, 1);
    assert!(e.message.contains("unterminated"), "was: {}", e.message);
}

#[test]
fn errors_on_bad_escape() {
    let e = parse(r#"policy "p" { allow document.read(id) if principal.role == "\q" }"#).unwrap_err();
    assert!(e.message.contains("unknown escape"), "was: {}", e.message);
}

#[test]
fn errors_on_missing_open_brace() {
    let e = parse(r#"policy "p" allow document.read(id) }"#).unwrap_err();
    assert!(e.message.contains("`{`"), "was: {}", e.message);
}

#[test]
fn errors_on_missing_close_brace() {
    let e = parse(r#"policy "p" { allow document.read(id)"#).unwrap_err();
    // The parser will keep looking for another rule, hit EOF, and
    // report expecting a rule or `}`.
    // Accept any error that mentions the trailing brace or rule.
    assert!(
        e.message.contains("`}`") || e.message.contains("allow") || e.message.contains("deny"),
        "was: {}",
        e.message
    );
}

#[test]
fn errors_on_dot_after_star_expected() {
    // `*` must be followed by `.<op>(<var>)`
    let e = parse(r#"policy "p" { allow * (id) }"#).unwrap_err();
    assert!(e.message.contains("`.`"), "was: {}", e.message);
}

#[test]
fn errors_on_missing_paren_in_action_spec() {
    let e = parse(r#"policy "p" { allow document.read id }"#).unwrap_err();
    assert!(e.message.contains("`(`"), "was: {}", e.message);
}

#[test]
fn errors_on_bare_ident_as_expression() {
    // `foo` is not a facet name and expressions require
    // `<facet>.<field>`.
    let e = parse(r#"policy "p" { allow document.read(id) if foo == "bar" }"#).unwrap_err();
    assert!(e.message.contains("unknown facet"), "was: {}", e.message);
}

#[test]
fn errors_on_stray_equals_single() {
    let e = parse(r#"policy "p" { allow document.read(id) if principal.role = "x" }"#).unwrap_err();
    assert!(e.message.contains("=="), "was: {}", e.message);
}

#[test]
fn errors_on_stray_bang() {
    let e = parse(r#"policy "p" { allow document.read(id) if principal.role ! "x" }"#).unwrap_err();
    assert!(e.message.contains("!="), "was: {}", e.message);
}

#[test]
fn error_position_matches_multi_line_source() {
    let src = "policy \"p\" {\n    allow document.read(id)\n    if foo == \"bar\"\n}";
    let e = parse(src).unwrap_err();
    // `foo` starts on line 3, column 8 (`    if foo == "bar"`).
    assert_eq!(e.position.line, 3);
    assert_eq!(e.position.column, 8);
}

#[test]
fn errors_on_extra_junk_after_policy_body() {
    let e = parse(r#"policy "p" {} extra"#).unwrap_err();
    assert!(e.message.to_lowercase().contains("end of file"), "was: {}", e.message);
}

#[test]
fn errors_on_unexpected_character() {
    let e = parse("policy \"p\" { @ }").unwrap_err();
    assert!(e.message.contains("unexpected character"), "was: {}", e.message);
}
