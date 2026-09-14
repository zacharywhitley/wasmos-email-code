//! End-to-end LSP tests exercising the [`wasmos_policy_lsp::Backend`]
//! through the [`wasmos_policy_lsp::test_harness::TestHarness`].
//!
//! No stdio wiring — the harness drives the backend in-process.

use std::path::PathBuf;

use tower_lsp::lsp_types::{
    CodeActionKind, CodeActionOrCommand, CompletionItemKind, DiagnosticSeverity, FormattingOptions,
    FormattingProperty, GotoDefinitionResponse, HoverContents, MarkupContent, Position,
    PrepareRenameResponse, Range, Url,
};
use wasmos_policy_lsp::test_harness::TestHarness;

fn fixture_path(name: &str) -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests");
    p.push("fixtures");
    p.push(name);
    p
}

fn fixture_uri(name: &str) -> Url {
    Url::from_file_path(fixture_path(name)).expect("valid file URL")
}

fn read_fixture(name: &str) -> String {
    std::fs::read_to_string(fixture_path(name)).expect("read fixture")
}

#[tokio::test]
async fn open_publishes_empty_diagnostics_for_valid_policy() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/ok.policy").unwrap();
    let diags = harness
        .open(uri, "policy \"ok\" { allow document.read(id) }")
        .await;
    assert!(diags.is_empty(), "got diagnostics: {diags:?}");
}

#[tokio::test]
async fn open_publishes_parse_error_diagnostic() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/broken.policy").unwrap();
    let diags = harness
        .open(
            uri,
            "policy \"broken\" { allow document.read(id) if principal.role = \"editor\" }",
        )
        .await;
    assert!(diags
        .iter()
        .any(|d| d.severity == Some(DiagnosticSeverity::ERROR)));
    let err = diags
        .iter()
        .find(|d| d.severity == Some(DiagnosticSeverity::ERROR))
        .unwrap();
    assert_eq!(err.source.as_deref(), Some("wasmos-policy"));
}

#[tokio::test]
async fn diagnostics_target_the_offending_token_line() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/multi.policy").unwrap();
    let src = "policy \"m\" {\n  allow document.read(id)\n  bogus\n}";
    let diags = harness.open(uri, src).await;
    let err = diags
        .iter()
        .find(|d| d.severity == Some(DiagnosticSeverity::ERROR))
        .unwrap();
    // Third line (0-indexed: 2) — the `bogus` identifier.
    assert_eq!(err.range.start.line, 2);
}

#[tokio::test]
async fn diagnostics_for_unknown_predicate_alias_carries_error_severity() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/unknown-alias.policy").unwrap();
    let diags = harness
        .open(
            uri,
            "policy \"x\" {\n  allow document.read(id) if missing.custom\n}",
        )
        .await;
    assert!(diags
        .iter()
        .any(|d| d.severity == Some(DiagnosticSeverity::ERROR)
            && d.message.contains("unknown predicate reference")));
}

#[tokio::test]
async fn warning_on_unused_import_alias() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/unused.policy").unwrap();
    let diags = harness
        .open(
            uri,
            "policy \"x\" {\n  import \"other/lib\" as lib\n  allow document.read(id)\n}",
        )
        .await;
    assert!(diags
        .iter()
        .any(|d| d.severity == Some(DiagnosticSeverity::WARNING)
            && d.message.contains("unused import")));
}

#[tokio::test]
async fn warning_on_orphan_deny_rule() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/orphan.policy").unwrap();
    let diags = harness
        .open(
            uri,
            "policy \"x\" { deny document.write(id) if resource.locked == \"true\" }",
        )
        .await;
    assert!(diags
        .iter()
        .any(|d| d.severity == Some(DiagnosticSeverity::WARNING)
            && d.message.contains("orphan `deny`")));
}

#[tokio::test]
async fn did_change_refreshes_diagnostics_and_bumps_version() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/edit.policy").unwrap();
    // Initial version.
    harness
        .open_versioned(uri.clone(), "policy \"e\" { allow document.read(id) }", 1)
        .await;
    // Now break it.
    harness
        .change(uri.clone(), "policy \"e\" { garbage }", 2)
        .await;
    let published = harness.client().latest_for(&uri).await.expect("published");
    assert_eq!(published.version, Some(2));
    assert!(!published.diagnostics.is_empty());
}

#[tokio::test]
async fn did_close_clears_diagnostics() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/gone.policy").unwrap();
    harness
        .open_versioned(uri.clone(), "policy \"g\" { garbage }", 1)
        .await;
    harness.close(uri.clone()).await;
    let latest = harness.client().latest_for(&uri).await.expect("clear pub");
    assert!(latest.diagnostics.is_empty());
    assert_eq!(latest.version, None);
}

#[tokio::test]
async fn completion_at_facet_dot_offers_field_completions() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/complete.policy").unwrap();
    let src = "policy \"c\" { allow document.read(id) if principal. }";
    harness.open(uri.clone(), src).await;
    let col = "policy \"c\" { allow document.read(id) if principal.".len();
    let items = harness
        .complete(
            uri,
            Position {
                line: 0,
                character: col as u32,
            },
        )
        .await;
    let labels: Vec<_> = items.iter().map(|c| c.label.as_str()).collect();
    assert!(labels.contains(&"id"), "labels: {labels:?}");
    assert!(labels.contains(&"role"), "labels: {labels:?}");
    assert!(labels.contains(&"kind"), "labels: {labels:?}");
}

