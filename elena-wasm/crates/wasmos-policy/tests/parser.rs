//! Parser unit tests — happy paths for each grammar construct, quirks
//! (comments, whitespace, escapes, precedence), and error paths with
//! line + column verification.

use wasmos_policy::{
    ast::{CompareOp, Effect, Expr, Facet, IndexKey, Literal, LogicalOp, UntilClause},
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
    let p = expect_ok(r#"policy "p" { allow document.read(id) if principal.role == "editor" }"#);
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
        Expr::Logical {
            op: LogicalOp::Or,
            lhs,
            rhs,
        } => {
            // lhs = `principal.role == "a"`
            matches!(lhs.as_ref(), Expr::Compare { .. });
            // rhs must be an And
            match rhs.as_ref() {
                Expr::Logical {
                    op: LogicalOp::And, ..
                } => {}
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
        Expr::Logical {
            op: LogicalOp::And,
            lhs,
            rhs: _,
        } => match lhs.as_ref() {
            Expr::Logical {
                op: LogicalOp::Or, ..
            } => {}
            other => panic!("expected Or on lhs, got {other:?}"),
        },
        other => panic!("expected And at top, got {other:?}"),
    }
}

#[test]
fn parses_not_expression() {
    let p =
        expect_ok(r#"policy "p" { allow document.read(id) if not principal.role == "banned" }"#);
    let cond = p.rules[0].condition.as_ref().unwrap();
    matches!(cond, Expr::Not { .. });
}

#[test]
fn parses_ne_operator() {
    let p = expect_ok(r#"policy "p" { allow document.read(id) if principal.role != "banned" }"#);
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Compare {
            op: CompareOp::Ne, ..
        } => {}
        other => panic!("expected Ne, got {other:?}"),
    }
}

#[test]
fn parses_boolean_literal_true() {
    let p = expect_ok(r#"policy "p" { allow document.read(id) if resource.public == true }"#);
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
    let p = expect_ok(r#"policy "p" { allow document.read(id) if resource.locked == false }"#);
    matches!(p.rules[0].condition.as_ref(), Some(Expr::Compare { .. }));
}

#[test]
fn parses_numeric_literal_int() {
    let p = expect_ok(r#"policy "p" { allow document.read(id) if context.count == 42 }"#);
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
    let p = expect_ok(r#"policy "p" { allow document.read(id) if context.score == 2.5 }"#);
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
        Expr::Logical {
            op: LogicalOp::And, ..
        } => {}
        other => panic!("expected And, got {other:?}"),
    }
}

#[test]
fn parses_comparison_between_two_facet_accesses() {
    let p =
        expect_ok(r#"policy "p" { allow document.write(id) if resource.owner == principal.id }"#);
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
    let e =
        parse(r#"policy "p" { allow document.read(id) if principal.role == "\q" }"#).unwrap_err();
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
    assert!(
        e.message.to_lowercase().contains("end of file"),
        "was: {}",
        e.message
    );
}

#[test]
fn errors_on_unexpected_character() {
    let e = parse("policy \"p\" { @ }").unwrap_err();
    assert!(
        e.message.contains("unexpected character"),
        "was: {}",
        e.message
    );
}

// ------------------------------------------------------------------
// D-017 Phase-2 — per-policy versioning
// ------------------------------------------------------------------

#[test]
fn parses_policy_with_version() {
    let p = expect_ok(r#"policy "p" version "2.1.0" { allow document.read(id) }"#);
    assert_eq!(p.name.as_ref(), "p");
    assert_eq!(p.version.as_deref(), Some("2.1.0"));
    assert_eq!(p.rules.len(), 1);
}

#[test]
fn version_is_optional() {
    let p = expect_ok(r#"policy "p" { allow document.read(id) }"#);
    assert_eq!(p.version, None);
}

#[test]
fn errors_when_version_keyword_lacks_string() {
    let e = parse(r#"policy "p" version { }"#).unwrap_err();
    assert!(
        e.message.to_lowercase().contains("string"),
        "was: {}",
        e.message
    );
}

// ------------------------------------------------------------------
// D-017 Phase-2 — imports
// ------------------------------------------------------------------

#[test]
fn parses_import_with_explicit_alias() {
    let p = expect_ok(
        r#"policy "p" {
            import "std/roles" as r
            allow document.read(id)
        }"#,
    );
    assert_eq!(p.imports.len(), 1);
    assert_eq!(p.imports[0].path.as_ref(), "std/roles");
    assert_eq!(p.imports[0].alias.as_ref(), "r");
}

#[test]
fn parses_import_with_default_alias() {
    let p = expect_ok(
        r#"policy "p" {
            import "std/roles"
            allow document.read(id)
        }"#,
    );
    assert_eq!(p.imports[0].alias.as_ref(), "roles");
}

#[test]
fn parses_multiple_imports() {
    let p = expect_ok(
        r#"policy "p" {
            import "std/roles" as roles
            import "org/departments" as dept
            allow document.read(id)
        }"#,
    );
    assert_eq!(p.imports.len(), 2);
    assert_eq!(p.imports[1].alias.as_ref(), "dept");
}

#[test]
fn parses_predicate_reference_in_condition() {
    let p = expect_ok(
        r#"policy "p" {
            import "std/roles" as roles
            allow document.read(id) if roles.is_editor
        }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Predicate { alias, name, args } => {
            assert_eq!(alias.as_ref(), "roles");
            assert_eq!(name.as_ref(), "is_editor");
            assert!(args.is_empty(), "Phase-2 zero-arg predicate");
        }
        other => panic!("expected Predicate, got {other:?}"),
    }
}

// ------------------------------------------------------------------
// D-017 Phase-2 — richer wildcards
// ------------------------------------------------------------------

#[test]
fn parses_operation_slot_wildcard() {
    let p = expect_ok(r#"policy "p" { allow document.*(id) }"#);
    let r = &p.rules[0];
    assert_eq!(r.action_namespace.as_deref(), Some("document"));
    assert!(r.is_operation_wildcard());
    assert_eq!(r.action_operation.as_ref(), "*");
    assert!(!r.is_resource_wildcard());
}

#[test]
fn parses_resource_slot_wildcard() {
    let p = expect_ok(r#"policy "p" { allow document.read(*) }"#);
    let r = &p.rules[0];
    assert!(!r.is_operation_wildcard());
    assert!(r.is_resource_wildcard());
    assert_eq!(r.resource_var.as_ref(), "*");
}

#[test]
fn parses_wildcards_in_all_slots() {
    let p = expect_ok(r#"policy "p" { allow *.*(*) }"#);
    let r = &p.rules[0];
    assert_eq!(r.action_namespace, None);
    assert!(r.is_operation_wildcard());
    assert!(r.is_resource_wildcard());
}

// ------------------------------------------------------------------
// D-017 Phase-2 — temporal caveats
// ------------------------------------------------------------------

#[test]
fn parses_until_with_rfc3339_string() {
    let p = expect_ok(
        r#"policy "p" {
            allow document.read(id) until "2026-12-31T00:00:00Z"
        }"#,
    );
    match p.rules[0].until.as_ref().unwrap() {
        UntilClause::Rfc3339(s) => assert_eq!(s.as_ref(), "2026-12-31T00:00:00Z"),
        other => panic!("expected Rfc3339, got {other:?}"),
    }
}

#[test]
fn parses_until_with_duration() {
    let p = expect_ok(
        r#"policy "p" {
            allow document.read(id) until 24h
        }"#,
    );
    match p.rules[0].until.as_ref().unwrap() {
        UntilClause::Duration(secs) => assert_eq!(*secs, 24 * 3600),
        other => panic!("expected Duration, got {other:?}"),
    }
}

#[test]
fn parses_until_with_duration_suffixes() {
    // Sanity-check every suffix the lexer recognizes.
    for (src_suffix, expected_secs) in [
        ("30s", 30u64),
        ("15m", 15 * 60),
        ("2h", 2 * 3600),
        ("7d", 7 * 86_400),
        ("1w", 604_800),
    ] {
        let src = format!(r#"policy "p" {{ allow document.read(id) until {src_suffix} }}"#);
        let p = expect_ok(&src);
        match p.rules[0].until.as_ref().unwrap() {
            UntilClause::Duration(secs) => assert_eq!(*secs, expected_secs, "suffix {src_suffix}"),
            other => panic!("expected Duration for {src_suffix}, got {other:?}"),
        }
    }
}

#[test]
fn parses_until_with_facet_access() {
    let p = expect_ok(
        r#"policy "p" {
            allow document.read(id) until context.session_end
        }"#,
    );
    match p.rules[0].until.as_ref().unwrap() {
        UntilClause::Facet { facet, field } => {
            assert_eq!(*facet, Facet::Context);
            assert_eq!(field.as_ref(), "session_end");
        }
        other => panic!("expected Facet, got {other:?}"),
    }
}

#[test]
fn parses_while_clause() {
    let p = expect_ok(
        r#"policy "p" {
            allow document.read(id) while context.session_active == true
        }"#,
    );
    let w = p.rules[0].while_condition.as_ref().unwrap();
    match w {
        Expr::Compare { op, .. } => assert_eq!(*op, CompareOp::Eq),
        other => panic!("expected Compare, got {other:?}"),
    }
}

#[test]
fn parses_if_until_while_together() {
    let p = expect_ok(
        r#"policy "p" {
            allow document.read(id)
                if principal.role == "editor"
                until 24h
                while context.online == true
        }"#,
    );
    let r = &p.rules[0];
    assert!(r.condition.is_some());
    assert!(matches!(r.until, Some(UntilClause::Duration(_))));
    assert!(r.while_condition.is_some());
}

#[test]
fn errors_on_duplicate_until() {
    let e = parse(
        r#"policy "p" {
            allow document.read(id) until 24h until 48h
        }"#,
    )
    .unwrap_err();
    assert!(e.message.contains("duplicate"), "was: {}", e.message);
}

// ------------------------------------------------------------------
// D-017 Phase-2 — literal type suppression
// ------------------------------------------------------------------

// ------------------------------------------------------------------
// D-017 Phase-3 — facet-key wildcards in comparisons
// ------------------------------------------------------------------

#[test]
fn parses_indexed_facet_access_with_exact_key() {
    let p = expect_ok(
        r#"policy "p" {
            allow document.read(id) if principal.claim["role"] == "editor"
        }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Compare { lhs, .. } => match lhs.as_ref() {
            Expr::Index { facet, field, key } => {
                assert_eq!(*facet, Facet::Principal);
                assert_eq!(field.as_ref(), "claim");
                match key {
                    IndexKey::Exact(k) => assert_eq!(k.as_ref(), "role"),
                    other => panic!("expected Exact, got {other:?}"),
                }
            }
            other => panic!("expected Index lhs, got {other:?}"),
        },
        other => panic!("expected Compare, got {other:?}"),
    }
}

#[test]
fn parses_indexed_facet_access_with_wildcard_key() {
    let p = expect_ok(
        r#"policy "p" {
            allow document.read(id) if principal.claim["*"] != ""
        }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Compare { op, lhs, .. } => {
            assert_eq!(*op, CompareOp::Ne);
            match lhs.as_ref() {
                Expr::Index { facet, field, key } => {
                    assert_eq!(*facet, Facet::Principal);
                    assert_eq!(field.as_ref(), "claim");
                    assert_eq!(*key, IndexKey::Wildcard);
                }
                other => panic!("expected Index, got {other:?}"),
            }
        }
        other => panic!("expected Compare, got {other:?}"),
    }
}

#[test]
fn indexed_access_on_all_four_facets() {
    for (facet_tok, facet_variant) in [
        ("principal", Facet::Principal),
        ("resource", Facet::Resource),
        ("action", Facet::Action),
        ("context", Facet::Context),
    ] {
        let src = format!(
            r#"policy "p" {{ allow document.read(id) if {facet_tok}.field["key"] == "v" }}"#
        );
        let p = expect_ok(&src);
        match p.rules[0].condition.as_ref().unwrap() {
            Expr::Compare { lhs, .. } => match lhs.as_ref() {
                Expr::Index { facet, .. } => assert_eq!(*facet, facet_variant, "for {facet_tok}"),
                other => panic!("expected Index for {facet_tok}, got {other:?}"),
            },
            other => panic!("expected Compare for {facet_tok}, got {other:?}"),
        }
    }
}

#[test]
fn errors_on_unclosed_bracket() {
    let e = parse(
        r#"policy "p" {
            allow document.read(id) if principal.claim["role" == "editor"
        }"#,
    )
    .unwrap_err();
    assert!(
        e.message.contains("`]`") || e.message.contains("]"),
        "was: {}",
        e.message
    );
}

#[test]
fn errors_on_non_string_bracket_key() {
    let e = parse(
        r#"policy "p" {
            allow document.read(id) if principal.claim[42] == "editor"
        }"#,
    )
    .unwrap_err();
    // Bracket key must be a string literal — the parser should say so.
    assert!(
        e.message.to_lowercase().contains("string") || e.message.contains("["),
        "was: {}",
        e.message
    );
}

// ------------------------------------------------------------------
// D-017 Phase-3 — predicate references with arguments
// ------------------------------------------------------------------

#[test]
fn parses_predicate_with_single_arg() {
    let p = expect_ok(
        r#"policy "p" {
            import "std/roles" as roles
            allow document.write(id) if roles.is_owner_of(resource.owner)
        }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Predicate { alias, name, args } => {
            assert_eq!(alias.as_ref(), "roles");
            assert_eq!(name.as_ref(), "is_owner_of");
            assert_eq!(args.len(), 1);
            match &args[0] {
                Expr::Var { facet, field } => {
                    assert_eq!(*facet, Facet::Resource);
                    assert_eq!(field.as_ref(), "owner");
                }
                other => panic!("expected Var arg, got {other:?}"),
            }
        }
        other => panic!("expected Predicate, got {other:?}"),
    }
}

#[test]
fn parses_predicate_with_multiple_args() {
    let p = expect_ok(
        r#"policy "p" {
            import "org/perm" as perm
            allow document.read(id) if perm.has_permission(principal.id, "read", resource.id)
        }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Predicate { args, .. } => assert_eq!(args.len(), 3),
        other => panic!("expected Predicate, got {other:?}"),
    }
}

