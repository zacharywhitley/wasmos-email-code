//! In-process test harness for the LSP backend.
//!
//! Wraps a [`crate::Backend`] with a sink client so tests can:
//!
//! 1. Open a document via [`TestHarness::open`],
//! 2. Read back the diagnostics the backend published on that URI, and
//! 3. Drive `completion` / `hover` / `goto_definition` synchronously
//!    (each is `async fn` on the backend; the harness `.await`s them).
//!
//! No stdio, no real LSP transport — the harness invokes the
//! [`tower_lsp::LanguageServer`] methods directly on the backend
//! instance so the tests are hermetic + deterministic.

// clippy: many arg-heavy LSP payloads carry `Url` / `Position` /
// versions — the params-object shape is prescribed by the protocol.
#![allow(clippy::too_many_arguments)]

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::RwLock;
use tower_lsp::lsp_types::{
    CodeActionContext, CodeActionOrCommand, CodeActionParams, CompletionItem, CompletionParams,
    CompletionResponse, Diagnostic, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DocumentFormattingParams, DocumentRangeFormattingParams,
    FormattingOptions, GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverParams,
    MessageType, PartialResultParams, Position, PrepareRenameResponse, Range, RenameParams,
    SemanticTokens, SemanticTokensParams, SemanticTokensResult, TextDocumentContentChangeEvent,
    TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams, TextEdit, Url,
    VersionedTextDocumentIdentifier, WorkDoneProgressParams, WorkspaceEdit,
};
use tower_lsp::LanguageServer;

use crate::backend::{Backend, LspClient};

/// A sink client that records every `publish_diagnostics` call and
/// every `log_message` for later inspection.
#[derive(Default)]
pub struct SinkClient {
    diagnostics: RwLock<Vec<PublishedDiagnostics>>,
    logs: RwLock<Vec<(MessageType, String)>>,
}

/// One captured diagnostic-publish call.
#[derive(Debug, Clone)]
pub struct PublishedDiagnostics {
    pub uri: Url,
    pub diagnostics: Vec<tower_lsp::lsp_types::Diagnostic>,
    pub version: Option<i32>,
}

impl SinkClient {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Snapshot of every diagnostic-publish call in chronological
    /// order.
    pub async fn all_diagnostics(&self) -> Vec<PublishedDiagnostics> {
        self.diagnostics.read().await.clone()
    }

    /// Most-recent published diagnostics for the given URI, or `None`
    /// if the URI was never published to.
    pub async fn latest_for(&self, uri: &Url) -> Option<PublishedDiagnostics> {
        self.diagnostics
            .read()
            .await
            .iter()
            .rev()
            .find(|d| &d.uri == uri)
            .cloned()
    }

    /// Reset the recorded diagnostics + logs. Useful between tests
    /// that share a harness.
    pub async fn reset(&self) {
        self.diagnostics.write().await.clear();
        self.logs.write().await.clear();
    }

    /// Snapshot of every `log_message` call.
    pub async fn all_logs(&self) -> Vec<(MessageType, String)> {
        self.logs.read().await.clone()
    }
}

#[async_trait]
impl LspClient for SinkClient {
    async fn publish_diagnostics(
        &self,
        uri: Url,
        diagnostics: Vec<tower_lsp::lsp_types::Diagnostic>,
        version: Option<i32>,
    ) {
        self.diagnostics.write().await.push(PublishedDiagnostics {
            uri,
            diagnostics,
            version,
        });
    }

    async fn log_message(&self, level: MessageType, message: String) {
        self.logs.write().await.push((level, message));
    }
}

/// End-to-end harness — spawns a [`Backend`] backed by a
/// [`SinkClient`] and exposes convenience methods.
pub struct TestHarness {
    backend: Backend,
    client: Arc<SinkClient>,
}

impl TestHarness {
    /// Construct a fresh harness.
    #[must_use]
    pub fn new() -> Self {
        let client = SinkClient::new();
        Self {
            backend: Backend::new(client.clone()),
            client,
        }
    }

    /// Direct reference to the sink client for out-of-band assertions
    /// (e.g. asserting the count of `publish_diagnostics` calls).
    #[must_use]
    pub fn client(&self) -> Arc<SinkClient> {
        self.client.clone()
    }

    /// Access the wrapped backend.
    #[must_use]
    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    /// Simulate `textDocument/didOpen`. Returns the diagnostics
    /// published to the client for `uri`.
    pub async fn open(
        &self,
        uri: Url,
        text: impl Into<String>,
    ) -> Vec<tower_lsp::lsp_types::Diagnostic> {
        self.open_versioned(uri.clone(), text, 1).await;
        self.client
            .latest_for(&uri)
            .await
            .map(|d| d.diagnostics)
            .unwrap_or_default()
    }

