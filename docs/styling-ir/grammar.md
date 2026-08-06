# Vela Styling IR — Grammar Spec (Skeleton)

**Status:** skeleton, 2026-08-05
**Adopted by:** [D-011](../decisions.md#d-011--formal-adoption-of-the-vela-styling-ir)
**Referenced from:** [`docs/vela-styling-ir.md`](../vela-styling-ir.md), [`docs/styling-ir/paper-compile.md`](./paper-compile.md)

This is the grammar spec for the IR source syntax the design proposal sketches. It is deliberately incomplete — a skeleton, not a finished grammar. The purpose is to give a Phase 1 parser author a clear map of where the terminal boundaries are; unresolved cases are marked `TBD` rather than papered over. The parser gets to resolve them with the design doc's Non-goals in hand, and to update this file as each `TBD` is settled.

Notation is EBNF-flavoured:
- `|` alternation
- `[X]` optional
- `X*` zero-or-more
- `X+` one-or-more
- `"literal"` terminal text
- `<name>` a token defined further down or in the terminals section
- Comments follow `#`

Whitespace is insignificant between tokens except where noted. Block boundaries are `{` and `}`; declaration terminator is the end of line (newline-significant inside blocks — one declaration per line). See [TBD-4](#tbd-4-newline-significance-inside-blocks).

## Top-level structure

An IR source file is a sequence of top-level items:

```
<file>       ::= <top-item>*
<top-item>   ::= <style-block>
              |  <theme-block>            # TBD-1: themes may live in a separate
                                          #        file type; the grammar covers
                                          #        both for now.
              |  <adapter-block>          # third-party adapter mapping
              |  <import>                 # TBD-2: cross-file imports
```

## Style block

The centrepiece: describes how one part of one component renders under one variant/selector.

```
<style-block>    ::= "style" <style-selector> "{" <style-body> "}"

<style-selector> ::= <component-name> "." <part-name> [ "[" <variant-clause> "]" ]

<variant-clause> ::= <attr-name> "=" <string-literal>
                  |  <variant-clause> "," <variant-clause>   # TBD-3

<style-body>     ::= <component-decl>
                     <part-decl>
                     <role-decl>
                     <shape-decl>?
                     <density-decl>?
                     <typography-decl>?
                     <motion-decl>?
                     <state-block>*
                     <extension-block>*
```

Example (from the [paper compile](./paper-compile.md#the-ir-source)):

```
style vela-button.root[variant=primary] {
  component vela-button
  part root
  role action.primary
  shape control
  density normal
  typography body.m

  state default { ... }
  state hover { ... }
}
```

### Header declarations

Each of these appears at most once per style block, at the top:

```
<component-decl>  ::= "component" <component-name>
<part-decl>       ::= "part" <part-name>
<role-decl>       ::= "role" <role-id>
<shape-decl>      ::= "shape" <shape-name>
<density-decl>    ::= "density" <density-name>
<typography-decl> ::= "typography" <typography-bundle-name>
<motion-decl>     ::= "motion" <motion-class-name>
```

`<component-name>`, `<part-name>`, `<role-id>`, and the axis names are validated at compile time against the component's `list-parts` surface (per D-002/D-011) and the [role catalog](./roles.md). See [Compiler-validation section](../vela-styling-ir.md) of the design doc.

## State block

```
<state-block>   ::= "state" <state-name> "{" <state-body> "}"
<state-body>    ::= <state-decl>*
<state-decl>    ::= <axis-name> <axis-value>
<axis-name>     ::= "surface" | "content" | "border" | "focus"
                 |  "elevation" | "opacity" | "motion" | "interaction"
                 |  <TBD-5>
<axis-value>    ::= <identifier>    # token or role ref; resolution rule below
                 |  <literal>       # per axis-specific reserved literals
```

### Axis-value resolution rule

Per the design doc's Syntax section (established by the [paper compile](./paper-compile.md#gap-1-token-vs-role-references-inside-state-blocks)):

For each `<axis-name>`, the identifier is looked up in this order:

| axis          | primary lookup             | fallback lookup     |
| ------------- | -------------------------- | ------------------- |
| `surface`     | theme `color.*`            | role `surface.*`    |
| `content`     | theme `color.*`            | role `text.*`       |
| `border`      | theme `color.*` OR literal | role `border.*`     |
| `focus`       | theme `color.*`            | role `focus.*`      |
| `elevation`   | theme `elevation.*`        | —                   |
| `opacity`     | theme `opacity.*`          | —                   |
| `motion`      | theme `motion.*`           | —                   |
| `interaction` | literal only               | —                   |

### Reserved literals per axis

Per the design doc's Syntax section (established by the [paper compile](./paper-compile.md#gap-3-literal-keywords-inside-state-blocks)):

```
<literal-border>       ::= "none"
<literal-elevation>    ::= "none"
<literal-interaction>  ::= "blocked" | "allowed"
```

Any identifier on the corresponding axis that isn't in the reserved-literal list is looked up as a token or role per the resolution rule above.

### State names

The state vocabulary is closed:

```
<state-name> ::= "default" | "hover" | "active" | "focus"
              |  "focus-visible" | "disabled" | "selected"
              |  "invalid" | "loading" | "dragging"
```

Any other identifier is a compile error. Extending this vocabulary requires a decision-doc-scale change, not a routine PR (per the design doc's Semantic-roles section paragraph on state extension).

### State composition (paragraph, not grammar)

State composition order is fixed at `default → hover → active → focus-visible → disabled`, LAST wins per property. `disabled` always wins. The grammar does not encode this — it is a resolver rule. See the design doc's Resolution-function section and the [paper compile](./paper-compile.md#gap-4-state-composition-order).

## Extension block

Platform-specific escape hatches. The core stays portable; extensions carry backend-specific values.

```
<extension-block> ::= "extension" <backend-name> "{" <extension-body> "}"
<extension-body>  ::= <extension-decl>*
<extension-decl>  ::= <extension-key> <extension-value>
<backend-name>    ::= "web" | "native" | "terminal" | "pdf" | "ssr" | <TBD-6>
<extension-key>   ::= <identifier> [ "." <identifier> ]*
<extension-value> ::= <raw-value>   # opaque to the core; the backend validates
```

Missing an extension for the active backend is silent-drop (per the design doc's Extensions section). Extension-key validation is delegated to the backend's own schema.

Example (from the design proposal):

```
extension web {
  css-property backdrop-filter blur(12px)
  css-property will-change transform
}
```

Note: `css-property` here is a two-token key that names the CSS property; the parser treats everything after the second identifier as `<raw-value>` per [TBD-7](#tbd-7-raw-value-terminator).

## Theme block

Themes are pure data. No component names, no role names, no state names.

```
<theme-block>  ::= "theme" <theme-name> "{" <theme-body> "}"
<theme-body>   ::= <token-decl>*
<token-decl>   ::= <token-name> "=" <token-value>
<token-name>   ::= <identifier> [ "." <identifier> ]*
<token-value>  ::= <colour-value>
                |  <length-value>
                |  <duration-value>
                |  <shadow-value>
                |  <font-value>
                |  <opacity-value>
                |  <number-value>
                |  <string-value>
                |  <TBD-8>
```

The token-value alternatives are enumerated per the design doc's Token-layer section; each has a well-known syntax the theme parser recognises. Adding a token-value form is a design-doc-scale change (it affects every backend's ability to consume the theme).

## Adapter block

Third-party component libraries mapped onto Vela roles. Per the design doc's Third-party-adapters section.

```
<adapter-block>  ::= "adapter" <adapter-name> "{" <adapter-body> "}"
<adapter-body>   ::= <map-block>*
<map-block>      ::= "map" <foreign-tag> "{" <map-body> "}"
<map-body>       ::= <map-decl>*
<map-decl>       ::= <foreign-part-ref> "->" <vela-part-ref>
<foreign-part-ref> ::= "part::" <identifier>
<vela-part-ref>    ::= <component-name> "." <part-name>
```

Example (from the design proposal):

```
adapter shoelace {
  map sl-button {
    part::base   -> button.root
    part::label  -> button.label
    part::prefix -> button.icon
  }
}
```

## Terminals

Small tokens the higher-level rules refer to. Every terminal is a plain-ASCII lexer match with no context sensitivity.

```
<identifier>       ::= [a-zA-Z] [a-zA-Z0-9_-]*
<role-id>          ::= <identifier> [ "." <identifier> ]+
<component-name>   ::= <identifier> [ "-" <identifier> ]*
<part-name>        ::= <identifier> [ "-" <identifier> ]*
<attr-name>        ::= <identifier> [ "-" <identifier> ]*
<theme-name>       ::= <identifier>
<backend-name>     ::= <identifier>
<adapter-name>     ::= <identifier>
<foreign-tag>      ::= <identifier> [ "-" <identifier> ]*
<shape-name>       ::= "square" | "rounded" | "control" | "pill" | "circle"
<density-name>     ::= "compact" | "normal" | "comfortable"
<motion-class-name>::= "none" | "standard" | "emphasized" | "reduced"
<typography-bundle-name> ::= <identifier> [ "." <identifier> ]+
                             # e.g. "body.m", "heading.xl"

<string-literal>   ::= '"' <string-body> '"'
<string-body>      ::= (any character except unescaped ")*

<colour-value>     ::= "#" [0-9a-fA-F]{3,8}
                    |  "rgb(" ... ")"
                    |  "rgba(" ... ")"
                    |  "transparent"
                    |  <TBD-9>
<length-value>     ::= <number> ("px" | "rem" | "em" | "%")
<duration-value>   ::= <number> ("ms" | "s")
<opacity-value>    ::= <number>                     # 0..1
<number-value>     ::= <number>
<number>           ::= [0-9]+ [ "." [0-9]+ ]

<shadow-value>     ::= <TBD-10>
<font-value>       ::= <TBD-10>
<string-value>     ::= <string-literal>
<raw-value>        ::= (until axis-value terminator, see TBD-7)
```

## Unresolved cases

The `TBD` marks below name places where the grammar is deliberately underspecified. A Phase 1 parser author resolves them by picking a shape, implementing it, and updating this file to remove the `TBD`.

### TBD-1: file organisation

The design doc puts style rules, themes, adapters, and extensions in the same syntactic family but doesn't say whether they share files or split across `.style` / `.theme` / `.adapter` files. Both shapes work; the grammar is agnostic. Recommendation: pick the multi-file split; a `.style` file for style blocks, a `.theme` file for theme blocks, a `.adapter` file for adapter blocks. Extension blocks live inside the style block that hosts them.

### TBD-2: import syntax

Cross-file references (a style block in file A that refers to a role catalog shipped as file B) need an import surface. Not specified today. Recommendation: WIT-adjacent `use <path>` statement at the top of the file. Deferred until Phase 1's parser needs it.

### TBD-3: multi-variant selectors

`style vela-button.root[variant=primary,size=large]` is a plausible surface but not sketched in the design proposal. If shipped, the semantics are AND (all clauses must match). If NOT shipped, consumers name a distinct style block per variant combination. Phase 1's `<vela-button>` MVP has only `variant=<name>`, so this can wait.

### TBD-4: newline significance inside blocks

One declaration per line is what every example in the design doc shows, but a semicolon terminator or a purely-braces model would also work. Recommendation: newline-terminated declarations, no semicolons. Line continuation with `\` at end-of-line for long declarations. Matches how humans read the examples.

### TBD-5: axis name extensibility

The core axes (`surface`, `content`, `border`, `focus`, `elevation`, `opacity`, `motion`, `interaction`) are the ones the paper compile touches. Whether new axes (`padding`, `margin`, `gap`) can be added without a compiler change is undecided. Recommendation: keep the axis set closed in the core; escape-hatch new axes through `extension` blocks. Adding a core axis is a design-doc-scale change (touches every backend).

### TBD-6: backend-name closed set

The design doc names five backends (web, native, terminal, pdf, ssr). Whether third parties can add their own backend names inside `extension` blocks — and if so, how the compiler distinguishes an unknown backend from a typo — is undecided. Recommendation: closed set enforced by the compiler; adding a backend is a decision-doc-scale change (a new backend is a new deliverable, not a userland extension).

### TBD-7: raw-value terminator

Inside an `extension` block, an `<extension-decl>` is `<extension-key> <extension-value>`. The extension-value is opaque to the core, but the parser still needs to know where it ends. Recommendation: extension-value consumes everything to end-of-line (newline-terminated). Line continuation `\` at end-of-line for values that need it. See TBD-4.

### TBD-8: token-value form extensibility

The token-value form list (colour, length, duration, shadow, font, opacity, number, string) is what the seed theme uses. If a token needs a new value form (e.g. a `<gradient-value>` for background gradients), it goes here. Recommendation: gradient values are extension-only in Phase 1 — the core stays portable to non-CSS backends that can't express gradients. Adding a core token-value form is a design-doc-scale change.

### TBD-9: colour-value formats

CSS colour syntax is unbounded (`hsl()`, `oklch()`, `color-mix()`, named colours, `currentColor`, `system-*`). The grammar-skeleton lists only the forms the seed theme uses. Recommendation: pick a specific closed subset that covers 95% of real themes (`#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`, `transparent`), reject everything else at the theme-parser level. Extended colour forms land through `extension web { css-color <raw> }`.

### TBD-10: shadow-value and font-value shapes

`elevation.raised = 0 1px 2px rgba(0,0,0,0.06)` is a shorthand shadow syntax; the theme parser needs a specific grammar. Same for `typography.body.m.* = ...` — bundle notation is used in the design doc's examples but not spec'd. Recommendation: shadow-value is the CSS `box-shadow` value grammar (accepting the common four-value form + comma-separated stacks); font-value is a per-field decomposition (`typography.<bundle>.family`, `typography.<bundle>.size`, `typography.<bundle>.weight`, `typography.<bundle>.line-height`) rather than a single bundled string.

## Cross-references

- [`docs/vela-styling-ir.md`](../vela-styling-ir.md) — the design proposal. The Syntax section is the informal counterpart to this grammar.
- [`docs/styling-ir/paper-compile.md`](./paper-compile.md) — the paper compile that walks a style block through the resolver. Every example there conforms to this grammar's terminal boundaries.
- [`docs/styling-ir/roles.md`](./roles.md) — the role catalog cited by `<role-id>` productions.
- [`docs/decisions.md#d-011`](../decisions.md#d-011--formal-adoption-of-the-vela-styling-ir) — the decision that adopts this grammar as the going-in Phase 1 target.