#[test]
fn parses_predicate_with_zero_args_empty_parens() {
    let p = expect_ok(
        r#"policy "p" {
            import "std/roles" as roles
            allow document.read(id) if roles.is_editor()
        }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Predicate { alias, name, args } => {
            assert_eq!(alias.as_ref(), "roles");
            assert_eq!(name.as_ref(), "is_editor");
            assert!(args.is_empty());
        }
        other => panic!("expected Predicate, got {other:?}"),
    }
}

#[test]
fn parses_predicate_args_that_are_literals() {
    let p = expect_ok(
        r#"policy "p" {
            import "org/perm" as perm
            allow document.read(id) if perm.matches("finance", 42, true)
        }"#,
    );
    let cond = p.rules[0].condition.as_ref().unwrap();
    match cond {
        Expr::Predicate { args, .. } => {
            assert_eq!(args.len(), 3);
            assert!(matches!(&args[0], Expr::Literal(Literal::Str(s)) if s.as_ref() == "finance"));
            assert!(matches!(&args[1], Expr::Literal(Literal::Num(_))));
            assert!(matches!(&args[2], Expr::Literal(Literal::Bool(true))));
        }
        other => panic!("expected Predicate, got {other:?}"),
    }
}

#[test]
fn errors_on_predicate_with_missing_close_paren() {
    let e = parse(
        r#"policy "p" {
            import "org/perm" as perm
            allow document.read(id) if perm.matches("finance", "read"
        }"#,
    )
    .unwrap_err();
    assert!(
        e.message.contains("`)`") || e.message.contains("`,`"),
        "was: {}",
        e.message
    );
}

// ------------------------------------------------------------------
// D-017 Phase-2 — literal type suppression (unchanged)
// ------------------------------------------------------------------

#[test]
fn duration_suffix_does_not_swallow_identifiers() {
    // `1method` must NOT lex as `1m` + `ethod` — the suffix rule
    // requires the char after the suffix to be a non-identifier char.
    // Bare `1method` isn't a valid expression in the DSL, so this
    // should fail to parse — but the error should NOT be "duration
    // literal", it should be "numeric literal followed by identifier"
    // or similar. We just check that the lexer treated it as
    // Num(1) + Ident("method"), not as Duration(60).
    let src = r#"policy "p" { allow document.read(id) if context.count == 1method }"#;
    let e = parse(src).unwrap_err();
    // A number followed by an ident isn't valid — the parser rejects
    // the trailing ident somewhere. The important thing is we didn't
    // silently accept `1method` as `1m` + `ethod`.
    assert!(!e.message.contains("Duration"), "was: {}", e.message);
}
