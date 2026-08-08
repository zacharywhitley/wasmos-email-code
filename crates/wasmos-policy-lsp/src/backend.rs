//! The [`tower_lsp::LanguageServer`] implementation.
//!
//! Wires the [`crate::analysis`] pure functions into the LSP methods
//! `initialize`, `initialized`, `did_open`, `did_change`, `did_close`,
//! `completion`, `hover`, `goto_definition`, and `shutdown`.
//!
//! The Backend takes a generic `Client` object so unit tests can pass
//! a sink client via [`crate::test_harness::TestHarness`] and drive
//! LSP calls in-process. Production code uses
//! [`tower_lsp::Client`] via [`Backend::serve_stdio`].

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tower_lsp::jsonrpc::Result as LspResult;
use tower_lsp::lsp_types::{
    CodeActionOrCommand, CodeActionParams, CodeActionProviderCapability, CodeActionResponse,
    CompletionOptions, CompletionParams, CompletionResponse, DidChangeTextDocumentParams,
    DidChangeWatchedFilesParams, DidChangeWorkspaceFoldersParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DocumentFormattingParams, DocumentRangeFormattingParams,
    FileChangeType, FormattingOptions, FormattingProperty, GotoDefinitionParams,
    GotoDefinitionResponse, HoverParams, HoverProviderCapability, InitializeParams,
    InitializeResult, InitializedParams, MessageType, OneOf, Position, PrepareRenameResponse,
    Range, RenameOptions, RenameParams, SemanticTokens, SemanticTokensFullOptions,
    SemanticTokensLegend, SemanticTokensOptions, SemanticTokensParams, SemanticTokensResult,
    SemanticTokensServerCapabilities, ServerCapabilities, ServerInfo, TextDocumentPositionParams,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit, Url, WorkDoneProgressOptions,
    WorkspaceEdit, WorkspaceFoldersServerCapabilities, WorkspaceServerCapabilities,
};
use tower_lsp::{Client, LanguageServer, LspService, Server};
use wasmos_policy::{FormatAlignment, FormatIndent, FormatOptions, FormatSpacing};

use crate::analysis;
use crate::documents::Documents;
use crate::workspace::WorkspaceIndex;

/// Shared handle to the LSP client — abstract over `tower_lsp::Client`
/// so tests can plug in a sink implementation. The traits mirror only
/// what the backend actually calls: notifications on log + diagnostic
/// publish.
#[async_trait]
pub trait LspClient: Send + Sync + 'static {
    async fn publish_diagnostics(
        &self,
        uri: Url,
        diagnostics: Vec<tower_lsp::lsp_types::Diagnostic>,
        version: Option<i32>,
    );
    async fn log_message(&self, level: MessageType, message: String);
}

#[async_trait]
impl LspClient for Client {
    async fn publish_diagnostics(
        &self,
        uri: Url,
        diagnostics: Vec<tower_lsp::lsp_types::Diagnostic>,
        version: Option<i32>,
    ) {
        self.publish_diagnostics(uri, diagnostics, version).await;
    }

    async fn log_message(&self, level: MessageType, message: String) {
        self.log_message(level, message).await;
    }
}

/// The wasmos-policy LSP backend.
pub struct Backend {
    client: Arc<dyn LspClient>,
    documents: Documents,
    workspace: WorkspaceIndex,
}

impl Backend {
    /// Construct a backend with a specific client. Kept public so
    /// tests can plug in a sink client.
    #[must_use]
    pub fn new(client: Arc<dyn LspClient>) -> Self {
        Self {
            client,
            documents: Documents::new(),
            workspace: WorkspaceIndex::new(),
        }
    }

    /// Access the document store — mostly for tests + tooling. Cheap
    /// clone (holds an `Arc<DashMap>`).
    #[must_use]
    pub fn documents(&self) -> Documents {
        self.documents.clone()
    }

    /// Access the workspace index — mostly for tests. Cheap clone.
    #[must_use]
    pub fn workspace(&self) -> WorkspaceIndex {
        self.workspace.clone()
    }

    /// Run the LSP server on stdio. Blocks until the client hangs up.
    ///
    /// This is what `wasmos-policy-lsp --stdio` calls; the wrapping
    /// binary lives at `src/bin/wasmos-policy-lsp.rs`.
    pub async fn serve_stdio() {
        let (service, socket) = LspService::new(|client| Backend::new(Arc::new(client)));
        let stdin = tokio::io::stdin();
        let stdout = tokio::io::stdout();
        Server::new(stdin, stdout, socket).serve(service).await;
    }

