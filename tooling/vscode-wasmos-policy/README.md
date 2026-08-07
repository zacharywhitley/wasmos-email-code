# vscode-wasmos-policy

VSCode extension + textmate bundle for the Vela [wasmos-policy](../../crates/wasmos-policy/)
DSL. Covers the full D-017 Phase-2 syntax (Phase-1 core plus per-policy
versioning, `import`, richer wildcards, temporal caveats). Every
Phase-1 source highlights unchanged under the Phase-2 rules.

Sibling artifact: [`../tree-sitter-wasmos-policy/`](../tree-sitter-wasmos-policy/)
ships the tree-sitter grammar for Neovim / Emacs / Zed / etc. Both
grammars cover the same source language; keep them in step when the DSL
evolves.

## Install for local development

1. Open this directory in VSCode: `code tooling/vscode-wasmos-policy/`.
2. Press `F5` — VSCode launches an **Extension Development Host** window
   with the extension loaded.
3. In the new window, open
   `crates/wasmos-policy/examples/policy/document-editor.policy` (Phase-1
   golden) or `document-editor-v2.policy` (Phase-2 golden).
4. Confirm the file is recognized as `wasmos-policy` (bottom-right
   status bar shows the language mode).

Or install the extension globally by copying (or symlinking) this
directory into `~/.vscode/extensions/vela.vscode-wasmos-policy-0.2.0/`
and reloading VSCode.

## Package + install as a .vsix

```sh
npx --yes @vscode/vsce package
code --install-extension vscode-wasmos-policy-0.2.0.vsix
```

Publishing to the VSCode Marketplace is out of scope for the initial
landing (D-017 Phase-2 explicitly ships the source, not marketplace
uploads).

## Example fixtures

The Phase-2 golden [`examples/document-editor-v2.policy`](./examples/document-editor-v2.policy)
is a copy of the crate's `examples/policy/document-editor-v2.policy`;
opening it in the Extension Development Host lets you eyeball every
Phase-2 construct with no path-mangling from the workspace root.

## Manual verification checklist

Verified against both `examples/document-editor-v2.policy` (Phase-2) and
`crates/wasmos-policy/examples/policy/document-editor.policy` (Phase-1)
in the Extension Development Host:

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
- [x] Bracket auto-close: typing `{` inserts `}`; typing `"` inserts `"`.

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
| Predicate ref alias           | `@namespace`                       | `entity.name.namespace.alias.wasmos-policy`          |
| Predicate ref name            | `@function.call`                   | `entity.name.function.predicate.wasmos-policy`       |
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
rejects the file.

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
  bracket subexpressions.
- No LSP diagnostics — that's D-017 Phase-3 (see `docs/decisions.md`).
  For now, errors show up when the file loads through
  `wasmos_policy::PolicyProvider::from_source`.

## License

Dual-licensed under Apache-2.0 and MIT — same terms as the workspace.
See [LICENSE](./LICENSE) for details.