    /// `didOpen` with an explicit version — useful when a test wants
    /// to assert the version echoed back on the published diagnostics.
    pub async fn open_versioned(&self, uri: Url, text: impl Into<String>, version: i32) {
        self.backend
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem {
                    uri,
                    language_id: "wasmos-policy".to_string(),
                    version,
                    text: text.into(),
                },
            })
            .await;
    }

    /// Simulate `textDocument/didChange` — replaces the buffer with a
    /// new full-document text (matches the FULL sync capability).
    pub async fn change(&self, uri: Url, text: impl Into<String>, version: i32) {
        self.backend
            .did_change(DidChangeTextDocumentParams {
                text_document: VersionedTextDocumentIdentifier { uri, version },
                content_changes: vec![TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text: text.into(),
                }],
            })
            .await;
    }

    /// Simulate `textDocument/didClose`.
    pub async fn close(&self, uri: Url) {
        self.backend
            .did_close(DidCloseTextDocumentParams {
                text_document: TextDocumentIdentifier { uri },
            })
            .await;
    }

    /// Simulate `textDocument/completion`. Returns the completion
    /// items (flattening the LSP-level `CompletionResponse` enum).
    pub async fn complete(&self, uri: Url, position: Position) -> Vec<CompletionItem> {
        let params = CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri },
                position,
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
            context: None,
        };
        let resp = self
            .backend
            .completion(params)
            .await
            .expect("completion ok");
        match resp {
            Some(CompletionResponse::Array(items)) => items,
            Some(CompletionResponse::List(list)) => list.items,
            None => Vec::new(),
        }
    }

    /// Simulate `textDocument/hover`.
    pub async fn hover(&self, uri: Url, position: Position) -> Option<Hover> {
        self.backend
            .hover(HoverParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri },
                    position,
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
            })
            .await
            .expect("hover ok")
    }

    /// Simulate `textDocument/codeAction`. Takes the diagnostics the
    /// client would include in the request context (mirrors what
    /// VSCode does — pass in the diagnostics currently active on the
    /// range).
    pub async fn code_action(
        &self,
        uri: Url,
        range: Range,
        diagnostics: Vec<Diagnostic>,
    ) -> Vec<CodeActionOrCommand> {
        let params = CodeActionParams {
            text_document: TextDocumentIdentifier { uri },
            range,
            context: CodeActionContext {
                diagnostics,
                only: None,
                trigger_kind: None,
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
        };
        self.backend
            .code_action(params)
            .await
            .expect("code_action ok")
            .unwrap_or_default()
    }

    /// Simulate `textDocument/rename`.
    pub async fn rename(
        &self,
        uri: Url,
        position: Position,
        new_name: impl Into<String>,
    ) -> Option<WorkspaceEdit> {
        let params = RenameParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri },
                position,
            },
            new_name: new_name.into(),
            work_done_progress_params: WorkDoneProgressParams::default(),
        };
        self.backend.rename(params).await.expect("rename ok")
    }

    /// Simulate `textDocument/prepareRename`.
    pub async fn prepare_rename(
        &self,
        uri: Url,
        position: Position,
    ) -> Option<PrepareRenameResponse> {
        let params = TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri },
            position,
        };
        self.backend
            .prepare_rename(params)
            .await
            .expect("prepare_rename ok")
    }

    /// Simulate `textDocument/formatting`.
    pub async fn formatting(&self, uri: Url) -> Option<Vec<TextEdit>> {
        self.formatting_with(
            uri,
            FormattingOptions {
                tab_size: 2,
                insert_spaces: true,
                ..FormattingOptions::default()
            },
        )
        .await
    }

    /// `formatting` with a client-supplied `FormattingOptions` — used
    /// by the D-017 Phase-5 tests to drive the ext-field knob mapping.
    pub async fn formatting_with(
        &self,
        uri: Url,
        options: FormattingOptions,
    ) -> Option<Vec<TextEdit>> {
        let params = DocumentFormattingParams {
            text_document: TextDocumentIdentifier { uri },
            options,
            work_done_progress_params: WorkDoneProgressParams::default(),
        };
        self.backend
            .formatting(params)
            .await
            .expect("formatting ok")
    }

    /// Simulate `textDocument/rangeFormatting`.
    pub async fn range_formatting(&self, uri: Url, range: Range) -> Option<Vec<TextEdit>> {
        self.range_formatting_with(
            uri,
            range,
            FormattingOptions {
                tab_size: 2,
                insert_spaces: true,
                ..FormattingOptions::default()
            },
        )
        .await
    }

    /// `rangeFormatting` with an explicit `FormattingOptions`.
    pub async fn range_formatting_with(
        &self,
        uri: Url,
        range: Range,
        options: FormattingOptions,
    ) -> Option<Vec<TextEdit>> {
        let params = DocumentRangeFormattingParams {
            text_document: TextDocumentIdentifier { uri },
            range,
            options,
            work_done_progress_params: WorkDoneProgressParams::default(),
        };
        self.backend
            .range_formatting(params)
            .await
            .expect("range_formatting ok")
    }

    /// Simulate `textDocument/semanticTokens/full`.
    pub async fn semantic_tokens(&self, uri: Url) -> Option<SemanticTokens> {
        let params = SemanticTokensParams {
            text_document: TextDocumentIdentifier { uri },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
        };
        let resp = self
            .backend
            .semantic_tokens_full(params)
            .await
            .expect("semantic_tokens_full ok")?;
        match resp {
            SemanticTokensResult::Tokens(t) => Some(t),
            SemanticTokensResult::Partial(_) => None,
        }
    }

    /// Simulate `textDocument/definition`.
    pub async fn goto_definition(
        &self,
        uri: Url,
        position: Position,
    ) -> Option<GotoDefinitionResponse> {
        self.backend
            .goto_definition(GotoDefinitionParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri },
                    position,
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
                partial_result_params: PartialResultParams::default(),
            })
            .await
            .expect("goto def ok")
    }
}

impl Default for TestHarness {
    fn default() -> Self {
        Self::new()
    }
}
