# Known limitations

Potion is young. Things that do not exist yet:

- Structs and interfaces cannot be used in pure functions. Interfaces have no
  constraints on type parameters yet (`<T: Money>`), servers do not implement
  them yet, and built-in types cannot implement them. A parameter pattern in a function's
  own head must fit every value of its type; to choose between cases,
  write the function as [clauses](language.md#clauses-and---bodies).
  `==id` takes only a variable (no `==f(x)`, `>10` or `!=id`).
- Guards can only call the lib functions the BEAM allows in guards
  (`List.length`, `Map.size`, ...), not other functions.
- No generic union operations: a union value is taken apart with `match`,
  `?` or `let ... else`.
- `atom`, `string`, `bytes` and lists only support `==` and `!=` as
  operators; the rest is the [lib](language.md#the-lib) (`List`, `Map`,
  `String`, `Bytes`, ...) or Erlang and Elixir functions through `extern`.
- Lists cannot be indexed with `xs[i]` (use `List.nth`); only maps can.
- `if` is a statement, not an expression: `let x = if (...) { } else { };`
  does not exist (use `c ? a : b`, or `match`).
- `for` and `while` loops, `break`, `continue` and assignment exist, but not
  in pure functions (self tail calls in pure functions become loops in
  Rust).
- Values never change: `user.age = 37;` puts a changed copy into `user`,
  and other variables holding the old value keep it. A list cannot be
  assigned at a position (`xs[0] = 1;`).
- `i++`, `i--`, `+=`, `-=`, `*=` and `/=` are statements: they give no value.
- A `for (let i = 0; ...; ...)` declares one counter; its step is one
  assignment.
- Processes have `spawn`, `send`, `receive`, monitors, timers, servers,
  supervisors, servers opened per key and topics: no separate links,
  supervisors only start the children they list (or open per key), and
  servers cannot be generic.
- `receives` functions and the built-in `send` and `self` cannot be used
  as values without wrapping them in a lambda; a lowercase extern module's
  function (`lists.reverse`) needs a lambda too. A generic function used as
  a value needs a function type expected where it is used.
- Functions from Erlang or Elixir are checked only for their number of
  parameters, not what they take or return.
- Rust functions (`extern rust`) take and return only `int64`, `float` and
  `bool`, and Erlang or Elixir code reaches them only through an exported
  pure function. A wrong declaration is found when cargo builds the NIF,
  not by `potion check` or the editor.
- Generics have no constraints (`T: number`), no explicit type arguments
  (`first<int>(...)`), and pure functions cannot be generic.
- Pure functions only use `int64`, `float` and `bool`: no unions, `bytes`,
  `match`, `?`, loops, `try` or `raise` there yet.
- Reading a missing map key with `m[k]` raises `{badkey, Key}`; `Map.get`
  and `Map.get_or` do not.

Behaviour to be aware of:

- Types are checked at compile time. A call from Erlang or Elixir with wrong
  argument types is not caught in non-pure functions: an
  `add(x: int, y: int)` called as `add(1.5, 2)` returns `3.5`. Pure functions raise `badarg` in the default mode.
- Results of extern functions are checked at run time, which costs time
  proportional to the size of a list result. `unchecked` turns it off.
- Code after an `if` without `else` is copied into each branch, so many
  `if`s in a row make the generated code grow.
- With `--emit-erl`, a Potion function with the name of an Erlang BIF
  (`error/1`, `trunc/1`) is called instead of the BIF in the `.erl` output.
  The `.beam` is not affected.
- The type checker stops at the first error in a file.
- The first native build downloads rustler from crates.io; Hex packages need
  Elixir and network access the first time.
