/**
 * @file Tree-sitter grammar for the Vela wasmos-policy DSL.
 * @author Vela
 * @license MIT OR Apache-2.0
 *
 * Targets D-017 Phase-2 syntax (see crates/wasmos-policy/README.md).
 * Phase-1 shipped 2026-08-07 (grammar core + parser + compiler +
 * runtime). Phase-2 shipped the same day (per-policy versioning,
 * `import` of shared predicate libraries, richer wildcards, temporal
 * caveats). This grammar covers both — every Phase-1 source parses
 * unchanged under the Phase-2 productions below.
 *
 * Reference grammar (from the crate README):
 *
 *   policy       ::= 'policy' STRING ('version' STRING)? '{' import* rule* '}'
 *   import       ::= 'import' STRING ('as' IDENT)?
 *   rule         ::= effect action_spec (
 *                       ('if' expr)
 *                     | ('on' expr)
 *                     | ('until' temporal)
 *                     | ('while' expr)
 *                   )*
 *   effect       ::= 'allow' | 'deny'
 *   action_spec  ::= (IDENT | '*') '.' (IDENT | '*') '(' (IDENT | '*') ')'
 *   temporal     ::= STRING | DURATION_LITERAL | facet_access
 *   expr         ::= facet_access | predicate_ref | comparison
 *                  | expr ('and' | 'or') expr
 *                  | 'not' expr
 *                  | '(' expr ')'
 *                  | literal
 *   comparison   ::= expr ('==' | '!=') expr
 *   facet_access ::= ('principal' | 'resource' | 'action' | 'context') '.' IDENT
 *   predicate_ref ::= IDENT '.' IDENT           # leading IDENT is not a facet name
 *   DURATION_LITERAL ::= INT ('s' | 'm' | 'h' | 'd' | 'w')
 *
 * Precedence (matching src/parser.rs): or < and < not < comparison < primary.
 */

/// <reference types="tree-sitter-cli/dsl" />
// @ts-check

