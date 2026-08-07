# tree-sitter-wasmos-policy

Tree-sitter grammar for the Vela [wasmos-policy](../../crates/wasmos-policy/)
DSL. Covers the full D-017 Phase-2 syntax (Phase-1 grammar core plus
per-policy versioning, `import` of shared predicate libraries, richer
wildcards, and temporal caveats). Every Phase-1 source parses unchanged
under the Phase-2 productions.

Sibling artifact: [`../vscode-wasmos-policy/`](../vscode-wasmos-policy/)
ships the textmate grammar + VSCode extension. Both grammars cover the
same source language; keep them in step when the DSL evolves.

## Grammar coverage

Every construct in the [Phase-2 grammar summary](../../crates/wasmos-policy/README.md#grammar-phase-2-summary)
is covered:

- `policy "<name>" ('version' "<semver>")? { ... }` header + brace-delimited body
- `import "<path>" ('as' <alias>)?` at the top of the policy body
- `allow` / `deny` effects
- action spec: `<namespace>.<operation>(<resource>)` with `*` wildcard permitted in every slot
- optional `if <expr>` / `on <expr>` / `until <temporal>` / `while <expr>` clauses in any order on the same rule
- temporal operands: RFC3339 string, duration literal (`24h`, `30m`, `1d`, `2w`, `10s`), or facet access
- expressions: `==`, `!=`, `and`, `or`, `not`, parenthesized grouping
- facet access: `principal.*`, `resource.*`, `action.*`, `context.*`
- predicate references: `<alias>.<name>` (leading ident is anything other than a facet name)
- literals: strings with `\n`, `\t`, `\"`, `\\` escapes; integer + decimal numbers; `true` / `false`
- `#`-to-end-of-line comments

Precedence order (matching `src/parser.rs` recursive-descent):
`primary > comparison > not > and > or`. Concretely, `not X == Y`
parses as `not (X == Y)`.

## Build + test

```sh
npm install
npx tree-sitter generate    # regenerate src/parser.c from grammar.js
npx tree-sitter test        # run corpus tests under test/corpus/
```

Parse an individual file:

```sh
npx tree-sitter parse ../../crates/wasmos-policy/examples/policy/document-editor.policy
```

## Corpus

The `test/corpus/` directory holds 53 corpus test cases across:

- `policy_header.txt` — empty body, escaped policy names
- `rules_simple.txt` — bare allow / deny / wildcard / multiple rules
- `conditions.txt` — `if` / `on` clauses, `!=` comparison, combined clauses
- `expressions.txt` — `or`, `and`, `not`, parenthesized precedence
- `facets.txt` — `principal`, `resource`, `action`, `context` roots
- `literals.txt` — booleans, numbers, string escapes
- `comments.txt` — top-of-file, between-rules, trailing
- `edge_cases.txt` — facet-to-facet compare, double negation, wildcard + parens, snake_case identifiers
- `document_editor.txt` — the Phase-1 README golden example
- `phase2_versioning.txt` — `version "<semver>"` on the policy header
- `phase2_imports.txt` — `import` with / without `as`, multiple imports, imports + version together
- `phase2_wildcards.txt` — operation-slot, resource-slot, all-three-slots wildcards
- `phase2_temporal.txt` — `until` (RFC3339 / duration / facet), `while`, combined `if` + `until` + `while`
- `phase2_predicates.txt` — `<alias>.<name>` predicate references in various expression positions
- `phase2_negatives.txt` — ERROR-node shapes for known-bad Phase-2 syntax (version-not-a-string, import-not-a-string, until-with-a-bare-number)

## Consume from an editor

### Neovim (nvim-treesitter)

Register a custom parser in your Lua config:

```lua
local parser_config = require('nvim-treesitter.parsers').get_parser_configs()
parser_config.wasmos_policy = {
  install_info = {
    url = 'path/or/git/url/to/tree-sitter-wasmos-policy',
    files = { 'src/parser.c' },
    branch = 'main',
  },
  filetype = 'policy',
}

vim.filetype.add({
  extension = { policy = 'wasmos_policy' },
})
```

Then `:TSInstall wasmos_policy` and copy `queries/highlights.scm` into
`~/.config/nvim/queries/wasmos_policy/highlights.scm`.

### Zed

Ship as a Zed extension with `extension.toml` pointing at this grammar
directory and the `queries/` dir; Zed picks up highlights automatically.

### Emacs (tree-sitter-langs)

Register via `treesit-language-source-alist`:

```elisp
(add-to-list 'treesit-language-source-alist
             '(wasmos-policy "path/or/git/url/to/tree-sitter-wasmos-policy"))
```

### Node.js consumers

```js
const Parser = require('tree-sitter');
const WasmOSPolicy = require('tree-sitter-wasmos-policy');
const parser = new Parser();
parser.setLanguage(WasmOSPolicy);
const tree = parser.parse(source);
```

## Highlight scopes

`queries/highlights.scm` maps AST nodes to standard tree-sitter
highlight groups: `@keyword`, `@keyword.control`, `@keyword.operator`,
`@keyword.import`, `@type`, `@function`, `@function.call`, `@namespace`,
`@variable`, `@variable.member`, `@variable.parameter`,
`@constant.builtin`, `@string`, `@string.escape`,
`@string.special.import`, `@number`, `@operator`,
`@punctuation.bracket`, `@punctuation.delimiter`, `@comment`.

The Phase-2 additions:
- `@keyword.control` covers `until` / `while` (temporal caveats) alongside `allow` / `deny`.
- `@keyword.import` covers `version`, `import`, `as`.
- `@namespace` covers the alias in `<alias>.<name>` predicate references and the alias in `import "<path>" as <alias>`.
- `@function.call` covers the tail `<name>` of a predicate reference.
- `@string.special.import` covers the `"<path>"` literal in an `import` statement.
- `@number` also covers duration literals (`24h`, `30m`, ...).

## License

Dual-licensed under Apache-2.0 and MIT — same terms as the workspace.
