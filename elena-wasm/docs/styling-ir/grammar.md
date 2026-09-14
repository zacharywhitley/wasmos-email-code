# Vela Styling IR — Grammar Spec

**Status:** Phase 1 baseline, 2026-08-05
**Adopted by:** [D-011](../decisions.md#d-011)
**Implemented by:** `crates/wasmos-styling-ir/`
**Referenced from:** [`docs/vela-styling-ir.md`](../vela-styling-ir.md), [`docs/styling-ir/paper-compile.md`](./paper-compile.md)

This is the grammar spec for the IR source syntax. Phase 1's parser (in `crates/wasmos-styling-ir/src/parser.rs`) resolves the TBDs the Phase 0 skeleton flagged; each resolution is captured inline below. The document remains authoritative for the surface — the parser must not diverge from it silently.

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

## Resolved TBDs

Each entry below records the Phase 1 resolution of a TBD the skeleton flagged. The parser implementation lives in `crates/wasmos-styling-ir/src/parser.rs`.

### TBD-1 (resolved): file organisation

Style, theme, and adapter blocks share a single grammar; the parser accepts any combination in any file. Convention: `.style` for style bundles, `.theme` for theme bundles, `.adapter` for adapter bundles. Extension blocks live inside the style block that hosts them.

### TBD-2 (deferred): import syntax

Phase 1's parser did not need cross-file imports (the compiler takes the role catalog and theme in-process). Import syntax is deferred until a first consumer appears.

### TBD-3 (resolved): multi-variant selectors

Only single-clause variant selectors (`[variant=<value>]`) are accepted in Phase 1. Multi-clause selectors (`[variant=primary,size=large]`) are rejected with a parse error naming TBD-3 so implementers can plan for the deferred syntax without breaking on it.

### TBD-4 (resolved): newline significance

Declarations are newline-terminated inside blocks. No semicolons. Extra tokens on the same line as a completed declaration are a parse error. Line-continuation is not supported in Phase 1 — no seed source needed it.

### TBD-5 (resolved): axis name extensibility

The axis set is closed to the eight core axes (`surface`, `content`, `border`, `focus`, `elevation`, `opacity`, `motion`, `interaction`). Unknown axis names are parse errors. Adding a core axis is a design-doc-scale change (touches every backend).

### TBD-6 (resolved): backend-name closed set

The parser accepts any identifier as a backend name, but the CSS backend only interprets `extension web` blocks; every other backend name is silently dropped per the design doc's Extensions section. Adding a first-class new backend is a decision-doc-scale change.

### TBD-7 (resolved): raw-value terminator

Extension-value tokens consume everything to end-of-line, verbatim, stripped of trailing whitespace and trailing `# comment` suffixes. No line-continuation in Phase 1.

### TBD-8 (deferred): token-value form extensibility

The theme parser stores every token value as raw text. Downstream consumers (contrast validator, CSS backend) parse the form they need. This defers the closed set of token-value forms until a backend needs to enforce one.

### TBD-9 (partially resolved): colour-value formats

The contrast validator parses `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(r,g,b)`, `rgba(r,g,b,a)`, and the keyword `transparent`. Other CSS colour forms (`hsl()`, `oklch()`, `currentColor`, `system-*`, ...) are accepted by the parser (they are stored as raw token values) but the contrast validator will report them as unparseable if they land on a contrast-target-role pair. Extended colour forms land through `extension web { css-color ... }`.

### TBD-10 (resolved): shadow-value and font-value shapes

Shadow values are stored raw and passed through the CSS backend as-is (the seed theme's `0 1px 2px rgba(0,0,0,0.06)` shape works verbatim as a CSS `box-shadow` value). Typography bundles are decomposed per field — `typography.<bundle>.family`, `typography.<bundle>.size`, `typography.<bundle>.weight`, `typography.<bundle>.line-height` — rather than a single bundled string.

### Additional Phase 1 clarifications

- **Comments (`# ...`) never begin at the start of a value line.** A `#` immediately after a `=` (theme token) or an axis identifier (state declaration) is always a colour hex literal. Trailing `# comment` suffixes on the same line as a value are supported by the theme parser and stripped from the stored raw value.
- **Selector shape.** A style selector is `<component>.<part>[<variant-clause>]?`. The component name and part name may contain hyphens (matching the component-name terminal). Deeper part paths (e.g. `dialog.footer.button`) are not supported in Phase 1 — nested-part styling belongs to a follow-up design pass.

## Cross-references

- [`docs/vela-styling-ir.md`](../vela-styling-ir.md) — the design proposal. The Syntax section is the informal counterpart to this grammar.
- [`docs/styling-ir/paper-compile.md`](./paper-compile.md) — the paper compile that walks a style block through the resolver. Every example there conforms to this grammar's terminal boundaries.
- [`docs/styling-ir/roles.md`](./roles.md) — the role catalog cited by `<role-id>` productions.
- [`docs/decisions.md#d-011`](../decisions.md#d-011) — the decision that adopts this grammar as the going-in Phase 1 target.
