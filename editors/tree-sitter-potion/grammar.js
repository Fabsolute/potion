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
  // `a ?? b`: tighter than comparisons, looser than `|>`; right-associative.
  fallback: 5,
  pipe: 6,
  // `a | b`, `a ^ b`, `a & b`, `a << n`: tighter than `|>` and comparisons,
  // looser than `+ -`.
  bit_or: 7,
  bit_xor: 8,
  bit_and: 9,
  shift: 10,
  additive: 11,
  multiplicative: 12,
  unary: 13,
  // `f(x)?`; `try f(x)?` is `(try f(x))?`.
  question: 14,
  catch: 15,
  call: 16,
};

module.exports = grammar({
  name: 'potion',

  extras: $ => [/\s/, $.comment, $.doc_comment],

  word: $ => $.identifier,

  conflicts: $ => [
    // A comprehension starts with a pattern where a list or map starts with
    // an expression (`[n in xs -> n]` vs `[n]`), and a `for` or `if` head
    // with a binding where it has an expression: decided by what follows.
    [$.type, $._expression, $.lambda_parameter],
    [$.type, $._literal_pattern, $._expression],
    [$.type, $._pattern, $._expression, $.lambda_parameter],
    [$.type, $._expression],
    [$.binding, $.counter],
    [$.qualified_type, $._expression, $.remote_function],
    [$.struct_pattern, $.argument_list],
    [$.struct_pattern, $._expression],
    [$.bytes_pattern, $.bytes_literal],
    [$.negative_number, $._expression],
    [$.list_pattern, $.list],
    [$._pattern, $._expression, $.lambda_parameter],
    [$.map_pattern_entry, $.map_entry],
    [$._literal_pattern, $._expression],
    [$._pattern, $._expression],
    [$.prefix_pattern, $._expression],
    // After `x?`: the postfix `?` (`f(x)? - 1`, `xs?[0]`) or a conditional
    // (`f(x)? -1 : 2`), decided by what follows.
    [$._expression, $.conditional_expression],
    // `a.b.c` is field reads, `a.b.c(` a remote call: decided at the `(`.
    [$._expression, $.remote_function],
    // `-> { ... }` in a match arm: a block (a map result needs parentheses).
    [$.block, $.map],
    // `{ outer: for ...` (a block) vs `{ tea: 1 }` (a map).
    [$.label, $._map_key],
    // `((n: int))`: a parenthesized typed pattern vs a tuple of one.
    [$._pattern, $.parenthesized_pattern],
    // `(x)` / `(x, y)`: an expression or tuple, or lambda parameters if `->` follows.
    // `(int, int)`: a tuple type, or the parameters of a function type.
    [$.function_type, $.tuple_type],
    // `Cat(name: n as m)`: a named field, not a typed name (the compiler
    // asks for `(n: int)` there).
    [$._pattern, $.type],
    [$.method_call_expression, $.field_expression],
    [$.type, $._pattern, $._expression],
    [$.pattern_type, $.struct_pattern, $.argument_list],
    [$.type, $.struct_pattern],
    [$.type, $.struct_pattern, $._expression],
    [$.pattern_type, $.struct_pattern],
    [$.pattern_type, $.argument_list],
    [$._expression, $.lambda_parameter],
    [$.typed_pattern, $._keyword_key],
    [$.type, $.list_pattern],
    [$.type, $.list_pattern, $._expression],
    [$.list_pattern, $._expression],
    [$.assert_statement, $._expression],
    [$.argument_list, $.tuple],
    [$.argument_list, $.parenthesized_expression],
    [$.type, $._expression, $.cast_expression, $.lambda_parameter],
    [$.type, $._pattern, $._expression, $.cast_expression, $.lambda_parameter],
    [$._expression, $.cast_expression],
    [$._expression, $.cast_expression, $.call_expression],
    [$._expression, $.cast_expression, $.remote_function],
    [$._pattern, $._expression, $.cast_expression, $.lambda_parameter],
    [$._expression, $.cast_expression, $.lambda_parameter],
    [$.generic_type, $._expression, $.call_expression],
    [$._expression, $.call_expression],
    [$._expression, $.remote_function],
    [$.generic_type, $.type_arguments],
    [$.qualified_type, $.remote_function],
    [$.type, $._literal_pattern],
    // `(x: int, y)`: lambda parameters, or a typed pattern (a head type).
    [$.type, $._head_type],
    [$._head_type, $._expression],
    [$._head_type, $._literal_pattern, $._expression],
    [$._head_type, $._pattern, $._expression],
    [$._head_type, $._literal_pattern],
    [$._head_type, $._pattern],
  ],

  rules: {
    source_file: $ => seq(
      optional($.namespace_declaration),
      repeat($.use_declaration),
      repeat(choice(
        $.module_declaration,
        $.struct_declaration,
        $.interface_declaration,
        $.server_declaration,
        $.supervisor_declaration,
        $.extern_module,
        $.extern_server,
        $.extern_sql,
        $.config_block,
      )),
    ),

    // `config { logger: [level: :info], shop: [url: Env.require("DB_URL")] }`:
    // the settings of applications (`config` is a keyword only here).
    config_block: $ => seq(
      alias('config', $.config),
      '{',
      optional(seq(commaSep1($.config_entry), optional(','))),
      '}',
    ),

    config_entry: $ => seq(field('application', alias($.identifier, $.map_key)), ':', field('value', $._expression)),

    // `namespace System.Text;`: the module's full name is System.Text.Format.
    namespace_declaration: $ => seq('namespace', field('path', $.path), ';'),

    // `use System;`: `Math.square` may mean System.Math.square.
    // `use Json.decode;` (a function), `use Json.name as json;`,
    // `use Shop.Web as W;` (a namespace or module by another name).
    use_declaration: $ => seq('use', field('path', $.path), optional(seq('as', field('alias', $.identifier))), ';'),

    path: $ => seq($.identifier, repeat(seq('.', $.identifier))),

    // Declarations of Erlang/Elixir functions callable as `math.sqrt(x)`.
    extern_module: $ => seq(
      'extern',
      optional(choice(field('elixir', $.elixir), field('rust', $.rust))),
      'module',
      // `Date.Range` (Elixir only), `std::cmp` (Rust only); without `as`,
      // code uses the last segment.
      // `"Potion.task@"` (lib only): an Erlang module named by a string.
      field('name', choice($.identifier, $.dotted_name, $.rust_path, $.string)),
      // `extern module math as Math`: only the alias is usable in code.
      optional(seq('as', field('alias', $.identifier))),
      field('body', $.extern_body),
    ),

    // `extern sql { type inet as string; function similarity(a: string, b:
    // string): float; }`: SQL functions and types the schema does not make,
    // for the queries of every file. Their types may be SQL's (`uuid`).
    extern_sql: $ => seq(
      'extern',
      alias('sql', $.sql),
      '{',
      repeat(choice($.extern_function, $.sql_type_declaration)),
      '}',
    ),

    // `type geometry;` (read as bytes), `type inet as string;`, and a
    // struct for some modifiers: `type geometry(Point, 4326) as Geo.Point;`
    sql_type_declaration: $ => seq(
      'type',
      field('name', $.identifier),
      optional(field('modifiers', $.sql_type_modifiers)),
      optional(seq('as', field('as', $.type))),
      ';',
    ),

    sql_type_modifiers: $ => seq('(', commaSep1(choice($.identifier, $.integer)), ')'),

    dotted_name: $ => seq($.identifier, repeat1(seq('.', $.identifier))),

    rust_path: $ => seq($.identifier, repeat1(seq('::', $.identifier))),

    // Contextual: only a keyword right after `extern`.
    rust: _ => 'rust',

    // Contextual: only a keyword right after `extern`.
    elixir: _ => 'elixir',

    extern_body: $ => seq('{', repeat(choice($.extern_function, $.extern_struct)), '}'),

    // `export struct Conn(method: string, status: int | #nil);` in an
    // `extern elixir module`: an Elixir struct's listed fields.
    extern_struct: $ => seq(
      optional(field('visibility', $.visibility)),
      'struct',
      field('name', $.identifier),
      field('fields', alias($.server_fields, $.struct_fields)),
      ';',
    ),

    extern_function: $ => seq(
      repeat(field('annotation', $.annotation)),
      // `export`: shared with every file of the project.
      optional(field('visibility', $.visibility)),
      optional(field('unchecked', $.unchecked)),
      // `pure function` (Rust externs only; the compiler checks that).
      optional(field('purity', $.pure)),
      'function',
      // The real Erlang/Elixir name; `encode!` / `leap_year?` need an alias.
      field('name', choice($.identifier, $.elixir_name)),
      optional(seq('as', field('alias', $.identifier))),
      optional(field('type_parameters', $.type_parameters)),
      field('parameters', $.parameter_list),
      optional(seq(':', field('return_type', alias($._head_type, $.type)))),
      // `extern rust`: a Potion body, used when the Rust one cannot be.
      choice(';', field('body', $.block)),
    ),

    // Elixir function names ending in `?` or `!` (extern declarations only).
    elixir_name: _ => token(prec(1, /[A-Za-z_][A-Za-z0-9_]*[?!]/)),

    // The return value of an unchecked extern is not type-checked at runtime.
    unchecked: _ => 'unchecked',

    module_declaration: $ => seq(
      // `partial module Shop`: one module over `shop.potion` and
      // `shop.<part>.potion` (`partial` is contextual).
      optional(field('partial', alias('partial', $.partial))),
      // A pure module makes all of its functions pure.
      optional(field('purity', $.pure)),
      'module',
      // `module "Potion.num@" { }` (lib only): a hidden module named by a
      // string.
      field('name', choice($.identifier, $.string)),
      field('body', $.module_body),
    ),

    module_body: $ => seq('{', repeat(choice($.const_declaration, $.function_declaration, $.type_declaration, $.pattern_declaration, $.sigil_declaration, $.struct_declaration, $.test_declaration)), '}'),

    // `export native sigil r: regex;`: what `r"..."` literals are (Core
    // only; `sigil` is a word only after `native`).
    sigil_declaration: $ => seq(
      optional(field('visibility', $.visibility)),
      field('native', $.native),
      'sigil',
      field('name', $.identifier),
      ':',
      field('type', $.type),
      ';',
    ),

    // `export pattern Circle(r: float) -> (#circle, r);`: a name for a shape,
    // usable as a value, a pattern and a type (`pattern` is contextual).
    pattern_declaration: $ => seq(
      optional(field('visibility', $.visibility)),
      'pattern',
      field('name', $.identifier),
      optional(field('type_parameters', $.type_parameters)),
      field('parameters', $.parameter_list),
      '->',
      field('shape', $._pattern),
      ';',
    ),

    // `test "adds" { ... }`, `test "hears" receives int { ... }` (in
    // `*.test.potion` files; `test` is contextual).
    test_declaration: $ => seq(
      'test',
      field('name', $.string),
      optional(seq('receives', field('receives', alias($._head_type, $.type)))),
      field('body', $.block),
    ),

    // `struct User(name: string, active: bool = true) { function* }`,
    // `struct Point(x: int, y: int);` (`struct` is contextual).
    struct_declaration: $ => seq(
      optional(field('partial', alias('partial', $.partial))),
      'struct',
      field('name', $.identifier),
      optional(field('type_parameters', alias($.declared_type_parameters, $.type_parameters))),
      choice(
        seq(field('fields', $.struct_fields), optional($._implements), choice(field('body', $.struct_body), ';')),
        // `partial struct User { ... }`: another part, only functions.
        field('body', $.struct_body),
      ),
    ),

    // (`struct Unit(): Money`: no fields when it implements something)
    struct_fields: $ => seq('(', optional(seq(commaSep1($.struct_field), optional(','))), ')'),

    // `struct Euro(cents: int): Money, Node`: the interfaces it implements.
    _implements: $ => seq(':', commaSep1(field('implements', $.type))),

    // `interface Money for T { function add(a: T, b: T): T; ... }`: functions
    // a struct writes (a body, `->` or clauses make a default);
    // `interface Store for server { call get(key: string): T; }`.
    interface_declaration: $ => seq(
      'interface',
      field('name', $.identifier),
      optional(field('type_parameters', alias($.declared_type_parameters, $.type_parameters))),
      'for',
      field('self', choice($.identifier, alias('server', $.identifier))),
      field('body', $.interface_body),
    ),

    interface_body: $ => seq(
      '{',
      repeat(choice($.function_declaration, $.interface_handler)),
      '}',
    ),

    // `call get(key: string): Option<string>;` in a server interface.
    interface_handler: $ => seq(
      repeat(field('annotation', $.annotation)),
      field('kind', choice('call', 'cast')),
      field('name', $.identifier),
      field('parameters', $.parameter_list),
      optional(seq(':', field('return_type', alias($._head_type, $.type)))),
      // `call size(): int timeout 1000;`
      optional(seq('timeout', field('timeout', $.integer))),
      $._function_end,
    ),

    // `server Cache(items: map<string, string> = {}) { handlers }`: an OTP
    // gen_server whose state is the fields (`server` is contextual).
    server_declaration: $ => seq(
      optional(field('partial', alias('partial', $.partial))),
      'server',
      field('name', $.identifier),
      // (not in another part of a `partial server`)
      optional(seq(field('fields', $.server_fields), optional($._implements))),
      field('body', $.server_body),
    ),

    // `extern server Database(url: string) { function start(state:
    // Database, name: atom): Result<pid<void>, string> -> ...; export
    // function size(name: atom): int ... }`: a library's process.
    extern_server: $ => seq(
      'extern',
      'server',
      field('name', $.identifier),
      optional(field('fields', $.server_fields)),
      // `extern server Pool(): SqlDatabase { ... }`
      optional($._implements),
      field('body', $.server_body),
    ),

    server_fields: $ => seq('(', optional(seq(commaSep1($.struct_field), optional(','))), ')'),

    server_body: $ => seq(
      '{',
      repeat(choice($.const_declaration, $.function_declaration, $.type_declaration, $.handler_declaration, $.migrate_block, $.test_declaration)),
      '}',
    ),

    // `export call get(state: Cache, key: string): Option<string> timeout 1000 { ... }`,
    // `export cast put(...): Cache { ... }`, `receive(state: Cache, m: T): Cache { ... }`.
    handler_declaration: $ => choice(
      seq(
        repeat(field('annotation', $.annotation)),
        optional(field('visibility', $.visibility)),
        field('kind', choice('call', 'cast')),
        field('name', $.identifier),
        field('parameters', $.parameter_list),
        optional(seq(':', field('return_type', alias($._head_type, $.type)))),
        optional(seq('timeout', field('timeout', $.integer))),
        $._function_end,
      ),
      seq(
        field('kind', 'receive'),
        field('parameters', $.parameter_list),
        optional(seq(':', field('return_type', alias($._head_type, $.type)))),
        $._function_end,
      ),
    ),

    // A signature ends in `;` (its clauses follow); a clause may have a
    // guard; the body is a block or `-> value;`.
    _function_end: $ => choice(
      ';',
      seq(
        optional(seq('if', field('guard', $.parenthesized_expression))),
        field('body', choice($.block, $.arrow_body)),
      ),
    ),

    // `function double(n: int): int -> n * 2;`
    arrow_body: $ => seq('->', field('value', $._expression), ';'),

    // `supervisor App(strategy: :one_for_one) { Cache(); Cache() as Sessions; }`
    supervisor_declaration: $ => seq(
      'supervisor',
      field('name', $.identifier),
      optional(field('options', $.argument_list)),
      field('body', $.supervisor_body),
    ),

    supervisor_body: $ => seq('{', repeat($.supervisor_child), '}'),

    // `Counter(count: 100) as Clicks;`, `Payments();`: a server with its
    // initial state, or a nested supervisor; `as` names a copy.
    // `manual Room(city: _, number: _);`: a keyed server opened only by
    // `App.Room.start(...)` (`manual` is contextual).
    supervisor_child: $ => seq(
      optional(field('manual', alias('manual', $.manual))),
      field('value', choice($._expression, $.topic_value)),
      optional(seq('as', field('name', $.identifier))),
      // `idle_timeout 60_000`: closes a keyed server idle that long (ms).
      optional(seq('idle_timeout', field('idle_timeout', $.integer))),
      ';',
    ),

    // `Topic<string, Rooms.ChatMsg>()`: processes joined per key;
    // `(all_nodes: true)` reaches those of every node.
    topic_value: $ => seq(
      field('name', alias('Topic', $.identifier)),
      '<',
      field('key', $.type),
      ',',
      field('message', $.type),
      '>',
      field('arguments', $.argument_list),
    ),

    struct_body: $ => seq(
      '{',
      repeat(choice($.const_declaration, $.function_declaration, $.type_declaration, $.struct_declaration, $.migrate_block, $.test_declaration)),
      '}',
    ),

    // `migrate 0.1 to 0.2 { upgrade total(total_cents: int): float { ... } }`:
    // converting the state between versions (`migrate` is contextual).
    migrate_block: $ => seq(
      'migrate',
      field('from', $.version),
      'to',
      field('to', $.version),
      '{',
      repeat($.migration),
      '}',
    ),

    // `0.10`, `0.2.1`, `1.0.0-rc.1`
    version: _ => token(seq(/[0-9]+(\.[0-9]+)*/, optional(seq('-', /[A-Za-z0-9]+(\.[A-Za-z0-9]+)*/)))),

    // `upgrade total(total_cents: int): float { ... }`: a field of the newer
    // version from the older one's fields (`downgrade`: the other way).
    migration: $ => seq(
      field('direction', choice('upgrade', 'downgrade')),
      field('name', $.identifier),
      field('parameters', $.parameter_list),
      optional(seq(':', field('return_type', alias($._head_type, $.type)))),
      field('body', $.block),
    ),

    struct_field: $ => seq(
      repeat(field('annotation', $.annotation)),
      field('name', alias($.identifier, $.field_name)),
      ':',
      field('type', $.type),
      // A default: construction may leave the field out.
      optional(seq('=', field('default', $._expression))),
    ),

    // `type Result = (:ok, int) | (:error, string);` (`type` is contextual).
    type_declaration: $ => seq(
      // `export type`: usable from other modules as `Module.Name`.
      optional(field('visibility', $.visibility)),
      choice(
        seq(
          'type',
          field('name', $.identifier),
          optional(field('type_parameters', alias($.declared_type_parameters, $.type_parameters))),
          '=',
          field('type', $.type),
        ),
        // `export native type list<T>;`: built into the compiler (Core only).
        seq(
          field('native', $.native),
          'type',
          field('name', $.identifier),
          optional(field('type_parameters', $.type_parameters)),
          // `server<T>: pid<T.receive>`: what it converts to.
          optional(seq(':', field('converts_to', $.type))),
        ),
      ),
      ';',
    ),

    native: _ => 'native',

    // `@Http.get("/orders/{id}")`, `@annotation<Field>`, `@deprecated("x")`:
    // above a function, or before a struct field.
    annotation: $ => seq(
      '@',
      field('name', $.path),
      optional(field('type_arguments', $.type_arguments)),
      optional(field('arguments', $.argument_list)),
    ),

    function_declaration: $ => seq(
      repeat(field('annotation', $.annotation)),
      optional(field('visibility', $.visibility)),
      // `export portable inline function abs(...)`: callable from pure
      // functions (lib only)
      optional(field('portable', $.portable)),
      optional(field('purity', choice($.pure, $.native, $.inline))),
      'function',
      // `export function "get@"(...)`: a run-time module's (lib only)
      field('name', choice($.identifier, $.string)),
      optional(field('type_parameters', $.type_parameters)),
      field('parameters', $.parameter_list),
      // No return type means `void`.
      optional(seq(':', field('return_type', alias($._head_type, $.type)))),
      // `receives T`: the messages its process takes.
      optional(seq('receives', field('receives', alias($._head_type, $.type)))),
      // `native function send<T>(...): void;` (built in, Core only), or a
      // signature whose clauses follow.
      $._function_end,
    ),

    // `<T, U>` after a function or type name.
    type_parameters: $ => seq('<', commaSep1(choice($.identifier, $.constrained_type_parameter)), optional(','), '>'),

    // `<T: Money & Node>`, `<T: number>`
    constrained_type_parameter: $ => seq(
      field('name', $.identifier),
      ':',
      field('constraint', $.type),
      repeat(seq('&', field('constraint', $.type))),
    ),

    // `type Response<T, E = string>`, `struct Page<T, Meta = string>`: the
    // last parameters may have a default.
    declared_type_parameters: $ => seq(
      '<',
      commaSep1(choice($.identifier, $.default_type_parameter)),
      optional(','),
      '>',
    ),

    default_type_parameter: $ => seq(field('name', $.identifier), '=', field('default', $.type)),

    // Only exported functions are visible outside the module.
    visibility: _ => 'export',

    // Pure functions may only call pure functions (compiled to a Rust NIF).
    pure: _ => 'pure',

    // `inline function`: copied into every call, not compiled. Contextual:
    // `export function inline()` is a plain name.
    inline: _ => 'inline',

    portable: _ => 'portable',

    // A clause's parameters are patterns: `function nth([x, ..._], 0)`.
    parameter_list: $ => seq('(', commaSep(choice($.parameter, $.identifier, $._refutable_pattern)), ')'),

    // `area((w, h): (int, int))`: any pattern with a type.
    parameter: $ => seq(
      field('name', choice($.identifier, $.tuple_pattern, $.map_pattern, $.list_pattern, $.struct_pattern)),
      ':',
      field('type', $.type),
      // `greeting: string = "Hello"`: a call may leave it out.
      optional(seq('=', field('default', $._expression))),
    ),

    // Types: int, int64, float, bool, void, atom, string, list<T>,
    // map<K, V>, and tuples (A, B).
    // `:ok` (an atom literal type), and unions `int | :none`.
    type: $ => choice(
      $.identifier,
      $.qualified_type,
      $.generic_type,
      $.tuple_type,
      $.atom,
      $.union_type,
      $.function_type,
      $.parenthesized_type,
      $.keyword_list_type,
      $.pattern_type,
    ),

    // `Circle(float)`, `Ok(User)`, `Shapes.Circle(float)`: a named pattern
    // with types for its parameters.
    pattern_type: $ => seq(
      field('name', choice($.identifier, $.qualified_type)),
      '(',
      optional(seq(commaSep1(field('argument', $.type)), optional(','))),
      ')',
    ),

    // `[port: int, "x-id": string, :inet]`: `list<(:port, int) | (string, string) | :inet>`.
    keyword_list_type: $ => seq('[', commaSep1(choice($.keyword_type_entry, $.type)), optional(','), ']'),

    keyword_type_entry: $ => seq(field('key', choice(alias($.identifier, $.map_key), $.string)), ':', field('type', $.type)),

    // `(int, int) -> int`, `() -> void` (the same types as `Fn<int, int,
    // int>`, `Fn<void>`); grouped inside a union: `((int) -> int) | #none`.
    // One `...` stands for any further parameters: `(..., Request) -> Reply`.
    function_type: $ => prec.right(-1, seq(
      '(',
      optional(seq(commaSep1(field('parameter', choice($.type, $.rest_parameter))), optional(','))),
      ')',
      '->',
      field('return_type', $.type),
    )),

    rest_parameter: _ => '...',

    // A type after a header's `:` (a return type, `receives`), a lambda's
    // `:` and a typed pattern's `q:`, where an arrow would end it: the arrow
    // form needs parentheses there, `: ((int) -> int) -> x -> x + n`.
    _head_type: $ => choice(
      $.identifier,
      $.qualified_type,
      $.generic_type,
      $.tuple_type,
      $.atom,
      alias($._head_union_type, $.union_type),
      $.parenthesized_type,
      $.keyword_list_type,
      $.pattern_type,
    ),

    _head_union_type: $ => prec.left(seq(alias($._head_type, $.type), '|', alias($._head_type, $.type))),

    parenthesized_type: $ => seq('(', $.type, ')'),

    // `Shop.Price`, `Store.Shop.Tagged`: a type exported by another module.
    qualified_type: $ => seq(
      repeat1(seq(field('module', $.identifier), '.')),
      field('name', $.identifier),
    ),

    union_type: $ => prec.left(seq($.type, '|', $.type)),

    // `Fn<..., Request, Reply>`: one `...` stands for any further parameters.
    generic_type: $ => seq(
      field('name', choice($.identifier, $.qualified_type)),
      '<',
      field('argument', choice($.type, $.rest_parameter)),
      repeat(seq(',', field('argument', choice($.type, $.rest_parameter)))),
      '>',
    ),

    tuple_type: $ => seq(
      '(',
      field('element', $.type),
      ',',
      optional(seq(field('element', $.type), repeat(seq(',', field('element', $.type))), optional(','))),
      ')',
    ),

    block: $ => seq('{', repeat($._statement), '}'),

    _statement: $ => choice(
      // A `match` statement needs no `;`.
      prec(1, $.match_expression),
      prec(1, $.receive_expression),
      prec(1, $.spawn_block),
      $.let_statement,
      $.return_statement,
      $.if_statement,
      $.for_statement,
      $.while_statement,
      $.assignment_statement,
      $.break_statement,
      $.continue_statement,
      $.defer_statement,
      $.assert_statement,
      $.expression_statement,
    ),

    // `assert total == 5;`, `assert const (:ok, n) = lookup("a");` (test
    // code; `assert` is contextual: `assert(x);` is a call).
    assert_statement: $ => seq(
      alias('assert', $.assert),
      choice(
        seq(field('kind', choice('const', 'let')), field('pattern', $._pattern), '=', field('value', $._expression)),
        field('value', $._expression),
      ),
      ';',
    ),

    // `defer close(file);`, `defer { ... }`: runs when the block ends.
    // (`defer` is a keyword only here; elsewhere it is a name.)
    defer_statement: $ => seq(
      alias('defer', $.defer),
      choice(seq(field('value', $._expression), ';'), field('body', $.block)),
    ),

    // `total = total + n;`, `total += n;`, `n++;`
    assignment_statement: $ => seq($._assignment, ';'),

    // Also a `for`'s step. The target may be a field or an element
    // (`user.age += 1`, `m["tea"] = 3`), which the compiler reports.
    _assignment: $ => seq(
      // `unchecked menu[drink] += 1;`
      optional(field('unchecked', $.unchecked)),
      // (`defer = 2;`: a variable named `defer`)
      field('name', choice($.identifier, alias('defer', $.identifier), $.field_expression, $.index_expression)),
      choice(
        seq(field('operator', choice('=', '+=', '-=', '*=', '/=', '&=', '|=', '^=', '<<=', '>>=', '??=')), field('value', $._expression)),
        field('operator', choice('++', '--')),
      ),
    ),

    // `break;`, `break outer;`
    break_statement: $ => seq('break', optional(field('label', $.identifier)), ';'),

    continue_statement: $ => seq('continue', optional(field('label', $.identifier)), ';'),

    // `for (const n in xs) { ... }`, `for (let row in 1..2, seat in seats if ok) { ... }`,
    // `outer: for (let i = 0; i < n; i++) { ... }`
    for_statement: $ => seq(
      optional(seq(field('label', $.label), ':')),
      'for',
      '(',
      choice(
        seq(field('binding', $.binding), $._for_head),
        seq(
          field('initializer', $.counter),
          ';',
          field('condition', $._expression),
          ';',
          field('step', $.step),
        ),
      ),
      ')',
      field('body', $.block),
    ),

    // `let` (the names can be assigned) or `const`.
    binding: _ => choice('let', 'const'),

    // `let i = 0` in `for (let i = 0; i < n; i++)`.
    counter: $ => seq('let', field('name', $.identifier), optional(seq(':', field('type', $.type))), '=', field('value', $._expression)),

    step: $ => $._assignment,

    // `if (x > 0)`, `while (const [x, ...rest] = xs)`
    _condition_head: $ => seq(
      '(',
      choice(
        field('condition', $._expression),
        seq(field('binding', $.binding), field('pattern', $._pattern), '=', field('value', $._expression)),
      ),
      ')',
    ),

    // `while (n != 1) { ... }`, `outer: while (const [x, ...rest] = xs) { ... }`
    while_statement: $ => seq(
      optional(seq(field('label', $.label), ':')),
      'while',
      $._condition_head,
      field('body', $.block),
      optional(';'),
    ),

    _for_head: $ => seq(
      commaSep1(field('source', $.for_source)),
      optional(seq('if', field('filter', $._expression))),
    ),

    // `(k, v) in m`, `n in 1..10`
    for_source: $ => seq(
      field('pattern', $._pattern),
      'in',
      field('value', $._expression),
      optional(seq('..', field('end', $._expression))),
    ),

    label: $ => $.identifier,

    // `n as const`: a lambda reads the value the variable has when it is made.
    as_const: $ => prec(PREC.unary + 1, seq(field('name', $.identifier), 'as', 'const')),

    // `[n in xs if n > 1 -> n * 2]`
    list_comprehension: $ => seq(
      '[',
      $._for_head,
      '->',
      field('body', $._expression),
      ']',
    ),

    // `{(k, v) in m -> [k]: v}`
    map_comprehension: $ => seq(
      '{',
      $._for_head,
      '->',
      field('key', $._map_key),
      ':',
      field('value', $._expression),
      '}',
    ),

    // `export const READ = 0b100;` in a module, struct or server: computed
    // when compiling; its name (in capitals) is its value in patterns too.
    const_declaration: $ => seq(
      optional(field('visibility', $.visibility)),
      'const',
      field('name', $.identifier),
      optional(seq(':', field('type', $.type))),
      '=',
      field('value', $._expression),
      ';',
    ),

    // `const` cannot be assigned.
    let_statement: $ => seq(
      choice('let', 'const'),
      // `let (a, _, (b, c)) = ...;` takes a tuple apart.
      // `let {tea, coffee: c} = m;` reads keys of a map.
      field('name', choice($.identifier, $._refutable_pattern)),
      optional(seq(':', field('type', $.type))),
      '=',
      field('value', $._expression),
      // `let [x, ..._] = xs else { return 0; };`
      optional(seq('else', field('alternative', $.block))),
      ';',
    ),

    tuple_pattern: $ => seq(
      '(',
      $._pattern,
      repeat(seq(',', $._pattern)),
      optional(','),
      ')',
    ),

    _pattern: $ => choice($.identifier, $._refutable_pattern, $.typed_pattern),

    _refutable_pattern: $ => choice(
      $.struct_pattern,
      $.tuple_pattern,
      $.map_pattern,
      $.list_pattern,
      $.bytes_pattern,
      $.parenthesized_pattern,
      $._literal_pattern,
      $.range_pattern,
      $.prefix_pattern,
      $.equal_pattern,
      $.as_pattern,
      $.or_pattern,
      // `Files.READ ->`: another module's constant
      alias($.remote_function, $.constant_pattern),
    ),

    // `:sat | :sun`, `(:holiday, name) | (:vacation, name)`
    // `User(name, active: false)`, `Shop.Item(...)`: positional fields in
    // order, then named ones. A typed name inside needs `(n: int)`.
    struct_pattern: $ => seq(
      field('name', choice($.identifier, $.remote_function)),
      '(',
      optional(seq(
        commaSep1(choice($.identifier, $._refutable_pattern, $.struct_pattern_field)),
        optional(','),
      )),
      ')',
    ),

    struct_pattern_field: $ => seq(
      field('field', alias($.identifier, $.field_name)),
      ':',
      field('pattern', $._pattern),
    ),

    or_pattern: $ => prec.left(-1, seq($._pattern, '|', $._pattern)),

    // `==id`: a value equal to the variable `id`; binds nothing.
    equal_pattern: $ => seq('==', field('value', $.identifier)),

    // `(:ok, n) as whole`: `whole` is the whole matched value.
    // `as` binds looser than `|`: `:a | :b as which` names either.
    as_pattern: $ => prec.left(-2, seq(field('pattern', $._pattern), 'as', field('name', $.identifier))),

    _literal_pattern: $ => choice($.integer, $.float, $.negative_number, $.string, $.atom, $.boolean),

    negative_number: $ => seq('-', choice($.integer, $.float)),

    // `1..9`, `-9..-1` (both ends included)
    range_pattern: $ => seq(
      field('low', choice($.integer, $.negative_number, $.identifier, $.remote_function)),
      '..',
      field('high', choice($.integer, $.negative_number, $.identifier, $.remote_function)),
    ),

    // `"user:" + id`
    prefix_pattern: $ => seq(field('prefix', $.string), '+', field('rest', $.identifier)),

    // `n: int`
    // The `|` after a type is the type's (`n: int | float`).
    typed_pattern: $ => prec(-1, seq(field('pattern', $.identifier), ':', field('type', alias($._head_type, $.type)))),

    // `{tea: (t: int)}`
    parenthesized_pattern: $ => seq('(', $.typed_pattern, ')'),

    // `[x, y]`, `[first, ...rest]` (`...rest` only last).
    // `[port: p, "x": v, [k]: v, ...rest]`: keyword entries (a typed name
    // is `(x: int)` here).
    list_pattern: $ => seq(
      '[',
      optional(choice(
        seq(commaSep1(choice($.identifier, $._refutable_pattern, $.keyword_pattern)), optional(seq(',', $.rest_pattern)), optional(',')),
        seq($.rest_pattern, optional(',')),
      )),
      ']',
    ),

    keyword_pattern: $ => seq(field('key', $._keyword_key), ':', field('pattern', $._pattern)),

    rest_pattern: $ => seq('...', $._pattern),

    // `bytes[u8(version), bytes(body, size), 0x89, "PNG", ...rest]`: the
    // segments read like calls (`u16le(n)`), `bytes(x, n)` takes n bytes.
    bytes_pattern: $ => seq(
      alias(token(seq('bytes', '[')), $.bytes_open),
      optional(choice(
        seq(commaSep1($._bytes_pattern_item), optional(seq(',', $.rest_pattern)), optional(',')),
        seq($.rest_pattern, optional(',')),
      )),
      ']',
    ),

    _bytes_pattern_item: $ => choice($.bytes_segment, $._literal_pattern),

    // `u16(length)`, `bytes(body, length - 2)`: the size may be computed.
    bytes_segment: $ => seq(
      field('kind', $.identifier),
      '(',
      field('value', $._pattern),
      optional(seq(',', field('size', $._expression))),
      ')',
    ),

    // `{tea, coffee: c, ...others}` (the rest last)
    map_pattern: $ => seq(
      '{',
      choice(
        seq(commaSep1($.map_pattern_entry), optional(seq(',', $.rest_pattern))),
        $.rest_pattern,
      ),
      optional(','),
      '}',
    ),

    map_pattern_entry: $ => choice(
      seq(field('key', $._map_key), ':', field('pattern', $._pattern)),
      // `{tea}` binds `tea` to the value of key :tea.
      field('shorthand', $.identifier),
    ),

    return_statement: $ => seq('return', optional(field('value', $._expression)), ';'),

    if_statement: $ => seq(
      'if',
      // `if (x > 0)`, `if (const [first, ..._] = xs)`
      $._condition_head,
      field('consequence', $.block),
      optional(field('alternative', $.else_clause)),
    ),

    else_clause: $ => seq('else', choice($.block, $.if_statement)),

    expression_statement: $ => seq($._expression, ';'),

    _expression: $ => choice(
      $.binary_expression,
      $.unary_expression,
      $.unchecked_expression,
      $.cast_expression,
      $.call_expression,
      $.method_call_expression,
      $.match_expression,
      $.receive_expression,
      $.spawn_expression,
      $.spawn_block,
      alias($._spawn_call, $.call_expression),
      alias($._assert_call, $.call_expression),
      // `assert + 1`: a variable named `assert`.
      alias('assert', $.identifier),
      $.try_expression,
      $.conditional_expression,
      $.catch_expression,
      $.raise_expression,
      $.fallback_expression,
      $.index_expression,
      $.field_expression,
      $.parenthesized_expression,
      $.lambda,
      $.tuple,
      $.map,
      $.list_comprehension,
      $.map_comprehension,
      $.as_const,
      $.identifier,
      $.integer,
      $.float,
      $.boolean,
      $.atom,
      $.string,
      $.regex,
      $.sql_literal,
      $.html_literal,
      $.list,
      $.bytes_literal,
    ),

    binary_expression: $ => {
      const table = [
        [PREC.or, '||'],
        [PREC.and, '&&'],
        [PREC.equality, choice('==', '!=')],
        [PREC.compare, choice('<', '<=', '>', '>=')],
        // `xs |> List.map(f)`: the left value goes into the call.
        [PREC.pipe, '|>'],
        [PREC.bit_or, '|'],
        [PREC.bit_xor, '^'],
        [PREC.bit_and, '&'],
        [PREC.shift, choice('<<', '>>')],
        [PREC.additive, choice('+', '-')],
        [PREC.multiplicative, choice('*', '/', '%')],
      ];
      return choice(...table.map(([p, op]) => prec.left(p, seq(
        field('left', $._expression),
        field('operator', op),
        field('right', $._expression),
      ))));
    },

    // `unchecked m["tea"]`, `unchecked shop().minimum.tea`: a read of keys
    // not known to be there. It binds like `-`, so it covers the whole path
    // and `unchecked m["a"] + 5` adds to the read.
    unchecked_expression: $ => prec(PREC.unary, seq(
      field('unchecked', $.unchecked),
      field('value', $._expression),
    )),

    unary_expression: $ => prec(PREC.unary, seq(
      field('operator', choice('-', '!', '~')),
      field('operand', $._expression),
    )),

    // `(int) x`, `(float) n`: a prefix operator binding like unary minus.
    // bool/void are accepted here so that the compiler reports them.
    cast_expression: $ => choice(
      prec(PREC.unary, seq(
        '(',
        field('type', alias(choice('int', 'int64', 'float', 'bool', 'void'), $.type)),
        ')',
        field('value', $._expression),
      )),
      // `(T) n`: a `number` type parameter (a capitalized name, and only
      // when nothing else parses: `(x) -> x`, `(a) - b` stay as they are)
      prec.dynamic(-1, seq(
        '(',
        field('type', alias($.identifier, $.type)),
        ')',
        field('value', choice($.identifier, $.integer, $.float, $.call_expression, $.method_call_expression, $.field_expression, $.parenthesized_expression)),
      )),
    ),

    // (with type arguments, `a < b` stays a comparison unless a whole
    // `<types>(` follows: decided at parse time)
    call_expression: $ => choice(
      prec(PREC.call, seq(
        field('function', choice($.identifier, $.remote_function)),
        field('arguments', $.argument_list),
      )),
      seq(
        field('function', choice($.identifier, $.remote_function)),
        field('type_arguments', $.type_arguments),
        field('arguments', $.argument_list),
      ),
    ),

    // `Json.decode<list<User>>(text)`: the type parameters given by hand.
    type_arguments: $ => prec.dynamic(1, seq('<', commaSep1($.type), optional(','), '>')),

    // `Geometry.area` in `Geometry.area(3, 4)`: an exported function of
    // another module (Geometry.potion).
    // `System.Math.cube`: every segment but the last is a `module` field.
    remote_function: $ => seq(
      repeat1(seq(field('module', $.identifier), '.')),
      field('name', $.identifier),
    ),

    argument_list: $ => seq('(', commaSep(choice($._expression, $.named_argument)), optional(','), ')'),

    // `User("Ada", age: 36)`: a field by name (struct construction).
    named_argument: $ => seq(
      field('name', alias($.identifier, $.field_name)),
      ':',
      field('value', $._expression),
    ),

    // `User("Ada").birthday()`: a function of the value's struct, with the
    // value first. `ada.birthday()` parses as a remote call.
    method_call_expression: $ => choice(
      prec(PREC.call, seq(
        field('receiver', $._expression),
        '.',
        field('name', $.identifier),
        field('arguments', $.argument_list),
      )),
      prec(PREC.call, seq(
        field('receiver', $._expression),
        '.',
        field('name', $.identifier),
        field('type_arguments', $.type_arguments),
        field('arguments', $.argument_list),
      )),
    ),

    // `match (value) { pattern if guard -> result, ... }`; `match (a, b)`
    // matches the tuple.
    match_expression: $ => seq(
      'match',
      field('value', choice($.parenthesized_expression, $.tuple)),
      '{',
      repeat(seq($.match_arm, optional(','))),
      '}',
    ),

    match_arm: $ => seq(
      field('pattern', $._pattern),
      optional(seq('if', field('guard', $._expression))),
      '->',
      field('body', choice(prec(1, $.block), $._expression)),
    ),

    // `receive { msg -> ..., after 1000 -> ... }`: the next message of the
    // process, matched like `match`.
    receive_expression: $ => seq(
      'receive',
      '{',
      repeat(seq($.match_arm, optional(','))),
      optional(seq($.after_arm, optional(','))),
      '}',
    ),

    // `after timeout -> :none`: when no message comes in time (last).
    after_arm: $ => seq(
      'after',
      field('time', $._expression),
      '->',
      field('body', choice(prec(1, $.block), $._expression)),
    ),

    // `spawn counter(0)`: runs the call in a new process.
    spawn_expression: $ => prec(PREC.unary, seq(choice('spawn', 'spawn_link'), field('call', choice(
      $.call_expression,
      // `spawn receives(x)`: a function named `receives`, not a block.
      alias($._receives_call, $.call_expression),
    )))),

    // `assert(x)`: a function named `assert`.
    _assert_call: $ => prec.dynamic(1, prec(PREC.call, seq(
      field('function', alias('assert', $.identifier)),
      field('arguments', $.argument_list),
    ))),

    // `spawn(x)`, `spawn_link(x)`: a function of that name.
    _spawn_call: $ => prec(PREC.call, seq(
      field('function', alias(choice('spawn', 'spawn_link'), $.identifier)),
      field('arguments', $.argument_list),
    )),

    _receives_call: $ => seq(
      field('function', alias('receives', $.identifier)),
      field('arguments', $.argument_list),
    ),

    // `spawn { ... }`, `spawn receives Msg { ... }`: a block in a new
    // process, a `pid<void>` or `pid<Msg>`. As a statement the `;` is
    // optional.
    spawn_block: $ => seq(choice('spawn', 'spawn_link'), optional(seq('receives', field('receives', alias($._head_type, $.type)))), field('body', $.block)),

    // `divide(a, b)?`: the value of `(:ok, value)`, else return it.
    try_expression: $ => prec(PREC.question, seq(field('value', $._expression), '?')),

    // `try withdraw(100, -5)`: an error raised inside becomes a value.
    catch_expression: $ => prec(PREC.catch, seq('try', field('value', $._expression))),

    // `Map.get(m, "port") ?? "8080"`: the value of the left side, or the
    // right side when it has none (`?? raise "..."` too).
    fallback_expression: $ => prec.right(PREC.fallback, seq(
      field('left', $._expression),
      '??',
      field('right', $._expression),
    )),

    // `raise "amount can't be negative"`
    raise_expression: $ => prec.right(0, seq('raise', field('value', $._expression))),

    // `n > 100 ? :big : :small`: the lowest precedence, grouping to the
    // right; a lambda's body takes it whole. At a `?` the conditional is
    // tried first, else it is the postfix `?` (`f(x)? - 1`).
    // In the tree the condition and its `?` are a `try_expression` (they
    // share the `?`), so `a || b ? x : y` groups as `a || (b ? x : y)`;
    // that only matters for colours.
    conditional_expression: $ => prec.right(0, seq(
      field('condition', $.try_expression),
      field('consequence', $._expression),
      ':',
      field('alternative', $._expression),
    )),

    // `m[key]`
    index_expression: $ => prec(PREC.call, seq(
      field('value', $._expression),
      '[',
      field('index', $._expression),
      ']',
    )),

    // `m.tea` is `m[:tea]`.
    field_expression: $ => prec(PREC.call, seq(
      field('value', $._expression),
      '.',
      field('field', alias($.identifier, $.field_name)),
    )),

    // `(a, b)`; `(a,)` has one element, `(a)` is grouping.
    tuple: $ => seq(
      '(',
      field('element', $._expression),
      ',',
      optional(seq(commaSep1(field('element', $._expression)), optional(','))),
      ')',
    ),

    // `{tea: 3, "milk": 1, [key]: 2, cake}`; `{...m, tea: 4}` copies m
    // first (later entries win).
    map: $ => seq('{', optional(seq(commaSep1(choice($.map_entry, $.spread)), optional(','))), '}'),

    // `...xs` in a list or map literal.
    spread: $ => seq('...', $._expression),

    map_entry: $ => choice(
      seq(
        field('key', $._map_key),
        ':',
        field('value', $._expression),
      ),
      // `{tea}` is `{tea: tea}`.
      field('shorthand', $.identifier),
    ),

    _map_key: $ => choice(
      alias($.identifier, $.map_key),   // `tea:` is the atom :tea
      $.computed_key,
      $.string,
      $.atom,
      $.integer,
      $.float,
      $.boolean,
    ),

    // `[expr]: value`
    computed_key: $ => seq('[', $._expression, ']'),

    parenthesized_expression: $ => seq('(', $._expression, ')'),

    // `(x: int, y) -> x + y`, `(t): Result<int, string> -> { ... }`, and
    // one parameter without a type needs no parentheses: `p -> p > 100`.
    lambda: $ => prec.right(-1, seq(
      choice(
        seq(
          field('parameters', $.lambda_parameters),
          optional(seq(':', field('return_type', alias($._head_type, $.type)))),
        ),
        field('parameters', alias($._bare_lambda_parameters, $.lambda_parameters)),
      ),
      '->',
      field('body', choice(prec(1, $.block), $._expression)),
    )),

    _bare_lambda_parameters: $ => alias($._bare_lambda_parameter, $.lambda_parameter),

    // (weaker than an expression: in a match guard, a comprehension's source
    // or filter and an `after` time, the first `->` ends that part)
    _bare_lambda_parameter: $ => prec(-1, field('name', $.identifier)),

    lambda_parameters: $ => seq(
      '(',
      optional(seq(commaSep1($.lambda_parameter), optional(','))),
      ')',
    ),

    // (as weak as a typed pattern: `[(k: atom, v) in xs -> v]` is a comprehension)
    lambda_parameter: $ => choice(field('name', $.identifier), prec(-1, seq(field('name', $.identifier), ':', field('type', $.type)))),

    identifier: _ => /[A-Za-z_][A-Za-z0-9_]*/,

    // `60_000`: a `_` only between two digits.
    // `60_000`, `0xCA_FE`
    integer: _ => /0[xX][0-9a-fA-F](_?[0-9a-fA-F])*|0[bB][01](_?[01])*|[0-9](_?[0-9])*/,

    // A float needs digits on both sides of the dot; an exponent is only
    // allowed after a fraction (same as the compiler's lexer).
    float: _ => token(/[0-9](_?[0-9])*\.[0-9](_?[0-9])*([eE][+-]?[0-9](_?[0-9])*)?/),

    boolean: _ => choice('true', 'false'),

    // `:ok`, `:"two words"`
    // `#ok`, `#valid?`, `#save!`, `#"two words"`, `#module`
    atom: _ => token(seq('#', choice(
      /[A-Za-z_][A-Za-z0-9_]*[?!]?/,
      /"([^"\\\n]|\\.)*"/,
    ))),

    // `r"\d+"i`: raw (only `\"` does not end it), flags after the quote.
    regex: _ => token(prec(2, seq('r"', /([^"\\\n]|\\[^\n])*/, '"', /[A-Za-z0-9_]*/))),

    string: $ => choice(
      seq(
        '"',
        repeat(choice($.string_content, $.escape_sequence, $.interpolation)),
        token.immediate('"'),
      ),
      // `"""..."""`: over several lines, with `"` in it; a `${...}` may
      // span lines too.
      seq(
        '"""',
        repeat(choice(alias($._text_block_content, $.string_content), $.escape_sequence, $.interpolation)),
        $._triple_end,
      ),
    ),

    // Of more than three quotes the last three end a `"""`: the others are
    // part of the text, and coloured the same.
    _triple_end: _ => alias(token(prec(1, /"""+/)), '"""'),

    _text_block_content: _ => choice(
      token.immediate(prec(1, /[^"\\$]+/)),
      token.immediate('$'),
      token.immediate(/"{1,2}/),
    ),

    // A lone `$` is text; `${` starts a value.
    string_content: _ => choice(
      token.immediate(prec(1, /[^"\\\n$]+/)),
      token.immediate('$'),
    ),

    // `sql"select id from users where age >= ${min}"`: a query, over
    // several lines; only `\"` and `\$` are escapes, any other backslash
    // stays with the character after it.
    sql_literal: $ => seq(
      // (`unchecked sql"..."`, not checked against the schema, is an
      // unchecked_expression)
      choice(
        seq(alias(token(prec(2, 'sql"')), $.sql_open), repeat($._sql_part), '"'),
        // `sql"""..."""`: `"order"` written as it is
        seq(
          alias(token(prec(3, 'sql"""')), $.sql_open),
          repeat(choice($._sql_part, alias($._sql_plain_quoted_name, $.sql_quoted_name))),
          $._triple_end,
        ),
      ),
    ),

    // The SQL read as tokens, not as one query: each is the same thing
    // wherever a `${...}` stands (a part may start mid-expression).
    _sql_part: $ => choice(
      $.sql_call,
      $.sql_cast,
      $.sql_word,
      $.sql_quoted_name,
      $.sql_number,
      $.sql_string,
      $.sql_comment,
      $.sql_operator,
      alias($._sql_escape, $.escape_sequence),
      alias($.sql_interpolation, $.interpolation),
    ),

    _sql_plain_quoted_name: _ => /"[^"\\\n]+"/,

    // `count(`: a function (a name right before `(`; `values (` is none)
    sql_call: $ => seq(field('name', $.sql_word), token.immediate(prec(1, '('))),
    // `::tier`, `::text[]`: a type
    sql_cast: $ => seq('::', field('type', $.sql_word)),
    sql_word: _ => /[A-Za-z_][A-Za-z0-9_$]*/,
    // `\"order\"`
    sql_quoted_name: _ => /\\"[^"\\]*\\"/,
    sql_number: _ => /[0-9]+(\.[0-9]+)?([eE][-+]?[0-9]+)?/,
    sql_string: _ => /'([^'"\\]|''|\\[^"])*'/,
    sql_comment: _ => token(prec(1, /--[^\n"]*/)),
    sql_operator: _ => choice(/[-+*\/<>=!~|&%^#@?:;,.()\[\]{}]/, token(prec(-1, '$'))),
    sql_interpolation: $ => seq('${', field('value', $._expression), '}'),

    _sql_escape: _ => token(/\\["$]/),

    // `html"<p class=\"a\">${text}</p>"`, `html"""<p class="a">..."""`: read
    // as HTML tags, text and entities by this grammar itself, so a tag is
    // coloured the same on both sides of a `${...}`. Only `\"` and `\$` are
    // escapes.
    html_literal: $ => choice(
      seq(alias(token(prec(2, 'html"')), $.html_open), repeat($._html_part), '"'),
      seq(
        alias(token(prec(3, 'html"""')), $.html_open),
        // (a `"` between tags is text here)
        repeat(choice($._html_part, alias(token(prec(-1, /"{1,2}/)), $.html_text))),
        $._triple_end,
      ),
    ),

    _html_part: $ => choice(
      $.html_tag,
      $.html_text,
      $.html_entity,
      $.html_comment,
      $.html_doctype,
      alias($._sql_escape, $.escape_sequence),
      alias($.sql_interpolation, $.interpolation),
    ),

    // (stronger than a `//` comment, which a URL in the text is not; a `<`
    // that starts no tag is text: `if (n < 4000)` in a `<script>`)
    html_text: _ => choice(token(prec(2, /[^<"\\$&]+/)), token(prec(2, /<[^A-Za-z\/!"\\$&]/)), token(prec(-1, '$')), token(prec(-1, '&'))),
    html_entity: _ => token(prec(3, /&[A-Za-z0-9#]+;/)),
    html_comment: _ => token(prec(3, seq('<!--', /([^-"]|-[^-"])*/, '-->'))),
    html_doctype: _ => token(prec(3, /<![A-Za-z][^>"]*>/)),

    // `<a href="/">`, `</a>`, `<br/>`
    html_tag: $ => seq(
      choice('<', '</'),
      field('name', alias(token.immediate(/[A-Za-z][A-Za-z0-9:._-]*/), $.html_tag_name)),
      repeat(choice($.html_attribute, alias($.sql_interpolation, $.interpolation))),
      choice('>', '/>'),
    ),

    // `class="row ${kind}"`, `disabled=${closed}`, `hidden`
    html_attribute: $ => seq(
      field('name', $.html_attribute_name),
      optional(seq('=', field('value', choice(
        $.html_attribute_value,
        alias($.sql_interpolation, $.interpolation),
      )))),
    ),

    html_attribute_name: _ => token(prec(2, /[^\s"'<>\/=\\$`]+/)),

    html_attribute_value: $ => choice(
      token(prec(2, /[^\s"'=<>`\\$]+/)),
      seq('"', repeat(choice(alias(token(prec(2, /[^"\\$]+/)), $.html_value_text), alias($.sql_interpolation, $.interpolation), alias(token(prec(-1, '$')), $.html_value_text))), '"'),
      seq('\\"', repeat(choice(alias(token(prec(2, /[^"\\$]+/)), $.html_value_text), alias($.sql_interpolation, $.interpolation), alias(token(prec(-1, '$')), $.html_value_text))), '\\"'),
      seq("'", repeat(choice(alias(token(prec(2, /[^'"\\$]+/)), $.html_value_text), alias($.sql_interpolation, $.interpolation), alias(token(prec(-1, '$')), $.html_value_text))), "'"),
    ),

    // `"Hello ${name}"`
    interpolation: $ => seq(
      token.immediate('${'),
      field('value', $._expression),
      '}',
    ),

    escape_sequence: _ => token.immediate(/\\[ntr0\\"$]/),

    // `[port: 4000, :inet, "x-id": "a", [key]: v, ...rest]`: a keyword entry
    // is the tuple `(:port, 4000)`.
    list: $ => seq('[', commaSep(choice($._expression, $.spread, $.keyword_entry)), optional(','), ']'),

    // (as weak as a typed name, so `[n: int in xs -> n]` stays a comprehension)
    keyword_entry: $ => prec(-1, seq(field('key', $._keyword_key), ':', field('value', $._expression))),

    // As in map literals: `port:` is the atom :port, `"x-id":` a string,
    // `[key]:` computed.
    _keyword_key: $ => prec(-1, choice(alias($.identifier, $.map_key), $.string, $.computed_key)),

    // `bytes[u8(version), u16(size), ...body]`
    bytes_literal: $ => seq(
      alias(token(seq('bytes', '[')), $.bytes_open),
      commaSep(choice($._expression, $.spread)),
      optional(','),
      ']',
    ),

    // (`//`, `// text`, `//// text`: not `/// text`, a doc_comment)
    comment: _ => token(choice(seq('//', optional(/[^\/\n][^\n]*/)), seq('////', /[^\n]*/))),

    // `/// text`: the documentation of what comes below (`////` is not).
    doc_comment: _ => token(seq('///', optional(/[^\/\n][^\n]*/))),
  },
});

function commaSep1(rule) {
  return seq(rule, repeat(seq(',', rule)));
}

function commaSep(rule) {
  return optional(seq(rule, repeat(seq(',', rule))));
}
