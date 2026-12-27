# Known limitations

Potion is young. Things that do not exist yet:

- Pure functions cannot have constraints on their type parameters. A generic
  pure function, and one that takes or returns a function, runs in Rust
  only when pure code calls it
  ([why](pure-functions.md#lambdas-and-function-values)). Built-in types cannot
  implement interfaces (lists, maps and streams implement only the lib's
  `Iterable`). A parameter pattern in a function's
  own head must fit every value of its type; to choose between cases,
  write the function as [clauses](language.md#clauses-and---bodies).
  `==id` takes only a variable (no `==f(x)`, `>10` or `!=id`).
- Guards can only call the lib functions the BEAM allows in guards
  (`List.length`, `Map.size`, ...), not other functions.
- No generic union operations: a union value is taken apart with `match`,
  `?`, `??` or `let ... else`.
- `atom`, `string`, `bytes` and lists only support `==` and `!=` as
  operators; the rest is the [lib](language.md#the-lib) (`List`, `Map`,
  `String`, `Bytes`, ...) or Erlang and Elixir functions through `extern`.
- Lists cannot be indexed with `xs[i]` (use `List.nth`); only maps can.
- `if` is a statement, not an expression: `let x = if (...) { } else { };`
  does not exist (use `c ? a : b`, or `match`).
- Pure functions have numbers, booleans, atoms, strings, bytes, tuples,
  unions, structs, lists, recursive types, lambdas, loops, `match` and JSON, but not yet
  maps, `Iterable` values, `try`, `defer` or `bytes[...]` patterns (see
  [what works in pure functions](pure-functions.md#what-works-in-pure-functions)).
- Values never change: `user.age = 37;` puts a changed copy into `user`,
  and other variables holding the old value keep it. A list cannot be
  assigned at a position (`xs[0] = 1;`).
- `i++`, `i--`, `+=`, `-=`, `*=` and `/=` are statements: they give no value.
- A `for (let i = 0; ...; ...)` declares one counter; its step is one
  assignment.
- A Potion package's `[application]` is not started in the projects that
  use it (their own supervisor starts what they need). A package with a
  folder dependency cannot be published, and a package's Elixir Hex
  dependencies need Mix (rebar3 alone builds only Erlang ones).
- The `config` function sets applications' settings only: there is none per
  environment (read `Env` in it instead). `Application.get` reads types
  with a JSON form only: a plain `atom` or a keyword list is read through
  `extern` (`application:get_env`). `bin/<name> update` brings new settings
  or sys.config into use at the next start, not into the running system.
- A `provide` statement does not reach servers, or processes other than
  tasks (outside tests); a server opened per key (`Cart(id: _)`) cannot be
  marked `provide`, and neither can a struct with type parameters (an entry in
  the block can be one).
- That provided values do not wait for each other is checked in the values
  and in the functions they call by name, not through function values,
  interfaces and servers' calls.
- The prompt (`potion repl`) has no tab completion and cannot connect to a
  running `potion start`. A struct declared again
  at the prompt changes the values made after it only. The `.erl` and
  `.ex` files of a project are not reloaded by `/reload`.
- `potion publish` needs Elixir's Mix (and the Hex archive) and publishes
  public packages only: there is no `--organization` or `--replace`;
  reverting a version is `mix hex.publish --revert` in the package's folder.
- `///` documents declarations, functions, `type`s and `pattern`s only: not a
  struct's fields, a function's parameters or an `extern` function. Code
  in the documentation is not run as a test, and `potion doc` writes one
  set of pages, without versions.
- Tests run one at a time, each in a process of its own: there is no
  `setup` block (call a private function), no `assert_raise` (take the
  error from `try`), no way to run tests in parallel, and a test's time
  limit is 60 seconds.
- Processes have `spawn` and `spawn_link` (a function or a block), `send`,
  `receive`, links, monitors, timers, servers, supervisors, servers opened
  per key, topics and extern servers: no `trap_exit`, supervisors only
  start the children they list (or open per key), and servers cannot be
  generic.
- An extern server is not opened per key, cannot be `partial`, generic or
  implement interfaces other than `SqlDatabase`, and runs once at a time on its own (one
  `Database.start(...)`): more of them run under supervisors, one per
  entry. A changed argument does not restart the running library process.
- `receives` functions and the built-in `send` and `self` cannot be used
  as values without wrapping them in a lambda; a lowercase extern module's
  function (`lists.reverse`) needs a lambda too. A generic function used as
  a value needs a function type expected where it is used.
- Functions from Erlang or Elixir are checked only for their number of
  parameters, not what they take or return.
- Rust functions (`extern rust`) take and return only `int64`, `float`,
  `bool`, `string`, `bytes` and lists of these, and Erlang or Elixir code reaches them only through an exported
  pure function. A wrong declaration is found when cargo builds the NIF,
  not by `potion check` or the editor.
- `unchecked m[k]` raises `{badkey, Key}` for a missing key; `Map.get` and
  `Map.get_or` do not.

Behaviour to be aware of:

- Nesting has a limit. Parentheses, square brackets, braces, strings inside
  `${...}` and types are counted each by themselves (the braces of the
  module and the function too): more than 20 deep gives a warning, more
  than 30 is an error. Operators one after another (`a + b + ...`,
  `!!!a`, `a.b().c()`, `c ? 1 : d ? 2 : 3`) and `else if`s, with the
  brackets around them, may go 300 deep, with no warning before.
- Types are checked at compile time. A call from Erlang or Elixir with wrong
  argument types is not caught in non-pure functions: an
  `add(x: int, y: int)` called as `add(1.5, 2)` returns `3.5`. Pure functions raise `badarg` in the default mode.
- Results of extern functions are checked at run time, which costs time
  proportional to the size of a list result. `unchecked` turns it off.
- With `--emit-erl`, a Potion function with the name of an Erlang BIF
  (`error/1`, `trunc/1`) is called instead of the BIF in the `.erl` output.
  The `.beam` is not affected.
- The type checker stops at the first error in a file.
- The first native build downloads rustler from crates.io; Hex packages need
  Elixir and network access the first time.
- Streams (`stream<T>`) cannot be used in `extern` declarations, so Erlang
  and Elixir code (Elixir's `Stream` and `Enum`) does not take or give
  them yet; there is no `File.lines` stream yet, and `flat_map` takes a
  function that gives a list, not a stream.
- Tasks (`task<T>`) cannot be used in `extern` declarations either, so
  Erlang and Elixir code (Elixir's `Task`) does not take or give them; a
  task cannot be awaited inside a `receive` among other messages.