#[tokio::test]
async fn completion_at_statement_position_offers_keywords() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/kw.policy").unwrap();
    let src = "policy \"c\" {\n\n}";
    harness.open(uri.clone(), src).await;
    let items = harness
        .complete(
            uri,
            Position {
                line: 1,
                character: 0,
            },
        )
        .await;
    let labels: Vec<_> = items.iter().map(|c| c.label.as_str()).collect();
    for expected in ["allow", "deny", "import"] {
        assert!(
            labels.contains(&expected),
            "expected `{expected}` in {labels:?}"
        );
    }
}

#[tokio::test]
async fn completion_after_allow_offers_snippet() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/snip.policy").unwrap();
    let src = "policy \"c\" { allow  }";
    harness.open(uri.clone(), src).await;
    let items = harness
        .complete(
            uri,
            Position {
                line: 0,
                character: (src.find("allow ").unwrap() + 6) as u32,
            },
        )
        .await;
    assert!(items
        .iter()
        .any(|c| c.kind == Some(CompletionItemKind::SNIPPET)));
}

#[tokio::test]
async fn completion_after_alias_dot_offers_predicate_names() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/alias-complete.policy").unwrap();
    let src =
        "policy \"c\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.\n}";
    harness.open(uri.clone(), src).await;
    let items = harness
        .complete(
            uri,
            Position {
                line: 2,
                character: "  allow document.read(id) if roles.".len() as u32,
            },
        )
        .await;
    let labels: Vec<_> = items.iter().map(|c| c.label.as_str()).collect();
    assert!(labels.contains(&"is_editor"), "labels: {labels:?}");
    assert!(labels.contains(&"is_admin"), "labels: {labels:?}");
    assert!(labels.contains(&"is_owner"), "labels: {labels:?}");
}

#[tokio::test]
async fn hover_over_rule_renders_authority_json() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/hov.policy").unwrap();
    let src = "policy \"h\" {\n  allow document.read(id) if principal.role == \"editor\"\n}";
    harness.open(uri.clone(), src).await;
    let hover = harness
        .hover(
            uri,
            Position {
                line: 1,
                character: 5,
            },
        )
        .await
        .expect("hover");
    match hover.contents {
        HoverContents::Markup(MarkupContent { value, .. }) => {
            assert!(value.contains("Compiled `Authority`"));
            assert!(value.contains("\"operation\": \"read\""));
            assert!(value.contains("vela:policy-dsl"));
        }
        other => panic!("expected markup hover contents, got {other:?}"),
    }
}

#[tokio::test]
async fn hover_outside_any_rule_returns_none() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/no-hov.policy").unwrap();
    let src = "policy \"h\" {\n  allow document.read(id)\n}";
    harness.open(uri.clone(), src).await;
    // Column 0 of line 0 sits on the `policy` keyword — outside any
    // rule.
    let hover = harness
        .hover(
            uri,
            Position {
                line: 0,
                character: 0,
            },
        )
        .await;
    assert!(hover.is_none());
}

#[tokio::test]
async fn goto_definition_across_two_files_lands_on_peer_header() {
    let harness = TestHarness::new();
    // Open the peer library first so the resolver hits the open-doc
    // path instead of the on-disk fallback.
    let lib_uri = fixture_uri("shared/library.policy");
    let lib_src = read_fixture("shared/library.policy");
    harness.open(lib_uri.clone(), lib_src).await;

    let main_uri = fixture_uri("main.policy");
    let main_src = read_fixture("main.policy");
    harness.open(main_uri.clone(), main_src.clone()).await;

    // Find the `lib.is_reviewer` reference in main.policy.
    let (line_idx, line_text) = main_src
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("lib.is_reviewer"))
        .expect("reference line");
    let col = line_text.find("lib").unwrap() as u32;
    let resp = harness
        .goto_definition(
            main_uri.clone(),
            Position {
                line: line_idx as u32,
                character: col,
            },
        )
        .await
        .expect("goto def");
    match resp {
        GotoDefinitionResponse::Scalar(loc) => {
            assert_eq!(loc.uri, lib_uri);
            assert_eq!(loc.range.start.line, 0, "expected peer header on line 0");
        }
        other => panic!("expected scalar goto response, got {other:?}"),
    }
}

#[tokio::test]
async fn goto_definition_falls_back_to_import_line_when_peer_missing() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/orphan-import.policy").unwrap();
    let src = "policy \"h\" {\n  import \"peer/notfound\" as pnf\n  allow document.read(id) if pnf.custom\n}";
    harness.open(uri.clone(), src).await;
    let col = "  allow document.read(id) if pnf".len() as u32;
    let resp = harness
        .goto_definition(
            uri.clone(),
            Position {
                line: 2,
                character: col,
            },
        )
        .await
        .expect("goto def fallback");
    match resp {
        GotoDefinitionResponse::Scalar(loc) => {
            assert_eq!(loc.uri, uri);
            assert_eq!(loc.range.start.line, 1);
        }
        other => panic!("expected scalar goto response, got {other:?}"),
    }
}

