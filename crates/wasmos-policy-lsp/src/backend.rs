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
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DocumentFormattingParams,
    DocumentRangeFormattingParams, GotoDefinitionParams, GotoDefinitionResponse, HoverParams,
    HoverProviderCapability, InitializeParams, InitializeResult, InitializedParams, MessageType,
    OneOf, Position, PrepareRenameResponse, Range, RenameOptions, RenameParams, SemanticTokens,
    SemanticTokensFullOptions, SemanticTokensLegend, SemanticTokensOptions, SemanticTokensParams,
    SemanticTokensResult, SemanticTokensServerCapabilities, ServerCapabilities, ServerInfo,
    TextDocumentPositionParams, TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit, Url,
    WorkDoneProgressOptions, WorkspaceEdit,
};
use tower_lsp::{Client, LanguageServer, LspService, Server};

use crate::analysis;
use crate::documents::Documents;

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
}

impl Backend {
    /// Construct a backend with a specific client. Kept public so
    /// tests can plug in a sink client.
    #[must_use]
    pub fn new(client: Arc<dyn LspClient>) -> Self {
        Self {
            client,
            documents: Documents::new(),
        }
    }

    /// Access the document store — mostly for tests + tooling. Cheap
    /// clone (holds an `Arc<DashMap>`).
    #[must_use]
    pub fn documents(&self) -> Documents {
        self.documents.clone()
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
}

#[async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, _params: InitializeParams) -> LspResult<InitializeResult> {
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
                ..ServerCapabilities::default()
            },
            server_info: Some(ServerInfo {
                name: "wasmos-policy-lsp".to_string(),
                version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
        })
    }

    async fn initialized(&self, _params: InitializedParams) {
        self.client
            .log_message(
                MessageType::INFO,
                format!(
                    "wasmos-policy-lsp {} ready (D-017 Phase-3 shim)",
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
        self.documents
            .insert(uri.clone(), params.text_document.text);
        self.refresh_diagnostics(uri, Some(version)).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri.clone();
        let version = params.text_document.version;
        // We requested `Full` sync, so exactly one change with the
        // whole document text.
        if let Some(change) = params.content_changes.into_iter().next() {
            self.documents.insert(uri.clone(), change.text);
        }
        self.refresh_diagnostics(uri, Some(version)).await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        self.documents.remove(&params.text_document.uri);
        // Clear diagnostics for the closed document — LSP convention
        // is that closing a document invalidates its diagnostics.
        self.client
            .publish_diagnostics(params.text_document.uri, Vec::new(), None)
            .await;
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
        Ok(analysis::compute_rename_edits(
            &text,
            position,
            &uri,
            &params.new_name,
        ))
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
        let formatted = wasmos_policy::format_source_or_original(&text);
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
        _params: DocumentRangeFormattingParams,
    ) -> LspResult<Option<Vec<TextEdit>>> {
        // Range formatting is deferred to Phase-5 — reformatting a
        // partial rule risks introducing invalid intermediate states
        // (e.g. dangling `if` clauses).
        Ok(None)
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