    async fn refresh_diagnostics(&self, uri: Url, version: Option<i32>) {
        let Some(text) = self.documents.get(&uri) else {
            return;
        };
        let diagnostics = analysis::diagnostics_for(&text);
        self.client
            .publish_diagnostics(uri, diagnostics, version)
            .await;
    }

    /// Build the sibling-document map used by
    /// [`analysis::resolver::MapResolver`] for cross-file
    /// go-to-definition. Includes every `import "…"` in the current
    /// document that resolves to a sibling — either an open document
    /// or a file on disk.
    fn build_import_siblings(
        &self,
        current_uri: &Url,
        src: &str,
    ) -> HashMap<String, (Url, String)> {
        let mut out = HashMap::new();
        let Ok(policy) = wasmos_policy::parse(src) else {
            return out;
        };
        for imp in &policy.imports {
            if let Some((uri, text)) = self.documents.resolve_import(current_uri, &imp.path) {
                out.insert(
                    imp.path.as_ref().to_string(),
                    (uri, text.as_ref().to_string()),
                );
            }
        }
        out
    }

    /// Snapshot every `.policy` file the workspace-wide operations
    /// should consider — every open document + every on-disk file
    /// under a registered workspace root. Cheap because the workspace
    /// index caches source text.
    fn workspace_snapshot(&self) -> Vec<(Url, Arc<str>)> {
        // Merge the open-document store into the workspace cache so
        // in-flight edits win over disk state.
        for entry in self.documents.iter_snapshot() {
            self.workspace.insert(entry.0, entry.1);
        }
        self.workspace.all_entries(true)
    }
}

/// Build [`FormatOptions`] from an LSP `FormattingOptions` payload.
///
/// The LSP standard fields (`tabSize`, `insertSpaces`) map onto
/// [`FormatOptions::indent`]; extension fields under the
/// `wasmos-policy.formatter.*` namespace map onto the remaining knobs.
/// Unknown keys are ignored so the client can advertise a superset of
/// what the server supports without provoking a hard failure.
fn format_options_from_lsp(client_opts: &FormattingOptions) -> FormatOptions {
    let mut opts = FormatOptions::default();
    if client_opts.insert_spaces {
        // Round to the nearest supported multiple: {2, 4}. Anything <=
        // 2 pins to 2, anything >= 3 pins to 4.
        let width = if client_opts.tab_size >= 3 { 4u8 } else { 2u8 };
        opts.indent = FormatIndent::Spaces(width);
    } else {
        opts.indent = FormatIndent::Tabs;
    }
    for (k, v) in &client_opts.properties {
        match k.as_str() {
            "wasmos-policy.formatter.blankLinesBetweenRules" | "blankLinesBetweenRules" => {
                if let FormattingProperty::Number(n) = v {
                    // Clamp to a sane 0..=8 range so a wild client
                    // value can't produce a runaway blank block.
                    #[allow(clippy::cast_sign_loss)]
                    let clamped = (*n).clamp(0, 8) as u8;
                    opts.blank_lines_between_rules = clamped;
                }
            }
            "wasmos-policy.formatter.operatorSpacing" | "operatorSpacing" => {
                if let FormattingProperty::String(s) = v {
                    match s.as_str() {
                        "compact" => opts.operator_spacing = FormatSpacing::Compact,
                        "standard" => opts.operator_spacing = FormatSpacing::Standard,
                        _ => {}
                    }
                }
            }
            "wasmos-policy.formatter.importAlignment" | "importAlignment" => {
                if let FormattingProperty::String(s) = v {
                    match s.as_str() {
                        "none" => opts.import_alignment = FormatAlignment::None,
                        "left" => opts.import_alignment = FormatAlignment::Left,
                        "aligned" => opts.import_alignment = FormatAlignment::Aligned,
                        _ => {}
                    }
                }
            }
            "wasmos-policy.formatter.trailingNewline" | "trailingNewline" => {
                if let FormattingProperty::Bool(b) = v {
                    opts.trailing_newline = *b;
                }
            }
            _ => {}
        }
    }
    opts
}