#[tokio::test]
async fn goto_definition_on_facet_reference_returns_none() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/facet.policy").unwrap();
    let src = "policy \"h\" {\n  allow document.read(id) if principal.role == \"editor\"\n}";
    harness.open(uri.clone(), src).await;
    let col = "  allow document.read(id) if pri".len() as u32;
    let resp = harness
        .goto_definition(
            uri,
            Position {
                line: 1,
                character: col,
            },
        )
        .await;
    assert!(resp.is_none());
}

#[tokio::test]
async fn completion_returns_empty_for_unknown_document() {
    let harness = TestHarness::new();
    // Don't open anything — the completion request targets a URI we
    // never saw.
    let uri = Url::parse("file:///tmp/never-opened.policy").unwrap();
    let items = harness
        .complete(
            uri,
            Position {
                line: 0,
                character: 0,
            },
        )
        .await;
    assert!(items.is_empty());
}

#[tokio::test]
async fn hover_returns_none_for_unknown_document() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/never-opened.policy").unwrap();
    let hover = harness
        .hover(
            uri,
            Position {
                line: 0,
                character: 0,
            },
        )
        .await;
    assert!(hover.is_none());
}

#[tokio::test]
async fn goto_definition_returns_none_for_unknown_document() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/never-opened.policy").unwrap();
    let resp = harness
        .goto_definition(
            uri,
            Position {
                line: 0,
                character: 0,
            },
        )
        .await;
    assert!(resp.is_none());
}

// ---------------------------------------------------------------------
// D-017 Phase-4 LSP QoL — code actions
// ---------------------------------------------------------------------

#[tokio::test]
async fn code_action_offers_import_for_stdlib_alias_without_declaration() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/ca.policy").unwrap();
    let src = "policy \"x\" {\n  allow document.read(id) if roles.is_editor\n}";
    harness.open(uri.clone(), src).await;
    let range = Range {
        start: Position {
            line: 1,
            character: 30,
        },
        end: Position {
            line: 1,
            character: 40,
        },
    };
    let actions = harness.code_action(uri.clone(), range, Vec::new()).await;
    assert_eq!(actions.len(), 1, "expected one action, got {actions:?}");
    let CodeActionOrCommand::CodeAction(action) = &actions[0] else {
        panic!("expected CodeAction, got {:?}", actions[0]);
    };
    assert_eq!(action.kind, Some(CodeActionKind::QUICKFIX));
    let edit = action.edit.as_ref().unwrap();
    let map = edit.changes.as_ref().unwrap();
    let list = map.get(&uri).unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].new_text.contains("import \"std/roles\" as roles\n"));
    // Insertion goes at line 1 (after `policy "..." {` on line 0).
    assert_eq!(list[0].range.start.line, 1);
    assert_eq!(list[0].range.start.character, 0);
}

#[tokio::test]
async fn code_action_ignores_non_stdlib_unknown_alias() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/ca-nostd.policy").unwrap();
    let src = "policy \"x\" {\n  allow document.read(id) if made_up.stuff\n}";
    let diags = harness.open(uri.clone(), src).await;
    let range = Range {
        start: Position {
            line: 1,
            character: 30,
        },
        end: Position {
            line: 1,
            character: 40,
        },
    };
    let actions = harness.code_action(uri, range, diags).await;
    assert!(actions.is_empty(), "no action expected, got {actions:?}");
}

#[tokio::test]
async fn code_action_returns_none_when_alias_declared() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/ca-decl.policy").unwrap();
    let src =
        "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.is_editor\n}";
    harness.open(uri.clone(), src).await;
    let range = Range {
        start: Position {
            line: 2,
            character: 30,
        },
        end: Position {
            line: 2,
            character: 45,
        },
    };
    let actions = harness.code_action(uri, range, Vec::new()).await;
    assert!(
        actions.is_empty(),
        "no action expected when alias already declared"
    );
}

#[tokio::test]
async fn code_action_inserts_after_existing_imports() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/ca-after.policy").unwrap();
    let src =
        "policy \"x\" {\n  import \"other/lib\" as lib\n  allow document.read(id) if roles.is_editor\n}";
    harness.open(uri.clone(), src).await;
    let range = Range {
        start: Position {
            line: 2,
            character: 30,
        },
        end: Position {
            line: 2,
            character: 45,
        },
    };
    let actions = harness.code_action(uri.clone(), range, Vec::new()).await;
    assert_eq!(actions.len(), 1);
    let CodeActionOrCommand::CodeAction(action) = &actions[0] else {
        panic!("expected CodeAction");
    };
    let list = action
        .edit
        .as_ref()
        .unwrap()
        .changes
        .as_ref()
        .unwrap()
        .get(&uri)
        .unwrap();
    // Insertion line should be 2 (after the existing import on line 1).
    assert_eq!(list[0].range.start.line, 2);
}

// ---------------------------------------------------------------------
// D-017 Phase-4 LSP QoL — rename
// ---------------------------------------------------------------------

#[tokio::test]
async fn rename_alias_touches_import_and_uses() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/rename.policy").unwrap();
    let src = "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.is_editor\n  allow document.write(id) if roles.is_admin\n}";
    harness.open(uri.clone(), src).await;
    // Cursor on the `roles` in `roles.is_editor` on line 2.
    let col = src.lines().nth(2).unwrap().find("roles.is_editor").unwrap() as u32 + 2;
    let edit = harness
        .rename(
            uri.clone(),
            Position {
                line: 2,
                character: col,
            },
            "authz",
        )
        .await
        .expect("rename edit");
    let list = edit.changes.unwrap();
    let file_edits = list.get(&uri).unwrap();
    assert_eq!(file_edits.len(), 3, "unexpected count: {file_edits:?}");
    for e in file_edits {
        assert_eq!(e.new_text, "authz");
    }
}

