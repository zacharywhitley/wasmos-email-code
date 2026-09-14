// vscode-wasmos-policy extension entry point.
//
// Spawns the wasmos-policy-lsp binary as a stdio LSP server for every
// wasmos-policy language buffer. D-017 Phase-3.

import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  TransportKind,
} from "vscode-languageclient/node";

let client: LanguageClient | undefined;

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  const config = vscode.workspace.getConfiguration("wasmos-policy.languageServer");
  const command = config.get<string>("path", "wasmos-policy-lsp");
  const args = config.get<string[]>("args", ["--stdio"]);
  const logLevel = config.get<string>("log", "info");

  const serverOptions: ServerOptions = {
    command,
    args,
    transport: TransportKind.stdio,
    options: {
      env: {
        ...process.env,
        WASMOS_POLICY_LSP_LOG: logLevel,
      },
    },
  };

  const clientOptions: LanguageClientOptions = {
    documentSelector: [{ scheme: "file", language: "wasmos-policy" }],
    synchronize: {
      fileEvents: vscode.workspace.createFileSystemWatcher("**/*.policy"),
    },
    // Server-side stderr flows into this output channel; users see it
    // under "Output → wasmos-policy language server".
    outputChannelName: "wasmos-policy language server",
  };

  client = new LanguageClient(
    "wasmos-policy-lsp",
    "wasmos-policy language server",
    serverOptions,
    clientOptions,
  );

  try {
    await client.start();
  } catch (err) {
    void vscode.window.showErrorMessage(
      `wasmos-policy: could not start language server at \`${command}\`. Install with ` +
        "`cargo install --path crates/wasmos-policy-lsp` from the elena-wasm workspace root, " +
        `or set \`wasmos-policy.languageServer.path\`. Underlying error: ${String(err)}`,
    );
  }

  context.subscriptions.push({
    dispose: () => {
      if (client) {
        void client.stop();
      }
    },
  });
}

export async function deactivate(): Promise<void> {
  if (client) {
    await client.stop();
    client = undefined;
  }
}
