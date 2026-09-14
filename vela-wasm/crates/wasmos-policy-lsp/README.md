# wasmos-policy-lsp

Language Server Protocol shim for the Vela [wasmos-policy](../wasmos-policy/)
DSL. Ships D-017 Phase-3 + Phase-4 + Phase-5 (see
[`docs/decisions.md#d-017`](../../docs/decisions.md#d-017)):

## Phase-3 features

- **Diagnostics** — parser + compiler errors surface as LSP
  `Diagnostic`s with the offending line + column highlighted; unused
  imports and orphan `deny` rules ride the same channel as warnings.
- **Autocomplete** — statement-position keyword completion (`allow`,
  `deny`, `import`), condition-position keyword completion (`and`,
  `or`, `not`, `if`, `on`, `until`, `while`) plus facet roots, and
  field / predicate completions after a `principal.` /
  `resource.` / `action.` / `context.` / `<alias>.` prefix.
- **Hover** — the compiled [`wasmos_auth::Authority`] for the rule
  under the cursor, rendered as a fenced JSON block.
- **Go-to-definition** — jumps from a `<alias>.<predicate>` reference
  to the `import` line, or (when the imported file resolves to a
  sibling `.policy`) to the peer file's `policy "…"` header.

## Phase-4 features

- **Code actions** — a `QuickFix` that inserts an
  `import "std/roles" as roles` line above the first rule when the
  buffer uses `roles.<name>` without an explicit import. The alias
  mapping is currently hardcoded — only stdlib-mapped aliases surface
  as auto-import candidates (Phase-3 registers `std/roles` at runtime;
  the LSP surfaces the explicit import so the source reads self-
  contained).
- **Refactorings (rename)** — `textDocument/rename` on an alias
  identifier rewrites every occurrence in the file: the
  `import "…" as <alias>` binding and every `<alias>.<name>`
  reference. `textDocument/prepareRename` gates the client's rename UI:
  facet roots (`principal` / `resource` / `action` / `context`) and
  predicate-name halves (`<alias>.<name>` → the RHS) are rejected as
  out-of-scope for Phase-4.
- **Formatting** — `textDocument/formatting` runs
  [`wasmos_policy::format_source`] over the buffer and returns a
  whole-document `TextEdit`. Two-space indent, canonical operator
  spacing, one blank line between rules, comments preserved verbatim.
  Idempotent — `format(format(x)) == format(x)`. Range formatting is
  deferred (Phase-5).
- **Semantic tokens** — `textDocument/semanticTokens/full` emits an
  LSP-standard delta-encoded token stream that colorises predicate
  refs distinct from facet accesses, alias namespaces distinct from
  action namespaces, facet fields distinct from string literals, etc.
  Additive to the tree-sitter / textmate grammars — editors without
  LSP support still get the syntax coloring; editors with LSP layer
  the semantic tokens on top.

## Install

```sh
cargo install --path crates/wasmos-policy-lsp
```

The binary is called `wasmos-policy-lsp`. Runs on stdio by default
(the transport every LSP client expects):

```sh
wasmos-policy-lsp --stdio
```

Verbosity comes from `WASMOS_POLICY_LSP_LOG` (defaults to `info`):

```sh
WASMOS_POLICY_LSP_LOG=debug wasmos-policy-lsp --stdio
```

Logs go to stderr — an editor that surfaces stderr in a per-server
panel (Neovim `:LspLog`, Zed's LSP output view, etc.) shows every
trace line.

## Editor integrations

The LSP is standard — any client that can spawn a stdio LSP process
and route messages by language ID picks it up. Below are one-liners
for the most common editors; each assumes `wasmos-policy-lsp` is on
`PATH` and the `.policy` file extension is registered with the
[tree-sitter grammar](../../tooling/tree-sitter-wasmos-policy/README.md)
for syntax highlighting.

### VSCode

Handled by [`vscode-wasmos-policy`](../../tooling/vscode-wasmos-policy/README.md)
— install the extension and it spawns `wasmos-policy-lsp` for every
`.policy` buffer. Configuration keys:

- `wasmos-policy.languageServer.path` — override the binary path;
  defaults to `wasmos-policy-lsp` on `PATH`.
- `wasmos-policy.languageServer.log` — `error`, `warn`, `info`,
  `debug`, `trace`; passes through as `WASMOS_POLICY_LSP_LOG`.

### Zed

Add to `~/.config/zed/settings.json`:

```json
{
  "languages": {
    "wasmos-policy": {
      "language_servers": ["wasmos-policy-lsp"]
    }
  },
  "lsp": {
    "wasmos-policy-lsp": {
      "binary": {
        "path": "wasmos-policy-lsp",
        "arguments": ["--stdio"]
      }
    }
  }
}
```

Zed auto-loads the tree-sitter grammar from the workspace when the
`.policy` extension resolves to the `wasmos-policy` language.

### Neovim (with nvim-lspconfig)

Add to your Neovim config (Lua):

```lua
local lspconfig = require("lspconfig")
local configs = require("lspconfig.configs")

if not configs.wasmos_policy then
  configs.wasmos_policy = {
    default_config = {
      cmd = { "wasmos-policy-lsp", "--stdio" },
      filetypes = { "wasmos-policy" },
      root_dir = lspconfig.util.root_pattern(".git", "*.policy"),
      settings = {},
    },
  }
end

lspconfig.wasmos_policy.setup({})
```

Register the filetype up-front (either via
`vim.filetype.add({ extension = { policy = "wasmos-policy" } })`
in `init.lua` or an `ftdetect` file).

### Helix

Add to `~/.config/helix/languages.toml`:

```toml
[[language]]
name = "wasmos-policy"
scope = "source.wasmos-policy"
file-types = ["policy"]
roots = [".git"]
comment-token = "#"
language-servers = ["wasmos-policy-lsp"]

[language-server.wasmos-policy-lsp]
command = "wasmos-policy-lsp"
args = ["--stdio"]
```

Reload Helix; opening a `.policy` file spawns the server.

### Emacs (eglot)

Add to `init.el`:

```elisp
(add-to-list 'auto-mode-alist '("\\.policy\\'" . prog-mode))
(with-eval-after-load 'eglot
  (add-to-list 'eglot-server-programs
               '(prog-mode . ("wasmos-policy-lsp" "--stdio"))))
```

Use `M-x eglot` in a `.policy` buffer to connect.

## Development

Test suite lives in `tests/backend.rs` plus the module-level unit
tests. Runs against the in-process
[`TestHarness`](src/test_harness.rs) — no real stdio, no external
LSP client needed:

```sh
cargo test -p wasmos-policy-lsp
```

Fixtures for the cross-file goto-def test live in
`tests/fixtures/`.

## Phase-5 features

- **Workspace-wide rename.** `textDocument/rename` on an alias now
  rewrites the alias in every peer `.policy` file that binds the SAME
  library. Files that bind the alias to a different library are left
  alone (isolation); parse-error peers and peers that use the alias
  without importing it are skipped with a `LogMessage` note. Roots
  come from `workspaceFolders` (LSP standard), with a fall-back to
  the parent directory of the request-origin file. `.policy` files
  under the roots participate through the workspace index cache;
  `didOpen` / `didChange` / `didClose` / `didChangeWatchedFiles`
  events keep the cache fresh between full walks.
- **Range formatting.** `textDocument/rangeFormatting` reformats only
  the top-level construct(s) covered by a range — `policy "…" {`
  header, individual `import` lines, and individual `allow` / `deny`
  rules. An empty range at a cursor position formats the containing
  construct. Content outside the returned edits is left verbatim, so
  ill-formed neighbouring text stays untouched.
- **Configurable formatter.** Client-supplied `FormattingOptions`
  (LSP standard `tabSize` + `insertSpaces`, plus the extension fields
  `wasmos-policy.formatter.blankLinesBetweenRules` /
  `.operatorSpacing` / `.importAlignment` / `.trailingNewline`) drive
  the pretty-printer. The formatter is idempotent per-options —
  `format(format(x, opts), opts) == format(x, opts)` for every legal
  combination. Zero-config callers still get the opinionated Phase-4
  defaults.

## What ships in D-017 Phase-3 + Phase-4 + Phase-5

- Phase-3 core: diagnostics + autocomplete + hover + go-to-definition.
- Phase-4 QoL: code actions + rename + format-on-save + semantic tokens.
- Phase-5 QoL: workspace-wide rename + range formatting + configurable
  formatter.
- Full-document sync — the parser + compiler re-run on every change;
  the DSL is small so this is well under an interactive frame.
- Stdio transport only.

## Configuration knobs (D-017 Phase-5)

| Setting | Type | Default | Notes |
| --- | --- | --- | --- |
| `wasmos-policy.formatter.blankLinesBetweenRules` | number | `1` | Server clamps to `0..=8`. |
| `wasmos-policy.formatter.operatorSpacing` | `"standard"` \| `"compact"` | `"standard"` | Affects `==` / `!=` only; `and` / `or` / `not` keep their spacing. |
| `wasmos-policy.formatter.importAlignment` | `"none"` \| `"left"` \| `"aligned"` | `"left"` | `"aligned"` pads path strings so `as <alias>` clauses share a column. |
| `wasmos-policy.formatter.trailingNewline` | boolean | `true` | POSIX convention. |

LSP-standard `tabSize` + `insertSpaces` map to indent width (`{2, 4}`)
or tabs.

## Verification checklist

- `cargo fmt -p wasmos-policy -p wasmos-policy-lsp` — no diff.
- `cargo clippy -p wasmos-policy -p wasmos-policy-lsp -- -D warnings`
  on new code (pre-existing warnings in sibling crates out of scope).
- `cargo test -p wasmos-policy-lsp` — 92+ tests green.
- `cargo test -p wasmos-policy` — 170+ tests green.
- `cargo build --workspace` — no regressions.

## License

Dual-licensed under Apache-2.0 and MIT — same terms as the workspace.