#[tokio::test]
async fn prepare_rename_on_facet_root_returns_none() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/pr-facet.policy").unwrap();
    let src = "policy \"x\" { allow document.read(id) if principal.role == \"editor\" }";
    harness.open(uri.clone(), src).await;
    let col = src.find("principal").unwrap() as u32 + 2;
    let resp = harness
        .prepare_rename(
            uri,
            Position {
                line: 0,
                character: col,
            },
        )
        .await;
    assert!(resp.is_none(), "expected None on facet root, got {resp:?}");
}

#[tokio::test]
async fn prepare_rename_on_predicate_name_returns_none() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/pr-pred.policy").unwrap();
    let src = "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.is_editor\n}";
    harness.open(uri.clone(), src).await;
    let col = src.lines().nth(2).unwrap().find("is_editor").unwrap() as u32 + 2;
    let resp = harness
        .prepare_rename(
            uri,
            Position {
                line: 2,
                character: col,
            },
        )
        .await;
    assert!(
        resp.is_none(),
        "expected None on predicate name, got {resp:?}"
    );
}

#[tokio::test]
async fn prepare_rename_on_alias_returns_range() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/pr-alias.policy").unwrap();
    let src = "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.is_editor\n}";
    harness.open(uri.clone(), src).await;
    let col = src.lines().nth(2).unwrap().find("roles.is_editor").unwrap() as u32 + 2;
    let resp = harness
        .prepare_rename(
            uri,
            Position {
                line: 2,
                character: col,
            },
        )
        .await
        .expect("prepare_rename returned");
    match resp {
        PrepareRenameResponse::Range(range) => {
            assert_eq!(range.start.line, 2);
            assert_eq!(range.end.line, 2);
        }
        other => panic!("expected Range response, got {other:?}"),
    }
}

#[tokio::test]
async fn rename_alias_used_only_once_still_updates_import() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/single.policy").unwrap();
    let src = "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.is_editor\n}";
    harness.open(uri.clone(), src).await;
    let col = src.lines().nth(2).unwrap().find("roles.is_editor").unwrap() as u32 + 2;
    let edit = harness
        .rename(
            uri.clone(),
            Position {
                line: 2,
                character: col,
            },
            "roles2",
        )
        .await
        .expect("rename edit");
    let file_edits = edit.changes.unwrap().remove(&uri).unwrap();
    // One import line + one use = 2 edits.
    assert_eq!(file_edits.len(), 2, "unexpected: {file_edits:?}");
}

// ---------------------------------------------------------------------
// D-017 Phase-4 LSP QoL — formatting
// ---------------------------------------------------------------------

#[tokio::test]
async fn formatting_produces_canonical_layout() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt.policy").unwrap();
    let src = "policy \"x\"{allow document.read(id)}";
    harness.open(uri.clone(), src).await;
    let edits = harness.formatting(uri).await.unwrap_or_default();
    assert_eq!(edits.len(), 1, "expected single whole-doc edit");
    let out = &edits[0].new_text;
    assert!(out.contains("policy \"x\" {"), "got: {out}");
    assert!(out.contains("  allow document.read(id)"), "got: {out}");
}

#[tokio::test]
async fn formatting_returns_empty_edits_when_already_canonical() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt-canon.policy").unwrap();
    // Format the source once to get canonical, then verify the second
    // format returns no edits (idempotence).
    let raw = "policy \"canon\" { allow document.read(id) }";
    let once = wasmos_policy::format_source(raw).unwrap();
    harness.open(uri.clone(), once.clone()).await;
    let edits = harness.formatting(uri).await.unwrap_or_default();
    assert!(
        edits.is_empty(),
        "expected no edits on canonical, got {edits:?}"
    );
}

#[tokio::test]
async fn formatting_leaves_unparseable_source_alone() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt-broken.policy").unwrap();
    let src = "policy garbage {{{";
    harness.open(uri.clone(), src).await;
    let edits = harness.formatting(uri).await.unwrap_or_default();
    // Either no edits at all, or a single edit whose new_text is the
    // original source unchanged (format_source_or_original fallback).
    if let Some(edit) = edits.first() {
        assert_eq!(edit.new_text, src);
    }
}

#[tokio::test]
async fn formatting_idempotent_over_two_passes() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt-idem.policy").unwrap();
    let src = "policy \"idem\" version \"1.0.0\" { import \"std/roles\" as roles allow document.read(id) if roles.is_editor deny document.write(id) if resource.locked == \"true\" }";
    harness.open(uri.clone(), src).await;
    let edits1 = harness.formatting(uri.clone()).await.unwrap_or_default();
    let after_first = &edits1[0].new_text;
    // Re-open the buffer with the formatted text, then format again.
    harness.change(uri.clone(), after_first.clone(), 2).await;
    let edits2 = harness.formatting(uri).await.unwrap_or_default();
    // Idempotence: second pass should produce no edits.
    assert!(
        edits2.is_empty(),
        "second format was not a no-op: {edits2:?}"
    );
}

// ---------------------------------------------------------------------
// D-017 Phase-4 LSP QoL — semantic tokens
// ---------------------------------------------------------------------

