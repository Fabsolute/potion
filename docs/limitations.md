# Known limitations

Potion is young. Things that do not exist yet:

- No tuples, maps, records or pattern matching.
- `atom`, `string` and lists only support `==` and `!=` in Potion itself;
  everything else goes through Erlang or Elixir functions with `extern`.
- No loops; use recursion (self tail calls in pure functions become loops in
  Rust).
- No processes, messages or `receive`. Call Erlang or Elixir for those.
- No anonymous functions or function values.
- No generics beyond `list<T>`; no user-defined types.
- Pure functions only use `int64`, `float` and `bool`.

Behaviour to be aware of:

- Types are checked at compile time. A call from Erlang or Elixir with wrong
  argument types is not caught in non-pure functions: `'Potion.Ahmet':add(1.5, 2)`
  returns `3.5`. Pure functions raise `badarg` in the default mode.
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
