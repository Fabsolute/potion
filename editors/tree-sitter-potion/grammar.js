/**
 * Tree-sitter grammar for Potion (v0.1).
 * Mirrors src/parser.rs of the compiler: precedence climbing, all binary
 * operators left-associative.
 */

const PREC = {
  or: 1,
  and: 2,
  equality: 3,
  compare: 4,
  additive: 5,
  multiplicative: 6,
  unary: 7,
  call: 8,
};

module.exports = grammar({
  name: 'potion',

  extras: $ => [/\s/, $.comment],

  word: $ => $.identifier,

  rules: {
    source_file: $ => seq(
      optional($.namespace_declaration),
      repeat($.use_declaration),
      repeat(choice($.module_declaration, $.extern_module)),
    ),

    // `namespace System.Text;`: the module's full name is System.Text.Format.
    namespace_declaration: $ => seq('namespace', field('path', $.path), ';'),

    // `use System;`: `Math.square` may mean System.Math.square.
    use_declaration: $ => seq('use', field('path', $.path), ';'),

    path: $ => seq($.identifier, repeat(seq('.', $.identifier))),

    // Declarations of Erlang/Elixir functions callable as `math.sqrt(x)`.
    extern_module: $ => seq(
      'extern',
      optional(field('elixir', $.elixir)),
      'module',
      // `Date.Range` (Elixir only); without `as`, code uses the last segment.
      field('name', choice($.identifier, $.dotted_name)),
      // `extern module math as Math`: only the alias is usable in code.
      optional(seq('as', field('alias', $.identifier))),
      field('body', $.extern_body),
    ),

    dotted_name: $ => seq($.identifier, repeat1(seq('.', $.identifier))),

    // Contextual: only a keyword right after `extern`.
    elixir: _ => 'elixir',

    extern_body: $ => seq('{', repeat($.extern_function), '}'),

    extern_function: $ => seq(
      // `export`: shared with every file of the project.
      optional(field('visibility', $.visibility)),
      optional(field('unchecked', $.unchecked)),
      'function',
      // The real Erlang/Elixir name; `encode!` / `leap_year?` need an alias.
      field('name', choice($.identifier, $.elixir_name)),
      optional(seq('as', field('alias', $.identifier))),
      field('parameters', $.parameter_list),
      optional(seq(':', field('return_type', $.type))),
      ';',
    ),

    // Elixir function names ending in `?` or `!` (extern declarations only).
    elixir_name: _ => token(prec(1, /[A-Za-z_][A-Za-z0-9_]*[?!]/)),

    // The return value of an unchecked extern is not type-checked at runtime.
    unchecked: _ => 'unchecked',

    module_declaration: $ => seq(
      // A pure module makes all of its functions pure.
      optional(field('purity', $.pure)),
      'module',
      field('name', $.identifier),
      field('body', $.module_body),
    ),

    module_body: $ => seq('{', repeat($.function_declaration), '}'),

    function_declaration: $ => seq(
      optional(field('visibility', $.visibility)),
      optional(field('purity', $.pure)),
      'function',
      field('name', $.identifier),
      field('parameters', $.parameter_list),
      // No return type means `void`.
      optional(seq(':', field('return_type', $.type))),
      field('body', $.block),
    ),

    // Only exported functions are visible outside the module.
    visibility: _ => 'export',

    // Pure functions may only call pure functions (compiled to a Rust NIF).
    pure: _ => 'pure',

    parameter_list: $ => seq('(', commaSep($.parameter), ')'),

    parameter: $ => seq(field('name', $.identifier), ':', field('type', $.type)),

    // Types: int, int64, float, bool, void, atom, string, list<T>.
    type: $ => choice($.identifier, $.generic_type),

    generic_type: $ => seq(
      field('name', $.identifier),
      '<',
      field('argument', $.type),
      '>',
    ),

    block: $ => seq('{', repeat($._statement), '}'),

    _statement: $ => choice(
      $.let_statement,
      $.return_statement,
      $.if_statement,
      $.expression_statement,
    ),

    let_statement: $ => seq(
      'let',
      field('name', $.identifier),
      optional(seq(':', field('type', $.type))),
      '=',
      field('value', $._expression),
      ';',
    ),

    return_statement: $ => seq('return', optional(field('value', $._expression)), ';'),

    if_statement: $ => seq(
      'if',
      field('condition', $._expression),
      field('consequence', $.block),
      optional(field('alternative', $.else_clause)),
    ),

    else_clause: $ => seq('else', choice($.block, $.if_statement)),

    expression_statement: $ => seq($._expression, ';'),

    _expression: $ => choice(
      $.binary_expression,
      $.unary_expression,
      $.cast_expression,
      $.call_expression,
      $.parenthesized_expression,
      $.identifier,
      $.integer,
      $.float,
      $.boolean,
      $.atom,
      $.string,
      $.list,
    ),

    binary_expression: $ => {
      const table = [
        [PREC.or, '||'],
        [PREC.and, '&&'],
        [PREC.equality, choice('==', '!=')],
        [PREC.compare, choice('<', '<=', '>', '>=')],
        [PREC.additive, choice('+', '-')],
        [PREC.multiplicative, choice('*', '/', '%')],
      ];
      return choice(...table.map(([p, op]) => prec.left(p, seq(
        field('left', $._expression),
        field('operator', op),
        field('right', $._expression),
      ))));
    },

    unary_expression: $ => prec(PREC.unary, seq(
      field('operator', choice('-', '!')),
      field('operand', $._expression),
    )),

    // `(int) x`, `(float) n`: a prefix operator binding like unary minus.
    // bool/void are accepted here so that the compiler reports them.
    cast_expression: $ => prec(PREC.unary, seq(
      '(',
      field('type', alias(choice('int', 'int64', 'float', 'bool', 'void'), $.type)),
      ')',
      field('value', $._expression),
    )),

    call_expression: $ => prec(PREC.call, seq(
      field('function', choice($.identifier, $.remote_function)),
      field('arguments', $.argument_list),
    )),

    // `Geometry.area` in `Geometry.area(3, 4)`: an exported function of
    // another module (Geometry.potion).
    // `System.Math.cube`: every segment but the last is a `module` field.
    remote_function: $ => seq(
      repeat1(seq(field('module', $.identifier), '.')),
      field('name', $.identifier),
    ),

    argument_list: $ => seq('(', commaSep($._expression), ')'),

    parenthesized_expression: $ => seq('(', $._expression, ')'),

    identifier: _ => /[A-Za-z_][A-Za-z0-9_]*/,

    integer: _ => /[0-9]+/,

    // A float needs digits on both sides of the dot; an exponent is only
    // allowed after a fraction (same as the compiler's lexer).
    float: _ => token(/[0-9]+\.[0-9]+([eE][+-]?[0-9]+)?/),

    boolean: _ => choice('true', 'false'),

    // `:ok`, `:"two words"`
    atom: _ => token(seq(':', choice(
      /[A-Za-z_][A-Za-z0-9_]*/,
      /"([^"\\\n]|\\.)*"/,
    ))),

    string: $ => seq(
      '"',
      repeat(choice($.string_content, $.escape_sequence)),
      token.immediate('"'),
    ),

    string_content: _ => token.immediate(prec(1, /[^"\\\n]+/)),

    escape_sequence: _ => token.immediate(/\\[ntr0\\"]/),

    list: $ => seq('[', commaSep($._expression), optional(','), ']'),

    comment: _ => token(seq('//', /[^\n]*/)),
  },
});

function commaSep(rule) {
  return optional(seq(rule, repeat(seq(',', rule))));
}