#[tokio::test]
async fn semantic_tokens_full_returns_delta_encoded_stream() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/sem.policy").unwrap();
    let src = "policy \"x\" {\n  allow document.read(id)\n}";
    harness.open(uri.clone(), src).await;
    let tokens = harness.semantic_tokens(uri).await.expect("tokens");
    assert!(!tokens.data.is_empty(), "expected non-empty token stream");
}

#[tokio::test]
async fn semantic_tokens_absolute_positions_reproducible() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/sem-abs.policy").unwrap();
    let src = "policy \"abs\" {\n  allow document.read(id)\n}";
    harness.open(uri.clone(), src).await;
    let tokens = harness.semantic_tokens(uri).await.expect("tokens");
    // Decode delta positions to absolutes.
    let mut cur_line = 0u32;
    let mut cur_char = 0u32;
    let mut resolved: Vec<(u32, u32, u32)> = Vec::new(); // (line, char, len)
    for tok in &tokens.data {
        cur_line += tok.delta_line;
        cur_char = if tok.delta_line == 0 {
            cur_char + tok.delta_start
        } else {
            tok.delta_start
        };
        resolved.push((cur_line, cur_char, tok.length));
    }
    // The `policy` keyword sits at line 0 col 0, length 6.
    assert_eq!(resolved[0], (0, 0, 6));
    // At least one token should sit on line 1 col 2 (the `allow`).
    assert!(resolved
        .iter()
        .any(|(l, c, len)| *l == 1 && *c == 2 && *len == 5));
}

#[tokio::test]
async fn semantic_tokens_include_keyword_and_string_types() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/sem-mix.policy").unwrap();
    let src = "policy \"mix\" {\n  allow document.read(id) if principal.role == \"editor\"\n}";
    harness.open(uri.clone(), src).await;
    let tokens = harness.semantic_tokens(uri).await.expect("tokens");
    // Token types we advertise: 0=KEYWORD, 1=NAMESPACE, 6=STRING.
    let types: std::collections::HashSet<u32> = tokens.data.iter().map(|t| t.token_type).collect();
    assert!(types.contains(&0), "no keyword token: {types:?}");
    assert!(types.contains(&1), "no namespace token: {types:?}");
    assert!(types.contains(&6), "no string token: {types:?}");
}

#[tokio::test]
async fn semantic_tokens_survive_parse_error() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/sem-err.policy").unwrap();
    // Half a rule — parser will reject, but we still color what we
    // can.
    let src = "policy \"err\" {\n  allow document.read(id) if\n}";
    harness.open(uri.clone(), src).await;
    let tokens = harness.semantic_tokens(uri).await.expect("tokens");
    // We should still see at least the `policy`, `"err"`, `allow`,
    // `document`, `read`, `id`, `if` tokens.
    assert!(
        tokens.data.len() >= 5,
        "got {}: {:?}",
        tokens.data.len(),
        tokens.data
    );
}

#[tokio::test]
async fn semantic_tokens_empty_document_returns_empty_stream() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/sem-empty.policy").unwrap();
    harness.open(uri.clone(), "").await;
    let tokens = harness.semantic_tokens(uri).await.expect("tokens");
    assert!(tokens.data.is_empty());
}

#[tokio::test]
async fn semantic_tokens_none_for_unknown_document() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/sem-none.policy").unwrap();
    let tokens = harness.semantic_tokens(uri).await;
    assert!(tokens.is_none());
}

// ---------------------------------------------------------------------
// D-017 Phase-5 LSP QoL — workspace-wide rename
// ---------------------------------------------------------------------