module.exports = grammar({
  name: 'wasmos_policy',

  extras: $ => [
    /\s/,
    $.comment,
  ],

  word: $ => $.identifier,

  // Precedence order (highest first) matches src/parser.rs recursive-
  // descent: primary > comparison > not > and > or.
  //
  // Concretely: `not resource.locked == false` parses as
  //   `not (resource.locked == false)`
  // — `not` binds looser than `==`, so the comparison happens first
  // and the negation wraps its result.
  precedences: $ => [
    ['compare', 'unary_not', 'and', 'or'],
  ],

  rules: {
    source_file: $ => $.policy,

    // ---------------------------------------------------------------
    // Top-level policy
    // ---------------------------------------------------------------

    policy: $ => seq(
      'policy',
      field('name', $.string),
      optional(field('version', $.version_clause)),
      '{',
      repeat(field('import', $.import_statement)),
      repeat($.rule),
      '}',
    ),

    // Phase-2: `version "<semver>"` immediately after the policy name.
    // The runtime treats this as metadata only (no semver-range
    // enforcement) — see `PolicyProvider::version()`.
    version_clause: $ => seq(
      'version',
      field('value', $.string),
    ),

    // Phase-2: `import "<path>" ('as' <alias>)?`. Imports must precede
    // rules within the policy body. Alias defaults to the trailing
    // `/`-separated segment of the path when the `as` clause is
    // omitted.
    import_statement: $ => seq(
      'import',
      field('path', $.string),
      optional(seq(
        'as',
        field('alias', $.identifier),
      )),
    ),

    // ---------------------------------------------------------------
    // Rule
    // ---------------------------------------------------------------

    rule: $ => seq(
      field('effect', $.effect),
      field('action', $.action_spec),
      repeat(field('clause', $._rule_clause)),
    ),

    effect: $ => choice('allow', 'deny'),

    // Phase-2: `*` may appear in ANY of the three action slots
    // (namespace, operation, resource variable). Phase-1 accepted `*`
    // only in the namespace slot.
    action_spec: $ => seq(
      field('namespace', choice($.identifier, $.wildcard)),
      '.',
      field('operation', choice($.identifier, $.wildcard)),
      '(',
      field('resource', choice($.identifier, $.wildcard)),
      ')',
    ),

    wildcard: $ => '*',

    // Hidden aggregate — collapses in the parse tree so `clause:`
    // fields still show the concrete kind of clause directly.
    _rule_clause: $ => choice(
      $.condition_clause,
      $.until_clause,
      $.while_clause,
    ),

    condition_clause: $ => seq(
      field('kind', choice('if', 'on')),
      field('predicate', $._expression),
    ),

    // Phase-2: `until <STRING | DURATION | facet_access>`. The runtime
    // encodes the source-form choice via the `vela:policy-until`
    // caveat (`rfc3339:...`, `duration:<secs>`, or `facet:...`).
    until_clause: $ => seq(
      'until',
      field('deadline', choice($.string, $.duration, $.facet_access)),
    ),

    // Phase-2: `while <expr>` — per-request predicate gate. Deny-
    // overrides-allow precedence still holds around this caveat.
    while_clause: $ => seq(
      'while',
      field('predicate', $._expression),
    ),

    // ---------------------------------------------------------------
    // Expressions
    // ---------------------------------------------------------------

    _expression: $ => choice(
      $.parenthesized_expression,
      $.binary_expression,
      $.unary_expression,
      $.facet_access,
      $.predicate_ref,
      $.string,
      $.number,
      $.boolean,
    ),

    parenthesized_expression: $ => seq(
      '(',
      $._expression,
      ')',
    ),

    binary_expression: $ => choice(
      prec.left('or', seq(
        field('left', $._expression),
        field('operator', 'or'),
        field('right', $._expression),
      )),
      prec.left('and', seq(
        field('left', $._expression),
        field('operator', 'and'),
        field('right', $._expression),
      )),
      prec.left('compare', seq(
        field('left', $._expression),
        field('operator', choice('==', '!=')),
        field('right', $._expression),
      )),
    ),

    unary_expression: $ => prec.right('unary_not', seq(
      field('operator', 'not'),
      field('operand', $._expression),
    )),

    facet_access: $ => seq(
      field('facet', $.facet),
      '.',
      field('field', $.identifier),
    ),

    facet: $ => choice(
      'principal',
      'resource',
      'action',
      'context',
    ),

    // Phase-2: `<alias>.<name>` reference to a registered predicate
    // library. Because `principal` / `resource` / `action` / `context`
    // are reserved keywords (via the `facet` rule + `word: identifier`
    // interaction), those spellings can never satisfy `$.identifier`
    // here, so `facet_access` and `predicate_ref` disambiguate purely
    // on the leading token's lexer class — no parser conflict needed.
    predicate_ref: $ => seq(
      field('alias', $.identifier),
      '.',
      field('name', $.identifier),
    ),

    boolean: $ => choice('true', 'false'),

    // ---------------------------------------------------------------
    // Terminals
    // ---------------------------------------------------------------

    identifier: $ => /[A-Za-z_][A-Za-z0-9_]*/,

    number: $ => /[0-9]+(\.[0-9]+)?/,

    // Phase-2 duration literal: a non-negative integer immediately
    // followed by one of `s | m | h | d | w`. Higher precedence than
    // `number` so `24h` lexes as a single duration token (length 3)
    // rather than `24` (number) + `h` (identifier). The runtime lexer
    // additionally requires the next character to not be an
    // ident-continuation — tree-sitter can't express that without a
    // custom scanner, but the resulting divergence only matters for
    // ill-formed input like `24hours` (which the runtime rejects too;
    // only the error location differs).
    duration: $ => token(prec(1, /[0-9]+[smhdw]/)),

    string: $ => seq(
      '"',
      repeat(choice(
        $.string_escape,
        $.string_content,
      )),
      '"',
    ),

    string_content: $ => token.immediate(prec(1, /[^"\\\n]+/)),

    string_escape: $ => token.immediate(/\\[nt"\\]/),

    // `#` to end of line.
    comment: $ => token(seq('#', /.*/)),
  },
});
