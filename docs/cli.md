# Command line

```text
potion build [<file.potion>...] [-o <dir>] [-I <dir>] [--emit-erl] [--keep-abstr] [--no-nif] [--beam-fallback]
potion check [<file.potion>...] [-I <dir>]
potion run   <file.potion | Module> <function> [erlang-term-args...] [-o <dir>] [-I <dir>]
potion test  [<file.potion>[:<line>]...] [-o <dir>] [-I <dir>]
potion doc   [<file.potion>...] [-o <dir>] [-I <dir>]
potion package [--lib] [-o <dir>]
potion publish [--lib] [--dry-run]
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
  potion run examples/Math.potion fact 5
  potion run examples/Interop.potion chars '<<"hi">>'
  potion run examples/Interop.potion total 10
  cd examples/namespaces && potion run System.Math square 5
  ```

  In a project the first argument is a module name, full name for modules in
  a namespace. Outside a project it is a file, and the file's module runs.
- `test` builds the tests into `<output>/test` and runs them (see
  [tests](#tests)).
- `doc` writes HTML pages of the exported declarations (see
  [documentation](#documentation)).
- `package` writes the project's Hex package to
  `_build/package/<name>-<version>` (or `-o <dir>`) and lists its files:
  its sources, the generated Erlang code, `.app.src` and `rebar.config`
  (see [Potion packages](projects.md#potion-packages)). `--lib` writes
  `potion_lib`, the lib and the run time as Erlang code, with the
  compiler's version. Nothing is uploaded.
- `publish` builds the package as `package` does, lists its files, its
  description, licenses, links and dependencies, and asks
  `Publish geo_tools 0.1.0 to Hex? [y/N]`. Only `y` or `yes` goes on (no
  answer is a no). Then Elixir's Mix fetches the package's dependencies and
  uploads the package with its documentation (`potion doc`); Mix asks for
  the Hex login. `--dry-run` asks nothing and sends nothing: Mix builds
  the Hex tarball offline, `_build/package/<name>-<version>.tar`. `--lib`
  publishes `potion_lib` (without documentation). If `potion_lib` of this
  Potion is not on Hex yet, `publish` says so and uploads nothing: it must
  be published first.
- `deps` fetches and compiles the project's Hex packages; `deps update` moves
  them to the newest versions the requirements allow, and lets the next build
  do the same for the Rust crates.

## Tests

`potion test` runs every test of the project ([test files and the `test/`
folder](language.md#tests)), or those of the given files:

```bash
potion test                          # all of them
potion test src/bank.test.potion     # one test file
potion test src/bank.potion          # the tests in src/bank.test.potion
potion test src/bank.test.potion:12  # the test at line 12 (or last before it)
```

```text
PASS  Bank: refuses a negative amount

FAIL  Bank: takes the fee too
 --> src/bank.test.potion:4:9
  |
4 |         assert with_fee(30) == 32;
  |
  left:  31
  right: 32

2 tests, 1 failed
```

- It works outside a project too, on the given files.
- The tests are built into `<output>/test` (`_build/test`), apart from the
  program. A test file that does not compile fails `potion test` (and
  `potion check`), never `potion build`.
- The Hex packages' applications are started and the `[env]` files read,
  as for `potion run`; the project's `[application]` is not started.
- A failure shows where: the `assert`, the line of the error, or the test
  for a linked crash or a test still running after 60 seconds (it is
  stopped). What the tests print appears as they run.
- The exit code is 1 when a test fails or a file does not compile. With no
  tests to run, it says so and exits with 0.

## Documentation

`potion doc` checks the project (or the given files and the modules they
call) and writes HTML pages of its declarations to `doc/` next to
`potion.toml` (`doc/` in the current directory outside a project, or
`-o <dir>`):

```bash
cd examples/geo_tools && potion doc   # wrote .../doc/index.html (6 declarations)
```

- `index.html` is the front page: the project's `README.md`, then every
  declaration with the first sentence of its documentation.
- Each module, struct, server, supervisor and interface has a page
  (`GeoTools.Area.html`): how it is declared (a supervisor with its
  children), its documentation, and its exported types, `call`s, `cast`s
  and functions, each with its signature in Potion and its documentation.
  Items without documentation are listed too; private ones never are, nor
  the lib's modules, nor test files.
- The documentation is Markdown (see
  [documentation comments](language.md#documentation-comments)). A name in
  backticks that has a page or an item, `` `Area` ``, `` `Area.square` ``
  (the end of the full name is enough when it is the only match) or an
  item of the same page, `` `square` ``, is a link; so are the names of
  documented declarations and types in signatures.
- Every page has a search box (`/` focuses it): it looks through the names
  and the first sentences. The pages need no server: open
  `doc/index.html`.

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
| `ERL` | `erl` | `potion run`, `potion test` |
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
