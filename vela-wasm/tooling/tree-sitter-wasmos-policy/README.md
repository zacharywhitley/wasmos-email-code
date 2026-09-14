# tree-sitter-wasmos-policy

Tree-sitter grammar for the Vela [wasmos-policy](../../crates/wasmos-policy/)
DSL. Covers the full D-017 Phase-3 syntax (Phase-1 grammar core plus
Phase-2's per-policy versioning, `import` of shared predicate libraries,
richer wildcards, and temporal caveats plus Phase-3's indexed facet
access with facet-key wildcards and predicate references with
arguments). Every Phase-1 / Phase-2 source parses unchanged under the
Phase-3 productions.

Sibling artifact: [`../vscode-wasmos-policy/`](../vscode-wasmos-policy/)
ships the textmate grammar + VSCode extension. Both grammars cover the
same source language; keep them in step when the DSL evolves.

## Grammar coverage

Every construct in the [Phase-3 grammar summary](../../crates/wasmos-policy/README.md#grammar-phase-3-summary)
is covered:

- `policy "<name>" ('version' "<semver>")? { ... }` header + brace-delimited body
- `import "<path>" ('as' <alias>)?` at the top of the policy body
- `allow` / `deny` effects
- action spec: `<namespace>.<operation>(<resource>)` with `*` wildcard permitted in every slot
- optional `if <expr>` / `on <expr>` / `until <temporal>` / `while <expr>` clauses in any order on the same rule
- temporal operands: RFC3339 string, duration literal (`24h`, `30m`, `1d`, `2w`, `10s`), or facet access
- expressions: `==`, `!=`, `and`, `or`, `not`, parenthesized grouping
- facet access: `principal.*`, `resource.*`, `action.*`, `context.*`
- **indexed facet access (Phase-3):** `<facet>.<field>["<key>"]` — the special key `"*"` decodes to a wildcard marker at compile time
- predicate references: `<alias>.<name>` (leading ident is anything other than a facet name)
- **predicate reference arguments (Phase-3):** optional `<alias>.<name>(<expr>, <expr>, ...)` — zero-arg calls parse both with and without parens (mirrors `src/parser.rs`)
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

The `test/corpus/` directory holds 79 corpus test cases across:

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
- `phase3_indexed.txt` — indexed facet access: exact URI key, wildcard `["*"]` key, empty-string key, on every facet root, composed via `and` / `or`, negated by `not`, with escapes in the key string
- `phase3_predicate_args.txt` — predicate references with arguments: single facet arg, three positional args of mixed types, empty parens (zero-arg-with-parens), no parens (Phase-2 backwards compat), indexed-facet arg, nested predicate arg, literal args, comparison arg, composed via `and` / `or`, gated by `until` / `while`, negated by `not`, inside a `while` clause
- `phase3_negatives.txt` — ERROR-node shapes for known-bad Phase-3 syntax (bare-identifier index key, unterminated bracket, trailing comma in arg list, index on a bare identifier, unterminated arg list)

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
`@constant.builtin`, `@string`, `@string.special`,
`@string.special.import`, `@string.escape`, `@number`, `@operator`,
`@punctuation.bracket`, `@punctuation.delimiter`, `@comment`.

The Phase-2 additions:
- `@keyword.control` covers `until` / `while` (temporal caveats) alongside `allow` / `deny`.
- `@keyword.import` covers `version`, `import`, `as`.
- `@namespace` covers the alias in `<alias>.<name>` predicate references and the alias in `import "<path>" as <alias>`.
- `@function.call` covers the tail `<name>` of a predicate reference.
- `@string.special.import` covers the `"<path>"` literal in an `import` statement.
- `@number` also covers duration literals (`24h`, `30m`, ...).

The Phase-3 additions:
- `@punctuation.bracket` now also covers `[` / `]` for indexed facet access.
- `@punctuation.delimiter` now also covers `,` for predicate argument lists.
- `@string.special` covers the bracketed key in `<facet>.<field>["<key>"]` — visually distinguishes composite index keys from ordinary string literals.
- Predicate argument-list content inherits the scopes of its inner expression shape: a `facet_access` arg keeps `@type` + `@variable.member`, a nested `predicate_ref` arg keeps `@namespace` + `@function.call`, a literal keeps `@string` / `@number` / `@constant.builtin`.

## License

Dual-licensed under Apache-2.0 and MIT — same terms as the workspace.
