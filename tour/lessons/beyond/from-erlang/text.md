# Calling Potion from Erlang

`module Main` is the Erlang module `'Potion.Main'`, and its exported functions are ordinary Erlang functions:

```erlang
'Potion.Main':greet(<<"Ada">>).
```

In a project with `[build] elixir = true`, Elixir calls it by the name you would expect:

```elixir
Potion.Main.greet("Ada")
```

Values are what Erlang knows: a `string` is a binary, `#ok` the atom `ok`, `Ok(1)` the tuple `{ok, 1}`, a server a `gen_server`. A struct is a native record of its module. Your project may also hold `.erl` and `.ex` files; `[build] erlang = true` compiles them along.

Here Erlang's own `apply` makes the call.
