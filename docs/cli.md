# Command line

```text
potion build [<file.potion>...] [-o <dir>] [-I <dir>] [--emit-erl] [--keep-abstr] [--no-nif] [--beam-fallback]
potion check [<file.potion>...] [-I <dir>]
potion run   <file.potion | Module> <function> [erlang-term-args...] [-o <dir>] [-I <dir>]
potion deps  [update]
```

## Commands

- `build` compiles the given files, and the Potion modules they call, to
  `.beam` files (and `.so` files for pure functions). In a project, without
  files, it compiles the whole project, its Erlang and Elixir files, and
  fetches missing Hex packages.
- `check` type-checks only, prints warnings, and writes nothing.
- `run` builds, then starts a fresh Erlang VM, calls the function and prints
  the result with `~tp`. Arguments are Erlang terms, written as in Erlang
  source:

  ```bash
  potion run examples/Ahmet.potion add 1 2
  potion run examples/Interop.potion chars '<<"hi">>'
  potion run examples/Interop.potion total 10
  cd examples/namespaces && potion run System.Math square 5
  ```

  In a project the first argument is a module name, full name for modules in
  a namespace. Outside a project it is a file, and the file's module runs.
- `deps` fetches and compiles the project's Hex packages; `deps update` moves
  them to the newest versions the requirements allow, and lets the next build
  do the same for the Rust crates.

## Options

| Option | Meaning |
|---|---|
| `-o <dir>` | output directory (default `_build`, or the project's `build.output`) |
| `-I <dir>` | extra directory to search for modules and shared externs (repeatable) |
| `--emit-erl` | also write the generated code as readable Erlang (`Potion.<Module>.erl`) |
| `--keep-abstr` | keep the Erlang abstract format file that `erlc` compiled (`Potion.<Module>.abstr`) |
| `--no-nif` | build no Rust; pure functions run as BEAM code |
| `--beam-fallback` | also compile pure functions to BEAM code, used when the native code cannot produce a result |

In a project, the output directory, `beam_fallback` and `no_nif` come from
`potion.toml` unless given on the command line.

## Environment

| Variable | Default | Used for |
|---|---|---|
| `ERLC` | `erlc` | compiling `.beam` files |
| `ERL` | `erl` | `potion run` |
| `CARGO` | `cargo` | building NIFs |
| `MIX` | `mix` | Hex packages |
| `ELIXIRC` | `elixirc` | a project's `.ex` files |
| `ELIXIR` | `elixir` | finding Elixir's libraries |

## Output and messages

Errors and warnings show the file, line and column with the source line:

```text
error: `Math` is ambiguous: it can mean module `System.Math` or module `Legacy.Math`; write the full name
 --> src/App.potion:9:36
  |
9 |             Format.label("square", Math.square(x)),
  |                                    ^
```

The exit code is 0 on success and 1 on any error.
