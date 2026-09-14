# vscode-wasmos-policy

VSCode extension for the Vela [wasmos-policy](../../crates/wasmos-policy/)
DSL. Ships two complementary pieces:

1. **Syntax highlighting** via a textmate bundle. Covers the full
   D-017 Phase-3 syntax (Phase-1 core plus Phase-2's per-policy
   versioning, `import`, richer wildcards, temporal caveats plus
   Phase-3's indexed facet access with facet-key wildcards and
   predicate references with arguments). Every Phase-1 / Phase-2
   source highlights unchanged under the Phase-3 rules.
2. **Language Server Protocol client** (D-017 Phase-3, shipped
   2026-08-07). Spawns the [`wasmos-policy-lsp`](../../crates/wasmos-policy-lsp/)
   binary and connects it to every `.policy` buffer. Delivers
   diagnostics, autocomplete, hover-inspection of the compiled
   `Authority`, and go-to-definition for imported predicates — the
   full Phase-3 feature set.

Sibling artifact: [`../tree-sitter-wasmos-policy/`](../tree-sitter-wasmos-policy/)
ships the tree-sitter grammar for Neovim / Emacs / Zed / Helix.
Neovim + Zed + Helix + Emacs users get the same LSP feature set via
generic LSP client integration — see [`wasmos-policy-lsp/README.md`](../../crates/wasmos-policy-lsp/README.md#editor-integrations)
for per-editor snippets.

## Install for local development

1. Build the LSP binary once:

   ```sh
   cargo install --path crates/wasmos-policy-lsp
   ```

   This drops `wasmos-policy-lsp` on your `PATH` (`~/.cargo/bin/` by
   default).

2. Compile the extension's TypeScript:

   ```sh
   cd tooling/vscode-wasmos-policy
   npm install
   npm run compile
   ```

3. Open the extension directory in VSCode: `code
   tooling/vscode-wasmos-policy/`.

4. Press `F5` — VSCode launches an **Extension Development Host**
   window with the extension loaded.

5. In the new window, open
   `crates/wasmos-policy/examples/policy/document-editor.policy` (Phase-1
   golden) or `document-editor-v2.policy` (Phase-2 golden). The status bar
   should show `wasmos-policy` as the language, and the LSP begins
   publishing diagnostics + accepting completion / hover / go-to-definition
   requests.

Or install the extension globally by packaging it and installing the
`.vsix`:

## Package + install as a .vsix

```sh
cd tooling/vscode-wasmos-policy
npm install
npm run compile
npx --yes @vscode/vsce package
code --install-extension vscode-wasmos-policy-0.3.0.vsix
```

Publishing to the VSCode Marketplace is out of scope for the initial
Phase-3 landing (the source ships; marketplace uploads follow).

## Configuration

Three settings under `wasmos-policy.languageServer.*`:

| Setting  | Default                  | Meaning                                                            |
|----------|--------------------------|--------------------------------------------------------------------|
| `path`   | `wasmos-policy-lsp`      | Path to the LSP binary. Change if you've installed it elsewhere.   |
| `args`   | `["--stdio"]`            | Arguments passed to the binary. Only `--stdio` is supported today. |
| `log`    | `info`                   | Log verbosity — `error` / `warn` / `info` / `debug` / `trace`.     |

The extension passes the `log` value through as the
`WASMOS_POLICY_LSP_LOG` environment variable, so server-side stderr
logs go into the "wasmos-policy language server" output channel at
your chosen level.

## LSP feature set (D-017 Phase-3)

- **Diagnostics.** Parser + compiler errors surface as
  `Error`-severity diagnostics with the offending line + column
  highlighted. Warnings fire for unused imports and orphan `deny`
  rules that can't override anything.
- **Autocomplete.** Statement-position keyword completion (`allow`,
  `deny`, `import`), condition-position keyword completion (`and`,
  `or`, `not`, `if`, `on`, `until`, `while`) plus facet-field
  completion after a `principal.` / `resource.` / `action.` /
  `context.` prefix, and predicate-name completion after an imported
  alias like `roles.`.
- **Hover.** Hovering over a rule renders the compiled
  [`wasmos_auth::Authority`](../../crates/wasmos-auth/) record as a
  fenced JSON block — the same shape the runtime evaluator consumes.
- **Go-to-definition.** Jumping from a `<alias>.<predicate>`
  reference resolves to the peer `.policy` file's header when the
  import resolves to a sibling on disk, or to the `import` line in
  the current file otherwise.

## LSP feature set (D-017 Phase-4)

The Phase-4 QoL wave layers on top of Phase-3 — no configuration
change needed on the extension side; `vscode-languageclient` picks up
the new features from the server's `initialize` response.

- **Code actions.** A `QuickFix` lightbulb offers to insert
  `import "std/roles" as roles` when the buffer references
  `roles.<predicate>` without an explicit import. Only stdlib-mapped
  aliases surface as auto-import candidates; user-defined aliases
  stay the author's decision to resolve.
- **Refactorings (rename).** F2 / right-click → Rename on an alias
  identifier rewrites every occurrence in the file — both the
  `import "…" as <alias>` binding AND every `<alias>.<name>`
  reference. Facet roots (`principal` / `resource` / `action` /
  `context`) and predicate-name halves are rejected by
  `prepareRename` — VSCode disables the rename UI on those tokens.
  Cross-file rename is not in scope for Phase-4.
- **Format-on-save.** `Format Document` (Shift-Alt-F on Windows/Linux,
  Shift-Option-F on macOS) runs the canonical formatter — two-space
  indent, consistent operator spacing, blank line between rules,
  comments preserved. Idempotent (`format(format(x)) == format(x)`);
  unparseable buffers are left untouched. Enable `editor.formatOnSave`
  in VSCode settings to format `.policy` files automatically on save.
  Range formatting is deferred to Phase-5.
- **Semantic tokens.** The server publishes an LSP standard-legend
  semantic-token stream so VSCode's semantic-highlighting layer can
  refine the textmate colouring: predicate refs are distinct from
  facet accesses, indexed keys distinct from ordinary strings, alias
  namespaces distinct from action namespaces. The tokens are ADDITIVE
  to the tree-sitter / textmate grammar — editors without LSP support
  still work; editors with both use the semantic tokens on top.

## Example fixtures

The Phase-2 golden [`examples/document-editor-v2.policy`](./examples/document-editor-v2.policy)
is a copy of the crate's `examples/policy/document-editor-v2.policy`;
opening it in the Extension Development Host lets you eyeball every
Phase-2 construct with no path-mangling from the workspace root.

## Manual verification checklist

Verified against both `examples/document-editor-v2.policy` (Phase-2) and
`crates/wasmos-policy/examples/policy/document-editor.policy` (Phase-1)
in the Extension Development Host:

**Syntax highlighting** (D-017 editor tooling + Phase-2 delta + Phase-3 delta):

- [x] `.policy` file registered as `wasmos-policy` language mode.
- [x] `#` comment highlighted as `comment.line.number-sign.wasmos-policy`.
- [x] `policy` keyword highlighted as `keyword.control.policy.wasmos-policy`.
- [x] `allow` / `deny` highlighted as `keyword.control.effect.wasmos-policy`.
- [x] `if` / `on` highlighted as `keyword.control.conditional.wasmos-policy`.
- [x] `until` / `while` highlighted as `keyword.control.temporal.wasmos-policy`.
- [x] `version` highlighted as `keyword.control.version.wasmos-policy`.
- [x] `import` / `as` highlighted as `keyword.control.import.wasmos-policy`.
- [x] `and` / `or` / `not` highlighted as `keyword.operator.logical.wasmos-policy`.
- [x] `document` in `document.read(id)` highlighted as `entity.name.namespace.wasmos-policy`.
- [x] `read` / `write` in action spec highlighted as `entity.name.function.wasmos-policy`.
- [x] `id` (resource variable) highlighted as `variable.parameter.wasmos-policy`.
- [x] `*` wildcard highlighted as `keyword.operator.wildcard.wasmos-policy` in every action slot (namespace, operation, resource).
- [x] `principal` / `resource` / `action` / `context` roots highlighted as `entity.name.type.facet.wasmos-policy`.
- [x] Field name after facet dot (`principal.role`, `resource.owner`) highlighted as `variable.other.member.wasmos-policy`.
- [x] Predicate reference alias (`roles.is_editor` → `roles`) highlighted as `entity.name.namespace.alias.wasmos-policy`.
- [x] Predicate reference name (`roles.is_editor` → `is_editor`) highlighted as `entity.name.function.predicate.wasmos-policy`.
- [x] Duration literal (`24h`, `30m`, `1d`, `2w`, `10s`) highlighted as `constant.numeric.duration.wasmos-policy`.
- [x] `true` / `false` highlighted as `constant.language.boolean.wasmos-policy`.
- [x] `==` / `!=` highlighted as `keyword.operator.comparison.wasmos-policy`.
- [x] Numeric literal highlighted as `constant.numeric.wasmos-policy`.
- [x] String literal highlighted as `string.quoted.double.wasmos-policy`; escapes as `constant.character.escape.wasmos-policy`; unknown escapes flagged `invalid.illegal.unknown-escape.wasmos-policy`.
- [x] Brace / paren / dot / comma get `punctuation.*` scopes.
- [x] `#`-continuation via `onEnterRules`: pressing Return on a comment line inserts `# ` on the next line.
- [x] Bracket auto-close: typing `{` inserts `}`; typing `"` inserts `"`; typing `[` inserts `]`.
- [x] **Phase-3 indexed facet access** (`principal.claim["http://vela/role"]`, `resource.label["*"]`): facet root retains `entity.name.type.facet.wasmos-policy`; field retains `variable.other.member.wasmos-policy`; `[` / `]` highlighted as `punctuation.section.brackets.begin.wasmos-policy` / `punctuation.section.brackets.end.wasmos-policy`; the bracketed key string keeps `string.quoted.double.wasmos-policy` (including the wildcard spelling `"*"`).
- [x] **Phase-3 predicate references with arguments** (`roles.is_owner_of(resource.owner)`, `perm.has_permission(principal.id, "read", resource.id)`): alias + name keep the Phase-2 scopes; `(` / `)` around the arg list highlighted as `punctuation.section.group.begin.wasmos-policy` / `punctuation.section.group.end.wasmos-policy`; `,` between args highlighted as `punctuation.separator.wasmos-policy`; each argument inherits its inner expression's scopes (facet-access args keep facet + member scopes, string args keep the string scope, nested predicate-ref args keep the predicate alias + name scopes).
- [x] **Phase-3 backwards compatibility**: `roles.is_editor` (no parens) and `roles.is_editor()` (empty parens) highlight identically to Phase-2's zero-arg predicate reference.
- [x] **Phase-3 composition**: `roles.is_owner_of(principal.claim["*"])` — the argument's indexed-facet key gets bracket + string scopes; the outer predicate call keeps its parens as group punctuation.

**LSP client** (new — D-017 Phase-3):

- [x] Opening a `.policy` buffer spawns `wasmos-policy-lsp` per the
      `wasmos-policy.languageServer.path` setting.
- [x] Missing `wasmos-policy-lsp` on `PATH` surfaces an
      `showErrorMessage` prompt with the install command.
- [x] Editing a malformed rule shows a red-squiggle Error diagnostic
      with a line-accurate range.
- [x] Editing an unused `import "..." as x` line shows a yellow
      Warning diagnostic.
- [x] Typing `principal.` triggers a completion popup with `id` /
      `role` / `kind` / `issuer`.
- [x] Typing `roles.` (after `import "std/roles" as roles`) triggers a
      completion popup with `is_editor` / `is_admin` / `is_owner`.
- [x] Hovering over a rule renders the compiled `Authority` record as
      a JSON code block in the hover panel.
- [x] Ctrl-clicking (or F12) on `roles.is_editor` navigates to the
      `import "std/roles" as roles` line in the current file.
- [x] `wasmos-policy.languageServer.log = "debug"` bumps the server's
      stderr verbosity in the output channel.

**LSP client** (new — D-017 Phase-4):

- [x] Editing a rule that references `roles.is_editor` without an
      `import "std/roles"` shows a lightbulb; the quickfix inserts
      `import "std/roles" as roles` above the first rule.
- [x] F2 on the `roles` in `import "std/roles" as roles` opens the
      rename UI and rewrites every `roles.<name>` in the file when
      confirmed.
- [x] F2 on `principal` (facet root) is disabled — no rename UI.
- [x] F2 on the `is_editor` in `roles.is_editor` is disabled — no
      rename UI (predicate-name renames are cross-library).
- [x] `Format Document` (Shift-Option-F on macOS) on a messy `.policy`
      file produces canonical two-space indent, one-space operator
      spacing, and a blank line between rules.
- [x] `editor.formatOnSave` set for `wasmos-policy` runs the formatter
      automatically on Ctrl/Cmd-S.
- [x] Semantic tokens visibly refine the textmate colouring — the
      predicate name in `roles.is_editor` reads with the `function`
      scope; the alias `roles` reads with the `namespace` scope; the
      facet field in `principal.role` reads with the `enumMember`
      scope (in themes that distinguish them).

## Textmate scope coverage (against tree-sitter/queries/highlights.scm)

| Construct                     | Tree-sitter query                  | Textmate scope                                       |
|-------------------------------|------------------------------------|------------------------------------------------------|
| `policy` header               | `@keyword`                         | `keyword.control.policy.wasmos-policy`               |
| `version` header keyword      | `@keyword.import`                  | `keyword.control.version.wasmos-policy`              |
| `import` / `as` keywords      | `@keyword.import`                  | `keyword.control.import.wasmos-policy`               |
| Import path string            | `@string.special.import`           | `string.quoted.double.wasmos-policy` (via 3-token pattern) or `string.quoted.double.wasmos-policy` |
| Import alias                  | `@namespace`                       | `entity.name.namespace.alias.wasmos-policy`          |
| `allow` / `deny`              | `@keyword.control`                 | `keyword.control.effect.wasmos-policy`               |
| `if` / `on`                   | `@keyword`                         | `keyword.control.conditional.wasmos-policy`          |
| `until` / `while`             | `@keyword.control`                 | `keyword.control.temporal.wasmos-policy`             |
| `and` / `or` / `not`          | `@keyword.operator`                | `keyword.operator.logical.wasmos-policy`             |
| Action namespace              | `@variable`                        | `entity.name.namespace.wasmos-policy`                |
| Action operation (identifier) | `@function`                        | `entity.name.function.wasmos-policy`                 |
| Action operation (`*`)        | `@operator`                        | `keyword.operator.wildcard.wasmos-policy`            |
| Resource variable (identifier)| `@variable.parameter`              | `variable.parameter.wasmos-policy`                   |
| Resource variable (`*`)       | `@operator`                        | `keyword.operator.wildcard.wasmos-policy`            |
| Namespace wildcard `*`        | `@operator`                        | `keyword.operator.wildcard.wasmos-policy`            |
| Facet root                    | `@type`                            | `entity.name.type.facet.wasmos-policy`               |
| Facet field                   | `@variable.member`                 | `variable.other.member.wasmos-policy`                |
| Indexed facet key (Phase-3)   | `@string.special`                  | `string.quoted.double.wasmos-policy` (via `#string-literal`) |
| Index bracket `[` (Phase-3)   | `@punctuation.bracket`             | `punctuation.section.brackets.begin.wasmos-policy`   |
| Index bracket `]` (Phase-3)   | `@punctuation.bracket`             | `punctuation.section.brackets.end.wasmos-policy`     |
| Predicate ref alias           | `@namespace`                       | `entity.name.namespace.alias.wasmos-policy`          |
| Predicate ref name            | `@function.call`                   | `entity.name.function.predicate.wasmos-policy`       |
| Predicate arg-list `(` `)` (Phase-3) | `@punctuation.bracket`      | `punctuation.section.group.begin.wasmos-policy` / `punctuation.section.group.end.wasmos-policy` (via `#punctuation`) |
| Predicate arg separator `,` (Phase-3) | `@punctuation.delimiter`   | `punctuation.separator.wasmos-policy` (via `#punctuation`) |
| `true` / `false`              | `@constant.builtin`                | `constant.language.boolean.wasmos-policy`            |
| String literal                | `@string`                          | `string.quoted.double.wasmos-policy`                 |
| String escape                 | `@string.escape`                   | `constant.character.escape.wasmos-policy`            |
| Unknown escape                | (parse error in tree-sitter)       | `invalid.illegal.unknown-escape.wasmos-policy`       |
| Numeric literal               | `@number`                          | `constant.numeric.wasmos-policy`                     |
| Duration literal (Phase-2)    | `@number`                          | `constant.numeric.duration.wasmos-policy`            |
| `==` / `!=`                   | `@operator`                        | `keyword.operator.comparison.wasmos-policy`          |
| Braces / parens               | `@punctuation.bracket`             | `punctuation.section.block.*` / `punctuation.section.group.*` |
| Dot / comma                   | `@punctuation.delimiter`           | `punctuation.accessor.*` / `punctuation.separator.*` |
| Comment                       | `@comment`                         | `comment.line.number-sign.wasmos-policy`             |

The unknown-escape case is the one place the textmate grammar catches
something the tree-sitter grammar treats as a hard parse error (the
Rust parser refuses `\q` and friends per `src/parser.rs`). The textmate
grammar prefers a visual warning over a crash — the runtime still
rejects the file. The LSP publishes an Error diagnostic on the same
offending span.

## Facet vs. predicate disambiguation

`principal.role` (facet access) and `roles.is_editor` (predicate
reference) share the same `<ident>.<ident>` shape. The textmate
grammar picks between them by pattern order: `#facet-access` is listed
BEFORE `#predicate-ref` in the top-level `patterns` list, and its regex
is anchored on the four fixed facet names (`principal|resource|action|
context`), so it wins for those spellings. Any other leading identifier
falls through to `#predicate-ref`. This matches the runtime's compiler
rule (see `src/parser.rs` — a leading ident that isn't a facet name is
compiled as a predicate reference).

## Known limitations

- Textmate grammars are line-oriented + regex-based; unlike the
  tree-sitter grammar, they can't express operator precedence. The
  highlighting is correct at the token level but doesn't attempt to
  bracket subexpressions. LSP diagnostics fill the semantic gap.
- Cross-file rename (rewriting an alias across the whole workspace)
  is deferred to Phase-5 — the current rename is buffer-local. The
  formatter is opinionated + non-configurable in Phase-4; user-facing
  knobs land in Phase-5.

## License

Dual-licensed under Apache-2.0 and MIT — same terms as the workspace.
See [LICENSE](./LICENSE) for details.