#[async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> LspResult<InitializeResult> {
        // Seed the workspace index from `workspaceFolders` (LSP
        // standard) with a fallback to `root_uri` and `root_path` for
        // clients that don't advertise the newer field. The default
        // root is used when neither is present — nothing to walk, but
        // open-doc rename still works.
        let folders_slice = params.workspace_folders.as_deref();
        #[allow(deprecated)]
        let default_root: Option<std::path::PathBuf> = params
            .root_uri
            .and_then(|u| u.to_file_path().ok())
            .or_else(|| params.root_path.map(std::path::PathBuf::from));
        self.workspace.seed_from_lsp(folders_slice, default_root);
        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::FULL,
                )),
                completion_provider: Some(CompletionOptions {
                    trigger_characters: Some(vec![".".to_string()]),
                    resolve_provider: Some(false),
                    ..CompletionOptions::default()
                }),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                definition_provider: Some(OneOf::Left(true)),
                // D-017 Phase-4 additions.
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                rename_provider: Some(OneOf::Right(RenameOptions {
                    prepare_provider: Some(true),
                    work_done_progress_options: WorkDoneProgressOptions::default(),
                })),
                document_formatting_provider: Some(OneOf::Left(true)),
                // D-017 Phase-5 addition — range formatting.
                document_range_formatting_provider: Some(OneOf::Left(true)),
                semantic_tokens_provider: Some(
                    SemanticTokensServerCapabilities::SemanticTokensOptions(
                        SemanticTokensOptions {
                            work_done_progress_options: WorkDoneProgressOptions::default(),
                            legend: SemanticTokensLegend {
                                token_types: analysis::SEMANTIC_TOKEN_TYPES.to_vec(),
                                token_modifiers: Vec::new(),
                            },
                            range: Some(false),
                            full: Some(SemanticTokensFullOptions::Bool(true)),
                        },
                    ),
                ),
                // D-017 Phase-5 addition — advertise workspaceFolders
                // support so the client sends folder-change events.
                workspace: Some(WorkspaceServerCapabilities {
                    workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                        supported: Some(true),
                        change_notifications: Some(OneOf::Left(true)),
                    }),
                    file_operations: None,
                }),
                ..ServerCapabilities::default()
            },
            server_info: Some(ServerInfo {
                name: "wasmos-policy-lsp".to_string(),
                version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
        })
    }

    async fn initialized(&self, _params: InitializedParams) {
        // Prime the workspace index with a first walk. Runs off the
        // hot path — the initialize call has already returned.
        let index = self.workspace.clone();
        tokio::task::spawn_blocking(move || {
            index.refresh();
        });
        self.client
            .log_message(
                MessageType::INFO,
                format!(
                    "wasmos-policy-lsp {} ready (D-017 Phase-5 shim)",
                    env!("CARGO_PKG_VERSION")
                ),
            )
            .await;
    }

    async fn shutdown(&self) -> LspResult<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri.clone();
        let version = params.text_document.version;
        let text = params.text_document.text;
        self.documents.insert(uri.clone(), text.clone());
        self.workspace.insert(uri.clone(), text);
        // If we didn't have any workspace roots seeded via
        // `initialize`, fall back to the parent directory of the
        // first opened file so a bare `wasmos-policy-lsp file.policy`
        // invocation still finds sibling files for cross-file rename.
        if self.workspace.roots().is_empty() {
            if let Ok(path) = uri.to_file_path() {
                if let Some(parent) = path.parent() {
                    self.workspace.add_root(parent.to_path_buf());
                }
            }
        }
        self.refresh_diagnostics(uri, Some(version)).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri.clone();
        let version = params.text_document.version;
        // We requested `Full` sync, so exactly one change with the
        // whole document text.
        if let Some(change) = params.content_changes.into_iter().next() {
            self.documents.insert(uri.clone(), change.text.clone());
            self.workspace.insert(uri.clone(), change.text);
        }
        self.refresh_diagnostics(uri, Some(version)).await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        self.documents.remove(&params.text_document.uri);
        // The workspace index is a per-file cache — dropping the entry
        // is fine because subsequent workspace scans re-populate it
        // from disk if the file still exists under a registered root.
        self.workspace.remove(&params.text_document.uri);
        // Clear diagnostics for the closed document — LSP convention
        // is that closing a document invalidates its diagnostics.
        self.client
            .publish_diagnostics(params.text_document.uri, Vec::new(), None)
            .await;
    }

    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        // The client tells us a .policy file changed on disk (or was
        // created / deleted). Refresh the workspace cache entry so a
        // subsequent cross-file rename sees the latest text.
        for change in params.changes {
            match change.typ {
                FileChangeType::CREATED | FileChangeType::CHANGED => {
                    if let Ok(path) = change.uri.to_file_path() {
                        if let Ok(text) = std::fs::read_to_string(&path) {
                            self.workspace.insert(change.uri, text);
                        }
                    }
                }
                FileChangeType::DELETED => {
                    self.workspace.remove(&change.uri);
                }
                _ => {}
            }
        }
    }

    async fn did_change_workspace_folders(&self, params: DidChangeWorkspaceFoldersParams) {
        for f in params.event.added {
            if let Ok(p) = f.uri.to_file_path() {
                self.workspace.add_root(p);
            }
        }
        // Remove roots the client dropped.
        if !params.event.removed.is_empty() {
            let removed_paths: Vec<std::path::PathBuf> = params
                .event
                .removed
                .into_iter()
                .filter_map(|f| f.uri.to_file_path().ok())
                .collect();
            let kept: Vec<std::path::PathBuf> = self
                .workspace
                .roots()
                .into_iter()
                .filter(|r| !removed_paths.iter().any(|d| d == r))
                .collect();
            self.workspace.set_roots(kept);
        }
        let index = self.workspace.clone();
        tokio::task::spawn_blocking(move || {
            index.refresh();
        });
    }

    async fn completion(&self, params: CompletionParams) -> LspResult<Option<CompletionResponse>> {
        let uri = params.text_document_position.text_document.uri.clone();
        let Some(text) = self.documents.get(&uri) else {
            return Ok(None);
        };
        let position = params.text_document_position.position;
        let items = analysis::completions_at(&text, position);
        Ok(Some(CompletionResponse::Array(items)))
    }

    async fn hover(&self, params: HoverParams) -> LspResult<Option<tower_lsp::lsp_types::Hover>> {
        let uri = params
            .text_document_position_params
            .text_document
            .uri
            .clone();
        let Some(text) = self.documents.get(&uri) else {
            return Ok(None);
        };
        let position = params.text_document_position_params.position;
        Ok(analysis::hover_for(&text, position))
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> LspResult<Option<GotoDefinitionResponse>> {
        let uri = params
            .text_document_position_params
            .text_document
            .uri
            .clone();
        let Some(text) = self.documents.get(&uri) else {
            return Ok(None);
        };
        let position = params.text_document_position_params.position;
        let siblings = self.build_import_siblings(&uri, &text);
        let resolver = analysis::resolver::MapResolver {
            current: uri.clone(),
            src: &text,
            siblings: &siblings,
        };
        let location = analysis::goto_definition(&text, position, &resolver);
        Ok(location.map(GotoDefinitionResponse::Scalar))
    }

    // ---------------------------------------------------------------
    // D-017 Phase-4 LSP QoL handlers
    // ---------------------------------------------------------------

    async fn code_action(&self, params: CodeActionParams) -> LspResult<Option<CodeActionResponse>> {
        let uri = params.text_document.uri.clone();
        let Some(text) = self.documents.get(&uri) else {
            return Ok(None);
        };
        // The context.diagnostics list is what the client sends — use
        // it verbatim so we produce QuickFix actions attached to the
        // exact diagnostic the user is hovering over.
        let actions: Vec<CodeActionOrCommand> =
            analysis::compute_code_actions(&text, &uri, &params.context.diagnostics);
        if actions.is_empty() {
            Ok(None)
        } else {
            Ok(Some(actions))
        }
    }

    async fn rename(&self, params: RenameParams) -> LspResult<Option<WorkspaceEdit>> {
        let uri = params.text_document_position.text_document.uri.clone();
        let Some(text) = self.documents.get(&uri) else {
            return Ok(None);
        };
        let position = params.text_document_position.position;
        // Phase-5: run the cross-file rename over the workspace
        // snapshot. Falls back to single-file behaviour when the
        // workspace has no other files.
        let peers = self.workspace_snapshot();
        let (edit, notes) = analysis::compute_workspace_rename_edits(
            &text,
            &uri,
            position,
            &params.new_name,
            &peers,
        );
        for n in notes {
            if let Some(reason) = n.reason {
                self.client
                    .log_message(MessageType::INFO, format!("workspace rename: {reason}"))
                    .await;
            }
        }
        Ok(edit)
    }

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> LspResult<Option<PrepareRenameResponse>> {
        let uri = params.text_document.uri.clone();
        let Some(text) = self.documents.get(&uri) else {
            return Ok(None);
        };
        match analysis::prepare_rename(&text, params.position) {
            analysis::RenameTarget::Alias { range, .. } => {
                Ok(Some(PrepareRenameResponse::Range(range)))
            }
            _ => Ok(None),
        }
    }

    async fn formatting(
        &self,
        params: DocumentFormattingParams,
    ) -> LspResult<Option<Vec<TextEdit>>> {
        let uri = params.text_document.uri.clone();
        let Some(text) = self.documents.get(&uri) else {
            return Ok(None);
        };
        let opts = format_options_from_lsp(&params.options);
        let formatted = wasmos_policy::format_source_or_original_with(&text, &opts);
        if formatted == text.as_ref() {
            return Ok(Some(Vec::new()));
        }
        // Compute the range of the entire document — replace-all is the
        // simplest correct edit shape for a full-document formatter,
        // and the LSP spec accepts it. Computing a diff would be a
        // future optimization; the DSL files are small enough that
        // whole-buffer replacement doesn't cause visible client-side
        // churn.
        let end = document_end_position(&text);
        Ok(Some(vec![TextEdit {
            range: Range {
                start: Position {
                    line: 0,
                    character: 0,
                },
                end,
            },
            new_text: formatted,
        }]))
    }

    async fn range_formatting(
        &self,
        params: DocumentRangeFormattingParams,
    ) -> LspResult<Option<Vec<TextEdit>>> {
        let uri = params.text_document.uri.clone();
        let Some(text) = self.documents.get(&uri) else {
            return Ok(None);
        };
        let opts = format_options_from_lsp(&params.options);
        let start_byte = position_to_byte_offset(&text, params.range.start);
        let end_byte = position_to_byte_offset(&text, params.range.end);
        let Ok(edits) = wasmos_policy::format_range_with(&text, start_byte, end_byte, &opts) else {
            // Parse error — the diagnostics channel already reports
            // it; leave the buffer alone.
            return Ok(Some(Vec::new()));
        };
        if edits.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let text_edits: Vec<TextEdit> = edits
            .into_iter()
            .map(|e| TextEdit {
                range: Range {
                    start: byte_offset_to_position(&text, e.start),
                    end: byte_offset_to_position(&text, e.end),
                },
                new_text: e.new_text,
            })
            .collect();
        Ok(Some(text_edits))
    }

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> LspResult<Option<SemanticTokensResult>> {
        let uri = params.text_document.uri.clone();
        let Some(text) = self.documents.get(&uri) else {
            return Ok(None);
        };
        let tokens: SemanticTokens = analysis::compute_semantic_tokens(&text);
        Ok(Some(SemanticTokensResult::Tokens(tokens)))
    }
}

/// Compute the LSP `Position` at the end of the buffer — one past the
/// last character. Used to build a whole-document `TextEdit`.
fn document_end_position(text: &str) -> Position {
    let mut line = 0u32;
    let mut col = 0u32;
    for c in text.chars() {
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    Position {
        line,
        character: col,
    }
}

fn position_to_byte_offset(src: &str, position: Position) -> usize {
    let mut line = 0u32;
    let mut col = 0u32;
    for (idx, c) in src.char_indices() {
        if line == position.line && col == position.character {
            return idx;
        }
        // Clamp: if we hit the newline that ends the target line and
        // haven't matched yet (i.e. the client's `character` value
        // exceeds the target line's length), snap the offset to the
        // newline byte — the LSP "to end of line" convention.
        if c == '\n' && line == position.line {
            return idx;
        }
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    src.len()
}

fn byte_offset_to_position(src: &str, byte_idx: usize) -> Position {
    let mut line = 0u32;
    let mut col = 0u32;
    for (i, c) in src.char_indices() {
        if i >= byte_idx {
            break;
        }
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    Position {
        line,
        character: col,
    }
}
