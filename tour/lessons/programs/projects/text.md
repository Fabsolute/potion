# Projects and packages

A project is a folder with a `potion.toml`:

```toml
[project]
name = "shop"
version = "0.1.0"

[application]
supervisor = "App"

[dependencies]
jason = "~> 1.4"
potion_web = { path = "../web" }
```

`[dependencies]` come from Hex, where Erlang and Elixir packages live too, or from a folder. A package written in Potion is used like your own code, with its types and without `extern`.

The commands you need every day:

```sh
potion start --watch
potion test
potion repl
```

`potion start` starts the supervisor `App` and keeps running. `potion repl` is a prompt inside your project: it shows each value with its type.