/// Set up a temp workspace with two peer .policy files, register both
/// as open documents in the harness, and add the workspace root to
/// the backend's WorkspaceIndex.
fn setup_workspace(harness: &TestHarness, peers: &[(&str, &str)]) -> (PathBuf, Vec<Url>) {
    let base = std::env::temp_dir().join(format!(
        "wasmos-lsp-workspace-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let mut uris = Vec::new();
    for (name, src) in peers {
        let path = base.join(name);
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(&path, src).unwrap();
        uris.push(Url::from_file_path(&path).unwrap());
    }
    harness.backend().workspace().add_root(base.clone());
    (base, uris)
}

#[tokio::test]
async fn workspace_rename_rewrites_alias_in_peer_files() {
    let harness = TestHarness::new();
    let (_dir, uris) = setup_workspace(
        &harness,
        &[
            (
                "main.policy",
                "policy \"main\" {\n  import \"shared/roles\" as auth\n  allow document.read(id) if auth.is_editor\n}",
            ),
            (
                "peer.policy",
                "policy \"peer\" {\n  import \"shared/roles\" as auth\n  allow document.write(id) if auth.is_admin\n}",
            ),
        ],
    );
    // Open both peers so the workspace index sees fresh source.
    harness
        .open(
            uris[0].clone(),
            std::fs::read_to_string(uris[0].to_file_path().unwrap()).unwrap(),
        )
        .await;
    harness
        .open(
            uris[1].clone(),
            std::fs::read_to_string(uris[1].to_file_path().unwrap()).unwrap(),
        )
        .await;
    // Rename `auth` → `authz` from the first buffer, cursor on the
    // first `auth.is_editor` occurrence.
    let src0 = std::fs::read_to_string(uris[0].to_file_path().unwrap()).unwrap();
    let line2 = src0.lines().nth(2).unwrap();
    let col = line2.find("auth.is_editor").unwrap() as u32 + 1;
    let edit = harness
        .rename(
            uris[0].clone(),
            Position {
                line: 2,
                character: col,
            },
            "authz",
        )
        .await
        .expect("workspace rename");
    let changes = edit.changes.expect("changes present");
    assert!(changes.contains_key(&uris[0]));
    assert!(
        changes.contains_key(&uris[1]),
        "peer file was not rewritten: {changes:?}"
    );
}

#[tokio::test]
async fn workspace_rename_skips_peer_binding_different_library() {
    let harness = TestHarness::new();
    let (_dir, uris) = setup_workspace(
        &harness,
        &[
            (
                "main.policy",
                "policy \"main\" {\n  import \"shared/roles\" as auth\n  allow document.read(id) if auth.is_editor\n}",
            ),
            (
                "other.policy",
                "policy \"other\" {\n  import \"different/lib\" as auth\n  allow document.write(id) if auth.custom\n}",
            ),
        ],
    );
    harness
        .open(
            uris[0].clone(),
            std::fs::read_to_string(uris[0].to_file_path().unwrap()).unwrap(),
        )
        .await;
    harness
        .open(
            uris[1].clone(),
            std::fs::read_to_string(uris[1].to_file_path().unwrap()).unwrap(),
        )
        .await;
    let src0 = std::fs::read_to_string(uris[0].to_file_path().unwrap()).unwrap();
    let line2 = src0.lines().nth(2).unwrap();
    let col = line2.find("auth.is_editor").unwrap() as u32 + 1;
    let edit = harness
        .rename(
            uris[0].clone(),
            Position {
                line: 2,
                character: col,
            },
            "authz",
        )
        .await
        .expect("rename");
    let changes = edit.changes.unwrap();
    assert!(changes.contains_key(&uris[0]));
    assert!(
        !changes.contains_key(&uris[1]),
        "should not rewrite peer with different binding"
    );
}

#[tokio::test]
async fn workspace_rename_skips_unparseable_peer() {
    let harness = TestHarness::new();
    let (_dir, uris) = setup_workspace(
        &harness,
        &[
            (
                "main.policy",
                "policy \"main\" {\n  import \"shared/roles\" as auth\n  allow document.read(id) if auth.is_editor\n}",
            ),
            ("broken.policy", "policy \"broken\" { garbage nonsense"),
        ],
    );
    harness
        .open(
            uris[0].clone(),
            std::fs::read_to_string(uris[0].to_file_path().unwrap()).unwrap(),
        )
        .await;
    // Don't open broken.policy — the workspace index will read it from
    // disk when we ask for a snapshot.
    let src0 = std::fs::read_to_string(uris[0].to_file_path().unwrap()).unwrap();
    let line2 = src0.lines().nth(2).unwrap();
    let col = line2.find("auth.is_editor").unwrap() as u32 + 1;
    let edit = harness
        .rename(
            uris[0].clone(),
            Position {
                line: 2,
                character: col,
            },
            "authz",
        )
        .await
        .expect("rename");
    let changes = edit.changes.unwrap();
    assert!(changes.contains_key(&uris[0]));
    assert!(!changes.contains_key(&uris[1]));
    // A log message should mention that the broken peer was skipped.
    let logs = harness.client().all_logs().await;
    assert!(
        logs.iter()
            .any(|(_, msg)| msg.contains("broken.policy") && msg.contains("does not parse")),
        "expected skip log for broken peer: {logs:?}"
    );
}

#[tokio::test]
async fn workspace_rename_when_no_peers_still_edits_origin() {
    let harness = TestHarness::new();
    let (_dir, uris) = setup_workspace(
        &harness,
        &[(
            "only.policy",
            "policy \"only\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.is_editor\n}",
        )],
    );
    harness
        .open(
            uris[0].clone(),
            std::fs::read_to_string(uris[0].to_file_path().unwrap()).unwrap(),
        )
        .await;
    let src0 = std::fs::read_to_string(uris[0].to_file_path().unwrap()).unwrap();
    let line2 = src0.lines().nth(2).unwrap();
    let col = line2.find("roles.is_editor").unwrap() as u32 + 1;
    let edit = harness
        .rename(
            uris[0].clone(),
            Position {
                line: 2,
                character: col,
            },
            "authz",
        )
        .await
        .expect("rename");
    let changes = edit.changes.unwrap();
    assert_eq!(changes.len(), 1);
    assert!(changes.contains_key(&uris[0]));
}

#[tokio::test]
async fn workspace_rename_peer_using_alias_without_import_is_noted() {
    let harness = TestHarness::new();
    let (_dir, uris) = setup_workspace(
        &harness,
        &[
            (
                "main.policy",
                "policy \"main\" {\n  import \"shared/roles\" as auth\n  allow document.read(id) if auth.is_editor\n}",
            ),
            (
                "peer.policy",
                // Uses `auth.*` without importing — a compile error at
                // the peer itself; the LSP shouldn't rewrite it.
                "policy \"peer\" {\n  allow document.write(id) if auth.is_admin\n}",
            ),
        ],
    );
    harness
        .open(
            uris[0].clone(),
            std::fs::read_to_string(uris[0].to_file_path().unwrap()).unwrap(),
        )
        .await;
    let src0 = std::fs::read_to_string(uris[0].to_file_path().unwrap()).unwrap();
    let line2 = src0.lines().nth(2).unwrap();
    let col = line2.find("auth.is_editor").unwrap() as u32 + 1;
    let edit = harness
        .rename(
            uris[0].clone(),
            Position {
                line: 2,
                character: col,
            },
            "authz",
        )
        .await
        .expect("rename");
    let changes = edit.changes.unwrap();
    assert!(changes.contains_key(&uris[0]));
    assert!(
        !changes.contains_key(&uris[1]),
        "peer without import shouldn't be rewritten"
    );
    let logs = harness.client().all_logs().await;
    assert!(
        logs.iter()
            .any(|(_, msg)| msg.contains("used without an import")),
        "expected skip log for peer using alias without import: {logs:?}"
    );
}

// ---------------------------------------------------------------------
// D-017 Phase-5 LSP QoL — range formatting
// ---------------------------------------------------------------------

#[tokio::test]
async fn range_formatting_formats_only_the_covered_rule() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/rf.policy").unwrap();
    let src = "policy \"r\" {\n  allow   document.read(id)\n     deny document.write(id) if resource.locked == \"true\"\n}\n";
    harness.open(uri.clone(), src).await;
    // Range around the first `allow` rule (line 1).
    let range = Range {
        start: Position {
            line: 1,
            character: 0,
        },
        end: Position {
            line: 1,
            character: 30,
        },
    };
    let edits = harness
        .range_formatting(uri, range)
        .await
        .unwrap_or_default();
    assert_eq!(edits.len(), 1);
    assert!(edits[0].new_text.contains("allow document.read(id)"));
}

#[tokio::test]
async fn range_formatting_formats_multiple_rules_when_range_spans() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/rf-multi.policy").unwrap();
    let src = "policy \"r\" {\n  allow   document.read(id)\n  deny document.write(id) if resource.locked ==\"true\"\n}\n";
    harness.open(uri.clone(), src).await;
    // Range covering both rules.
    let range = Range {
        start: Position {
            line: 1,
            character: 0,
        },
        end: Position {
            line: 3,
            character: 0,
        },
    };
    let edits = harness
        .range_formatting(uri, range)
        .await
        .unwrap_or_default();
    // At least the two rule edits should surface.
    assert!(edits.len() >= 2, "got: {edits:?}");
    assert!(edits
        .iter()
        .any(|e| e.new_text.contains("allow document.read(id)")));
    assert!(edits.iter().any(|e| e
        .new_text
        .contains("deny document.write(id) if resource.locked == \"true\"")));
}

