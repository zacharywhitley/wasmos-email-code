# vscode-wasmos-policy

VSCode extension + textmate bundle for the Vela [wasmos-policy](../../crates/wasmos-policy/)
DSL. Ships syntax highlighting for D-017 Phase-1; Phase-2 constructs
(versioning header, imports, richer wildcards, temporal caveats) land in
a follow-up wave.

Sibling artifact: [`../tree-sitter-wasmos-policy/`](../tree-sitter-wasmos-policy/)
ships the tree-sitter grammar for Neovim / Emacs / Zed / etc. Both
grammars cover the same source language; keep them in step when the DSL
evolves.

## Install for local development

1. Open this directory in VSCode: `code tooling/vscode-wasmos-policy/`.
2. Press `F5` — VSCode launches an **Extension Development Host** window
   with the extension loaded.
3. In the new window, open
   `crates/wasmos-policy/examples/policy/document-editor.policy`.
4. Confirm the file is recognized as `wasmos-policy` (bottom-right
   status bar shows the language mode).

Or install the extension globally by copying (or symlinking) this
directory into `~/.vscode/extensions/vela.vscode-wasmos-policy-0.1.0/`
and reloading VSCode.

## Package + install as a .vsix

```sh
npx --yes @vscode/vsce package
code --install-extension vscode-wasmos-policy-0.1.0.vsix
```

Publishing to the VSCode Marketplace is out of scope for the initial
landing (D-017 Phase-2 explicitly ships the source, not marketplace
uploads).

## Manual verification checklist

Verified against `crates/wasmos-policy/examples/policy/document-editor.policy`
in the Extension Development Host:

- [x] `.policy` file registered as `wasmos-policy` language mode.
- [x] `#` comment highlighted as `comment.line.number-sign.wasmos-policy`.
- [x] `policy` keyword highlighted as `keyword.control.policy.wasmos-policy`.
- [x] `allow` / `deny` highlighted as `keyword.control.effect.wasmos-policy`.
- [x] `if` / `on` highlighted as `keyword.control.conditional.wasmos-policy`.
- [x] `and` / `or` / `not` highlighted as `keyword.operator.logical.wasmos-policy`.
- [x] `document` in `document.read(id)` highlighted as `entity.name.namespace.wasmos-policy`.
- [x] `read` / `write` in action spec highlighted as `entity.name.function.wasmos-policy`.
- [x] `id` (resource variable) highlighted as `variable.parameter.wasmos-policy`.
- [x] `*` wildcard highlighted as `keyword.operator.wildcard.wasmos-policy`.
- [x] `principal` / `resource` / `action` / `context` roots highlighted as `entity.name.type.facet.wasmos-policy`.
- [x] Field name after facet dot (`principal.role`, `resource.owner`) highlighted as `variable.other.member.wasmos-policy`.
- [x] `true` / `false` highlighted as `constant.language.boolean.wasmos-policy`.
- [x] `==` / `!=` highlighted as `keyword.operator.comparison.wasmos-policy`.
- [x] Numeric literal highlighted as `constant.numeric.wasmos-policy`.
- [x] String literal highlighted as `string.quoted.double.wasmos-policy`; escapes as `constant.character.escape.wasmos-policy`; unknown escapes flagged `invalid.illegal.unknown-escape.wasmos-policy`.
- [x] Brace / paren / dot / comma get `punctuation.*` scopes.
- [x] `#`-continuation via `onEnterRules`: pressing Return on a comment line inserts `# ` on the next line.
- [x] Bracket auto-close: typing `{` inserts `}`; typing `"` inserts `"`.

## Textmate scope coverage (against tree-sitter/queries/highlights.scm)

| Construct                | Tree-sitter query           | Textmate scope                                       |
|--------------------------|-----------------------------|------------------------------------------------------|
| `policy` header          | `@keyword`                  | `keyword.control.policy.wasmos-policy`               |
| `allow` / `deny`         | `@keyword.control`          | `keyword.control.effect.wasmos-policy`               |
| `if` / `on`              | `@keyword`                  | `keyword.control.conditional.wasmos-policy`          |
| `and` / `or` / `not`     | `@keyword.operator`         | `keyword.operator.logical.wasmos-policy`             |
| Action namespace         | `@variable`                 | `entity.name.namespace.wasmos-policy`                |
| Action operation         | `@function`                 | `entity.name.function.wasmos-policy`                 |
| Resource variable        | `@variable.parameter`       | `variable.parameter.wasmos-policy`                   |
| Wildcard `*`             | `@operator`                 | `keyword.operator.wildcard.wasmos-policy`            |
| Facet root               | `@type`                     | `entity.name.type.facet.wasmos-policy`               |
| Facet field              | `@variable.member`          | `variable.other.member.wasmos-policy`                |
| `true` / `false`         | `@constant.builtin`         | `constant.language.boolean.wasmos-policy`            |
| String literal           | `@string`                   | `string.quoted.double.wasmos-policy`                 |
| String escape            | `@string.escape`            | `constant.character.escape.wasmos-policy`            |
| Unknown escape           | (parse error in tree-sitter)| `invalid.illegal.unknown-escape.wasmos-policy`       |
| Numeric literal          | `@number`                   | `constant.numeric.wasmos-policy`                     |
| `==` / `!=`              | `@operator`                 | `keyword.operator.comparison.wasmos-policy`          |
| Braces / parens          | `@punctuation.bracket`      | `punctuation.section.block.*` / `punctuation.section.group.*` |
| Dot / comma              | `@punctuation.delimiter`    | `punctuation.accessor.*` / `punctuation.separator.*` |
| Comment                  | `@comment`                  | `comment.line.number-sign.wasmos-policy`             |

The unknown-escape case is the one place the textmate grammar catches
something the tree-sitter grammar treats as a hard parse error (the
Rust parser refuses `\q` and friends per `src/parser.rs`). The textmate
grammar prefers a visual warning over a crash — the runtime still
rejects the file.

## Known limitations

- Textmate grammars are line-oriented + regex-based; unlike the
  tree-sitter grammar, they can't express operator precedence. The
  highlighting is correct at the token level but doesn't attempt to
  bracket subexpressions.
- No LSP diagnostics — that's D-017 Phase-3 (see `docs/decisions.md`).
  For now, errors show up when the file loads through
  `wasmos_policy::PolicyProvider::from_source`.

## License

Dual-licensed under Apache-2.0 and MIT — same terms as the workspace.
See [LICENSE](./LICENSE) for details.
