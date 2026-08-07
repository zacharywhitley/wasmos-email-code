# tree-sitter-wasmos-policy

Tree-sitter grammar for the Vela [wasmos-policy](../../crates/wasmos-policy/)
DSL. Targets the D-017 Phase-1 syntax; Phase-2 constructs
(versioning header, imports, richer wildcards, temporal caveats) land in
a follow-up wave.

Sibling artifact: [`../vscode-wasmos-policy/`](../vscode-wasmos-policy/)
ships the textmate grammar + VSCode extension. Both grammars cover the
same source language; keep them in step when the DSL evolves.

## Grammar coverage (Phase-1)

Every construct in the [7-line grammar summary](../../crates/wasmos-policy/README.md#grammar-7-line-summary)
is covered:

- `policy "<name>" { ... }` header + brace-delimited body
- `allow` / `deny` effects
- action spec: `<namespace>.<operation>(<resource>)` with `*` wildcard in the namespace slot
- optional `if <expr>` / `on <expr>` clauses (both, in either order, on the same rule)
- expressions: `==`, `!=`, `and`, `or`, `not`, parenthesized grouping
- facet access: `principal.*`, `resource.*`, `action.*`, `context.*`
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

The `test/corpus/` directory holds 30 corpus test cases across:

- `policy_header.txt` — empty body, escaped policy names
- `rules_simple.txt` — bare allow / deny / wildcard / multiple rules
- `conditions.txt` — `if` / `on` clauses, `!=` comparison, combined clauses
- `expressions.txt` — `or`, `and`, `not`, parenthesized precedence
- `facets.txt` — `principal`, `resource`, `action`, `context` roots
- `literals.txt` — booleans, numbers, string escapes
- `comments.txt` — top-of-file, between-rules, trailing
- `edge_cases.txt` — facet-to-facet compare, double negation, wildcard + parens, snake_case identifiers
- `document_editor.txt` — the full README golden example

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
`@type`, `@function`, `@variable`, `@variable.member`,
`@variable.parameter`, `@constant.builtin`, `@string`, `@string.escape`,
`@number`, `@operator`, `@punctuation.bracket`,
`@punctuation.delimiter`, `@comment`.

## License

Dual-licensed under Apache-2.0 and MIT — same terms as the workspace.
