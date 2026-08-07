/**
 * @file Tree-sitter grammar for the Vela wasmos-policy DSL.
 * @author Vela
 * @license MIT OR Apache-2.0
 *
 * Targets D-017 Phase-1 syntax (see crates/wasmos-policy/README.md).
 * Phase-2 constructs (versioning headers, imports, richer wildcards,
 * temporal caveats) land in a follow-up wave when the sibling
 * grammar-extension PR merges.
 *
 * Reference grammar (from the crate README):
 *
 *   policy       ::= 'policy' STRING '{' rule* '}'
 *   rule         ::= effect action_spec ('if' expr)? ('on' expr)?
 *   effect       ::= 'allow' | 'deny'
 *   action_spec  ::= (IDENT | '*') '.' IDENT '(' IDENT ')'
 *   expr         ::= facet_access | comparison
 *                  | expr ('and' | 'or') expr
 *                  | 'not' expr
 *                  | '(' expr ')'
 *                  | literal
 *   comparison   ::= expr ('==' | '!=') expr
 *   facet_access ::= ('principal' | 'resource' | 'action' | 'context') '.' IDENT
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
      '{',
      repeat($.rule),
      '}',
    ),

    // ---------------------------------------------------------------
    // Rule
    // ---------------------------------------------------------------

    rule: $ => seq(
      field('effect', $.effect),
      field('action', $.action_spec),
      repeat(field('clause', $.condition_clause)),
    ),

    effect: $ => choice('allow', 'deny'),

    action_spec: $ => seq(
      field('namespace', choice($.identifier, $.wildcard)),
      '.',
      field('operation', $.identifier),
      '(',
      field('resource', $.identifier),
      ')',
    ),

    wildcard: $ => '*',

    condition_clause: $ => seq(
      field('kind', choice('if', 'on')),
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

    boolean: $ => choice('true', 'false'),

    // ---------------------------------------------------------------
    // Terminals
    // ---------------------------------------------------------------

    identifier: $ => /[A-Za-z_][A-Za-z0-9_]*/,

    number: $ => /[0-9]+(\.[0-9]+)?/,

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
