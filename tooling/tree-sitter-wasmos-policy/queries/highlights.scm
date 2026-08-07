; Tree-sitter highlight queries for the Vela wasmos-policy DSL.
;
; Standard highlight groups (Nvim / Zed / Helix / Emacs / Neovim):
;   @keyword          — reserved words that steer control (`policy`, `if`, `on`, `and`, `or`, `not`)
;   @keyword.control  — decision effect (`allow`, `deny`) + temporal caveats (`until`, `while`)
;   @keyword.import   — import machinery (`import`, `as`, `version`)
;   @type             — facet roots (`principal`, `resource`, `action`, `context`)
;   @function         — action operation (`read` / `write` / ...) — the "verb" of the rule
;   @function.call    — predicate reference name (`roles.is_editor` → `is_editor`)
;   @namespace        — predicate reference alias (`roles.is_editor` → `roles`)
;   @variable         — bindings (namespace ident, resource variable name)
;   @variable.member  — facet field name (post-`.`)
;   @constant.builtin — literals `true` / `false`
;   @string           — string literal body
;   @string.escape    — `\n`, `\t`, `\"`, `\\`
;   @number           — numeric literal + duration literal
;   @operator         — `==`, `!=`, `*` wildcard
;   @punctuation.bracket    — `{`, `}`, `(`, `)`
;   @punctuation.delimiter  — `.`
;   @comment          — `#`-to-EOL

; ---------------------------------------------------------------
; Keywords
; ---------------------------------------------------------------

"policy" @keyword

(effect) @keyword.control

(condition_clause
  kind: _ @keyword)

; D-017 Phase-2 temporal-caveat keywords.
(until_clause "until" @keyword.control)
(while_clause "while" @keyword.control)

; D-017 Phase-2 version + import keywords.
(version_clause "version" @keyword.import)
(import_statement "import" @keyword.import)
(import_statement "as" @keyword.import)

"and" @keyword.operator
"or"  @keyword.operator
"not" @keyword.operator

; ---------------------------------------------------------------
; Action spec — namespace.operation(resource)
; ---------------------------------------------------------------

(action_spec
  namespace: (identifier) @variable)

(action_spec
  operation: (identifier) @function)

(action_spec
  resource: (identifier) @variable.parameter)

(wildcard) @operator

; ---------------------------------------------------------------
; Facet access — principal.role, resource.owner, ...
; ---------------------------------------------------------------

(facet) @type

(facet_access
  field: (identifier) @variable.member)

; ---------------------------------------------------------------
; D-017 Phase-2 predicate references — <alias>.<name>
; ---------------------------------------------------------------

(predicate_ref
  alias: (identifier) @namespace)

(predicate_ref
  name: (identifier) @function.call)

; ---------------------------------------------------------------
; D-017 Phase-2 import statement — path + alias
; ---------------------------------------------------------------

(import_statement
  path: (string) @string.special.import)

(import_statement
  alias: (identifier) @namespace)

; ---------------------------------------------------------------
; Literals
; ---------------------------------------------------------------

(boolean) @constant.builtin

(string) @string
(string_escape) @string.escape

(number) @number

; D-017 Phase-2 duration literal (`24h`, `30m`, `1d`, `2w`, `10s`).
(duration) @number

; ---------------------------------------------------------------
; Operators / punctuation
; ---------------------------------------------------------------

(binary_expression
  operator: _ @operator)

(unary_expression
  operator: _ @keyword.operator)

[ "{" "}" "(" ")" ] @punctuation.bracket

"." @punctuation.delimiter

; ---------------------------------------------------------------
; Comments
; ---------------------------------------------------------------

(comment) @comment