#[tokio::test]
async fn range_formatting_empty_range_formats_containing_rule() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/rf-cursor.policy").unwrap();
    let src = "policy \"r\" {\n  allow   document.read(id)\n}\n";
    harness.open(uri.clone(), src).await;
    // Cursor inside the messy `allow` line — empty range.
    let range = Range {
        start: Position {
            line: 1,
            character: 12,
        },
        end: Position {
            line: 1,
            character: 12,
        },
    };
    let edits = harness
        .range_formatting(uri, range)
        .await
        .unwrap_or_default();
    assert_eq!(edits.len(), 1);
    assert!(edits[0].new_text.contains("allow document.read(id)"));
}

#[tokio::test]
async fn range_formatting_returns_empty_when_source_unparseable() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/rf-bad.policy").unwrap();
    let src = "policy garbage {{{";
    harness.open(uri.clone(), src).await;
    let range = Range {
        start: Position {
            line: 0,
            character: 0,
        },
        end: Position {
            line: 0,
            character: 5,
        },
    };
    let edits = harness
        .range_formatting(uri, range)
        .await
        .unwrap_or_default();
    assert!(
        edits.is_empty(),
        "unparseable should return no edits, got {edits:?}"
    );
}

#[tokio::test]
async fn range_formatting_leaves_out_of_range_content_verbatim() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/rf-preserve.policy").unwrap();
    let src = "policy \"r\" {\n  allow   document.read(id)\n     deny document.write(id) if resource.locked ==\"true\"\n}\n";
    harness.open(uri.clone(), src).await;
    // Only the first rule.
    let range = Range {
        start: Position {
            line: 1,
            character: 0,
        },
        end: Position {
            line: 1,
            character: 30,
        },
    };
    let edits = harness
        .range_formatting(uri, range)
        .await
        .unwrap_or_default();
    // Only the covered rule should be edited — the second rule's
    // range must not appear in the edits list.
    assert_eq!(edits.len(), 1);
    let e = &edits[0];
    // The edit range should not span past the first rule's line.
    assert_eq!(e.range.start.line, 1);
    assert_eq!(e.range.end.line, 1);
}

#[tokio::test]
async fn range_formatting_none_for_unknown_document() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/rf-unknown.policy").unwrap();
    let range = Range {
        start: Position {
            line: 0,
            character: 0,
        },
        end: Position {
            line: 0,
            character: 5,
        },
    };
    let edits = harness.range_formatting(uri, range).await;
    assert!(edits.is_none());
}

// ---------------------------------------------------------------------
// D-017 Phase-5 LSP QoL — formatter configuration knobs
// ---------------------------------------------------------------------

fn opts_with(entries: Vec<(&str, FormattingProperty)>) -> FormattingOptions {
    let mut fo = FormattingOptions {
        tab_size: 2,
        insert_spaces: true,
        ..FormattingOptions::default()
    };
    for (k, v) in entries {
        fo.properties.insert(k.to_string(), v);
    }
    fo
}

