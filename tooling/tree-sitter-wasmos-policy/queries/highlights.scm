; Tree-sitter highlight queries for the Vela wasmos-policy DSL.
;
; Standard highlight groups (Nvim / Zed / Helix / Emacs / Neovim):
;   @keyword          — reserved words that steer control (`policy`, `if`, `on`, `and`, `or`, `not`)
;   @keyword.control  — decision effect (`allow`, `deny`)
;   @type             — facet roots (`principal`, `resource`, `action`, `context`)
;   @function         — action operation (`read` / `write` / ...) — the "verb" of the rule
;   @variable         — bindings (namespace ident, resource variable name)
;   @variable.member  — facet field name (post-`.`)
;   @constant.builtin — literals `true` / `false`
;   @string           — string literal body
;   @string.escape    — `\n`, `\t`, `\"`, `\\`
;   @number           — numeric literal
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
; Literals
; ---------------------------------------------------------------

(boolean) @constant.builtin

(string) @string
(string_escape) @string.escape

(number) @number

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