#[tokio::test]
async fn formatting_honours_client_indent_choice() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt-indent.policy").unwrap();
    let src = "policy \"x\" {allow document.read(id)}";
    harness.open(uri.clone(), src).await;
    let opts = FormattingOptions {
        tab_size: 4,
        insert_spaces: true,
        ..FormattingOptions::default()
    };
    let edits = harness.formatting_with(uri, opts).await.unwrap_or_default();
    assert_eq!(edits.len(), 1);
    assert!(
        edits[0].new_text.contains("    allow document.read(id)"),
        "expected 4-space indent, got: {}",
        edits[0].new_text
    );
}

#[tokio::test]
async fn formatting_honours_tabs_indent() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt-tabs.policy").unwrap();
    let src = "policy \"x\" {allow document.read(id)}";
    harness.open(uri.clone(), src).await;
    let opts = FormattingOptions {
        tab_size: 4,
        insert_spaces: false,
        ..FormattingOptions::default()
    };
    let edits = harness.formatting_with(uri, opts).await.unwrap_or_default();
    assert_eq!(edits.len(), 1);
    assert!(
        edits[0].new_text.contains("\tallow"),
        "expected tab indent: {}",
        edits[0].new_text
    );
}

#[tokio::test]
async fn formatting_honours_blank_lines_between_rules() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt-blanks.policy").unwrap();
    let src = "policy \"x\" { allow document.read(id) allow document.write(id) }";
    harness.open(uri.clone(), src).await;
    let opts = opts_with(vec![(
        "wasmos-policy.formatter.blankLinesBetweenRules",
        FormattingProperty::Number(2),
    )]);
    let edits = harness.formatting_with(uri, opts).await.unwrap_or_default();
    assert_eq!(edits.len(), 1);
    assert!(
        edits[0]
            .new_text
            .contains("read(id)\n\n\n  allow document.write(id)"),
        "expected two blank lines, got: {}",
        edits[0].new_text
    );
}

#[tokio::test]
async fn formatting_honours_operator_spacing_compact() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt-compact.policy").unwrap();
    let src = "policy \"x\" { allow document.read(id) if principal.role == \"e\" }";
    harness.open(uri.clone(), src).await;
    let opts = opts_with(vec![(
        "wasmos-policy.formatter.operatorSpacing",
        FormattingProperty::String("compact".to_string()),
    )]);
    let edits = harness.formatting_with(uri, opts).await.unwrap_or_default();
    assert_eq!(edits.len(), 1);
    assert!(edits[0].new_text.contains("principal.role==\"e\""));
}

#[tokio::test]
async fn formatting_honours_import_alignment_aligned() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt-align.policy").unwrap();
    let src =
        "policy \"x\" { import \"a\" as a import \"long/path\" as long allow document.read(id) }";
    harness.open(uri.clone(), src).await;
    let opts = opts_with(vec![(
        "wasmos-policy.formatter.importAlignment",
        FormattingProperty::String("aligned".to_string()),
    )]);
    let edits = harness.formatting_with(uri, opts).await.unwrap_or_default();
    assert_eq!(edits.len(), 1);
    let out = &edits[0].new_text;
    // Both aliases surface (aligned mode never drops default alias).
    assert!(out.contains(" as a"), "got: {out}");
    assert!(out.contains(" as long"), "got: {out}");
}

#[tokio::test]
async fn formatting_honours_trailing_newline_disable() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt-tn.policy").unwrap();
    let src = "policy \"x\" { allow document.read(id) }";
    harness.open(uri.clone(), src).await;
    let opts = opts_with(vec![(
        "wasmos-policy.formatter.trailingNewline",
        FormattingProperty::Bool(false),
    )]);
    let edits = harness.formatting_with(uri, opts).await.unwrap_or_default();
    assert_eq!(edits.len(), 1);
    assert!(
        !edits[0].new_text.ends_with('\n'),
        "got: {:?}",
        edits[0].new_text
    );
}

#[tokio::test]
async fn formatting_idempotent_under_custom_options() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/fmt-idem-opts.policy").unwrap();
    let src = "policy \"i\" { import \"other/lib\" as lib allow document.read(id) if lib.pred }";
    harness.open(uri.clone(), src).await;
    let opts = opts_with(vec![
        (
            "wasmos-policy.formatter.blankLinesBetweenRules",
            FormattingProperty::Number(2),
        ),
        (
            "wasmos-policy.formatter.operatorSpacing",
            FormattingProperty::String("compact".to_string()),
        ),
    ]);
    let edits1 = harness
        .formatting_with(uri.clone(), opts.clone())
        .await
        .unwrap_or_default();
    let after = edits1[0].new_text.clone();
    harness.change(uri.clone(), after, 2).await;
    let edits2 = harness.formatting_with(uri, opts).await.unwrap_or_default();
    assert!(edits2.is_empty(), "second pass produced edits: {edits2:?}");
}

#[tokio::test]
async fn published_diagnostics_echo_document_version() {
    let harness = TestHarness::new();
    let uri = Url::parse("file:///tmp/ver.policy").unwrap();
    harness
        .open_versioned(uri.clone(), "policy \"v\" { allow document.read(id) }", 7)
        .await;
    let published = harness.client().latest_for(&uri).await.expect("published");
    assert_eq!(published.version, Some(7));
}
